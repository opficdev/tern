//! Letting go of provider sessions, ported from `ProviderSessionManager.ts` (`detach`,
//! `releaseEntry`, `scheduleIdleReleaseInternal`, `releaseIfStillIdle`, `markBusy`, `markIdle`)
//! and `ProviderTurnControlService.applyThreadTitle`.
//!
//! - **Detach.** The `provider-session.detach` effect a command queued (archive, settle, a runtime
//!   mode change, delete) takes the thread off its live session. Own mode's sessions serve one
//!   thread each (`supportsMultipleProviderThreadsPerSession` is false for the bridge's drivers),
//!   so the session is then released: closed in the bridge, with no record, since no thread is
//!   attached to it any more.
//! - **Idle release.** Once a session's turn ends it is released after it stayed idle for
//!   `idleTimeoutFor`: 30 minutes for a driver without native resume, such as the ACP agents,
//!   2 minutes for the others. A turn that starts on it first keeps it. The release writes
//!   `provider-session.updated` with the session `stopped` for its thread, then closes it.
//! - **Titles.** A rename asks the session that holds the thread's active provider thread to
//!   take the title, when its driver has `applyThreadTitle`.
//!
//! - **Requests.** The approvals and questions a released session asked that nobody answered
//!   expire, no longer answerable, with their nodes and items cancelled.
//!
//! What the release leaves out, as the Replay agent needs none of it: background work to end,
//! and the pin that keeps a session with pending background work.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use jiff::Timestamp;
use rusqlite::OptionalExtension;
use serde_json::{Map, Value, json};

use super::batch::Batch;
use super::schemas;
use super::start::write_events;
use super::write::{Domain, Writer};
use super::{Session, Turns};
use crate::own::threads::thread::iso;

/// `DEFAULT_IDLE_TIMEOUT_MS`.
const IDLE_TIMEOUT: Duration = Duration::from_secs(2 * 60);
/// `NO_NATIVE_RESUME_IDLE_TIMEOUT_MS`: a released session comes back as a summary of the
/// thread, so it stays longer.
const NO_NATIVE_RESUME_IDLE_TIMEOUT: Duration = Duration::from_secs(30 * 60);

impl Session {
    /// `capabilities.turns.supportsNativeResume`.
    fn native_resume(&self) -> bool {
        self.reported()["capabilities"]["turns"]["supportsNativeResume"] == true
    }

    /// The adapter's latest report of the session.
    pub(super) fn reported(&self) -> Map<String, Value> {
        self.provider_session
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Whether the bridge's runtime for this session has the operation (`session.open`'s
    /// `operations`).
    pub fn has_operation(&self, operation: &str) -> bool {
        self.operations.iter().any(|name| name == operation)
    }

    fn cancel_idle_release(&self) {
        if let Some(release) = self
            .idle_release
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
        {
            release.abort();
        }
    }
}

/// `writeReleasedSessionEvents`' payload: the session as it opened, stopped.
fn released(session: &Session, now: &str) -> Map<String, Value> {
    let mut payload = session.reported();
    payload.shift_remove("startupPhase");
    payload.shift_remove("startupPhaseThreadId");
    payload.insert("status".into(), json!("stopped"));
    if payload.contains_key("extensionStatuses") {
        payload.insert("extensionStatuses".into(), json!([]));
    }
    payload.insert("updatedAt".into(), json!(now));
    payload.insert("lastError".into(), Value::Null);
    payload
}

impl Turns {
    /// Sets how long an idle session stays before it is released, for every driver; the
    /// harness's runs use it to see a release without waiting half an hour.
    pub fn set_session_idle_timeout(&self, timeout: Duration) {
        *self
            .idle_timeout
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(timeout);
    }

    fn idle_timeout(&self, session: &Session) -> Duration {
        let set = *self
            .idle_timeout
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        set.unwrap_or(if session.native_resume() {
            IDLE_TIMEOUT
        } else {
            NO_NATIVE_RESUME_IDLE_TIMEOUT
        })
        .max(Duration::from_millis(1))
    }

    /// `markBusy`: a turn starts on the session, which keeps it.
    pub(super) fn mark_busy(&self, session: &Session) {
        session.busy.store(true, Ordering::SeqCst);
        session.cancel_idle_release();
    }

