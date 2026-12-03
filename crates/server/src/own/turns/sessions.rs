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
//! What the release leaves out, as the Replay agent needs none of it: pending runtime requests
//! to expire (PR 9b), background work to end, and the pin that keeps a session with pending
//! background work.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use jiff::Timestamp;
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
        self.provider_session["capabilities"]["turns"]["supportsNativeResume"] == true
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
    let mut payload = session.provider_session.clone();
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
                .get(thread_id)
                .is_some_and(|live| Arc::ptr_eq(live, session));
            if !current || session.busy.load(Ordering::SeqCst) {
                return;
            }
            sessions.remove(thread_id);
        }
        let now = iso(Timestamp::now().as_millisecond());
        let payload = released(session, &now);
        let (db, thread_id_owned, session_for_write) =
            (self.db.clone(), thread_id.to_owned(), session.clone());
        let written = tokio::task::spawn_blocking(move || {
            db.write(|transaction| {
                let mut events = [Domain {
                    kind: "provider-session.updated",
                    thread_id: thread_id_owned,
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
        self.close(session).await;
    }

    /// Closes the session in the bridge and stops routing its events.
    async fn close(&self, session: &Session) {
        session.cancel_idle_release();
        self.routes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&session.id);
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
            match sessions.get(thread_id) {
                Some(session) if session.id == provider_session_id => sessions.remove(thread_id),
                _ => None,
            }
        };
        if let Some(session) = detached {
            self.close(&session).await;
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

/// The thread's active provider thread, decoded with its defaults.
fn active_provider_thread(
    transaction: &rusqlite::Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    use rusqlite::OptionalExtension;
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
            instance_id: "replay".into(),
            driver: "acpRegistry".into(),
            provider_session: opened.as_object().unwrap().clone(),
            operations: Vec::new(),
            loaded: Default::default(),
            events: tokio::sync::Mutex::new(tokio::sync::mpsc::unbounded_channel().1),
            busy: Default::default(),
            idle_release: Default::default(),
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
