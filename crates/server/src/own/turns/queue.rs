//! `startNextQueuedRun`: once nothing runs, the next queued run that is not held starts, as the
//! server's own write (no command id), with its `provider-turn.start` effect. A queue whose last
//! run failed at the provider is held instead, so the failure does not consume every waiting
//! message.
//!
//! It runs where upstream's does: before a message is decided (`latestRunEnded`), after
//! `queue.resume` and `queued-run.start` (`userStarted`), and after a run ends: a completed run
//! once its checkpoint is recorded, any other at once.
//!
//! Own mode starts the queued messages it takes: a user's, on the thread's model, in the folder
//! and provider thread it queued in. Anything else it leaves queued with a warning: automatic
//! messages, a model or provider switch, a folder that moved, a fresh context (PR 10).

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::batch::Batch;
use super::ids;
use super::intake;
use super::schemas::{self, RUN, ordered};
use super::start::write_events;
use super::write::{Domain, Writer};
use crate::own::threads::control::{
    self, automatic, is_active, latest_executed, root_failure_class, usage_limited,
};
use crate::own::threads::decide::Effect;
use crate::own::threads::thread::{self, iso};

/// Why the queue is looked at.
#[derive(Debug, Clone, Default)]
pub struct Options {
    /// `queued-run.start`'s run.
    pub queued_run_id: Option<String>,
    /// The run that just ended, when it failed.
    pub failed_run_id: Option<String>,
    /// The latest run ended, as its run-end reaction would see it.
    pub latest_run_ended: bool,
}

fn text<'a>(payload: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    payload.get(key).and_then(Value::as_str)
}

fn ordinal(run: &Map<String, Value>) -> i64 {
    run.get("ordinal").and_then(Value::as_i64).unwrap_or(0)
}

/// `canStartQueuedRun`.
fn can_start(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<bool> {
    transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_threads AS thread \
             WHERE thread.thread_id = ?1 AND thread.archived_at IS NULL AND thread.deleted_at IS NULL \
               AND EXISTS (SELECT 1 FROM orchestration_v2_projection_runs \
                 WHERE thread_id = ?1 AND status = 'queued' \
                   AND json_extract(payload_json, '$.queueHeld') IS NOT 1) \
               AND NOT EXISTS (SELECT 1 FROM orchestration_v2_projection_runs \
                 WHERE thread_id = ?1 AND status IN ('preparing', 'starting', 'running', 'waiting')))",
        )?
        .query_row([thread_id], |row| row.get(0))
}

/// `queuedRunsInDeliveryOrder` for a queue of user messages: by queue position, then ordinal.
fn delivery_order(runs: &[Map<String, Value>]) -> Vec<&Map<String, Value>> {
    let mut queued: Vec<&Map<String, Value>> = runs
        .iter()
        .filter(|run| text(run, "status") == Some("queued"))
        .collect();
    queued.sort_by_key(|run| {
        (
            run.get("queuePosition")
                .and_then(Value::as_i64)
                .unwrap_or_else(|| ordinal(run)),
            ordinal(run),
        )
    });
    queued
}

fn system_event(
    kind: &'static str,
    thread_id: &str,
    run_id: Option<&str>,
    node_id: Option<&str>,
    instance: &str,
    now: &str,
    payload: Map<String, Value>,
) -> Domain {
    Domain {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: run_id.map(str::to_owned),
        node_id: node_id.map(str::to_owned),
        provider_instance_id: Some(instance.to_owned()),
        occurred_at: now.to_owned(),
        payload,
        ..Domain::default()
    }
}

fn write_system(transaction: &Transaction<'_>, events: &mut [Domain]) -> rusqlite::Result<()> {
    let writers = vec![Writer::default(); events.len()];
    let mut batch = Batch::default();
    write_events(transaction, &mut batch, events, &writers)?;
    batch.finish(transaction)
}

