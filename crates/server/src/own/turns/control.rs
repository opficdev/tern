//! The effects that reach a turn under way: `runtime-request.respond`
//! (`RuntimeRequestService.respond`) hands an answer to the session that asked, and
//! `provider-turn.interrupt` (`ProviderTurnControlService.interrupt`) stops the turn and waits up
//! to 2 s for its terminal to be ingested.

use std::collections::HashSet;
use std::time::Duration;

use rusqlite::OptionalExtension;
use serde_json::{Map, Value, json};

use super::{Session, Turns, queue, schemas};

/// How long Stop waits for the stopped turn to settle (`awaitSettled`'s timeout).
const SETTLE_WAIT: Duration = Duration::from_secs(2);

/// Interrupt failures that mean the turn already stopped (`isNonRetryableProviderTurnControlFailure`).
fn already_stopped(error: &str) -> bool {
    let error = error.to_lowercase();
    error.contains("is not active")
        || error.contains("hard teardown is already in progress")
        || error.contains("treating as already interrupted")
        || error.contains("treating as already stopped")
}

impl Turns {
    /// The ids of the sessions the bridge holds.
    pub async fn live_sessions(&self) -> HashSet<String> {
        self.sessions
            .lock()
            .await
            .values()
            .map(|session| session.id.clone())
            .collect()
    }

    async fn live_session(&self, id: &str) -> Option<std::sync::Arc<Session>> {
        self.sessions
            .lock()
            .await
            .values()
            .find(|session| session.id == id)
            .cloned()
    }

