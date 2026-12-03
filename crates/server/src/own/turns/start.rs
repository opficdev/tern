//! `ProviderTurnStartService.start` for a run own mode starts: a user's message on an idle
//! thread. It opens the thread's provider session when none is live and records it
//! (`provider-session.attached`), loads the provider thread (`ensureThread` the first time,
//! `resumeThread` once the session lost it), writes the running transition in one transaction
//! guarded by the run still starting, starts ingesting the session's events, then starts the turn.
//! The effect succeeds once the bridge accepted the turn.

use std::sync::Arc;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;

use super::batch::Batch;
use super::ids;
use super::run::{self, Run};
use super::schemas::{self, PROVIDER_THREAD};
use super::write::{self, Domain, Writer};
use super::{Session, Turns};
use crate::own::threads::thread::{self, iso};

/// What the start reads of a starting run.
pub(super) struct Context {
    pub thread: Map<String, Value>,
    pub run: Map<String, Value>,
    pub attempt: Map<String, Value>,
    pub root_node: Map<String, Value>,
    /// The stored provider thread, decoded with its defaults.
    pub provider_thread: Map<String, Value>,
    pub scope_id: String,
    /// The run's checkpoint scope, whose baseline the turn waits for.
    pub scope: Map<String, Value>,
    pub cwd: String,
    pub message: Map<String, Value>,
    pub provider_turn_ordinal: i64,
}

fn payload(
    transaction: &Transaction<'_>,
    table: &str,
    key: &str,
    id: &str,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    let stored: Option<String> = transaction
        .prepare_cached(&format!(
            "SELECT payload_json FROM orchestration_v2_projection_{table} WHERE {key} = ?1"
        ))?
        .query_row([id], |row| row.get(0))
        .optional()?;
    Ok(stored.and_then(|stored| serde_json::from_str(&stored).ok()))
}

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> &'a str {
    payload.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The run's records, when it is still starting.
fn read(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
) -> rusqlite::Result<Option<Context>> {
    let Some(run) = payload(transaction, "runs", "run_id", run_id)? else {
        return Ok(None);
    };
    if text(&run, "status") != "starting" || text(&run, "threadId") != thread_id {
        return Ok(None);
    }
    let Some(Ok(thread)) = thread::read(transaction, thread_id)? else {
        return Ok(None);
    };
    let Some(attempt) = payload(
        transaction,
        "run_attempts",
        "attempt_id",
        text(&run, "activeAttemptId"),
    )?
    else {
        return Ok(None);
    };
    let Some(root_node) = payload(transaction, "nodes", "node_id", text(&run, "rootNodeId"))?
    else {
        return Ok(None);
    };
    let provider_thread_id = text(&run, "providerThreadId").to_owned();
    let Some(provider_thread) = payload(
        transaction,
        "provider_threads",
        "provider_thread_id",
        &provider_thread_id,
    )?
    else {
        return Ok(None);
    };
    let provider_thread = schemas::provider_thread(&provider_thread).unwrap_or(provider_thread);
    let scope_id = text(&root_node, "checkpointScopeId").to_owned();
    let Some(scope) = payload(transaction, "checkpoint_scopes", "scope_id", &scope_id)? else {
        return Ok(None);
    };
    let Some(message) = payload(
        transaction,
        "messages",
        "message_id",
        text(&run, "userMessageId"),
    )?
    else {
        return Ok(None);
    };
    let provider_turn_ordinal: i64 = transaction
        .prepare_cached(
            "SELECT COALESCE(MAX(ordinal), 0) + 1 FROM orchestration_v2_projection_provider_turns \
             WHERE provider_thread_id = ?1",
        )?
        .query_row([&provider_thread_id], |row| row.get(0))?;
    Ok(Some(Context {
        thread: thread.0,
        cwd: text(&scope, "cwd").to_owned(),
        run,
        attempt,
        root_node,
        provider_thread,
        scope_id,
        scope,
        message,
        provider_turn_ordinal,
    }))
}