    /// `markIdle`: the session's turn ended, so its idle release is scheduled again.
    pub(super) fn mark_idle(self: &Arc<Self>, thread_id: &str, session: &Arc<Session>) {
        session.busy.store(false, Ordering::SeqCst);
        session.cancel_idle_release();
        if session.gone.load(Ordering::SeqCst) {
            let (turns, thread_id, session) = (self.clone(), thread_id.to_owned(), session.clone());
            tokio::spawn(async move { turns.write_release(&thread_id, &session).await });
            return;
        }
        let timeout = self.idle_timeout(session);
        let turns = Arc::downgrade(self);
        let (thread_id, held) = (thread_id.to_owned(), Arc::downgrade(session));
        let release = tokio::spawn(async move {
            tokio::time::sleep(timeout).await;
            if let (Some(turns), Some(session)) = (turns.upgrade(), held.upgrade()) {
                turns.release_if_still_idle(&thread_id, &session).await;
            }
        });
        *session
            .idle_release
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(release.abort_handle());
    }

    /// `releaseIfStillIdle`: releases the session unless a turn started on it or another
    /// session replaced it.
    async fn release_if_still_idle(&self, thread_id: &str, session: &Arc<Session>) {
        {
            let mut sessions = self.sessions.lock().await;
            let current = sessions
                .get(&session.id)
                .is_some_and(|live| Arc::ptr_eq(live, session));
            if !current || session.busy.load(Ordering::SeqCst) {
                return;
            }
            sessions.remove(&session.id);
        }
        self.release(thread_id, session).await;
    }

    /// `releaseEntry` for a session already taken off the live map: records it `stopped` for
    /// its thread, then closes it.
    async fn release(&self, thread_id: &str, session: &Arc<Session>) {
        self.write_release(thread_id, session).await;
        self.close(session).await;
    }

    /// `writeReleasedSessionEvents`: records the session stopped and expires its requests.
    async fn write_release(&self, thread_id: &str, session: &Arc<Session>) {
        let now = iso(Timestamp::now().as_millisecond());
        let payload = released(session, &now);
        let (db, thread_id_owned, session_for_write) =
            (self.db.clone(), thread_id.to_owned(), session.clone());
        let written = tokio::task::spawn_blocking(move || {
            db.write(|transaction| {
                let mut events = [Domain {
                    kind: "provider-session.updated",
                    thread_id: thread_id_owned.clone(),
                    driver: Some(session_for_write.driver.clone()),
                    provider_instance_id: Some(session_for_write.instance_id.clone()),
                    occurred_at: now,
                    payload,
                    ..Domain::default()
                }];
                let writer = [Writer {
                    command_id: None,
                    provider_session_id: Some(&session_for_write.id),
                }];
                let mut batch = Batch::default();
                write_events(transaction, &mut batch, &mut events, &writer)?;
                expire_requests(
                    transaction,
                    &mut batch,
                    &thread_id_owned,
                    &session_for_write,
                )?;
                batch.finish(transaction)
            })
        })
        .await;
        if !matches!(written, Ok(Ok(()))) {
            tracing::warn!(
                session = session.id,
                "a released session's record was not written"
            );
        }
    }

    /// The sessions of a bridge that exited: each is released, once the turn under way on it
    /// ended, as the stream it read closed.
    pub(super) async fn end_sessions(&self, ended: HashMap<String, Arc<Session>>) {
        for session in ended.into_values() {
            session.cancel_idle_release();
            session.gone.store(true, Ordering::SeqCst);
            if !session.busy.load(Ordering::SeqCst) {
                self.write_release(&session.thread_id, &session).await;
            }
        }
    }

    /// Closes the session in the bridge and stops routing its events.
    async fn close(&self, session: &Session) {
        session.cancel_idle_release();
        let credential = session
            .mcp_credential
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some((thread_id, credential)) = credential {
            self.mcp.release(&thread_id, &credential).await;
        }
        self.unroute(&session.id);
        if let Some(bridge) = self.bridge()
            && let Err(error) = bridge
                .request("session.close", json!({ "sessionId": session.id }))
                .await
        {
            tracing::warn!(session = session.id, %error, "a provider session did not close");
        }
    }

