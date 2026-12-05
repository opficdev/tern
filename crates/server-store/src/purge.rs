//! `purgeDeletedThread` (`orchestration-v2/ProjectionMaintenance.ts`): after a delete, the
//! thread's content goes, its events shrink to the tombstone a resuming client still replays,
//! and its title becomes "Deleted thread".
//!
//! Upstream commits each statement on its own so a huge thread never holds the writer; own
//! mode runs them in one transaction, which ends in the same rows. Every statement checks again
//! that the thread is still deleted, as upstream's do.

use rusqlite::{Transaction, params};

use tern_server_wire::time::iso;

/// `DELETED_THREAD_TITLE`.
pub const DELETED_THREAD_TITLE: &str = "Deleted thread";

/// `DELETED_THREAD_CONTENT_TABLES`.
const CONTENT_TABLES: &[&str] = &[
    "orchestration_v2_turn_item_positions",
    "orchestration_v2_projection_turn_items",
    "orchestration_v2_projection_messages",
    "orchestration_v2_projection_nodes",
    "orchestration_v2_projection_runs",
    "orchestration_v2_projection_subagents",
    "orchestration_v2_projection_context_handoffs",
    "orchestration_v2_projection_runtime_requests",
    "orchestration_v2_projection_plans",
    "mcp_app_model_context",
    "projection_thread_messages",
];

/// `purgeableThreads`: the candidates (`?1`, the deleted thread, and the deleted run-fork sources
/// it was the last to show; or every deleted thread for the sweep) unless a live thread still
/// shows them or an earlier effect still reads them.
const PURGEABLE: &str = "
    WITH RECURSIVE shown(thread_id) AS (
      SELECT thread_id FROM orchestration_v2_projection_threads WHERE deleted_at IS NULL
      UNION
      SELECT transfer.source_thread_id
      FROM orchestration_v2_projection_context_transfers AS transfer
      JOIN orchestration_v2_projection_threads AS target
        ON target.thread_id = transfer.target_thread_id
      WHERE transfer.type = 'merge_back' AND transfer.status = 'pending'
        AND target.deleted_at IS NULL
      UNION
      SELECT json_extract(fork.payload_json, '$.forkedFrom.threadId')
      FROM shown
      JOIN orchestration_v2_projection_threads AS fork ON fork.thread_id = shown.thread_id
      WHERE json_extract(fork.payload_json, '$.forkedFrom.type') = 'run'
    ),
    candidate(thread_id) AS ({candidate})
    SELECT thread.thread_id
    FROM candidate
    JOIN orchestration_v2_projection_threads AS thread ON thread.thread_id = candidate.thread_id
    WHERE thread.deleted_at IS NOT NULL
      AND thread.thread_id NOT IN (SELECT thread_id FROM shown WHERE thread_id IS NOT NULL)
      AND NOT EXISTS (
        SELECT 1 FROM orchestration_v2_effect_outbox AS effect
        WHERE effect.thread_id = thread.thread_id
          AND effect.status IN ('pending', 'running')
          AND effect.effect_type NOT IN ('thread-content.purge', 'thread-title.generate')
      )
      AND NOT EXISTS (
        SELECT 1 FROM orchestration_v2_projection_subagents AS task
        JOIN orchestration_v2_projection_threads AS parent ON parent.thread_id = task.thread_id
        WHERE task.child_thread_id = thread.thread_id
          AND task.status IN ('idle', 'pending', 'running', 'waiting')
          AND parent.deleted_at IS NULL
      )
      {sweep}";

/// The candidates after one delete.
const AFTER_DELETE: &str = "
      SELECT ?1
      UNION
      SELECT json_extract(fork.payload_json, '$.forkedFrom.threadId')
      FROM candidate
      JOIN orchestration_v2_projection_threads AS fork
        ON fork.thread_id = candidate.thread_id
      WHERE json_extract(fork.payload_json, '$.forkedFrom.type') = 'run'";

