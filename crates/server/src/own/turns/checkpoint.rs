//! The `checkpoint.capture` effect (`CheckpointCaptureService.ts`) for a run in a folder that is
//! not a Git repository, the only kind own mode runs turns in so far: there is nothing to
//! snapshot, so every checkpoint is recorded `missing` with no files.
//!
//! A run's checkpoint gets the scope ordinal of its run. Before it, the baseline it compares
//! against (the previous ordinal) and the thread's start (ordinal 0) are recorded again unless a
//! kept one is there: `ready`, or `missing` or `error` for a run. A baseline carries no run, the
//! run's root node and the run's request time. Then come the checkpoint's turn item and the run
//! pointing at its checkpoint, all as one command with its receipt.

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::ids;
use super::schemas::ordered;
use crate::own::threads::decide::{Event, Plan};
use crate::own::threads::thread::iso;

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

/// The capture's command and events, or `None` when the run or its records are gone.
fn plan(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
    scope_id: &str,
    now: i64,
) -> rusqlite::Result<Option<Plan>> {
    let Some(run) = payload(transaction, "runs", "run_id", run_id)? else {
        return Ok(None);
    };
    let Some(root) = payload(transaction, "nodes", "node_id", text(&run, "rootNodeId"))? else {
        return Ok(None);
    };
    let Some(provider_thread) = payload(
        transaction,
        "provider_threads",
        "provider_thread_id",
        text(&run, "providerThreadId"),
    )?
    else {
        return Ok(None);
    };
    let captured_at = iso(now);
    let ordinal = run["ordinal"].as_i64().unwrap_or_default();
    let baseline = (ordinal - 1).max(0);
    let kept: Vec<i64> = transaction
        .prepare_cached(
            "SELECT ordinal_within_scope FROM orchestration_v2_projection_checkpoints \
             WHERE scope_id = ?1 AND ordinal_within_scope IN (0, ?2) \
               AND (status = 'ready' OR (status IN ('missing', 'error') AND run_id IS NOT NULL))",
        )?
        .query_map(rusqlite::params![scope_id, baseline], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let driver = text(&provider_thread, "driver").to_owned();
    let instance = run
        .get("providerInstanceId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let root_id = text(&root, "id").to_owned();
    let checkpoint = |ordinal: i64, run_id: Value, parent: Value, app_run: Value, at: &Value| {
        ordered(&[
            ("id", json!(ids::checkpoint(scope_id, ordinal))),
            ("threadId", json!(thread_id)),
            ("scopeId", json!(scope_id)),
            ("runId", run_id),
            ("nodeId", json!(root_id)),
            ("parentCheckpointId", parent),
            ("ordinalWithinScope", json!(ordinal)),
            ("appRunOrdinal", app_run),
            ("ref", json!(ids::checkpoint_ref(scope_id, ordinal))),
            ("status", json!("missing")),
            ("files", json!([])),
            ("capturedAt", at.clone()),
        ])
    };
    let event = |kind: &'static str, run: Option<&str>, driver: Option<&str>, payload| Event {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: run.map(str::to_owned),
        node_id: Some(root_id.clone()),
        driver: driver.map(str::to_owned),
        provider_instance_id: instance.clone(),
        occurred_at: captured_at.clone(),
        payload,
        ..Event::default()
    };
    let mut events = Vec::new();
    let requested_at = run["requestedAt"].clone();
    let mut baselines = Vec::new();
    if baseline != 0 && !kept.contains(&0) {
        baselines.push(0);
    }
    if !kept.contains(&baseline) {
        baselines.push(baseline);
    }
    for ordinal in baselines {
        events.push(event(
            "checkpoint.captured",
            None,
            Some(&driver),
            checkpoint(
                ordinal,
                Value::Null,
                Value::Null,
                Value::Null,
                &requested_at,
            ),
        ));
    }
    let checkpoint_id = ids::checkpoint(scope_id, ordinal);
    let parent = if ordinal > 0 {
        json!(ids::checkpoint(scope_id, ordinal - 1))
    } else {
        Value::Null
    };
    events.push(event(
        "checkpoint.captured",
        Some(run_id),
        Some(&driver),
        checkpoint(
            ordinal,
            json!(run_id),
            parent,
            json!(ordinal),
            &json!(captured_at),
        ),
    ));
    events.push(event(
        "turn-item.updated",
        Some(run_id),
        Some(&driver),
        ordered(&[
            ("id", json!(ids::checkpoint_item(&driver, &checkpoint_id))),
            ("threadId", json!(thread_id)),
            ("runId", json!(run_id)),
            ("nodeId", json!(root_id)),
            ("providerThreadId", run["providerThreadId"].clone()),
            (
                "providerTurnId",
                root.get("providerTurnId").cloned().unwrap_or(Value::Null),
            ),
            ("nativeItemRef", Value::Null),
            ("parentItemId", Value::Null),
            // `normalizeEvents` gives it its place in the run's range.
            ("ordinal", json!(0)),
            ("status", json!("completed")),
            ("title", Value::Null),
            ("startedAt", json!(captured_at)),
            ("completedAt", json!(captured_at)),
            ("updatedAt", json!(captured_at)),
            ("type", json!("checkpoint")),
            ("checkpointId", json!(checkpoint_id)),
            ("scopeId", json!(scope_id)),
            ("files", json!([])),
        ]),
    ));
    let mut pointed = run.clone();
    pointed.shift_remove("delegatedCompletion");
    pointed.insert("checkpointId".into(), json!(checkpoint_id));
    events.push(event("run.updated", Some(run_id), None, pointed));
    Ok(Some(Plan {
        events,
        ..Plan::default()
    }))
}

/// Captures the run's checkpoint, once: a second capture finds the receipt and writes nothing.
pub fn capture(
    db: &crate::own::db::Database,
    thread_id: &str,
    run_id: &str,
    scope_id: &str,
) -> rusqlite::Result<()> {
    let command_id = format!("command:effect:checkpoint.capture:{run_id}");
    db.write(|transaction| {
        let Some(plan) = plan(
            transaction,
            thread_id,
            run_id,
            scope_id,
            Timestamp::now().as_millisecond(),
        )?
        else {
            return Ok(());
        };
        crate::own::threads::commit(
            transaction,
            &command_id,
            thread_id,
            "checkpoint.capture",
            &plan,
        )?;
        Ok(())
    })
}
