//! The `provider-runtime.continue` effect a restart's recovery queues
//! (`RestartContinuation.continueRestartedRun`): once the checks pass, the thread gets an
//! automatic message that asks the agent to continue the turn the restart cut short, shown as a
//! notice in place of a user's message.
//!
//! Own mode keeps no background work, so a cut run carries no note of lost work and the message
//! is always the continue prompt. The notice's summary names no product: upstream's names T3
//! Code, which tern does not show.

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::intake::Message;
use crate::own::threads::control;

/// `CONTINUE_PROMPT`.
pub const CONTINUE_PROMPT: &str = "Continue where you left off. Your last turn was cut short, so a command or other action it started may have finished or may still be running. Before you repeat one that changes state, confirm it did not take effect and is not still running; if you cannot tell, say so instead of repeating it.";

/// The notice's summary, where upstream's says "T3 Code restarted and resumed this turn".
pub const SUMMARY: &str = "The server restarted and resumed this turn";

const MAX_CONTINUATION_CHAIN: i64 = 3;
const CONTINUATION_LOOP_WINDOW_MS: i64 = 5 * 60 * 1_000;

type Record = Map<String, Value>;

fn text<'a>(record: &'a Record, key: &str) -> Option<&'a str> {
    record.get(key).and_then(Value::as_str)
}

fn millis(value: Option<&Value>) -> Option<i64> {
    value
        .and_then(Value::as_str)
        .and_then(|at| at.parse::<jiff::Timestamp>().ok())
        .map(|at| at.as_millisecond())
}

fn records(
    transaction: &Transaction<'_>,
    table: &str,
    thread_id: &str,
) -> rusqlite::Result<Vec<Record>> {
    Ok(transaction
        .prepare_cached(&format!(
            "SELECT payload_json FROM {table} WHERE thread_id = ?1"
        ))?
        .query_map([thread_id], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|text| serde_json::from_str(&text).ok())
        .collect())
}