    /// The `provider-session.detach` effect: takes the thread off the session, which then serves
    /// no thread and is released. A session that is no longer live has nothing to release.
    pub async fn detach(&self, thread_id: &str, provider_session_id: &str) {
        let detached = {
            let mut sessions = self.sessions.lock().await;
            match sessions.get(provider_session_id) {
                Some(session) if session.thread_id == thread_id => {
                    sessions.remove(provider_session_id)
                }
                _ => None,
            }
        };
        if let Some(session) = detached {
            let (db, thread, held) = (self.db.clone(), thread_id.to_owned(), session.clone());
            let expired = tokio::task::spawn_blocking(move || {
                db.write(|transaction| {
                    let mut batch = Batch::default();
                    expire_requests(transaction, &mut batch, &thread, &held)?;
                    batch.finish(transaction)
                })
            })
            .await;
            if !matches!(expired, Ok(Ok(()))) {
                tracing::warn!(
                    session = session.id,
                    "a released session's requests were not expired"
                );
            }
            self.close(&session).await;
        }
    }

    /// The threads that hold a live session, which a changed provider sign-in may stop
    /// (`getRecoveryThreadIds("runtime")` as `ProviderAuthService` reads it).
    pub async fn threads_with_sessions(&self) -> Vec<String> {
        let mut threads: Vec<String> = self
            .sessions
            .lock()
            .await
            .values()
            .map(|session| session.thread_id.clone())
            .collect();
        threads.sort();
        threads.dedup();
        threads
    }

    /// A thread's provider sessions as their projection rows record them: each one's id,
    /// provider instance and status.
    pub fn thread_sessions(&self, thread_id: &str) -> rusqlite::Result<Vec<Value>> {
        self.db.read(|transaction| {
            let mut statement = transaction.prepare_cached(
                "SELECT provider_session_id, provider_instance_id, provider, status \
                 FROM orchestration_v2_projection_provider_sessions WHERE thread_id = ?1 \
                 ORDER BY updated_at, provider_session_id",
            )?;
            let rows = statement.query_map([thread_id], |row| {
                let instance: Option<String> = row.get(1)?;
                let provider: String = row.get(2)?;
                Ok(json!({
                    "id": row.get::<_, String>(0)?,
                    "providerInstanceId": instance.unwrap_or(provider),
                    "status": row.get::<_, String>(3)?,
                }))
            })?;
            rows.collect()
        })
    }

    /// `ProviderSessionManager.release`: stops a live session, as a changed provider sign-in
    /// does. A session that is not live has nothing to release.
    pub async fn release_session(&self, provider_session_id: &str) {
        let released = {
            let mut sessions = self.sessions.lock().await;
            sessions
                .remove(provider_session_id)
                .map(|session| (session.thread_id.clone(), session))
        };
        if let Some((thread_id, session)) = released {
            self.release(&thread_id, &session).await;
        }
    }

