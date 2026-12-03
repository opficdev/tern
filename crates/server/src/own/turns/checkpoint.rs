//! The `checkpoint.capture` effect (`CheckpointCaptureService.ts`). In a Git repository,
//! upstream's `CheckpointServiceV2` in the provider bridge snapshots the folder into the
//! checkpoint's ref and lists the files the run changed (`bridge/src/checkpoints.ts`), and this
//! writes the records it returns. In a folder outside Git there is nothing to snapshot, so every
//! checkpoint is recorded `missing` with no files, here, as upstream's service records it.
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

/// The checkpoints the bridge captured in a Git repository: the thread's start and the baseline
/// when they were recorded again, then the run's own.
pub(super) struct Captured {
    thread_start: Option<Map<String, Value>>,
    baseline: Option<Map<String, Value>>,
    checkpoint: Map<String, Value>,
}

/// What the bridge needs to capture the run's checkpoints.
fn target(
    transaction: &Transaction<'_>,
    run_id: &str,
    scope_id: &str,
) -> rusqlite::Result<Option<Value>> {
    let Some(run) = payload(transaction, "runs", "run_id", run_id)? else {
        return Ok(None);
    };
    let Some(scope) = payload(transaction, "checkpoint_scopes", "scope_id", scope_id)? else {
        return Ok(None);
    };
    let ordinal = run["ordinal"].as_i64().unwrap_or_default();
    let preserved: Vec<i64> = transaction
        .prepare_cached(
            "SELECT ordinal_within_scope FROM orchestration_v2_projection_checkpoints \
             WHERE scope_id = ?1 AND ordinal_within_scope IN (0, ?2) \
               AND (status = 'ready' OR (status IN ('missing', 'error') AND run_id IS NOT NULL))",
        )?
        .query_map(rusqlite::params![scope_id, (ordinal - 1).max(0)], |row| {
            row.get(0)
        })?
        .collect::<rusqlite::Result<_>>()?;
    Ok(Some(json!({
        "scope": scope,
        "runId": run_id,
        "nodeId": run["rootNodeId"],
        "ordinal": ordinal,
        "requestedAt": run["requestedAt"],
        "preserved": preserved,
    })))
}

/// The capture's command and events, or `None` when the run or its records are gone.
fn plan(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
    scope_id: &str,
    now: i64,
    captured: Option<Captured>,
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
    let checkpoint_id = ids::checkpoint(scope_id, ordinal);
    let (baselines, own) = match captured {
        Some(captured) => (
            [captured.thread_start, captured.baseline]
                .into_iter()
                .flatten()
                .collect(),
            captured.checkpoint,
        ),
        None => {
            let mut baselines = Vec::new();
            if baseline != 0 && !kept.contains(&0) {
                baselines.push(0);
            }
            if !kept.contains(&baseline) {
                baselines.push(baseline);
            }
            let parent = if ordinal > 0 {
                json!(ids::checkpoint(scope_id, ordinal - 1))
            } else {
                Value::Null
            };
            (
                baselines
                    .into_iter()
                    .map(|ordinal| {
                        checkpoint(
                            ordinal,
                            Value::Null,
                            Value::Null,
                            Value::Null,
                            &requested_at,
                        )
                    })
                    .collect::<Vec<_>>(),
                checkpoint(
                    ordinal,
                    json!(run_id),
                    parent,
                    json!(ordinal),
                    &json!(captured_at),
                ),
            )
        }
    };
    for payload in baselines {
        events.push(event("checkpoint.captured", None, Some(&driver), payload));
    }
    let files = own.get("files").cloned().unwrap_or_else(|| json!([]));
    events.push(event(
        "checkpoint.captured",
        Some(run_id),
        Some(&driver),
        own,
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
            ("files", files),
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
/// In a Git repository the bridge snapshots the folder first; without one the capture fails, as
/// upstream's would without Git, and the effect is retried.
pub fn capture(
    db: &crate::own::db::Database,
    bridge: Option<&std::sync::Arc<crate::bridge::Bridge>>,
    thread_id: &str,
    run_id: &str,
    scope_id: &str,
) -> Result<(), String> {
    let command_id = format!("command:effect:checkpoint.capture:{run_id}");
    let now = Timestamp::now().as_millisecond();
    let target = db
        .read(|transaction| target(transaction, run_id, scope_id))
        .map_err(|error| error.to_string())?;
    let cwd = target
        .as_ref()
        .and_then(|target| target["scope"]["cwd"].as_str())
        .unwrap_or_default();
    let captured = match target {
        Some(mut target) if super::intake::in_repository(cwd) => {
            let Some(bridge) = bridge else {
                return Err("a checkpoint in a Git repository needs the provider bridge".into());
            };
            target["capturedAt"] = json!(iso(now));
            let answer = tokio::runtime::Handle::current()
                .block_on(bridge.request("checkpoints.capture", target))
                .map_err(|error| error.to_string())?;
            let checkpoint = |key: &str| answer.get(key).and_then(Value::as_object).cloned();
            let Some(own) = checkpoint("checkpoint") else {
                return Err("checkpoints.capture: the bridge answered oddly".into());
            };
            Some(Captured {
                thread_start: checkpoint("threadStart"),
                baseline: checkpoint("baseline"),
                checkpoint: own,
            })
        }
        _ => None,
    };
    db.write(|transaction| {
        let Some(plan) = plan(transaction, thread_id, run_id, scope_id, now, captured)? else {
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
    .map_err(|error: rusqlite::Error| error.to_string())
}
