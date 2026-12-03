//! Moving a turn to a fresh native session with the kept conversation handed over
//! (`ProviderTurnStartService`: the resume decision, `prepareRecoveryHandoff`, `recoveryRecords`,
//! and `startWithHandoffs`' delivery), for a provider that cannot truncate its conversation after
//! a rewind kept turns (`rollback::native_session_misses_kept_turns`).
//!
//! The start marks the old native thread broken, asks the session for a fresh one
//! (`ensureThread` with `forceNewNativeThread`), and records a `full_thread_summary` handoff of
//! the kept history with its transfer and a "Recovered context" item at the run's start. Before
//! the turn starts, the bridge fits the handoff into the turn's budget (`handoffs.deliver`) and
//! the prompt carries it ahead of the user's text (`withInlineContext`); the handoff is recorded
//! `pending` on the native thread, then `inline` once the provider accepted the turn.
//!
//! The bridge summarizes and fits the history with upstream's `ContextHandoffService` and
//! `deliverContextHandoffs`; Rust reads the records and writes what comes back.

use std::sync::Arc;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::batch::Batch;
use super::schemas::ordered;
use super::start::{run_current, write_events};
use super::write::{self, Domain, Writer};
use super::{Session, Turns};
use crate::bridge::Bridge;
use crate::own::threads::thread::iso;

type Record = Map<String, Value>;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn records(
    transaction: &Transaction<'_>,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Vec<Record>> {
    Ok(transaction
        .prepare_cached(sql)?
        .query_map(params, |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|text| serde_json::from_str(&text).ok())
        .collect())
}

/// What the starting run carries over to its fresh session.
pub(super) struct Recovery {
    pub item: Record,
}

/// What the recovery reads: the thread's runs, its context boundary and the kept history from
/// the boundary to `run_ordinal` (`getTurnStartHistory`, less rolled back runs). Own mode refuses
/// forked threads, so nothing is inherited.
fn history(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_ordinal: i64,
) -> rusqlite::Result<(Vec<Record>, i64, Vec<Record>)> {
    let boundary = super::boundary::ordinal_of(transaction, thread_id)?;
    let runs = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
         ORDER BY ordinal ASC",
        [thread_id],
    )?;
    let items = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_turn_items WHERE thread_id = ?1 \
           AND type IN ('user_message','assistant_message','command_execution','error', \
             'run_interrupt_result','file_change','proposed_plan') \
         ORDER BY ordinal ASC, turn_item_id ASC",
        [thread_id],
    )?
    .into_iter()
    .filter(|item| match text(item, "runId") {
        None => boundary == 0,
        Some(run_id) => runs.iter().any(|run| {
            text(run, "id") == Some(run_id)
                && run["ordinal"].as_i64().unwrap_or(0) >= boundary
                && run["ordinal"].as_i64().unwrap_or(0) < run_ordinal
                && text(run, "status") != Some("rolled_back")
        }),
    })
    .collect();
    Ok((runs, boundary, items))
}

