//! What the thread commands read besides the thread itself: its runs, runtime requests, provider
//! sessions, delegated tasks and the like, from the projection tables, as much of each as the
//! decisions own mode makes read (`ProjectionStoreV2.getThreadRecords`).

use rusqlite::{OptionalExtension, Transaction};

/// A run, as much as the decisions read.
#[derive(Debug, Clone)]
pub struct Run {
    pub id: String,
    pub ordinal: i64,
    pub status: String,
    pub user_message_id: Option<String>,
    pub delegated_completion: bool,
}

/// `isActiveRun`'s complement: a run that ended.
pub fn is_terminal(status: &str) -> bool {
    matches!(
        status,
        "completed" | "failed" | "cancelled" | "interrupted" | "rolled_back"
    )
}

/// A pending runtime request.
#[derive(Debug, Clone)]
pub struct Request {
    pub kind: String,
    pub capability: Option<String>,
}

/// A thread's records for the decisions.
#[derive(Debug, Default)]
pub struct Work {
    pub runs: Vec<Run>,
    pub pending_requests: Vec<Request>,
    /// Provider sessions bound to the thread that are not `stopped` or `error`.
    pub live_sessions: usize,
    /// Provider sessions bound to the thread that are not `stopped`.
    pub unstopped_sessions: usize,
    /// App-owned delegated tasks whose child thread still works.
    pub running_delegated_tasks: bool,
    /// App-owned delegated tasks that belong to a run, whose cohort a delete or archive disposes.
    pub cohort_tasks: bool,
    /// Link requests still waiting for an answer.
    pub pending_link_requests: bool,
    /// Turn items and provider threads that can hold background work.
    pub background_work: bool,
}

impl Work {
    pub fn latest_run(&self) -> Option<&Run> {
        self.runs.iter().max_by_key(|run| run.ordinal)
    }

    /// `threadHasUnfinishedWork`.
    pub fn unfinished(&self) -> bool {
        self.runs.iter().any(|run| !is_terminal(&run.status)) || !self.pending_requests.is_empty()
    }

    /// Runs with a delegated completion cohort.
    pub fn cohorts(&self) -> bool {
        self.cohort_tasks || self.runs.iter().any(|run| run.delegated_completion)
    }
}

fn exists(transaction: &Transaction<'_>, sql: &str, thread_id: &str) -> rusqlite::Result<bool> {
    Ok(transaction
        .prepare_cached(sql)?
        .query_row([thread_id], |_| Ok(()))
        .optional()?
        .is_some())
}

fn count(transaction: &Transaction<'_>, sql: &str, thread_id: &str) -> rusqlite::Result<usize> {
    transaction
        .prepare_cached(sql)?
        .query_row([thread_id], |row| row.get::<_, i64>(0))
        .map(|count| count as usize)
}