/// The sweep's candidates: every deleted thread with something left to purge.
const SWEEP_CANDIDATES: &str =
    "SELECT thread_id FROM orchestration_v2_projection_threads WHERE deleted_at IS NOT NULL";

/// The sweep takes only threads with something left: the delete's own purge always runs.
fn sweep_left() -> String {
    let tables = CONTENT_TABLES
        .iter()
        .map(|table| {
            format!("OR EXISTS (SELECT 1 FROM {table} WHERE thread_id = thread.thread_id)")
        })
        .collect::<Vec<_>>()
        .join("\n        ");
    format!(
        "AND (thread.title <> '{DELETED_THREAD_TITLE}'
        OR EXISTS (
          SELECT 1 FROM orchestration_events
            INDEXED BY idx_orchestration_events_agent_stream_sequence
          WHERE application_event_version = 2
            AND aggregate_kind = 'thread'
            AND stream_id = thread.thread_id
            AND event_type IN ('thread.created', 'thread.deleted')
            AND json_extract(payload_json, '$.title') IS NOT '{DELETED_THREAD_TITLE}')
        OR json_type(thread.payload_json, '$.guestShare') IS NOT NULL
        OR EXISTS (
          SELECT 1 FROM orchestration_events
            INDEXED BY idx_orchestration_events_agent_stream_sequence
          WHERE application_event_version = 2
            AND aggregate_kind = 'thread'
            AND stream_id = thread.thread_id
            AND event_type NOT IN ('thread.created', 'thread.deleted')
            AND NOT (event_type = 'run.updated'
              AND json_extract(payload_json, '$.status') = 'running'))
        OR EXISTS (
          SELECT 1 FROM orchestration_v2_effect_outbox AS effect
          WHERE effect.thread_id = thread.thread_id
            AND effect.effect_type <> 'thread-content.purge'
            AND (effect.status IN ('succeeded', 'cancelled')
              OR (effect.status = 'failed' AND effect.last_error IS NOT NULL)))
        {tables})"
    )
}