    /// What `McpSignIn.resolve` finds: the thread's provider thread `provider_thread_id` and the
    /// live session holding it. `Err` says why there is none: the session ended, or (`true`)
    /// its runtime has no MCP sign-in.
    pub async fn mcp_sign_in_target(
        &self,
        thread_id: &str,
        provider_thread_id: &str,
    ) -> Result<Result<(Map<String, Value>, String), bool>, String> {
        let db = self.db.clone();
        let (thread, id) = (thread_id.to_owned(), provider_thread_id.to_owned());
        let provider_thread = tokio::task::spawn_blocking(move || {
            db.read(|transaction| provider_thread(transaction, &thread, &id))
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        let Some(provider_thread) = provider_thread else {
            return Ok(Err(false));
        };
        let Some(session_id) = provider_thread
            .get("providerSessionId")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            return Ok(Err(false));
        };
        let session = self
            .sessions
            .lock()
            .await
            .values()
            .find(|session| session.id == session_id)
            .cloned();
        match session {
            None => Ok(Err(false)),
            Some(session) if !session.has_operation("session.mcpSignIn") => Ok(Err(true)),
            Some(_) => Ok(Ok((provider_thread, session_id))),
        }
    }

    /// The `provider-session.apply-thread-title` effect.
    pub async fn apply_title(&self, thread_id: &str, title: &str) -> Result<(), String> {
        let db = self.db.clone();
        let thread = thread_id.to_owned();
        let provider_thread = tokio::task::spawn_blocking(move || {
            db.read(|transaction| active_provider_thread(transaction, &thread))
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        let Some(provider_thread) = provider_thread else {
            return Ok(());
        };
        let Some(session_id) = provider_thread
            .get("providerSessionId")
            .and_then(Value::as_str)
        else {
            return Ok(());
        };
        let session = self
            .sessions
            .lock()
            .await
            .values()
            .find(|session| session.id == session_id)
            .cloned();
        let (Some(session), Some(bridge)) = (session, self.bridge()) else {
            return Ok(());
        };
        if !session.has_operation("thread.applyTitle") {
            return Ok(());
        }
        bridge
            .request(
                "thread.applyTitle",
                json!({
                    "sessionId": session.id,
                    "input": { "providerThread": provider_thread, "title": title },
                }),
            )
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

impl Turns {
    /// The `provider-session.apply-model-selection` effect: only while the turn it was queued for
    /// still runs on that session.
    pub async fn apply_model_selection(
        &self,
        thread_id: &str,
        request: &Value,
    ) -> Result<(), String> {
        let db = self.db.clone();
        let thread = thread_id.to_owned();
        let running = tokio::task::spawn_blocking(move || {
            db.read(|transaction| {
                let Some((session_id, provider_thread_id)) =
                    crate::own::threads::records::running_turn_session(transaction, &thread)?
                else {
                    return Ok(None);
                };
                let stored: Option<String> = transaction
                    .prepare_cached(
                        "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
                         WHERE provider_thread_id = ?1",
                    )?
                    .query_row([&provider_thread_id], |row| row.get(0))
                    .optional()?;
                Ok(stored
                    .and_then(|stored| serde_json::from_str::<Map<String, Value>>(&stored).ok())
                    .map(|stored| {
                        (
                            session_id,
                            provider_thread_id,
                            schemas::provider_thread(&stored).unwrap_or(stored),
                        )
                    }))
            })
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error: rusqlite::Error| error.to_string())?;
        let Some((session_id, provider_thread_id, provider_thread)) = running else {
            return Ok(());
        };
        if request["providerSessionId"] != session_id.as_str()
            || request["providerThreadId"] != provider_thread_id.as_str()
        {
            return Ok(());
        }
        let session = self.sessions.lock().await.get(&session_id).cloned();
        let (Some(session), Some(bridge)) = (session, self.bridge()) else {
            return Ok(());
        };
        if !session.has_operation("thread.applyModelSelection") {
            return Ok(());
        }
        bridge
            .request(
                "thread.applyModelSelection",
                json!({
                    "sessionId": session.id,
                    "input": {
                        "providerThread": provider_thread,
                        "modelSelection": request["modelSelection"],
                    },
                }),
            )
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

/// `writeReleasedRuntimeRequestEvents`: the requests a released session asked that nobody
/// answered can no longer be answered. Each expires with its node and its item cancelled.
fn expire_requests(
    transaction: &rusqlite::Transaction<'_>,
    batch: &mut Batch,
    thread_id: &str,
    session: &Session,
) -> rusqlite::Result<()> {
    let decode = |stored: String| serde_json::from_str::<Map<String, Value>>(&stored).ok();
    let requests: Vec<Map<String, Value>> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_runtime_requests \
             WHERE thread_id = ?1 AND status = 'pending' \
               AND json_extract(payload_json, '$.responseCapability.type') = 'live' \
               AND json_extract(payload_json, '$.responseCapability.providerSessionId') = ?2 \
             ORDER BY created_at ASC, runtime_request_id ASC",
        )?
        .query_map([thread_id, session.id.as_str()], |row| {
            row.get::<_, String>(0)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(decode)
        .collect();
    if requests.is_empty() {
        return Ok(());
    }
    let now = iso(Timestamp::now().as_millisecond());
    let mut events = Vec::new();
    let event = |kind: &'static str, run: Option<&Value>, node: Option<&Value>, payload| Domain {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: run.and_then(Value::as_str).map(str::to_owned),
        node_id: node.and_then(Value::as_str).map(str::to_owned),
        driver: Some(session.driver.clone()),
        occurred_at: now.clone(),
        payload,
        ..Domain::default()
    };
    for request in requests {
        let node_id = request["nodeId"].as_str().unwrap_or_default().to_owned();
        let mut expired = request.clone();
        expired.insert("status".into(), json!("expired"));
        expired.insert(
            "responseCapability".into(),
            json!({
                "type": "not_resumable",
                "reason": "Provider session was closed before this runtime request was resolved.",
            }),
        );
        expired.insert("resolvedAt".into(), json!(now));
        events.push(event(
            "runtime-request.updated",
            None,
            Some(&request["nodeId"]),
            expired,
        ));
        let node: Option<String> = transaction
            .prepare_cached(
                "SELECT payload_json FROM orchestration_v2_projection_nodes \
                 WHERE thread_id = ?1 AND node_id = ?2",
            )?
            .query_row([thread_id, node_id.as_str()], |row| row.get(0))
            .optional()?;
        if let Some(mut node) = node.and_then(decode) {
            node.insert("status".into(), json!("cancelled"));
            node.insert("completedAt".into(), json!(now));
            let (run, id) = (node["runId"].clone(), node["id"].clone());
            events.push(event("node.updated", Some(&run), Some(&id), node));
        }
        let item: Option<String> = transaction
            .prepare_cached(
                "SELECT payload_json FROM orchestration_v2_projection_turn_items \
                 WHERE thread_id = ?1 AND type IN ('approval_request', 'user_input_request') \
                   AND json_extract(payload_json, '$.requestId') = ?2 LIMIT 1",
            )?
            .query_row(
                [thread_id, request["id"].as_str().unwrap_or_default()],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(mut item) = item.and_then(decode) {
            item.insert("status".into(), json!("cancelled"));
            item.insert("completedAt".into(), json!(now));
            item.insert("updatedAt".into(), json!(now));
            let (run, node) = (item["runId"].clone(), item["nodeId"].clone());
            events.push(event("turn-item.updated", Some(&run), Some(&node), item));
        }
    }
    let writers = vec![
        Writer {
            command_id: None,
            provider_session_id: Some(&session.id),
        };
        events.len()
    ];
    write_events(transaction, batch, &mut events, &writers)
}

/// One of a thread's provider threads, decoded with its defaults.
fn provider_thread(
    transaction: &rusqlite::Transaction<'_>,
    thread_id: &str,
    provider_thread_id: &str,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    let stored: Option<String> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
             WHERE provider_thread_id = ?1 AND thread_id = ?2",
        )?
        .query_row([provider_thread_id, thread_id], |row| row.get(0))
        .optional()?;
    Ok(stored
        .and_then(|stored| serde_json::from_str::<Map<String, Value>>(&stored).ok())
        .map(|stored| schemas::provider_thread(&stored).unwrap_or(stored)))
}

/// The thread's active provider thread, decoded with its defaults.
fn active_provider_thread(
    transaction: &rusqlite::Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    let stored: Option<String> = transaction
        .prepare_cached(
            "SELECT provider_thread.payload_json \
             FROM orchestration_v2_projection_threads AS thread \
             JOIN orchestration_v2_projection_provider_threads AS provider_thread \
               ON provider_thread.provider_thread_id = \
                 json_extract(thread.payload_json, '$.activeProviderThreadId') \
             WHERE thread.thread_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))
        .optional()?;
    Ok(stored
        .and_then(|stored| serde_json::from_str::<Map<String, Value>>(&stored).ok())
        .map(|stored| schemas::provider_thread(&stored).unwrap_or(stored)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_released_session_is_stopped_without_its_startup_phase() {
        let opened = json!({
            "id": "s",
            "status": "ready",
            "capabilities": {},
            "extensionStatuses": [{ "id": "x" }],
            "startupPhase": "ready",
            "startupPhaseThreadId": "t",
            "updatedAt": "2026-12-01T00:00:00.000Z",
            "lastError": "old",
        });
        let session = Session {
            id: "s".into(),
            thread_id: "t".into(),
            instance_id: "replay".into(),
            driver: "acpRegistry".into(),
            provider_session: std::sync::Mutex::new(opened.as_object().unwrap().clone()),
            operations: Vec::new(),
            loaded: Default::default(),
            hub: Default::default(),
            consumers: Default::default(),
            busy: Default::default(),
            idle_release: Default::default(),
            gone: Default::default(),
            lost: Default::default(),
            mcp_credential: Default::default(),
        };
        let payload = released(&session, "2026-12-03T00:00:00.000Z");
        assert_eq!(
            Value::Object(payload).to_string(),
            json!({
                "id": "s",
                "status": "stopped",
                "capabilities": {},
                "extensionStatuses": [],
                "updatedAt": "2026-12-03T00:00:00.000Z",
                "lastError": null,
            })
            .to_string()
        );
    }
}