/// `nativeThreadHasTurns`: whether an earlier run's input already reached this native thread.
fn native_thread_has_turns(
    transaction: &Transaction<'_>,
    provider_thread_id: &str,
    native_thread_id: Option<&str>,
) -> rusqlite::Result<bool> {
    let Some(native) = native_thread_id else {
        return Ok(false);
    };
    transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_run_attempts \
             WHERE json_extract(payload_json, '$.providerThreadId') = ?1 \
               AND json_extract(payload_json, '$.nativeThreadId') = ?2 \
               AND status IN ('completed', 'interrupted', 'failed'))",
        )?
        .query_row([provider_thread_id, native], |row| row.get(0))
}

/// Whether the run is current: in `status` with this attempt (`writeIfRunCurrent`).
pub(super) fn run_current(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
    attempt_id: &str,
    status: &str,
) -> rusqlite::Result<bool> {
    let current: Option<(String, Option<String>)> = transaction
        .prepare_cached(
            "SELECT status, json_extract(payload_json, '$.activeAttemptId') \
             FROM orchestration_v2_projection_runs WHERE run_id = ?1 AND thread_id = ?2 LIMIT 1",
        )?
        .query_row([run_id, thread_id], |row| Ok((row.get(0)?, row.get(1)?)))
        .optional()?;
    Ok(current.is_some_and(|(stored, attempt)| {
        stored == status && attempt.as_deref() == Some(attempt_id)
    }))
}