/// Starts the thread's next queued run, or holds its queue. Whether it wrote anything.
pub fn start_next(
    transaction: &Transaction<'_>,
    thread_id: &str,
    options: &Options,
) -> rusqlite::Result<bool> {
    if !can_start(transaction, thread_id)? {
        return Ok(false);
    }
    let Some(Ok(app_thread)) = thread::read(transaction, thread_id)? else {
        return Ok(false);
    };
    let runs = control::runs(transaction, thread_id)?;
    if runs.iter().any(is_active) {
        return Ok(false);
    }
    let stored = match &options.queued_run_id {
        Some(id) => runs
            .iter()
            .find(|run| text(run, "id") == Some(id) && text(run, "status") == Some("queued")),
        None => delivery_order(&runs)
            .into_iter()
            .find(|run| run.get("queueHeld") != Some(&json!(true))),
    };
    let Some(stored) = stored else {
        return Ok(false);
    };
    let run_id = text(stored, "id").unwrap_or_default().to_owned();
    let leave = |why: &str| {
        tracing::warn!(
            thread = thread_id,
            run = run_id,
            "own mode leaves a queued run queued: {why}"
        );
        Ok(false)
    };
    let Some(message) = (match text(stored, "userMessageId") {
        Some(id) => control::message(transaction, thread_id, id)?,
        None => None,
    }) else {
        return leave("its message is missing");
    };
    if automatic(&message) || message.contains_key("context") {
        return leave("an automatic message or one with a context (PR 10)");
    }
    if stored.contains_key("freshContext") || stored.contains_key("outputSchema") {
        return leave("a fresh context or a requested result (PR 10)");
    }
    let follows = message.get("followsThreadSelection") == Some(&json!(true));
    let thread_selection = app_thread
        .get("modelSelection")
        .cloned()
        .unwrap_or(Value::Null);
    let model_selection = if follows {
        thread_selection.clone()
    } else {
        stored.get("modelSelection").cloned().unwrap_or(Value::Null)
    };
    let instance = model_selection["instanceId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    if usage_limited(transaction, &runs)? {
        return Ok(false);
    }
    let now = iso(jiff::Timestamp::now().as_millisecond());
    // A provider that failed would fail every waiting message too.
    let latest = latest_executed(&runs);
    let failed_run_id = if options.latest_run_ended {
        latest
            .filter(|run| text(run, "status") == Some("failed"))
            .and_then(|run| text(run, "id"))
            .map(str::to_owned)
    } else {
        options.failed_run_id.clone()
    };
    let failure_class = match (latest, &failed_run_id) {
        (Some(latest), Some(failed)) if text(latest, "id") == Some(failed.as_str()) => {
            root_failure_class(transaction, latest)?
        }
        _ => None,
    };
    if failure_class.is_some_and(|class| class != "validation_error")
        && latest.and_then(|run| text(run, "providerInstanceId")) == Some(instance.as_str())
    {
        let mut events: Vec<Domain> = runs
            .iter()
            .filter(|run| text(run, "status") == Some("queued"))
            .map(|run| {
                system_event(
                    "run.updated",
                    thread_id,
                    text(run, "id"),
                    None,
                    text(run, "providerInstanceId").unwrap_or_default(),
                    &now,
                    schemas::with(run, &[("queueHeld", json!(true))], RUN),
                )
            })
            .collect();
        write_system(transaction, &mut events)?;
        return Ok(true);
    }
    if !super::selection::selections_equal(&thread_selection, &model_selection) {
        return leave("a queued run on another model (PR 10)");
    }
    // Runs that started while it waited go first in the transcript.
    let started_ahead = {
        let newer: Vec<&str> = runs
            .iter()
            .filter(|run| text(run, "status") != Some("queued") && ordinal(run) > ordinal(stored))
            .filter_map(|run| text(run, "id"))
            .collect();
        let mut found = false;
        for newer_run in newer {
            found = transaction
                .prepare_cached(
                    "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items \
                     WHERE thread_id = ?1 AND run_id = ?2 AND type IN ('user_message', 'notification'))",
                )?
                .query_row([thread_id, newer_run], |row| row.get(0))?;
            if found {
                break;
            }
        }
        found
    };
    let run_ordinal = if started_ahead {
        runs.iter().map(ordinal).max().unwrap_or(0) + 1
    } else {
        ordinal(stored)
    };
    // The conversation the thread follows now.
    let provider_thread = match app_thread.text("activeProviderThreadId") {
        Some(id) if follows => control::provider_thread(transaction, id)?,
        _ => match text(stored, "providerThreadId") {
            Some(id) => control::provider_thread(transaction, id)?,
            None => None,
        },
    };
    let Some(provider_thread) = provider_thread else {
        return leave("its provider thread is missing");
    };
    if text(&provider_thread, "providerInstanceId") != Some(instance.as_str()) {
        return leave("a provider switch (PR 10)");
    }
    let root_node_id = text(stored, "rootNodeId").unwrap_or_default().to_owned();
    let scope_cwd: Option<String> = transaction
        .prepare_cached(
            "SELECT json_extract(scope.payload_json, '$.cwd') \
             FROM orchestration_v2_projection_nodes AS node \
             JOIN orchestration_v2_projection_checkpoint_scopes AS scope \
               ON scope.scope_id = json_extract(node.payload_json, '$.checkpointScopeId') \
             WHERE node.node_id = ?1",
        )?
        .query_row([&root_node_id], |row| row.get(0))
        .optional()?
        .flatten();
    let attempt_instance: Option<String> = transaction
        .prepare_cached(
            "SELECT provider_instance_id FROM orchestration_v2_projection_run_attempts \
             WHERE attempt_id = ?1",
        )?
        .query_row(
            [text(stored, "activeAttemptId").unwrap_or_default()],
            |row| row.get(0),
        )
        .optional()?;
    let cwd = intake::workspace(transaction, &app_thread)?.map(|(cwd, _)| cwd);
    let reusable = scope_cwd.is_some()
        && scope_cwd == cwd
        && text(stored, "providerThreadId") == text(&provider_thread, "id")
        && attempt_instance.as_deref() == Some(instance.as_str());
    if !reusable {
        return leave("its folder or provider thread changed while it waited (PR 10)");
    }

    let provider_thread_id = text(&provider_thread, "id").unwrap_or_default().to_owned();
    let mut starting_thread = provider_thread.clone();
    if starting_thread
        .get("providerSessionId")
        .is_none_or(Value::is_null)
    {
        starting_thread.insert(
            "providerSessionId".into(),
            json!(ids::provider_session(&instance, thread_id)),
        );
    }
    let status = if text(&provider_thread, "status") == Some("error") {
        "error"
    } else {
        "not_loaded"
    };
    starting_thread.insert("status".into(), json!(status));
    if starting_thread
        .get("firstRunOrdinal")
        .is_none_or(Value::is_null)
    {
        starting_thread.insert("firstRunOrdinal".into(), json!(run_ordinal));
    }
    starting_thread.insert("lastRunOrdinal".into(), json!(run_ordinal));
    starting_thread.insert("updatedAt".into(), json!(now));

    let model_switch = intake::model_switch_since(transaction, thread_id, &model_selection)?;
    let message_id = text(&message, "id").unwrap_or_default();
    let mut item = ordered(&[
        ("id", json!(ids::message_item(message_id))),
        ("threadId", json!(thread_id)),
        ("runId", json!(run_id)),
        ("nodeId", json!(root_node_id)),
        ("providerThreadId", json!(provider_thread_id)),
        ("providerTurnId", Value::Null),
        ("nativeItemRef", Value::Null),
        ("parentItemId", Value::Null),
        ("ordinal", json!(run_ordinal * 100)),
        ("status", json!("completed")),
        ("title", Value::Null),
        ("startedAt", json!(now)),
        ("completedAt", json!(now)),
        ("updatedAt", json!(now)),
        ("createdBy", message["createdBy"].clone()),
        ("creationSource", message["creationSource"].clone()),
        ("type", json!("user_message")),
        ("messageId", json!(message_id)),
        ("inputIntent", json!("queued_turn")),
        ("text", message["text"].clone()),
        ("attachments", message["attachments"].clone()),
        ("modelSwitch", model_switch),
    ]);
    if item.get("modelSwitch").is_some_and(Value::is_null) {
        item.shift_remove("modelSwitch");
    }
    let starting_run = schemas::with(
        stored,
        &[
            ("modelSelection", model_selection.clone()),
            ("providerInstanceId", json!(instance)),
            ("providerThreadId", json!(provider_thread_id)),
            ("ordinal", json!(run_ordinal)),
            ("status", json!("starting")),
            ("queuePosition", Value::Null),
            ("startedAt", Value::Null),
            ("contextHandoffId", Value::Null),
        ],
        RUN,
    );
    let mut events = [
        system_event(
            "provider-thread.updated",
            thread_id,
            None,
            None,
            &instance,
            &now,
            starting_thread,
        ),
        system_event(
            "turn-item.updated",
            thread_id,
            Some(&run_id),
            Some(&root_node_id),
            &instance,
            &now,
            item,
        ),
        system_event(
            "run.updated",
            thread_id,
            Some(&run_id),
            Some(&root_node_id),
            &instance,
            &now,
            starting_run,
        ),
    ];
    write_system(transaction, &mut events)?;
    let command_id = format!("command:system:start-queued:{run_id}");
    crate::own::threads::effects::enqueue(
        transaction,
        &command_id,
        thread_id,
        &[Effect {
            id: format!(
                "effect:{command_id}:provider-turn.start:{run_id}:{}",
                ids::event(thread_id, Some(&command_id), None)
            ),
            request: json!({ "type": "provider-turn.start", "runId": run_id }),
        }],
    )?;
    Ok(true)
}