    /// Starts the thread's next queued run, if one can start, and runs its effects. It blocks.
    pub fn start_queued(&self, thread_id: &str, options: &queue::Options) {
        match self
            .db
            .write(|transaction| queue::start_next(transaction, thread_id, options))
        {
            Ok(true) => self.run_effects_later(thread_id),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(thread = thread_id, %error, "the next queued run did not start");
            }
        }
    }

    /// The `runtime-request.respond` effect: the answer the command recorded, to the session
    /// whose turn asked.
    pub async fn respond(&self, thread_id: &str, request: &Value) -> Result<(), String> {
        let request_id = request["requestId"].as_str().unwrap_or_default().to_owned();
        let session_id = request["providerSessionId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let db = self.db.clone();
        let (thread, id) = (thread_id.to_owned(), request_id.clone());
        let stored = tokio::task::spawn_blocking(move || {
            db.read(|transaction| {
                transaction
                    .prepare_cached(
                        "SELECT status, json_extract(payload_json, '$.responseCapability.type'), \
                         json_extract(payload_json, '$.responseCapability.providerSessionId') \
                         FROM orchestration_v2_projection_runtime_requests \
                         WHERE thread_id = ?1 AND runtime_request_id = ?2",
                    )?
                    .query_row([&thread, &id], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<String>>(1)?,
                            row.get::<_, Option<String>>(2)?,
                        ))
                    })
                    .optional()
            })
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
        let ready = stored.is_some_and(|(status, capability, live)| {
            status == "resolved"
                && capability.as_deref() == Some("live")
                && live.as_deref() == Some(session_id.as_str())
        });
        if !ready {
            return Err(format!(
                "Runtime request {request_id} on thread {thread_id} is not ready for response execution."
            ));
        }
        let (Some(session), Some(bridge)) = (self.live_session(&session_id).await, self.bridge())
        else {
            return Err(format!("Provider session {session_id} is not active."));
        };
        let mut input = json!({ "requestId": request_id });
        for key in ["decision", "answers"] {
            if let Some(value) = request.get(key) {
                input[key] = value.clone();
            }
        }
        bridge
            .request(
                "runtimeRequest.respond",
                json!({ "sessionId": session.id, "input": input }),
            )
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    /// The `provider-turn.interrupt` effect, and the interrupt of `provider-turn.restart`
    /// (`interruptAndAwaitTerminal`), which asks for no runtime restart.
    pub async fn interrupt(
        &self,
        thread_id: &str,
        request: &Value,
        restart_runtime: bool,
    ) -> Result<(), String> {
        let session_id = request["providerSessionId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let provider_thread_id = request["providerThreadId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let provider_turn_id = request["providerTurnId"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let target = self
            .control_target(thread_id, &provider_thread_id, &provider_turn_id)
            .await?;
        let invalid = || "The recorded provider execution target is no longer valid.".to_owned();
        let Some((provider_thread, turn, _)) = target else {
            return Err(invalid());
        };
        if provider_thread["providerSessionId"].as_str() != Some(session_id.as_str())
            || turn["providerThreadId"] != provider_thread["id"]
        {
            return Err(invalid());
        }
        let (Some(session), Some(bridge)) = (self.live_session(&session_id).await, self.bridge())
        else {
            tracing::warn!(
                session = session_id,
                "Provider interrupt found no live session; treating as already stopped"
            );
            return Ok(());
        };
        // Settled turns still reach the adapter, which alone knows whether background work is left.
        let interrupted = bridge
            .request(
                "turn.interrupt",
                json!({
                    "sessionId": session.id,
                    "input": if restart_runtime {
                        json!({
                            "providerThread": provider_thread,
                            "providerTurnId": provider_turn_id,
                            "requestRuntimeRestart": true,
                        })
                    } else {
                        json!({
                            "providerThread": provider_thread,
                            "providerTurnId": provider_turn_id,
                        })
                    },
                }),
            )
            .await;
        if let Err(error) = interrupted {
            let error = error.to_string();
            if already_stopped(&error) {
                return Ok(());
            }
            return Err(error);
        }
        if turn["status"] == "running" {
            // Let the terminal be ingested before Stop's follow-up looks at the run.
            let deadline = tokio::time::Instant::now() + SETTLE_WAIT;
            while tokio::time::Instant::now() < deadline {
                match self
                    .control_target(thread_id, &provider_thread_id, &provider_turn_id)
                    .await?
                {
                    Some((_, turn, attempt_status))
                        if turn["status"] != "running"
                            && attempt_status.as_deref() != Some("running") =>
                    {
                        break;
                    }
                    None => break,
                    Some(_) => tokio::time::sleep(Duration::from_millis(25)).await,
                }
            }
        }
        Ok(())
    }

    /// Waits until the turn under way on the thread's live session has been read to its end:
    /// the run reading it holds the session's events until it has settled.
    pub async fn await_turn_end(&self, thread_id: &str) {
        let held: Vec<_> = self
            .sessions
            .lock()
            .await
            .values()
            .filter(|session| session.thread_id == thread_id)
            .cloned()
            .collect();
        for session in held {
            drop(session.events.lock().await);
        }
    }

    /// `getProviderControlContext`: the provider thread (decoded), the provider turn and its
    /// attempt's status.
    async fn control_target(
        &self,
        thread_id: &str,
        provider_thread_id: &str,
        provider_turn_id: &str,
    ) -> Result<Option<(Map<String, Value>, Map<String, Value>, Option<String>)>, String> {
        let db = self.db.clone();
        let (thread, provider_thread_id, provider_turn_id) = (
            thread_id.to_owned(),
            provider_thread_id.to_owned(),
            provider_turn_id.to_owned(),
        );
        tokio::task::spawn_blocking(move || {
            db.read(|transaction| {
                let provider_thread: Option<String> = transaction
                    .prepare_cached(
                        "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
                         WHERE thread_id = ?1 AND provider_thread_id = ?2",
                    )?
                    .query_row([&thread, &provider_thread_id], |row| row.get(0))
                    .optional()?;
                let turn: Option<(String, Option<String>)> = transaction
                    .prepare_cached(
                        "SELECT turn.payload_json, attempt.status \
                         FROM orchestration_v2_projection_provider_turns AS turn \
                         LEFT JOIN orchestration_v2_projection_run_attempts AS attempt \
                           ON attempt.attempt_id = turn.run_attempt_id \
                         WHERE turn.thread_id = ?1 AND turn.provider_turn_id = ?2",
                    )?
                    .query_row([&thread, &provider_turn_id], |row| {
                        Ok((row.get(0)?, row.get(1)?))
                    })
                    .optional()?;
                let decode =
                    |stored: String| serde_json::from_str::<Map<String, Value>>(&stored).ok();
                Ok::<_, rusqlite::Error>(match (provider_thread.and_then(decode), turn) {
                    (Some(provider_thread), Some((turn, attempt))) => decode(turn).map(|turn| {
                        (
                            schemas::provider_thread(&provider_thread).unwrap_or(provider_thread),
                            turn,
                            attempt,
                        )
                    }),
                    _ => None,
                })
            })
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
    }
}
