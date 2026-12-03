//! Rewinding a thread to a checkpoint (`checkpoint.rollback`), ported from `Orchestrator.ts`
//! (`dispatchCheckpointRollback`, `dispatchCheckpointRollbackFail`), `CheckpointRollbackService.ts`
//! (`execute`), the `provider-thread.rollback` case of `EffectWorker.ts`,
//! `ProjectionStore.getCheckpointRollbackContext` and `CheckpointRestoreSafety.ts`.
//!
//! The command records the request on the thread and queues `provider-thread.rollback`, which
//! rolls the provider's conversation back through the bridge (`rollbackThread`), restores the
//! thread's files to the checkpoint unless asked not to, drops the checkpoints after the target,
//! and marks the runs after it `rolled_back`. A rollback that fails sends
//! `checkpoint.rollback.fail`, which shows the failure on the thread.
//!
//! Files are restored only in a worktree no other thread works in (`restore_isolated`), as
//! upstream restores them; a thread in its project's folder rewinds its conversation alone.
//!
//! A provider that cannot truncate its conversation (ACP's) rolls back into a fresh native
//! session, and upstream's next turn hands it the kept conversation as a summary. Own mode does
//! not hand context over yet, so a message to such a thread is refused until it does
//! (`native_session_misses_kept_turns`).

use std::sync::Arc;

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::Turns;
use super::batch::Batch;
use super::schemas::ordered;
use super::start::write_events;
use super::write::{Domain, Writer};
use crate::own::threads::decide::{Effect, Event, Plan, Refusal, load, not_applied, thread_event};
use crate::own::threads::thread::{Thread, iso};

/// `ROLLBACK_FAILED_MESSAGE`.
pub const ROLLBACK_FAILED_MESSAGE: &str = "The provider could not roll back this conversation. Try again; if it keeps failing, check the provider and server logs.";

/// `SHARED_WORKSPACE_RESTORE_MESSAGE`.
const SHARED_WORKSPACE_RESTORE_MESSAGE: &str = "File restore requires an isolated worktree. This workspace may contain changes from another thread or a side chat. Rewind the conversation without restoring files instead, or delete side chats you no longer need.";

type Record = Map<String, Value>;
type Decided = Result<Plan, Refusal>;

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

fn record(
    transaction: &Transaction<'_>,
    sql: &str,
    params: impl rusqlite::Params,
) -> rusqlite::Result<Option<Record>> {
    Ok(transaction
        .prepare_cached(sql)?
        .query_row(params, |row| row.get::<_, String>(0))
        .optional()?
        .and_then(|text| serde_json::from_str(&text).ok()))
}

fn checkpoint(
    transaction: &Transaction<'_>,
    thread_id: &str,
    checkpoint_id: &str,
) -> rusqlite::Result<Option<Record>> {
    record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_checkpoints \
         WHERE thread_id = ?1 AND checkpoint_id = ?2",
        [thread_id, checkpoint_id],
    )
}

fn scope(
    transaction: &Transaction<'_>,
    thread_id: &str,
    scope_id: &str,
) -> rusqlite::Result<Option<Record>> {
    record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_checkpoint_scopes \
         WHERE thread_id = ?1 AND scope_id = ?2",
        [thread_id, scope_id],
    )
}

/// The capabilities the provider session reported, which are its adapter's.
fn session_capabilities(
    transaction: &Transaction<'_>,
    provider_session_id: &str,
) -> rusqlite::Result<Option<Value>> {
    let stored: Option<String> = transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.capabilities') \
             FROM orchestration_v2_projection_provider_sessions WHERE provider_session_id = ?1",
        )?
        .query_row([provider_session_id], |row| row.get(0))
        .optional()?
        .flatten();
    Ok(stored.and_then(|stored| serde_json::from_str(&stored).ok()))
}

