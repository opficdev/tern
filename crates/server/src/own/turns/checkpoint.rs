//! The `checkpoint.capture` effect (`CheckpointCaptureService.ts`). Upstream's
//! `CheckpointServiceV2` in the provider bridge snapshots the folder into the checkpoint's ref and
//! lists the files the run changed (`bridge/src/checkpoints.ts`), and this writes the records it
//! returns. Without a bridge, a folder outside Git has nothing to snapshot, so every checkpoint is
//! recorded `missing` with no files, here, as upstream's service records it.
//!
//! Each tracked Git folder the thread reaches, and each submodule, has a scope of its own under
//! the thread's (`repositoryScopes`). The bridge captures those beside the thread's folder and
//! returns only the ones a run changed, each with its baseline unless one is recorded and with its
//! scope when the record is new or the folder was renamed. Their records come first, then the
//! thread's own, so a client that takes the latest ordinal-0 baseline gets the thread's.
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

/// A tracked Git folder's capture: its scope when the record is new or renamed, its baseline
/// unless one is recorded, and its checkpoint.
struct Repository {
    scope: Option<Map<String, Value>>,
    baseline: Option<Map<String, Value>>,
    checkpoint: Map<String, Value>,
}

/// The checkpoints the bridge captured: the tracked folders' first, then the thread's start and
/// the baseline when they were recorded again, then the run's own.
pub(super) struct Captured {
    repositories: Vec<Repository>,
    thread_start: Option<Map<String, Value>>,
    baseline: Option<Map<String, Value>>,
    checkpoint: Map<String, Value>,
}

/// What the bridge needs to capture the run's checkpoints (`getCheckpointCaptureContext`).
fn target(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run_id: &str,
    scope_id: &str,
) -> rusqlite::Result<Option<Value>> {
    let Some(thread) = payload(transaction, "threads", "thread_id", thread_id)? else {
        return Ok(None);
    };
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
    let repository_scopes: Vec<Value> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_checkpoint_scopes \
             WHERE thread_id = ?1 AND kind = 'manual' ORDER BY scope_id ASC",
        )?
        .query_map([thread_id], |row| row.get::<_, String>(0))?
        .filter_map(|stored| match stored {
            Ok(stored) => serde_json::from_str(&stored).ok().map(Ok),
            Err(error) => Some(Err(error)),
        })
        .collect::<rusqlite::Result<_>>()?;
    let with_baseline: Vec<String> = transaction
        .prepare_cached(
            "SELECT scope_id FROM orchestration_v2_projection_checkpoints \
             WHERE thread_id = ?1 AND ordinal_within_scope = ?2 \
               AND scope_id IN (SELECT scope_id FROM orchestration_v2_projection_checkpoint_scopes \
                 WHERE thread_id = ?1 AND kind = 'manual') \
               AND (status = 'ready' OR (status IN ('missing', 'error') AND run_id IS NOT NULL))",
        )?
        .query_map(rusqlite::params![thread_id, (ordinal - 1).max(0)], |row| {
            row.get(0)
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut stores = super::stores::for_thread(
        transaction,
        text(&thread, "projectId"),
        thread.get("worktreePath").and_then(Value::as_str),
        thread
            .get("lineage")
            .is_some_and(|lineage| lineage["sideChat"] == true),
    )?;
    let mut target = json!({
        "scope": scope,
        "runId": run_id,
        "nodeId": run["rootNodeId"],
        "ordinal": ordinal,
        "requestedAt": run["requestedAt"],
        "preserved": preserved,
        "repositoryScopes": repository_scopes,
        "repositoryScopesWithBaseline": with_baseline,
    });
    target["thread"] = stores["thread"].take();
    target["stores"] = stores["stores"].take();
    Ok(Some(target))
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
        Some(captured) => {
            for repository in captured.repositories {
                if let Some(scope) = repository.scope {
                    events.push(event("checkpoint-scope.created", Some(run_id), None, scope));
                }
                for checkpoint in repository
                    .baseline
                    .into_iter()
                    .chain([repository.checkpoint])
                {
                    let run = checkpoint
                        .get("runId")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    events.push(event(
                        "checkpoint.captured",
                        run.as_deref(),
                        Some(&driver),
                        checkpoint,
                    ));
                }
            }
            (
                [captured.thread_start, captured.baseline]
                    .into_iter()
                    .flatten()
                    .collect(),
                captured.checkpoint,
            )
        }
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
/// The bridge snapshots the folders first; without one, a Git repository fails the capture, as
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
        .read(|transaction| target(transaction, thread_id, run_id, scope_id))
        .map_err(|error| error.to_string())?;
    let captured = match (target, bridge) {
        (Some(mut target), Some(bridge)) => {
            target["capturedAt"] = json!(iso(now));
            let answer = tokio::runtime::Handle::current()
                .block_on(bridge.request("checkpoints.capture", target))
                .map_err(|error| error.to_string())?;
            let checkpoint =
                |value: &Value, key: &str| value.get(key).and_then(Value::as_object).cloned();
            let (Some(own), Some(repositories)) = (
                checkpoint(&answer, "checkpoint"),
                answer.get("repositories").and_then(Value::as_array),
            ) else {
                return Err("checkpoints.capture: the bridge answered oddly".into());
            };
            let repositories = repositories
                .iter()
                .map(|repository| {
                    Some(Repository {
                        scope: checkpoint(repository, "scope"),
                        baseline: checkpoint(repository, "baseline"),
                        checkpoint: checkpoint(repository, "checkpoint")?,
                    })
                })
                .collect::<Option<Vec<_>>>()
                .ok_or("checkpoints.capture: the bridge answered oddly")?;
            Some(Captured {
                repositories,
                thread_start: checkpoint(&answer, "threadStart"),
                baseline: checkpoint(&answer, "baseline"),
                checkpoint: own,
            })
        }
        (Some(target), None)
            if super::intake::in_repository(
                target["scope"]["cwd"].as_str().unwrap_or_default(),
            ) =>
        {
            return Err("a checkpoint in a Git repository needs the provider bridge".into());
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