impl Turns {
    /// The resume decision's fallback: a fresh native thread for the run and the records of the
    /// handoff it starts with. `Ok(None)` when the run is no longer starting.
    pub(super) async fn recover_context(
        self: &Arc<Self>,
        bridge: &Arc<Bridge>,
        session: &Arc<Session>,
        context: &super::start::Context,
        model_selection: &Value,
        runtime_policy: &Value,
    ) -> Result<Option<(Record, Recovery)>, String> {
        let thread_id = text(&context.thread, "id").unwrap_or_default().to_owned();
        let run_id = text(&context.run, "id").unwrap_or_default().to_owned();
        let attempt_id = text(&context.attempt, "id").unwrap_or_default().to_owned();
        let run_ordinal = context.run["ordinal"].as_i64().unwrap_or(0);
        let run_instance = context.run["providerInstanceId"].clone();
        let provider_thread = &context.provider_thread;
        tracing::warn!(
            thread = thread_id,
            run = run_id,
            reason = "native_session_lacks_kept_turns",
            "recovering provider context in a fresh native session"
        );
        // Until a replacement starts, a retry must not resume the abandoned native session.
        if text(provider_thread, "status") != Some("error") {
            let now = iso(Timestamp::now().as_millisecond());
            let mut broken = provider_thread.clone();
            broken.insert("status".into(), json!("error"));
            broken.insert("updatedAt".into(), json!(now));
            let mut events = [Domain {
                kind: "provider-thread.updated",
                thread_id: thread_id.clone(),
                driver: Some(session.driver.clone()),
                provider_instance_id: text(provider_thread, "providerInstanceId")
                    .map(str::to_owned),
                occurred_at: now,
                payload: broken,
                ..Domain::default()
            }];
            if !self.write_if_starting(&thread_id, &run_id, &attempt_id, &mut events)? {
                return Ok(None);
            }
        }
        session
            .loaded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&thread_id);
        let mut existing = provider_thread.clone();
        existing.insert("nativeThreadRef".into(), Value::Null);
        let mut input = json!({
            "threadId": thread_id,
            "title": context.thread["title"],
            "modelSelection": model_selection,
            "runtimePolicy": runtime_policy,
            "providerSessionId": session.id,
            "existingProviderThread": existing,
            "forceNewNativeThread": true,
        });
        if input["title"].is_null() {
            input
                .as_object_mut()
                .expect("an object")
                .shift_remove("title");
        }
        let replacement = bridge
            .request(
                "thread.ensure",
                json!({ "sessionId": session.id, "input": input }),
            )
            .await
            .map_err(|error| error.to_string())?
            .as_object()
            .cloned()
            .unwrap_or_default();
        let native = |thread: &Record| {
            thread
                .get("nativeThreadRef")
                .and_then(|reference| reference["nativeId"].as_str())
                .map(str::to_owned)
        };
        if native(&replacement).is_some() && native(&replacement) == native(provider_thread) {
            return Err("the provider returned its existing session when asked for a fresh one, so the conversation context could not be moved to a new session".into());
        }