/// `providerTurnForRun`: the latest provider turn of the run's active attempt, or the one the
/// attempt names.
fn provider_turn_for_run(
    transaction: &Transaction<'_>,
    thread_id: &str,
    run: &Record,
) -> rusqlite::Result<Option<Record>> {
    let Some(attempt_id) = text(run, "activeAttemptId") else {
        return Ok(None);
    };
    let latest = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_turns \
         WHERE thread_id = ?1 AND run_attempt_id = ?2 ORDER BY ordinal DESC LIMIT 1",
        [thread_id, attempt_id],
    )?;
    if latest.is_some() {
        return Ok(latest);
    }
    let named: Option<String> = transaction
        .prepare_cached(
            "SELECT json_extract(payload_json, '$.providerTurnId') \
             FROM orchestration_v2_projection_run_attempts WHERE thread_id = ?1 AND attempt_id = ?2",
        )?
        .query_row([thread_id, attempt_id], |row| row.get(0))
        .optional()?
        .flatten();
    match named {
        Some(id) => record(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_provider_turns \
             WHERE thread_id = ?1 AND provider_turn_id = ?2",
            [thread_id, id.as_str()],
        ),
        None => Ok(None),
    }
}

/// `path.resolve` after `realPath`: the folder as the file system names it, or as written when
/// it is gone.
fn resolved(path: &str) -> std::path::PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| std::path::PathBuf::from(path))
}