/// `continueRestartedRun`: the message that continues `source_run_id`, or `None` when the run
/// is not to be continued. `continues` is the thread's project's
/// `continueThreadsAfterServerUpdate`.
pub fn message(
    transaction: &Transaction<'_>,
    thread_id: &str,
    source_run_id: &str,
    process_loss_count: Option<i64>,
    continues: &dyn Fn(&str) -> bool,
    now: i64,
) -> rusqlite::Result<Option<Message>> {
    let thread: Option<String> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))
        .optional()?;
    let Some(thread) = thread.and_then(|text| serde_json::from_str::<Record>(&text).ok()) else {
        return Ok(None);
    };
    if !continues(text(&thread, "projectId").unwrap_or_default()) {
        return Ok(None);
    }
    let message_id = format!("message:restart-continuation:{source_run_id}");
    if control::message(transaction, thread_id, &message_id)?.is_some() {
        return Ok(None);
    }
    let runs = control::runs(transaction, thread_id)?;
    let Some(source) = runs
        .iter()
        .find(|run| text(run, "id") == Some(source_run_id))
    else {
        return Ok(None);
    };
    let turns = records(
        transaction,
        "orchestration_v2_projection_provider_turns",
        thread_id,
    )?;
    let requests = records(
        transaction,
        "orchestration_v2_projection_runtime_requests",
        thread_id,
    )?;
    let attempt = source.get("activeAttemptId");
    let status = text(source, "status").unwrap_or_default();
    // `isRestartContinuationSource`, for a run with no lost background work, or
    // `continuationFailedBeforePrompt`.
    let failed_before_prompt = status == "failed"
        && source.contains_key("restartContinuationOfRunId")
        && !turns.iter().any(|turn| {
            turn.get("runAttemptId") == attempt && turn.get("promptDropped") != Some(&json!(true))
        });
    if status != "cancelled" && !failed_before_prompt {
        return Ok(None);
    }
    // `restartContinuationBlocked`.
    let snoozed = millis(thread.get("snoozedUntil")).is_some_and(|until| until > now);
    if !thread.get("archivedAt").is_none_or(Value::is_null)
        || !thread.get("deletedAt").is_none_or(Value::is_null)
        || thread.get("settledOverride") == Some(&json!("settled"))
        || snoozed
    {
        return Ok(None);
    }
    let turn = turns
        .iter()
        .filter(|turn| !attempt.is_none_or(Value::is_null) && turn.get("runAttemptId") == attempt)
        .max_by_key(|turn| turn["ordinal"].as_i64().unwrap_or_default());
    if turn.is_some_and(|turn| {
        matches!(
            text(turn, "status"),
            Some("completed" | "failed" | "interrupted")
        )
    }) {
        return Ok(None);
    }
    let waiting = requests.iter().any(|request| {
        let not_resumable = request["responseCapability"]["type"] == "not_resumable";
        !matches!(
            text(request, "kind"),
            Some("dynamic_tool_call" | "auth_refresh")
        ) && request["responseCapability"]["type"] != "message"
            && (text(request, "status") == Some("pending")
                || (matches!(text(request, "status"), Some("expired" | "cancelled"))
                    && not_resumable
                    && turn.is_some_and(|turn| turn.get("id") == request.get("providerTurnId"))))
    });
    if waiting {
        return Ok(None);
    }
    let ordinal = |run: &Record| run["ordinal"].as_i64().unwrap_or_default();
    // A run cancelled before it started supersedes nothing.
    let cancelled_before_start = |run: &Record| {
        text(run, "status") == Some("cancelled")
            && run.get("startedAt").is_none_or(Value::is_null)
            && !run.contains_key("restartContinuationOfRunId")
    };
    if runs.iter().any(|run| {
        text(run, "id") != Some(source_run_id)
            && text(run, "status") != Some("queued")
            && !cancelled_before_start(run)
            && ordinal(run) > ordinal(source)
    }) {
        return Ok(None);
    }
    if thread.get("providerInstanceId") != source.get("providerInstanceId") {
        return Ok(None);
    }
    // A turn that keeps crashing the server would otherwise restart it forever.
    let window_start = millis(source.get("completedAt").filter(|at| !at.is_null()))
        .or_else(|| millis(source.get("requestedAt")))
        .unwrap_or_default()
        - CONTINUATION_LOOP_WINDOW_MS;
    let mut chain = 0;
    let mut current = Some(source);
    while let Some(run) = current {
        let Some(previous) = text(run, "restartContinuationOfRunId") else {
            break;
        };
        if chain >= MAX_CONTINUATION_CHAIN
            || millis(run.get("requestedAt")).unwrap_or_default() < window_start
        {
            break;
        }
        chain += 1;
        current = runs.iter().find(|run| text(run, "id") == Some(previous));
    }
    let too_many = match process_loss_count {
        None => chain >= MAX_CONTINUATION_CHAIN,
        Some(count) => count > MAX_CONTINUATION_CHAIN,
    };
    if too_many {
        tracing::warn!(
            thread = thread_id,
            run = source_run_id,
            "not continuing a run restarted too many times in a row"
        );
        return Ok(None);
    }
    // `restartStopRequested`: a Stop the restart cut short.
    let stopped: bool = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND run_id = ?2 AND type = 'run_interrupt_request')",
        )?
        .query_row([thread_id, source_run_id], |row| row.get(0))?;
    if stopped {
        return Ok(None);
    }
    Ok(Some(Message {
        message_id,
        text: CONTINUE_PROMPT.to_owned(),
        attachments: Vec::new(),
        created_by: "agent".to_owned(),
        creation_source: "server".to_owned(),
        prepare: None,
        title_seed: None,
        queue: false,
        delivery_intent: None,
        notification: Some(json!({
            "source": { "kind": "system" },
            "outcome": "updated",
            "summary": SUMMARY,
            "detail": CONTINUE_PROMPT,
        })),
        restart_continuation_of: Some(source_run_id.to_owned()),
        switch: None,
        fresh_context: false,
        scheduled_task_id: None,
        explicit_queue: false,
    }))
}