pub fn purge_deleted_thread(transaction: &Transaction<'_>, deleted: &str) -> rusqlite::Result<()> {
    let query = PURGEABLE
        .replace("{candidate}", AFTER_DELETE)
        .replace("{sweep}", "");
    let threads: Vec<String> = transaction
        .prepare(&query)?
        .query_map([deleted], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let now = iso(jiff::Timestamp::now().as_millisecond());
    for thread_id in threads {
        purge(transaction, &thread_id, &now)?;
    }
    Ok(())
}

/// The sweep `pruneEventStore` starts with (`purgeThreads(undefined)`): the deleted threads that
/// still hold something to purge, such as one deleted before purging existed or a purge a crash
/// cut short.
pub fn purgeable_threads(transaction: &Transaction<'_>) -> rusqlite::Result<Vec<String>> {
    let query = PURGEABLE
        .replace("{candidate}", SWEEP_CANDIDATES)
        .replace("{sweep}", &sweep_left());
    transaction
        .prepare(&query)?
        .query_map([], |row| row.get(0))?
        .collect()
}

/// Purges one thread from the sweep, if it is still deleted, and counts the rows it changed.
pub fn purge_swept(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<usize> {
    let before = transaction.total_changes();
    purge(
        transaction,
        thread_id,
        &iso(jiff::Timestamp::now().as_millisecond()),
    )?;
    Ok(usize::try_from(transaction.total_changes() - before).unwrap_or_default())
}

fn purge(transaction: &Transaction<'_>, thread_id: &str, now: &str) -> rusqlite::Result<()> {
    let still_deleted = "EXISTS (SELECT 1 FROM orchestration_v2_projection_threads \
                         WHERE thread_id = ?1 AND deleted_at IS NOT NULL)";
    let tombstone = "(SELECT json_remove(json_set(payload_json, '$.title', ?2), '$.guestShare') \
                     FROM orchestration_v2_projection_threads WHERE thread_id = ?1)";
    transaction.execute(
        &format!(
            "UPDATE orchestration_events \
             SET payload_json = json_remove(json_set(payload_json, '$.title', ?2), '$.guestShare') \
             WHERE application_event_version = 2 AND aggregate_kind = 'thread' AND stream_id = ?1 \
               AND event_type IN ('thread.created', 'thread.deleted') AND {still_deleted}"
        ),
        params![thread_id, DELETED_THREAD_TITLE],
    )?;
    transaction.execute(
        &format!(
            "UPDATE orchestration_events \
             SET event_type = 'thread.deleted', payload_json = {tombstone}, metadata_json = '{{}}' \
             WHERE sequence = (SELECT MAX(sequence) FROM orchestration_events \
                 WHERE application_event_version = 2 AND aggregate_kind = 'thread' AND stream_id = ?1) \
               AND event_type NOT IN ('thread.created', 'thread.deleted') \
               AND NOT (event_type = 'run.updated' AND json_extract(payload_json, '$.status') = 'running') \
               AND {still_deleted}"
        ),
        params![thread_id, DELETED_THREAD_TITLE],
    )?;
    for table in CONTENT_TABLES {
        transaction.execute(
            &format!("DELETE FROM {table} WHERE thread_id = ?1 AND {still_deleted}"),
            [thread_id],
        )?;
    }
    transaction.execute(
        &format!(
            "DELETE FROM orchestration_events WHERE sequence IN ( \
               SELECT sequence FROM orchestration_events \
                 INDEXED BY idx_orchestration_events_agent_stream_sequence \
               WHERE application_event_version = 2 AND aggregate_kind = 'thread' AND stream_id = ?1 \
                 AND event_type NOT IN ('thread.created', 'thread.deleted') \
                 AND NOT (event_type = 'run.updated' AND json_extract(payload_json, '$.status') = 'running') \
                 AND sequence < (SELECT MAX(sequence) FROM orchestration_events \
                   WHERE application_event_version = 2 AND aggregate_kind = 'thread' AND stream_id = ?1)) \
             AND {still_deleted}"
        ),
        [thread_id],
    )?;
    transaction.execute(
        &format!(
            "DELETE FROM orchestration_v2_effect_outbox \
             WHERE thread_id = ?1 AND status IN ('succeeded', 'cancelled') AND {still_deleted}"
        ),
        [thread_id],
    )?;
    transaction.execute(
        &format!(
            "UPDATE orchestration_v2_effect_outbox SET payload_json = CASE \
               WHEN json_type(payload_json, '$.title') = 'text' \
                 THEN json_set(payload_json, '$.title', ?2) \
               ELSE json_remove(payload_json, '$.feedback', '$.answers') END, \
             last_error = NULL \
             WHERE thread_id = ?1 AND status = 'failed' AND {still_deleted}"
        ),
        params![thread_id, DELETED_THREAD_TITLE],
    )?;
    transaction.execute(
        &format!(
            "UPDATE orchestration_v2_legacy_imports SET transcript_imported_at = ?2 \
             WHERE thread_id = ?1 AND transcript_imported_at IS NULL AND {still_deleted}"
        ),
        params![thread_id, now],
    )?;
    transaction.execute(
        &format!(
            "UPDATE projection_threads SET title = ?2 WHERE thread_id = ?1 AND {still_deleted}"
        ),
        params![thread_id, DELETED_THREAD_TITLE],
    )?;
    transaction.execute(
        &format!(
            "UPDATE orchestration_v2_projection_threads SET title = ?2, payload_json = {tombstone} \
             WHERE thread_id = ?1 AND deleted_at IS NOT NULL"
        ),
        params![thread_id, DELETED_THREAD_TITLE],
    )?;
    Ok(())
}