/// The folders of `thread_id`'s query, each once.
fn folders(
    transaction: &Transaction<'_>,
    sql: &str,
    thread_id: &str,
) -> rusqlite::Result<Vec<String>> {
    Ok(transaction
        .prepare_cached(sql)?
        .query_map([thread_id], |row| row.get::<_, Option<String>>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .flatten()
        .collect())
}

/// `isCheckpointRestoreIsolated`, for a thread without a task folder (own mode makes none): the
/// thread works in a worktree that is the checkpoint's folder, and no other thread's worktree,
/// checkpoint folder or open session's folder is inside it or holds it. An idle side chat that
/// never ran a command, changed a file or called a tool does not count.
///
/// Upstream also leaves out a finished subagent's thread in the same worktree; own mode runs
/// none, so one from a copied database counts as sharing it.
fn restore_isolated(
    transaction: &Transaction<'_>,
    thread: &Thread,
    scope_cwd: &str,
) -> rusqlite::Result<bool> {
    let Some(worktree) = thread.text("worktreePath") else {
        return Ok(false);
    };
    let cwd = resolved(scope_cwd);
    if cwd != resolved(worktree) {
        return Ok(false);
    }
    let others = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id != ?1",
        [thread.id()],
    )?;
    let mut checked = std::collections::HashSet::new();
    for other in &others {
        if !other.get("deletedAt").is_none_or(Value::is_null) {
            continue;
        }
        let other_id = text(other, "id").unwrap_or_default();
        if other["lineage"]["sideChat"] == true
            && other.get("activeRunId").is_none_or(Value::is_null)
            && text(other, "worktreePath") == Some(worktree)
        {
            let worked: bool = transaction
                .prepare_cached(
                    "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items \
                     WHERE thread_id = ?1 \
                       AND type IN ('command_execution', 'file_change', 'dynamic_tool'))",
                )?
                .query_row([other_id], |row| row.get(0))?;
            if !worked {
                continue;
            }
        }
        let mut paths: Vec<String> = text(other, "worktreePath")
            .map(str::to_owned)
            .into_iter()
            .collect();
        paths.extend(folders(
            transaction,
            "SELECT json_extract(payload_json, '$.cwd') \
             FROM orchestration_v2_projection_checkpoint_scopes WHERE thread_id = ?1",
            other_id,
        )?);
        // Errored sessions can still stream, and a shared session keeps another thread's folder.
        paths.extend(folders(
            transaction,
            "SELECT json_extract(session.payload_json, '$.cwd') \
             FROM orchestration_v2_projection_provider_sessions AS session \
             JOIN orchestration_v2_projection_provider_session_bindings AS binding \
               ON binding.provider_session_id = session.provider_session_id \
             WHERE binding.thread_id = ?1 \
               AND json_extract(session.payload_json, '$.status') != 'stopped' \
               AND json_extract(session.payload_json, \
                 '$.capabilities.sessions.supportsMultipleProviderThreadsPerSession') IS NOT 1",
            other_id,
        )?);
        for path in paths {
            if !checked.insert(path.clone()) {
                continue;
            }
            let Ok(other_cwd) = std::fs::canonicalize(&path) else {
                continue;
            };
            if other_cwd.starts_with(&cwd) || cwd.starts_with(&other_cwd) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// `commandPolicy.ensureRollback`.
fn ensure_rollback(capabilities: &Value) -> Option<(&'static str, &'static str)> {
    if capabilities["threads"]["canRollbackThread"] != true
        || (capabilities["checkpointing"]["providerCanRollbackConversation"] != true
            && capabilities["context"]["canConsumeHandoffSummaries"] != true)
    {
        return Some((
            "rollback",
            "providerInstanceId conversation rollback is unavailable",
        ));
    }
    if capabilities["checkpointing"]["providerRollbackReturnsSnapshot"] != true {
        return Some((
            "rollback_snapshot",
            "rollback must return a providerInstanceId thread snapshot",
        ));
    }
    None
}

/// `dispatchCheckpointRollback`.
pub fn dispatch(
    transaction: &Transaction<'_>,
    command_id: &str,
    thread_id: &str,
    restore_files: Option<bool>,
    scope_id: &str,
    checkpoint_id: &str,
    now: i64,
) -> rusqlite::Result<Decided> {
    let dispatch = |cause: String| Ok(Err(Refusal::Dispatch(cause)));
    let mut thread = match load(transaction, thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    if thread.deleted() {
        return dispatch(format!("Thread {thread_id} is deleted."));
    }
    let provider_thread = match thread.text("activeProviderThreadId") {
        Some(id) => record(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
             WHERE thread_id = ?1 AND provider_thread_id = ?2",
            [thread_id, id],
        )?,
        None => None,
    };
    let Some(provider_thread) = provider_thread else {
        return dispatch("No active provider thread exists for rollback.".to_owned());
    };
    let provider_thread_id = text(&provider_thread, "id").unwrap_or_default().to_owned();
    let Some(provider_session_id) = text(&provider_thread, "providerSessionId") else {
        return dispatch(format!(
            "Provider thread {provider_thread_id} has no provider session."
        ));
    };
    let model_selection = thread.get("modelSelection").cloned().unwrap_or(Value::Null);
    let instance_id = model_selection["instanceId"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    let Some(capabilities) = session_capabilities(transaction, provider_session_id)? else {
        return Ok(Err(not_applied(
            "a rollback whose provider session left no record",
            "PR 10",
        )));
    };
    if let Some((capability, detail)) = ensure_rollback(&capabilities) {
        return dispatch(format!(
            "{instance_id} cannot satisfy {capability} for command {command_id}: {detail}"
        ));
    }
    let Some(target) = checkpoint(transaction, thread_id, checkpoint_id)? else {
        return dispatch(format!("Checkpoint {checkpoint_id} was not found."));
    };
    let keeps_files = restore_files == Some(false);
    let status = text(&target, "status").unwrap_or_default();
    if status != "ready" && !(matches!(status, "error" | "missing") && keeps_files) {
        return dispatch(format!(
            "Checkpoint {checkpoint_id} is {status} and cannot be restored."
        ));
    }
    let target_scope_id = text(&target, "scopeId").unwrap_or_default();
    let Some(target_scope) = scope(transaction, thread_id, target_scope_id)? else {
        return dispatch(format!("Checkpoint scope {target_scope_id} was not found."));
    };
    if target_scope_id != scope_id {
        return dispatch(format!(
            "Checkpoint {checkpoint_id} belongs to scope {target_scope_id}, not {scope_id}."
        ));
    }
    if target_scope
        .get("repositoryPath")
        .is_some_and(Value::is_string)
    {
        return dispatch(format!(
            "Checkpoint {checkpoint_id} belongs to a tracked repository; roll back to the thread's own checkpoint instead."
        ));
    }
    if !keeps_files
        && !restore_isolated(
            transaction,
            &thread,
            text(&target_scope, "cwd").unwrap_or_default(),
        )?
    {
        return dispatch(SHARED_WORKSPACE_RESTORE_MESSAGE.to_owned());
    }
    let target_ordinal = target["appRunOrdinal"].as_i64().unwrap_or(0);
    if target_ordinal > 0 {
        let run = record(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_runs \
             WHERE thread_id = ?1 AND ordinal = ?2",
            rusqlite::params![thread_id, target_ordinal],
        )?;
        let turn = match &run {
            Some(run) if text(run, "status") != Some("rolled_back") => {
                provider_turn_for_run(transaction, thread_id, run)?
            }
            _ => None,
        };
        let Some(turn) = turn else {
            return dispatch(format!(
                "Cannot roll back to checkpoint {checkpoint_id}: its provider turn is unavailable."
            ));
        };
        let turn_thread = text(&turn, "providerThreadId").unwrap_or_default();
        if turn_thread != provider_thread_id {
            return dispatch(format!(
                "Cannot roll back provider thread {provider_thread_id} to checkpoint {checkpoint_id}: target provider turn {} belongs to provider thread {turn_thread}.",
                text(&turn, "id").unwrap_or_default()
            ));
        }
    }

    let now = iso(now);
    thread.set("rollbackRequestId", json!(command_id));
    thread.set("rollbackFailure", Value::Null);
    thread.set("rollbackUnrestored", Value::Null);
    thread.set("updatedAt", json!(now));
    let metadata = match thread_event("thread.metadata-updated", &thread, &now) {
        Ok(event) => event,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let requested = Event {
        kind: "checkpoint.rollback-requested",
        thread_id: thread_id.to_owned(),
        provider_instance_id: Some(instance_id),
        occurred_at: now.clone(),
        payload: ordered(&[
            ("scopeId", json!(scope_id)),
            ("checkpointId", json!(checkpoint_id)),
            ("requestedAt", json!(now)),
        ]),
        ..Event::default()
    };
    let mut request = vec![("type", json!("provider-thread.rollback"))];
    if let Some(restore_files) = restore_files {
        request.push(("restoreFiles", json!(restore_files)));
    }
    request.extend([
        ("providerThreadId", json!(provider_thread_id)),
        ("checkpointId", json!(checkpoint_id)),
        ("scopeId", json!(scope_id)),
    ]);
    Ok(Ok(Plan {
        events: vec![metadata, requested],
        effects: vec![Effect {
            id: format!(
                "effect:{command_id}:provider-thread.rollback:{provider_thread_id}:{checkpoint_id}"
            ),
            request: Value::Object(ordered(&request)),
        }],
        ..Plan::default()
    }))
}

/// `dispatchCheckpointRollbackFail`: the failure shows on the thread, unless another rollback
/// replaced the one that failed.
pub fn fail(
    transaction: &Transaction<'_>,
    thread_id: &str,
    request_id: &str,
    message: &str,
    now: i64,
) -> rusqlite::Result<Decided> {
    let mut thread = match load(transaction, thread_id)? {
        Ok(thread) => thread,
        Err(refusal) => return Ok(Err(refusal)),
    };
    if thread.deleted() {
        return Ok(Ok(Plan::default()));
    }
    if thread.text("rollbackRequestId") != Some(request_id) {
        return Ok(Err(Refusal::Dispatch(format!(
            "Rollback {request_id} is no longer the thread's current rollback."
        ))));
    }
    let now = iso(now);
    thread.set(
        "rollbackFailure",
        json!({ "requestId": request_id, "message": message }),
    );
    thread.set("updatedAt", json!(now));
    Ok(
        thread_event("thread.metadata-updated", &thread, &now).map(|event| Plan {
            events: vec![event],
            ..Plan::default()
        }),
    )
}

/// `nativeSessionMissesKeptTurns`, for a provider that cannot truncate its conversation: the
/// native session lost the conversation kept before the run at `run_ordinal`, as a rollback
/// leaves it. Upstream's turn then moves to a fresh session with the kept conversation handed
/// over; own mode refuses the turn until it hands context over.
pub(crate) fn native_session_misses_kept_turns(
    transaction: &Transaction<'_>,
    thread: &Thread,
    provider_thread: &Record,
    run_ordinal: i64,
) -> rusqlite::Result<bool> {
    let Some(native_id) = provider_thread["nativeThreadRef"]["nativeId"].as_str() else {
        return Ok(false);
    };
    let truncates = match text(provider_thread, "providerSessionId") {
        Some(id) => session_capabilities(transaction, id)?.is_none_or(|capabilities| {
            capabilities["checkpointing"]["providerCanRollbackConversation"] == true
        }),
        None => true,
    };
    if truncates {
        return Ok(false);
    }
    let thread_id = thread.id();
    let provider_thread_id = text(provider_thread, "id").unwrap_or_default();
    // Accepted attempts: those a delivered provider turn ran, with their run's ordinal and status.
    let accepted: Vec<(Record, i64, String)> = transaction
        .prepare_cached(
            "SELECT attempt.payload_json, run.ordinal, run.status \
             FROM orchestration_v2_projection_run_attempts AS attempt \
             JOIN orchestration_v2_projection_runs AS run ON run.run_id = attempt.run_id \
             WHERE attempt.thread_id = ?1 AND attempt.attempt_id IN ( \
               SELECT run_attempt_id FROM orchestration_v2_projection_provider_turns \
               WHERE thread_id = ?1 AND run_attempt_id IS NOT NULL \
                 AND json_extract(payload_json, '$.promptDropped') IS NOT 1)",
        )?
        .query_map([thread_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get(1)?, row.get(2)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .filter_map(|(attempt, ordinal, status)| {
            serde_json::from_str(&attempt)
                .ok()
                .map(|attempt| (attempt, ordinal, status))
        })
        .collect();
    let newest = accepted
        .iter()
        .filter(|(attempt, ..)| text(attempt, "providerThreadId") == Some(provider_thread_id))
        .max_by_key(|(attempt, ordinal, _)| (*ordinal, attempt["attemptOrdinal"].as_i64()));
    let Some((newest, _, newest_status)) = newest else {
        return Ok(false);
    };
    let forked_from_run = thread.get("forkedFrom").is_some_and(|forked| {
        forked["type"] == "run"
            && thread
                .get("lineage")
                .is_none_or(|lineage| lineage["sideChat"] != true)
    });
    let keeps_history = forked_from_run
        || accepted
            .iter()
            .any(|(_, ordinal, status)| *ordinal < run_ordinal && status != "rolled_back");
    let replaced = newest_status == "rolled_back"
        || text(newest, "nativeThreadId").is_some_and(|id| id != native_id);
    if !keeps_history || !replaced {
        return Ok(false);
    }
    let delivered: bool = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_context_handoffs \
             WHERE thread_id = ?1 AND to_provider_thread_id = ?2 \
               AND json_extract(payload_json, '$.delivery.nativeThreadId') = ?3 \
               AND json_extract(payload_json, '$.delivery.status') != 'pending')",
        )?
        .query_row([thread_id, provider_thread_id, native_id], |row| row.get(0))?;
    Ok(!delivered)
}

/// What `provider-thread.rollback` reads (`getCheckpointRollbackContext`), checked as
/// `execute` checks it.
struct Context {
    provider_thread: Record,
    instance_id: String,
    model_selection: Value,
    runtime_policy: Value,
    scope: Record,
    target: Value,
    runs: Vec<Record>,
    root_nodes: Vec<Record>,
    provider_thread_turns: Vec<Record>,
    stale: Vec<Record>,
    target_ordinal: i64,
    /// The checkpoint the files go back to, when they are restored.
    restore: Option<Record>,
}

/// Why a rollback did not run, and the message the thread shows for it
/// (`rollbackFailureClientMessage`): Git's index lock explained, anything else the generic one.
#[derive(Debug)]
pub struct Failed {
    pub cause: String,
    pub message: String,
}

impl From<String> for Failed {
    fn from(cause: String) -> Self {
        Self {
            cause,
            message: ROLLBACK_FAILED_MESSAGE.to_owned(),
        }
    }
}

fn read(
    transaction: &Transaction<'_>,
    thread_id: &str,
    request: &Value,
) -> rusqlite::Result<Result<Option<Context>, String>> {
    let field = |key: &str| request[key].as_str().unwrap_or_default();
    let (provider_thread_id, checkpoint_id, scope_id) = (
        field("providerThreadId"),
        field("checkpointId"),
        field("scopeId"),
    );
    let thread = match load(transaction, thread_id)? {
        Ok(thread) => thread,
        Err(_) => return Ok(Err(format!("thread {thread_id} is missing"))),
    };
    if thread.deleted() {
        return Ok(Ok(None));
    }
    let provider_thread = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
         WHERE thread_id = ?1 AND provider_thread_id = ?2",
        [thread_id, provider_thread_id],
    )?
    .map(|stored| super::schemas::provider_thread(&stored).unwrap_or(stored));
    let checkpoint = checkpoint(transaction, thread_id, checkpoint_id)?;
    let scope = scope(transaction, thread_id, scope_id)?;
    let restore_files = request["restoreFiles"] != false;
    let invalid = || {
        Ok(Err(format!(
            "Rollback target {checkpoint_id} for provider thread {provider_thread_id} on thread {thread_id} is incomplete or invalid."
        )))
    };
    let (Some(provider_thread), Some(checkpoint), Some(scope)) =
        (provider_thread, checkpoint, scope)
    else {
        return invalid();
    };
    let status = text(&checkpoint, "status").unwrap_or_default();
    if provider_thread["providerSessionId"].is_null()
        || scope.get("repositoryPath").is_some_and(Value::is_string)
        || text(&checkpoint, "scopeId") != text(&scope, "id")
        || (status != "ready" && !(matches!(status, "error" | "missing") && !restore_files))
    {
        return invalid();
    }
    let model_selection = thread.get("modelSelection").cloned().unwrap_or(Value::Null);
    if thread.text("activeProviderThreadId") != Some(provider_thread_id)
        || provider_thread["providerInstanceId"] != model_selection["instanceId"]
    {
        return Ok(Err(format!(
            "Active provider changed before rollback target {checkpoint_id} could execute on thread {thread_id}."
        )));
    }
    let target_ordinal = checkpoint["appRunOrdinal"].as_i64().unwrap_or(0);
    let target_attempt: Option<(String, Option<String>, String)> = transaction
        .prepare_cached(
            "SELECT attempt.attempt_id, json_extract(attempt.payload_json, '$.providerTurnId'), \
               attempt.run_id \
             FROM orchestration_v2_projection_run_attempts AS attempt \
             JOIN orchestration_v2_projection_runs AS run \
               ON attempt.attempt_id = json_extract(run.payload_json, '$.activeAttemptId') \
             WHERE run.thread_id = ?1 AND run.ordinal = ?2 \
               AND run.status != 'rolled_back' AND attempt.thread_id = ?1",
        )?
        .query_row(rusqlite::params![thread_id, target_ordinal], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .optional()?;
    let runs = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs \
         WHERE thread_id = ?1 AND ordinal > ?2 \
           AND status IN ('completed', 'interrupted', 'failed', 'cancelled') \
         ORDER BY ordinal ASC",
        rusqlite::params![thread_id, target_ordinal],
    )?;
    let rolled_back: Vec<String> = transaction
        .prepare_cached(
            "SELECT attempt.attempt_id FROM orchestration_v2_projection_run_attempts AS attempt \
             JOIN orchestration_v2_projection_runs AS run ON run.run_id = attempt.run_id \
             WHERE run.thread_id = ?1 AND run.status = 'rolled_back' AND attempt.thread_id = ?1",
        )?
        .query_map([thread_id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let stale = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_checkpoints \
         WHERE thread_id = ?1 AND status = 'ready' \
           AND ((scope_id = ?2 AND app_run_ordinal > ?3) \
             OR (ordinal_within_scope > ?3 AND scope_id IN ( \
               SELECT scope_id FROM orchestration_v2_projection_checkpoint_scopes \
               WHERE thread_id = ?1 AND kind = 'manual'))) \
         ORDER BY scope_id = ?2 DESC, scope_id ASC, ordinal_within_scope ASC",
        rusqlite::params![thread_id, scope_id, target_ordinal],
    )?;
    let mut root_nodes = Vec::new();
    for run in &runs {
        if let Some(node) = record(
            transaction,
            "SELECT payload_json FROM orchestration_v2_projection_nodes \
             WHERE thread_id = ?1 AND node_id = ?2",
            [thread_id, text(run, "rootNodeId").unwrap_or_default()],
        )? {
            root_nodes.push(node);
        }
    }
    let (attempt_id, attempt_turn_id) = target_attempt
        .as_ref()
        .map_or((None, None), |(id, turn, _)| {
            (Some(id.as_str()), turn.as_deref())
        });
    let provider_turns = records(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_turns \
         WHERE thread_id = ?1 AND (provider_thread_id = ?2 OR provider_turn_id = ?3 \
           OR run_attempt_id = ?4) \
         ORDER BY provider_thread_id ASC, ordinal ASC",
        rusqlite::params![thread_id, provider_thread_id, attempt_turn_id, attempt_id],
    )?;
    let target = if target_ordinal == 0 {
        json!({ "type": "thread_start", "checkpointId": checkpoint_id, "appRunOrdinal": 0 })
    } else {
        // `latestProviderTurnForAttempt`, or the turn the attempt names.
        let turn = provider_turns
            .iter()
            .filter(|turn| attempt_id.is_some() && text(turn, "runAttemptId") == attempt_id)
            .max_by_key(|turn| turn["ordinal"].as_i64())
            .or_else(|| {
                provider_turns
                    .iter()
                    .find(|turn| attempt_turn_id.is_some() && text(turn, "id") == attempt_turn_id)
            });
        let Some(turn) =
            turn.filter(|turn| text(turn, "providerThreadId") == Some(provider_thread_id))
        else {
            return Ok(Err(format!(
                "Provider turn for rollback target {checkpoint_id} is unavailable on provider thread {provider_thread_id}."
            )));
        };
        let message = match &target_attempt {
            Some((_, _, run_id)) => record(
                transaction,
                "SELECT message.payload_json FROM orchestration_v2_projection_messages AS message \
                 JOIN orchestration_v2_projection_runs AS run \
                   ON message.message_id = json_extract(run.payload_json, '$.userMessageId') \
                 WHERE run.thread_id = ?1 AND run.run_id = ?2 AND message.thread_id = ?1",
                [thread_id, run_id.as_str()],
            )?,
            None => None,
        };
        let mut target = json!({
            "type": "provider_turn",
            "checkpointId": checkpoint_id,
            "appRunOrdinal": target_ordinal,
            "providerTurn": turn,
        });
        if let Some(message) = message {
            target["message"] = json!({
                "role": message["role"],
                "text": message["text"],
                "attachments": message["attachments"],
            });
        }
        target
    };
    // Upstream makes a worktree its storage cleanup removed again first; own mode does not port
    // storage cleanup, so only a worktree removed by hand is gone.
    if restore_files
        && let Some(worktree) = thread.text("worktreePath")
        && !std::path::Path::new(worktree).join(".git").exists()
    {
        return Ok(Err(format!("The worktree {worktree} is gone.")));
    }
    if restore_files
        && !restore_isolated(
            transaction,
            &thread,
            text(&scope, "cwd").unwrap_or_default(),
        )?
    {
        return Ok(Err(SHARED_WORKSPACE_RESTORE_MESSAGE.to_owned()));
    }
    // A rewind with nothing to restore is refused before the conversation changes.
    let restore = (restore_files && status == "ready").then(|| checkpoint.clone());
    if restore_files && restore.is_none() {
        return invalid();
    }
    let provider_thread_turns = provider_turns
        .into_iter()
        .filter(|turn| {
            text(turn, "providerThreadId") == Some(provider_thread_id)
                && text(turn, "runAttemptId").is_none_or(|id| !rolled_back.iter().any(|r| r == id))
        })
        .collect();
    let runtime_policy = json!({
        "runtimeMode": thread.get("runtimeMode"),
        "interactionMode": thread.get("interactionMode"),
        "cwd": scope["cwd"],
    });
    Ok(Ok(Some(Context {
        instance_id: model_selection["instanceId"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        provider_thread,
        model_selection,
        runtime_policy,
        scope,
        target,
        runs,
        root_nodes,
        provider_thread_turns,
        stale,
        target_ordinal,
        restore,
    })))
}

impl Turns {
    /// The `provider-thread.rollback` effect (`CheckpointRollbackService.execute`). `Err` says
    /// why the rollback did not happen.
    pub async fn rollback(
        self: &Arc<Self>,
        thread_id: &str,
        request: &Value,
    ) -> Result<(), Failed> {
        let db = self.db.clone();
        let (thread, input) = (thread_id.to_owned(), request.clone());
        let context = tokio::task::spawn_blocking(move || {
            db.read(|transaction| read(transaction, &thread, &input))
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())??;
        let Some(context) = context else {
            return Ok(());
        };
        let Some(bridge) = self.bridge().cloned() else {
            return Err(String::from("The provider bridge is not running.").into());
        };
        let session = self
            .session(
                &bridge,
                thread_id,
                &context.provider_thread,
                &context.instance_id,
                &context.model_selection,
                &context.runtime_policy,
            )
            .await?;
        let rolled = if context.runs.is_empty() {
            Ok(context.provider_thread.clone())
        } else {
            bridge
                .request(
                    "thread.rollback",
                    json!({
                        "sessionId": session.id,
                        "input": {
                            "providerThread": context.provider_thread,
                            "target": context.target,
                            "providerThreadTurns": context.provider_thread_turns,
                        },
                    }),
                )
                .await
                .map(|snapshot| {
                    snapshot["providerThread"]
                        .as_object()
                        .cloned()
                        .unwrap_or_default()
                })
                .map_err(|error| error.to_string())
        };
        if !session.busy.load(std::sync::atomic::Ordering::SeqCst) {
            self.mark_idle(thread_id, &session);
        }
        let mut provider_thread = rolled?;
        if let Some(checkpoint) = &context.restore {
            let restored = bridge
                .request(
                    "checkpoints.restore",
                    json!({
                        "targets": [{ "scope": context.scope, "checkpoint": checkpoint }],
                        "scopes": [context.scope],
                    }),
                )
                .await
                .map_err(|error| error.to_string())?;
            if restored["restored"] != true {
                return Err(Failed {
                    cause: restored["cause"]
                        .as_str()
                        .unwrap_or("the restore failed")
                        .to_owned(),
                    message: restored["message"]
                        .as_str()
                        .unwrap_or(ROLLBACK_FAILED_MESSAGE)
                        .to_owned(),
                });
            }
        }
        let scoped: Vec<&Record> = context
            .stale
            .iter()
            .filter(|stale| text(stale, "scopeId") == text(&context.scope, "id"))
            .collect();
        if !scoped.is_empty() {
            bridge
                .request(
                    "checkpoints.deleteStaleRefs",
                    json!({ "scope": context.scope, "checkpoints": scoped }),
                )
                .await
                .map_err(|error| error.to_string())?;
        }

        let now = iso(Timestamp::now().as_millisecond());
        provider_thread.insert(
            "lastRunOrdinal".into(),
            match context.target_ordinal {
                0 => Value::Null,
                ordinal => json!(ordinal),
            },
        );
        provider_thread.insert("updatedAt".into(), json!(now));
        let source = &context.provider_thread;
        let mut events = vec![Domain {
            kind: "provider-thread.updated",
            thread_id: thread_id.to_owned(),
            driver: text(source, "driver").map(str::to_owned),
            provider_instance_id: text(source, "providerInstanceId").map(str::to_owned),
            occurred_at: now.clone(),
            payload: provider_thread,
            ..Domain::default()
        }];
        for stale in &context.stale {
            let mut payload = stale.clone();
            payload.insert("status".into(), json!("stale"));
            events.push(Domain {
                kind: "checkpoint.captured",
                thread_id: thread_id.to_owned(),
                run_id: text(stale, "runId").map(str::to_owned),
                node_id: text(stale, "nodeId").map(str::to_owned),
                provider_instance_id: text(source, "providerInstanceId").map(str::to_owned),
                occurred_at: now.clone(),
                payload,
                ..Domain::default()
            });
        }
        let rolled_back = |record: &Record| {
            let mut payload = record.clone();
            payload.insert("status".into(), json!("rolled_back"));
            payload.insert("completedAt".into(), json!(now));
            payload
        };
        for run in &context.runs {
            let root = context
                .root_nodes
                .iter()
                .find(|node| text(node, "id") == text(run, "rootNodeId"));
            let scoped = |kind, payload| Domain {
                kind,
                thread_id: thread_id.to_owned(),
                run_id: text(run, "id").map(str::to_owned),
                node_id: root.and_then(|root| text(root, "id")).map(str::to_owned),
                provider_instance_id: text(run, "providerInstanceId").map(str::to_owned),
                occurred_at: now.clone(),
                payload,
                ..Domain::default()
            };
            events.push(scoped("run.updated", rolled_back(run)));
            if let Some(root) = root {
                events.push(scoped("node.updated", rolled_back(root)));
            }
        }
        let writers = vec![Writer::default(); events.len()];
        let db = self.db.clone();
        tokio::task::spawn_blocking(move || {
            db.write(|transaction| {
                let mut batch = Batch::default();
                write_events(transaction, &mut batch, &mut events, &writers)?;
                batch.finish(transaction)
            })
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error: rusqlite::Error| error.to_string().into())
    }
}