        // `prepareRecoveryHandoff`.
        let db = self.db.clone();
        let read_thread = thread_id.clone();
        let (runs, boundary, items) = tokio::task::spawn_blocking(move || {
            db.read(|transaction| history(transaction, &read_thread, run_ordinal))
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error: rusqlite::Error| error.to_string())?;
        let from = boundary.max(1);
        let created_at = iso(Timestamp::now().as_millisecond());
        let provider_thread_id = text(provider_thread, "id").unwrap_or_default().to_owned();
        let from_instance = provider_thread["providerInstanceId"].clone();
        let prepared = bridge
            .request(
                "handoffs.prepare",
                json!({
                    "threadId": thread_id,
                    "targetRunId": run_id,
                    "transferType": "provider_resume_fallback",
                    "fromProviderThreadIds": [provider_thread_id],
                    "toProviderThreadId": provider_thread_id,
                    "fromProviderInstanceId": from_instance,
                    "toProviderInstanceId": run_instance,
                    "coveredRunOrdinals": { "from": from, "to": (run_ordinal - 1).max(from) },
                    "strategy": "full_thread_summary",
                    "runs": runs,
                    "items": items,
                    "createdAt": created_at,
                }),
            )
            .await
            .map_err(|error| error.to_string())?;
        let handoff = prepared["handoff"].clone();
        let transfer_id = prepared["transferId"].clone();

        // `recoveryRecords`.
        let previous = runs.iter().rfind(|run| {
            text(run, "providerThreadId") == Some(&provider_thread_id)
                && run["ordinal"].as_i64().unwrap_or(0) < run_ordinal
                && !run.get("startedAt").is_none_or(Value::is_null)
        });
        let item_id = super::ids::run_signal_item(&run_id, "resume-fallback-handoff");
        let item = ordered(&[
            ("id", json!(item_id)),
            ("threadId", json!(thread_id)),
            ("runId", json!(run_id)),
            ("nodeId", context.root_node["id"].clone()),
            ("providerThreadId", json!(provider_thread_id)),
            ("providerTurnId", Value::Null),
            ("nativeItemRef", Value::Null),
            ("parentItemId", Value::Null),
            ("ordinal", Value::Null),
            ("status", json!("completed")),
            ("title", json!("Recovered context")),
            ("startedAt", json!(created_at)),
            ("completedAt", json!(created_at)),
            ("updatedAt", json!(created_at)),
            ("type", json!("handoff")),
            ("contextHandoffId", handoff["id"].clone()),
            (
                "fromProviderThreadIds",
                handoff["fromProviderThreadIds"].clone(),
            ),
            ("toProviderThreadId", handoff["toProviderThreadId"].clone()),
            ("fromProviderInstanceIds", json!([from_instance])),
            ("toProviderInstanceId", run_instance.clone()),
            (
                "fromModelSelections",
                json!(
                    previous
                        .map(|run| run["modelSelection"].clone())
                        .into_iter()
                        .collect::<Vec<_>>()
                ),
            ),
            ("toModel", context.run["modelSelection"]["model"].clone()),
            ("strategy", handoff["strategy"].clone()),
            ("summary", handoff["summaryText"].clone()),
        ]);
        let transfer = ordered(&[
            ("id", transfer_id),
            ("type", json!("provider_handoff")),
            ("sourceThreadId", json!(thread_id)),
            ("targetThreadId", json!(thread_id)),
            ("sourcePoint", json!({ "threadId": thread_id })),
            ("basePoint", Value::Null),
            ("sourceProviderInstanceId", from_instance.clone()),
            ("targetProviderInstanceId", run_instance.clone()),
            ("targetRunId", json!(run_id)),
            ("status", json!("resolved_portable")),
            (
                "resolution",
                json!({ "strategy": "portable_context", "contextHandoffId": handoff["id"] }),
            ),
            ("createdBy", json!("system")),
            ("error", Value::Null),
            ("createdAt", json!(created_at)),
            ("updatedAt", json!(created_at)),
            ("consumedAt", Value::Null),
        ]);
        let event = |kind: &'static str, payload: Record| Domain {
            kind,
            thread_id: thread_id.clone(),
            run_id: Some(run_id.clone()),
            provider_instance_id: run_instance.as_str().map(str::to_owned),
            occurred_at: created_at.clone(),
            payload,
            ..Domain::default()
        };
        let mut events = [
            event(
                "context-handoff.updated",
                handoff.as_object().cloned().unwrap_or_default(),
            ),
            event("context-transfer.updated", transfer),
        ];
        // The summary takes the run's first slot, ahead of its message.
        let db = self.db.clone();
        let (position_thread, position_item) = (thread_id.clone(), item_id.clone());
        let ordinal = tokio::task::spawn_blocking(move || {
            db.write(|transaction| {
                write::allocate_run_start(
                    transaction,
                    &position_thread,
                    &position_item,
                    run_ordinal,
                )
            })
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error: rusqlite::Error| error.to_string())?;
        let mut item = item;
        item.insert("ordinal".into(), json!(ordinal));
        if !self.write_if_starting(&thread_id, &run_id, &attempt_id, &mut events)? {
            return Ok(None);
        }
        Ok(Some((replacement, Recovery { item })))
    }

    /// `writeIfRunCurrent` while the run is starting.
    fn write_if_starting(
        &self,
        thread_id: &str,
        run_id: &str,
        attempt_id: &str,
        events: &mut [Domain],
    ) -> Result<bool, String> {
        let writers = vec![Writer::default(); events.len()];
        self.db
            .write(|transaction| {
                if !run_current(transaction, thread_id, run_id, attempt_id, "starting")? {
                    return Ok(false);
                }
                let mut batch = Batch::default();
                write_events(transaction, &mut batch, events, &writers)?;
                batch.finish(transaction)?;
                Ok(true)
            })
            .map_err(|error: rusqlite::Error| error.to_string())
    }