/// Writes `events` as one write: positions, rows, then the touches and projected sequence.
pub(super) fn write_events(
    transaction: &Transaction<'_>,
    batch: &mut Batch,
    events: &mut [Domain],
    writers: &[Writer<'_>],
) -> rusqlite::Result<()> {
    write::normalize(transaction, events)?;
    for (event, writer) in events.iter().zip(writers) {
        let sequence = write::store(transaction, event, *writer, Some(&mut batch.touches))?;
        batch.projected = Some(sequence);
    }
    Ok(())
}

/// `providerThreadLoadKey`: the provider thread as the runtime knows it, with the model and the
/// runtime policy it was loaded with. A turn with another model, mode or folder loads the thread
/// again (`resumeThread`), which hands the adapter the new ones.
fn load_key(
    provider_thread: &Map<String, Value>,
    model_selection: &Value,
    policy: &Value,
) -> String {
    let native = &provider_thread
        .get("nativeThreadRef")
        .unwrap_or(&Value::Null);
    let thread = match (native["driver"].as_str(), native["nativeId"].as_str()) {
        (Some(driver), Some(id)) => format!("{driver}:{id}"),
        _ => text(provider_thread, "id").to_owned(),
    };
    json!([thread, model_selection, policy]).to_string()
}

/// The provider thread a running turn writes: the loaded one with the stored one's identity,
/// in schema order. Fields neither has stay absent.
fn running_provider_thread(
    loaded: &Map<String, Value>,
    stored: &Map<String, Value>,
    session: &Session,
    run: &Map<String, Value>,
    app_thread_id: &str,
    now: &str,
) -> Map<String, Value> {
    let first = stored
        .get("firstRunOrdinal")
        .filter(|ordinal| !ordinal.is_null())
        .cloned()
        .unwrap_or_else(|| run["ordinal"].clone());
    let overrides: [(&str, Value); 14] = [
        ("contextUsage", Value::Null),
        ("id", stored["id"].clone()),
        ("driver", json!(session.driver)),
        ("providerInstanceId", run["providerInstanceId"].clone()),
        ("providerSessionId", json!(session.id)),
        ("appThreadId", json!(app_thread_id)),
        ("ownerNodeId", stored["ownerNodeId"].clone()),
        ("firstRunOrdinal", first),
        ("lastRunOrdinal", run["ordinal"].clone()),
        ("handoffIds", stored["handoffIds"].clone()),
        ("forkedFrom", stored["forkedFrom"].clone()),
        ("status", json!("active")),
        ("createdAt", stored["createdAt"].clone()),
        ("updatedAt", json!(now)),
    ];
    let mut out = Map::new();
    for (key, _) in PROVIDER_THREAD {
        if let Some((_, value)) = overrides.iter().find(|(field, _)| field == key) {
            out.insert((*key).to_owned(), value.clone());
        } else if let Some(value) = loaded.get(*key) {
            out.insert((*key).to_owned(), value.clone());
        }
    }
    out
}

impl Turns {
    /// The `provider-turn.start` effect. `Err` says why the turn did not start; the run is then
    /// settled as failed.
    pub async fn start(self: &Arc<Self>, thread_id: &str, run_id: &str) -> Result<(), String> {
        let db = self.db.clone();
        let (thread, run) = (thread_id.to_owned(), run_id.to_owned());
        let context = tokio::task::spawn_blocking(move || {
            db.read(|transaction| read(transaction, &thread, &run))
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        let Some(context) = context else {
            return Ok(());
        };
        match self.start_run(context).await {
            Ok(true) => Ok(()),
            Ok(false) => {
                self.idle_without_turn(thread_id).await;
                Ok(())
            }
            Err(Failure::BeforeRunning(message)) => {
                self.idle_without_turn(thread_id).await;
                self.settle_start_failure(thread_id, run_id, &message).await;
                self.retry_continuation_start(thread_id, run_id);
                let options = super::queue::Options {
                    failed_run_id: Some(run_id.to_owned()),
                    ..Default::default()
                };
                let (turns, thread) = (self.clone(), thread_id.to_owned());
                let _ = tokio::task::spawn_blocking(move || turns.start_queued(&thread, &options))
                    .await;
                Err(message)
            }
            // The run's stream settles it and lets the session go idle.
            Err(Failure::Running(message)) => Err(message),
        }
    }

    /// A session that was kept for a turn that did not start goes idle again.
    async fn idle_without_turn(self: &Arc<Self>, thread_id: &str) {
        let kept: Vec<_> = self
            .sessions
            .lock()
            .await
            .values()
            .filter(|session| {
                session.thread_id == thread_id
                    && session.busy.load(std::sync::atomic::Ordering::SeqCst)
            })
            .cloned()
            .collect();
        for session in kept {
            self.mark_idle(thread_id, &session);
        }
    }

    /// Starts the run's turn; whether its events are ingested, which settles it.
    async fn start_run(self: &Arc<Self>, context: Context) -> Result<bool, Failure> {
        let Some(bridge) = self.bridge().cloned() else {
            return Err(Failure::BeforeRunning(
                "The provider bridge is not running.".into(),
            ));
        };
        let thread_id = text(&context.thread, "id").to_owned();
        let instance_id = text(&context.run, "providerInstanceId").to_owned();
        let runtime_policy = json!({
            "runtimeMode": context.thread["runtimeMode"],
            "interactionMode": context.thread["interactionMode"],
            "cwd": context.cwd,
        });
        let model_selection = context.run["modelSelection"].clone();
        // `forkBaseline`: the folder's state before the turn, while the session opens.
        let baseline = {
            let bridge = bridge.clone();
            let cwd = context.cwd.clone();
            let input = json!({
                "scope": context.scope,
                "ordinalWithinScope": (context.run["ordinal"].as_i64().unwrap_or(1) - 1).max(0),
            });
            tokio::spawn(async move {
                let repository =
                    tokio::task::spawn_blocking(move || super::intake::in_repository(&cwd))
                        .await
                        .unwrap_or(false);
                if !repository {
                    return;
                }
                if let Err(error) = bridge.request("checkpoints.captureBaseline", input).await {
                    tracing::warn!(
                        %error,
                        "checkpoint baseline capture failed; starting provider without a baseline"
                    );
                }
            })
        };
        let session = self
            .session(
                &bridge,
                &thread_id,
                &context.provider_thread,
                &instance_id,
                &model_selection,
                &runtime_policy,
            )
            .await
            .map_err(Failure::BeforeRunning)?;
        self.mark_busy(&session);

        // A provider that cannot truncate lost the kept conversation in a rewind: the run moves
        // to a fresh native session with it handed over (`handoff`).
        let run_ordinal = context.run["ordinal"].as_i64().unwrap_or(0);
        let recovering = {
            let (thread, provider_thread) = (&context.thread, &context.provider_thread);
            self.db
                .read(|transaction| {
                    super::rollback::native_session_misses_kept_turns(
                        transaction,
                        thread,
                        provider_thread,
                        run_ordinal,
                    )
                })
                .map_err(|error| Failure::BeforeRunning(error.to_string()))?
        };
        let recovery = if recovering {
            match self
                .recover_context(
                    &bridge,
                    &session,
                    &context,
                    &model_selection,
                    &runtime_policy,
                )
                .await
                .map_err(Failure::BeforeRunning)?
            {
                Some(recovered) => Some(recovered),
                None => return Ok(false),
            }
        } else {
            None
        };

        // Load the provider thread into the session.
        let provider_thread_id = text(&context.provider_thread, "id").to_owned();
        let wanted = load_key(&context.provider_thread, &model_selection, &runtime_policy);
        let already_loaded = session
            .loaded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&thread_id)
            == Some(&wanted);
        let loaded = if let Some((replacement, _)) = &recovery {
            replacement.clone()
        } else if already_loaded {
            context.provider_thread.clone()
        } else if context.provider_thread["nativeThreadRef"].is_null() {
            let mut input = json!({
                "threadId": thread_id,
                "title": context.thread["title"],
                "modelSelection": model_selection,
                "runtimePolicy": runtime_policy,
                "providerSessionId": session.id,
                "existingProviderThread": context.provider_thread,
            });
            if input["title"].is_null() {
                input
                    .as_object_mut()
                    .expect("an object")
                    .shift_remove("title");
            }
            bridge
                .request(
                    "thread.ensure",
                    json!({ "sessionId": session.id, "input": input }),
                )
                .await
                .map_err(|error| Failure::BeforeRunning(error.to_string()))?
                .as_object()
                .cloned()
                .unwrap_or_default()
        } else {
            bridge
                .request(
                    "thread.resume",
                    json!({
                        "sessionId": session.id,
                        "input": {
                            "providerThread": context.provider_thread,
                            "threadId": thread_id,
                            "modelSelection": model_selection,
                            "runtimePolicy": runtime_policy,
                        },
                    }),
                )
                .await
                .map_err(|error| Failure::BeforeRunning(error.to_string()))?
                .as_object()
                .cloned()
                .unwrap_or_default()
        };
        session
            .loaded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(
                thread_id.clone(),
                load_key(&loaded, &model_selection, &runtime_policy),
            );

        // The running transition.
        let now = iso(Timestamp::now().as_millisecond());
        let running_thread = running_provider_thread(
            &loaded,
            &context.provider_thread,
            &session,
            &context.run,
            &thread_id,
            &now,
        );
        let mut running_run = context.run.clone();
        running_run.insert("status".into(), json!("running"));
        if running_run.get("startedAt").is_none_or(Value::is_null) {
            running_run.insert("startedAt".into(), json!(now));
        }
        let native_thread_id = running_thread
            .get("nativeThreadRef")
            .and_then(|reference| reference["nativeId"].as_str())
            .map(str::to_owned);
        let mut running_attempt = Map::new();
        for (key, value) in &context.attempt {
            running_attempt.insert(key.clone(), value.clone());
            if key == "id"
                && let Some(native) = &native_thread_id
            {
                running_attempt.insert("nativeThreadId".into(), json!(native));
            }
        }
        running_attempt.insert("status".into(), json!("running"));
        running_attempt.insert("startedAt".into(), json!(now));
        running_attempt.insert(
            "startedModes".into(),
            json!({
                "runtimeMode": context.thread["runtimeMode"],
                "interactionMode": context.thread["interactionMode"],
            }),
        );
        let mut running_root = context.root_node.clone();
        running_root.insert("status".into(), json!("running"));
        running_root.insert("startedAt".into(), json!(now));

        let run_id = text(&context.run, "id").to_owned();
        let attempt_id = text(&context.attempt, "id").to_owned();
        let root_id = text(&context.root_node, "id").to_owned();
        let run_scoped = |kind: &'static str, payload: &Map<String, Value>| Domain {
            kind,
            thread_id: thread_id.clone(),
            run_id: Some(run_id.clone()),
            node_id: Some(root_id.clone()),
            provider_instance_id: Some(instance_id.clone()),
            occurred_at: now.clone(),
            payload: payload.clone(),
            ..Domain::default()
        };
        let mut events = vec![
            Domain {
                kind: "provider-session.updated",
                thread_id: thread_id.clone(),
                driver: Some(session.driver.clone()),
                provider_instance_id: Some(instance_id.clone()),
                occurred_at: now.clone(),
                payload: session.provider_session.clone(),
                ..Domain::default()
            },
            Domain {
                kind: "provider-thread.updated",
                thread_id: thread_id.clone(),
                driver: Some(session.driver.clone()),
                provider_instance_id: Some(instance_id.clone()),
                occurred_at: now.clone(),
                payload: running_thread.clone(),
                ..Domain::default()
            },
            run_scoped("run.updated", &running_run),
            run_scoped("run-attempt.updated", &running_attempt),
            run_scoped("node.updated", &running_root),
        ];
        // Shown only once the replacement session commits with the running transition.
        if let Some((_, recovered)) = &recovery {
            events.insert(
                2,
                Domain {
                    kind: "turn-item.updated",
                    thread_id: thread_id.clone(),
                    run_id: Some(run_id.clone()),
                    provider_instance_id: Some(instance_id.clone()),
                    occurred_at: now.clone(),
                    payload: recovered.item.clone(),
                    ..Domain::default()
                },
            );
        }
        let session_writer = Writer {
            command_id: None,
            provider_session_id: Some(&session.id),
        };
        let mut writers = vec![session_writer];
        writers.resize(events.len(), Writer::default());
        let db = self.db.clone();
        let (guard_thread, guard_run, guard_attempt) =
            (thread_id.clone(), run_id.clone(), attempt_id.clone());
        let provider_thread_for_turns = provider_thread_id.clone();
        let native_for_turns = native_thread_id.clone();
        // Effects run on a blocking thread, so the writes here block it.
        let written = db
            .write(|transaction| {
                if !run_current(
                    transaction,
                    &guard_thread,
                    &guard_run,
                    &guard_attempt,
                    "starting",
                )? {
                    return Ok::<_, rusqlite::Error>(None);
                }
                let has_turns = native_thread_has_turns(
                    transaction,
                    &provider_thread_for_turns,
                    native_for_turns.as_deref(),
                )?;
                let mut batch = Batch::default();
                write_events(transaction, &mut batch, &mut events, &writers)?;
                batch.finish(transaction)?;
                // The thread as the turn sees it, with the running provider thread active.
                let app_thread = thread::read(transaction, &guard_thread)?
                    .and_then(Result::ok)
                    .map(|thread| thread.0);
                Ok(Some((has_turns, app_thread)))
            })
            .map_err(|error| Failure::BeforeRunning(error.to_string()))?;
        let Some((native_thread_has_turns, app_thread)) = written else {
            return Ok(false);
        };

        // Ingest the session's events, then start the turn.
        let project_id = text(&context.thread, "projectId").to_owned();
        let run = Run {
            thread_id: thread_id.clone(),
            run: running_run,
            attempt: running_attempt,
            root_node: running_root,
            scope_id: context.scope_id.clone(),
            provider_thread_id: provider_thread_id.clone(),
            provider_thread: running_thread.clone(),
            instance_id: instance_id.clone(),
            session_id: session.id.clone(),
            delegated: false,
        };
        run::execute(
            self.clone(),
            session.clone(),
            run,
            self.streaming_mode(&project_id),
        );

        // The turn starts once the baseline is captured.
        let _ = baseline.await;
        let message = &context.message;
        // `startWithHandoffs`: the handed over conversation rides ahead of the user's text.
        let user_text = with_sender_note(
            &message["scheduledTaskId"],
            message["text"].as_str().unwrap_or_default(),
        );
        let mut prompt = user_text.clone();
        let mut delivered = Vec::new();
        let (handoffs, delivered_items) = self
            .db
            .read(|transaction| {
                super::handoff::pending(transaction, &thread_id, &context.run, &running_thread)
            })
            .map_err(|error| Failure::Running(error.to_string()))?;
        if !handoffs.is_empty() {
            // The native context estimate only counts against a known model window, which the
            // providers own mode runs do not report.
            let delivery = bridge
                .request(
                    "handoffs.deliver",
                    json!({
                        "sessionId": session.id,
                        "handoffs": handoffs,
                        "providerThread": running_thread,
                        "modelSelection": model_selection,
                        "cwd": context.cwd,
                        "userText": user_text,
                        "attachments": message["attachments"],
                        "nativeContextEstimate": 0,
                        "alreadyDeliveredItemIds": delivered_items,
                        "deferInline": false,
                    }),
                )
                .await;
            match delivery {
                Ok(delivery) => {
                    let list = |key: &str| delivery[key].as_array().cloned().unwrap_or_default();
                    self.persist_handoffs(&thread_id, &context.run, &list("persisted"));
                    delivered = list("delivered");
                    prompt = super::handoff::with_inline_context(
                        delivery["context"].as_str().unwrap_or_default(),
                        &user_text,
                    );
                }
                Err(error) => {
                    tracing::warn!(%error, "the kept conversation could not be handed over");
                }
            }
        }
        let mut input = json!({
            "appThread": app_thread.map(Value::Object).unwrap_or(Value::Null),
            "threadId": thread_id,
            "runId": run_id,
            "runOrdinal": context.run["ordinal"],
            "providerTurnOrdinal": context.provider_turn_ordinal,
            "nativeThreadHasTurns": native_thread_has_turns,
            "attemptId": attempt_id,
            "rootNodeId": root_id,
            "providerThread": running_thread,
            "message": {
                "messageId": message["id"],
                "text": prompt,
                "attachments": message["attachments"],
                "createdBy": message["createdBy"],
                "creationSource": message["creationSource"],
            },
            "modelSelection": model_selection,
            "runtimePolicy": runtime_policy,
        });
        if prompt != user_text {
            input["inlineContextLength"] =
                json!(prompt.encode_utf16().count() - user_text.encode_utf16().count());
        }
        if let Err(error) = bridge
            .request(
                "turn.start",
                json!({ "sessionId": session.id, "input": input }),
            )
            .await
        {
            // The run is running: end it through its stream, as a turn that failed.
            let message = error.to_string();
            let terminal = json!({
                "type": "turn.terminal",
                "driver": session.driver,
                "status": "failed",
                "providerThreadId": provider_thread_id,
                "providerTurnId": format!("start-failure:{run_id}"),
                "failureItemOrdinal": context.provider_turn_ordinal * 100 + 1,
                "threadDisposition": "reusable",
                "failure": {
                    "class": "provider_error",
                    "message": message,
                    "code": null,
                    "retryable": null,
                },
            });
            if let Some(route) = self
                .routes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&session.id)
            {
                let _ = route.send(terminal);
            }
            return Err(Failure::Running(message));
        }
        // After the provider accepted the turn, the handed over conversation is delivered.
        self.persist_handoffs(&thread_id, &context.run, &delivered);
        Ok(true)
    }

    /// The thread's live session, or a new one: `session.open`, then `provider-session.attached`.
    pub(super) async fn session(
        &self,
        bridge: &Arc<crate::bridge::Bridge>,
        thread_id: &str,
        provider_thread: &Map<String, Value>,
        instance_id: &str,
        model_selection: &Value,
        runtime_policy: &Value,
    ) -> Result<Arc<Session>, String> {
        let thread_id = thread_id.to_owned();
        let mut sessions = self.sessions.lock().await;
        // The provider thread's session, or with none named, the thread's on the instance.
        let live = match provider_thread["providerSessionId"].as_str() {
            Some(id) => sessions.get(id),
            None => sessions
                .values()
                .find(|session| session.thread_id == thread_id),
        };
        if let Some(session) = live
            && session.thread_id == thread_id
            && session.instance_id == instance_id
        {
            self.mcp.touch(&thread_id);
            return Ok(session.clone());
        }
        // `prepareMcpSession`: a credential for T3's tools and the user's own MCP servers, which
        // the adapter reads as the session opens.
        let facts = self.mcp_facts(&thread_id).await;
        let credential = match &facts {
            Some((project_id, tool_overrides, subagent)) => {
                self.mcp
                    .prepare(&crate::own::mcp::Prepare {
                        thread_id: &thread_id,
                        provider_instance_id: instance_id,
                        project_id: project_id.as_deref(),
                        tool_overrides: tool_overrides.as_ref(),
                        subagent: *subagent,
                        device: crate::own::mcp::device_tools(
                            &self.settings(),
                            project_id.as_deref(),
                        ),
                    })
                    .await
            }
            None => None,
        };
        let session_id = provider_thread["providerSessionId"].as_str().map_or_else(
            || ids::provider_session(instance_id, &thread_id),
            str::to_owned,
        );
        let (route, events) = mpsc::unbounded_channel();
        self.routes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(session_id.clone(), route);
        let mut input = json!({
            "threadId": thread_id,
            "providerSessionId": session_id,
            "modelSelection": model_selection,
            "runtimePolicy": runtime_policy,
        });
        // A session opened again for a thread it served before, once a detach or the idle
        // release closed it, loads the native thread as it opens. The ACP drivers read no
        // `resumeFromSession`, so it is not sent.
        if provider_thread["status"] != "error"
            && let Some(native) = provider_thread["nativeThreadRef"]["nativeId"].as_str()
        {
            input["initialNativeThreadId"] = json!(native);
        }
        let version = &provider_thread["nativeMetadata"]["itemIdentityVersion"];
        if !version.is_null() {
            input["initialProviderItemIdentityVersion"] = version.clone();
        }
        let opened = bridge
            .request(
                "session.open",
                json!({ "instanceId": instance_id, "input": input }),
            )
            .await;
        let opened = match opened {
            Ok(opened) => opened,
            Err(error) => {
                self.routes
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .remove(&session_id);
                if let Some(credential) = &credential {
                    self.mcp.release(&thread_id, credential).await;
                }
                return Err(error.to_string());
            }
        };
        let provider_session = opened["providerSession"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        let driver = provider_session
            .get("driver")
            .and_then(Value::as_str)
            .unwrap_or("acpRegistry")
            .to_owned();
        let session = Arc::new(Session {
            id: session_id.clone(),
            thread_id: thread_id.clone(),
            instance_id: instance_id.to_owned(),
            driver: driver.clone(),
            provider_session: provider_session.clone(),
            operations: opened["operations"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|name| name.as_str().map(str::to_owned))
                .collect(),
            loaded: Default::default(),
            events: tokio::sync::Mutex::new(events),
            busy: Default::default(),
            idle_release: Default::default(),
            gone: Default::default(),
            mcp_credential: std::sync::Mutex::new(
                credential.map(|credential| (thread_id.clone(), credential)),
            ),
        });
        let now = iso(Timestamp::now().as_millisecond());
        let mut attached = [Domain {
            kind: "provider-session.attached",
            thread_id: thread_id.clone(),
            driver: Some(driver),
            provider_instance_id: Some(instance_id.to_owned()),
            occurred_at: now,
            payload: provider_session,
            ..Domain::default()
        }];
        let writer = [Writer {
            command_id: None,
            provider_session_id: Some(&session_id),
        }];
        self.db
            .write(|transaction| {
                let mut batch = Batch::default();
                write_events(transaction, &mut batch, &mut attached, &writer)?;
                batch.finish(transaction)
            })
            .map_err(|error: rusqlite::Error| error.to_string())?;
        sessions.insert(session_id, session.clone());
        Ok(session)
    }

    /// What a thread's MCP session is prepared from: its project, its tool overrides and
    /// whether it is a subagent (`agentAccessSettings`, `prepareMcpSession`).
    async fn mcp_facts(&self, thread_id: &str) -> Option<(Option<String>, Option<Value>, bool)> {
        let (db, thread_id) = (self.db.clone(), thread_id.to_owned());
        let payload = tokio::task::spawn_blocking(move || {
            db.read(|transaction| {
                transaction
                    .query_row(
                        "SELECT payload_json FROM orchestration_v2_projection_threads \
                         WHERE thread_id = ?1",
                        [&thread_id],
                        |row| row.get::<_, String>(0),
                    )
                    .optional()
            })
        })
        .await
        .ok()?
        .ok()??;
        let thread: Value = serde_json::from_str(&payload).ok()?;
        Some((
            thread["projectId"].as_str().map(str::to_owned),
            thread
                .get("toolOverrides")
                .filter(|value| !value.is_null())
                .cloned(),
            thread["lineage"]["relationshipToParent"] == "subagent",
        ))
    }

    /// `settleRunBeforeStart` for a turn that could not start: an error item, then the run, its
    /// attempt and its root node failed, if the run is still starting.
    async fn settle_start_failure(&self, thread_id: &str, run_id: &str, message: &str) {
        let db = self.db.clone();
        let (thread_id, run_id, message) =
            (thread_id.to_owned(), run_id.to_owned(), message.to_owned());
        let settled = tokio::task::spawn_blocking(move || {
            db.write(|transaction| {
                let Some(context) = read(transaction, &thread_id, &run_id)? else {
                    return Ok::<_, rusqlite::Error>(());
                };
                let now = iso(Timestamp::now().as_millisecond());
                let ordinal: i64 = transaction
                    .prepare_cached(
                        "SELECT COALESCE(MAX(json_extract(payload_json, '$.ordinal')), 0) + 1 \
                         FROM orchestration_v2_projection_turn_items WHERE run_id = ?1",
                    )?
                    .query_row([&run_id], |row| row.get(0))?;
                let root_id = text(&context.root_node, "id").to_owned();
                let item = schemas::ordered(&[
                    ("id", json!(ids::run_signal_item(&run_id, "provider-turn-start-failure"))),
                    ("threadId", json!(thread_id)),
                    ("runId", json!(run_id)),
                    ("nodeId", json!(root_id)),
                    ("providerThreadId", context.run["providerThreadId"].clone()),
                    ("providerTurnId", Value::Null),
                    ("nativeItemRef", Value::Null),
                    ("parentItemId", Value::Null),
                    ("ordinal", json!(ordinal)),
                    ("status", json!("failed")),
                    ("title", json!("Turn failed to start")),
                    ("startedAt", json!(now)),
                    ("completedAt", json!(now)),
                    ("updatedAt", json!(now)),
                    ("type", json!("error")),
                    (
                        "failure",
                        json!({ "class": "unknown", "message": message, "code": null, "retryable": null }),
                    ),
                ]);
                let failed = |mut payload: Map<String, Value>| {
                    payload.insert("status".into(), json!("failed"));
                    payload.insert("completedAt".into(), json!(now));
                    payload
                };
                let event = |kind: &'static str, payload: Map<String, Value>| Domain {
                    kind,
                    thread_id: thread_id.clone(),
                    run_id: Some(run_id.clone()),
                    node_id: Some(root_id.clone()),
                    provider_instance_id: context.run["providerInstanceId"].as_str().map(str::to_owned),
                    occurred_at: now.clone(),
                    payload,
                    ..Domain::default()
                };
                let mut events = [
                    event("turn-item.updated", item),
                    event("run.updated", failed(context.run.clone())),
                    event("run-attempt.updated", failed(context.attempt.clone())),
                    event("node.updated", failed(context.root_node.clone())),
                ];
                let mut batch = Batch::default();
                write_events(transaction, &mut batch, &mut events, &[Writer::default(); 4])?;
                batch.finish(transaction)
            })
        })
        .await;
        if !matches!(settled, Ok(Ok(()))) {
            tracing::warn!("a run that could not start was not settled");
        }
    }
}

/// How a start failed: before the running transition, which settles the run here, or after,
/// which its stream settles.
enum Failure {
    BeforeRunning(String),
    Running(String),
}

/// `LEADING_COMMAND`: a slash command or a skill mention such as `$deploy`, which providers read
/// from the start of a prompt.
static LEADING_COMMAND: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"^\s*(?:/|\p{Sc}[a-zA-Z0-9:_-]*[a-zA-Z])").expect("a valid pattern")
});

/// `withMessageSenderNote` for the messages own mode sends on its own: a scheduled task's prompt
/// tells the model who sent it, in a line before its text. Upstream's line names its product;
/// tern's names none.
fn with_sender_note(scheduled_task_id: &Value, text: &str) -> String {
    let Some(task) = scheduled_task_id.as_str() else {
        return text.to_owned();
    };
    if LEADING_COMMAND.is_match(text) {
        return text.to_owned();
    }
    let note = format!(
        "[Scheduled task {} sent this prompt, not the user typing in this chat.]",
        serde_json::to_string(task).unwrap_or_default()
    );
    if text.is_empty() {
        note
    } else {
        format!("{note}\n\n{text}")
    }
}