pub fn read(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<Work> {
    let runs = transaction
        .prepare_cached(
            "SELECT run_id, ordinal, status, json_extract(payload_json, '$.userMessageId'), \
             json_type(payload_json, '$.delegatedCompletion') IS NOT NULL \
             FROM orchestration_v2_projection_runs WHERE thread_id = ?1 ORDER BY ordinal ASC",
        )?
        .query_map([thread_id], |row| {
            Ok(Run {
                id: row.get(0)?,
                ordinal: row.get(1)?,
                status: row.get(2)?,
                user_message_id: row.get(3)?,
                delegated_completion: row.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let pending_requests = transaction
        .prepare_cached(
            "SELECT kind, json_extract(payload_json, '$.responseCapability.type') \
             FROM orchestration_v2_projection_runtime_requests \
             WHERE thread_id = ?1 AND status = 'pending'",
        )?
        .query_map([thread_id], |row| {
            Ok(Request {
                kind: row.get(0)?,
                capability: row.get(1)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let sessions = |filter: &str| {
        format!(
            "SELECT COUNT(*) FROM orchestration_v2_projection_provider_sessions AS sessions \
             INNER JOIN orchestration_v2_projection_provider_session_bindings AS bindings \
             ON bindings.provider_session_id = sessions.provider_session_id \
             WHERE bindings.thread_id = ?1 AND {filter}"
        )
    };
    Ok(Work {
        runs,
        pending_requests,
        live_sessions: count(
            transaction,
            &sessions("sessions.status NOT IN ('stopped', 'error')"),
            thread_id,
        )?,
        unstopped_sessions: count(
            transaction,
            &sessions("sessions.status <> 'stopped'"),
            thread_id,
        )?,
        running_delegated_tasks: exists(
            transaction,
            "SELECT 1 FROM orchestration_v2_projection_subagents WHERE thread_id = ?1 \
             AND origin = 'app_owned' AND child_thread_id IS NOT NULL \
             AND status IN ('pending', 'running', 'waiting') LIMIT 1",
            thread_id,
        )?,
        cohort_tasks: exists(
            transaction,
            "SELECT 1 FROM orchestration_v2_projection_subagents WHERE thread_id = ?1 \
             AND origin = 'app_owned' AND run_id IS NOT NULL LIMIT 1",
            thread_id,
        )?,
        pending_link_requests: exists(
            transaction,
            "SELECT 1 FROM orchestration_v2_projection_turn_items WHERE thread_id = ?1 \
             AND type = 'link_request' AND status = 'waiting' LIMIT 1",
            thread_id,
        )?,
        background_work: exists(
            transaction,
            "SELECT 1 FROM orchestration_v2_projection_turn_items WHERE thread_id = ?1 \
             AND type IN ('command_execution', 'dynamic_tool', 'subagent') \
             AND status IN ('pending', 'running', 'waiting') \
             UNION ALL SELECT 1 FROM orchestration_v2_projection_provider_threads \
             WHERE thread_id = ?1 AND json_array_length(payload_json, '$.pendingBackgroundTasks') > 0 \
             LIMIT 1",
            thread_id,
        )?,
    })
}

/// A queued run's message, as the settle and snooze decisions read it.
#[derive(Debug, Clone)]
pub struct QueuedMessage {
    pub user: bool,
    pub created_by_user: bool,
    /// `notification`, `delegatedCompletion` or `scheduledTaskId` is set.
    pub automatic: bool,
}

pub fn message(
    transaction: &Transaction<'_>,
    thread_id: &str,
    message_id: &str,
) -> rusqlite::Result<Option<QueuedMessage>> {
    transaction
        .prepare_cached(
            "SELECT role, json_extract(payload_json, '$.createdBy'), \
             json_type(payload_json, '$.notification') IS NOT NULL \
               OR json_type(payload_json, '$.delegatedCompletion') IS NOT NULL \
               OR json_type(payload_json, '$.scheduledTaskId') IS NOT NULL \
             FROM orchestration_v2_projection_messages WHERE thread_id = ?1 AND message_id = ?2",
        )?
        .query_row([thread_id, message_id], |row| {
            Ok(QueuedMessage {
                user: row.get::<_, String>(0)? == "user",
                created_by_user: row.get::<_, Option<String>>(1)?.as_deref() == Some("user"),
                automatic: row.get(2)?,
            })
        })
        .optional()
}

/// `liveSideChatIds`: side chats forked from the thread that are not deleted.
pub fn live_side_chats(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<bool> {
    exists(
        transaction,
        "SELECT 1 FROM orchestration_v2_projection_context_transfers AS transfer \
         JOIN orchestration_v2_projection_threads AS child \
           ON child.thread_id = transfer.target_thread_id \
         WHERE transfer.source_thread_id = ?1 AND transfer.type = 'fork' \
           AND json_extract(child.payload_json, '$.lineage.sideChat') = 1 \
           AND child.deleted_at IS NULL LIMIT 1",
        thread_id,
    )
}

/// Whether deleting the thread would remove attachment files: messages with attachments,
/// files a guest left waiting, or a run fork that may release its deleted source's files.
pub fn may_hold_attachments(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<bool> {
    exists(
        transaction,
        "SELECT 1 FROM orchestration_v2_projection_messages WHERE thread_id = ?1 \
           AND json_array_length(payload_json, '$.attachments') > 0 \
         UNION ALL SELECT 1 FROM orchestration_v2_projection_threads WHERE thread_id = ?1 \
           AND (json_type(payload_json, '$.guestShare') = 'object' \
             OR json_extract(payload_json, '$.forkedFrom.type') = 'run') \
         LIMIT 1",
        thread_id,
    )
}

/// `ensureProjectionTranscript` would import a V1 transcript first.
pub fn import_pending(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<bool> {
    exists(
        transaction,
        "SELECT 1 FROM orchestration_v2_legacy_imports \
         WHERE thread_id = ?1 AND transcript_imported_at IS NULL",
        thread_id,
    )
}

/// `eventStore.latestSequence({ threadId })`: the thread's last event, or 0.
pub fn latest_sequence(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<i64> {
    transaction
        .prepare_cached(
            "SELECT COALESCE(MAX(sequence), 0) FROM orchestration_events \
             INDEXED BY idx_orchestration_events_agent_stream_sequence \
             WHERE application_event_version = 2 AND aggregate_kind = 'thread' \
               AND stream_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))
}