    /// Writes handoff records as `persistHandoff` does, each at the time it is written.
    pub(super) fn persist_handoffs(&self, thread_id: &str, run: &Record, handoffs: &[Value]) {
        if handoffs.is_empty() {
            return;
        }
        let written = self.db.write(|transaction| {
            let mut batch = Batch::default();
            for handoff in handoffs {
                let updated_at = iso(Timestamp::now().as_millisecond());
                let mut payload = handoff.as_object().cloned().unwrap_or_default();
                payload.insert("updatedAt".into(), json!(updated_at));
                let mut events = [Domain {
                    kind: "context-handoff.updated",
                    thread_id: thread_id.to_owned(),
                    run_id: text(run, "id").map(str::to_owned),
                    provider_instance_id: text(run, "providerInstanceId").map(str::to_owned),
                    occurred_at: updated_at,
                    payload,
                    ..Domain::default()
                }];
                write_events(transaction, &mut batch, &mut events, &[Writer::default()])?;
            }
            batch.finish(transaction)
        });
        if let Err(error) = written {
            tracing::warn!(%error, "a context handoff's delivery was not recorded");
        }
    }
}

/// The handoffs a starting run delivers (`isPendingForRun`): ready ones for the run, and ones for
/// its provider thread whose run ended before taking them. Own mode refuses slash commands and
/// side chats, so their clauses never apply. With them, the items earlier deliveries already
/// gave the native thread (`deliveredItemIds`).
pub(super) fn pending(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Record,
    provider_thread: &Record,
) -> rusqlite::Result<(Vec<Value>, Vec<Value>)> {
    let handoffs = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_context_handoffs \
         WHERE thread_id = ?1 ORDER BY rowid ASC",
        [thread_id],
    )?;
    let run_id = text(run, "id");
    let provider_thread_id = text(run, "providerThreadId");
    let mut pending = Vec::new();
    for handoff in &handoffs {
        if text(handoff, "status") != Some("ready") {
            continue;
        }
        let target = text(handoff, "targetRunId");
        let carried = target != run_id
            && text(handoff, "toProviderThreadId") == provider_thread_id
            && match target {
                None => false,
                Some(target) => {
                    let status: Option<String> = transaction
                        .prepare_cached(
                            "SELECT status FROM orchestration_v2_projection_runs \
                             WHERE thread_id = ?1 AND run_id = ?2",
                        )?
                        .query_row([thread_id, target], |row| row.get(0))
                        .optional()?;
                    let ended = matches!(
                        status.as_deref(),
                        Some("failed" | "interrupted" | "cancelled")
                    );
                    let settled = matches!(
                        handoff
                            .get("delivery")
                            .and_then(|delivery| delivery["status"].as_str()),
                        Some("injected" | "inline")
                    );
                    let from: Vec<&str> = handoff
                        .get("fromProviderThreadIds")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(Value::as_str)
                        .collect();
                    let mut sources_kept = !from.is_empty();
                    for id in &from {
                        sources_kept &= transaction
                            .prepare_cached(
                                "SELECT EXISTS (SELECT 1 FROM \
                                 orchestration_v2_projection_provider_threads \
                                 WHERE thread_id = ?1 AND provider_thread_id = ?2)",
                            )?
                            .query_row([thread_id, id], |row| row.get::<_, bool>(0))?;
                    }
                    ended && !(settled && sources_kept)
                }
            };
        if target == run_id || carried {
            pending.push(Value::Object(handoff.clone()));
        }
    }
    let native_id = provider_thread
        .get("nativeThreadRef")
        .and_then(|reference| reference["nativeId"].as_str());
    let delivered = handoffs
        .iter()
        .filter(|handoff| {
            let delivery = handoff.get("delivery");
            text(handoff, "toProviderThreadId") == text(provider_thread, "id")
                && delivery
                    .and_then(|delivery| delivery["nativeThreadId"].as_str())
                    .is_some_and(|id| Some(id) == native_id)
                && delivery.and_then(|delivery| delivery["status"].as_str()) != Some("pending")
        })
        .flat_map(|handoff| {
            handoff["delivery"]["itemIds"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .collect();
    Ok((pending, delivered))
}

/// `withInlineContext`.
pub(super) fn with_inline_context(context: &str, user_text: &str) -> String {
    if context.is_empty() {
        user_text.to_owned()
    } else {
        format!("{context}\n\nUser message:\n{user_text}")
    }
}
