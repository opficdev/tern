//! A thread's stored events as `subscribeThread` sends them: read from `orchestration_events`
//! as `OrchestrationEventStore` reads them (`readAgentEvents`, `getAgentReplayStats`,
//! `latestAgentSequence`, `prunedThroughSequence`), with prompts restored from their anchors,
//! and projected for the wire (`projectDomainEventForWire`).

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value};

use super::js;
use super::wire;

/// `THREAD_RESUME_MAX_REPLAY_EVENTS`.
pub const MAX_REPLAY_EVENTS: i64 = 128;
/// `THREAD_RESUME_MAX_REPLAY_ENCODED_BYTES` and `THREAD_RESUME_MAX_RAW_PAYLOAD_BYTES`.
pub const MAX_REPLAY_BYTES: i64 = 1_048_576;
/// `READ_PAGE_SIZE`.
const PAGE: i64 = 500;

/// The event types `OrchestrationV2DomainEvent` knows; a replay skips the rest.
const KNOWN_TYPES: &[&str] = &[
    "thread.created",
    "thread.archived",
    "thread.unarchived",
    "thread.deleted",
    "thread.settled",
    "thread.unsettled",
    "thread.snoozed",
    "thread.unsnoozed",
    "thread.pinned",
    "thread.auto-settle-set",
    "thread.unpinned",
    "thread.pin-reordered",
    "thread.active-reordered",
    "thread.tags-updated",
    "thread.tool-overrides-updated",
    "thread.visited",
    "thread.marked-unread",
    "thread.metadata-updated",
    "thread.pull-request-synced",
    "thread.issue-synced",
    "thread.runtime-mode-updated",
    "thread.interaction-mode-updated",
    "thread.model-selection-updated",
    "thread.provider-switched",
    "thread.guest-share-updated",
    "thread.pull-request-link-updated",
    "thread.visit-recorded",
    "run.created",
    "run.updated",
    "run.background-work-cancelled",
    "run.output-submitted",
    "run-attempt.created",
    "run-attempt.updated",
    "node.updated",
    "subagent.updated",
    "provider-session.attached",
    "provider-session.updated",
    "provider-session.detached",
    "provider-thread.updated",
    "provider-turn.updated",
    "runtime-request.updated",
    "message.updated",
    "turn-item.updated",
    "plan.updated",
    "checkpoint-scope.created",
    "checkpoint.captured",
    "checkpoint.rollback-requested",
    "context-handoff.updated",
    "context-transfer.created",
    "context-transfer.updated",
];

/// The fields `metadataForV2Event` keeps beside the payload, in the event schema's order.
const METADATA_FIELDS: &[&str] = &[
    "runId",
    "nodeId",
    "driver",
    "providerInstanceId",
    "rawEventId",
];

/// One event as the stream sends it: `{ kind: "event", sequence, event }`, with keys upstream
/// set to `undefined` still marked (`js::to_wire` sends them).
#[derive(Debug, Clone)]
pub struct Event {
    pub sequence: i64,
    pub thread_id: String,
    pub run_id: Option<String>,
    pub kind: String,
    pub item: Value,
}

/// The time as `toISOString` writes it.
fn iso(text: &str) -> String {
    text.parse::<jiff::Timestamp>()
        .map(|time| time.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .unwrap_or_else(|_| text.to_owned())
}

/// A stored row as a wire event, or `None` for a type a replay skips.
fn event(
    sequence: i64,
    event_id: String,
    thread_id: String,
    kind: String,
    occurred_at: &str,
    payload: &str,
    metadata: &str,
) -> Option<Event> {
    if !KNOWN_TYPES.contains(&kind.as_str()) {
        return None;
    }
    let payload: Value = serde_json::from_str(payload).ok()?;
    let metadata: Map<String, Value> = js::parse_object(metadata).unwrap_or_default();
    let mut event = Map::new();
    event.insert("id".into(), Value::String(event_id));
    event.insert("threadId".into(), Value::String(thread_id.clone()));
    for key in METADATA_FIELDS {
        if let Some(value) = metadata.get(*key).filter(|value| !value.is_null()) {
            event.insert((*key).to_owned(), value.clone());
        }
    }
    let run_id = metadata
        .get("runId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    event.insert("occurredAt".into(), Value::String(iso(occurred_at)));
    event.insert("type".into(), Value::String(kind.clone()));
    let payload = wire::decode_defaults(&kind, payload);
    event.insert(
        "payload".into(),
        wire::project_event_payload(&kind, payload),
    );
    let mut item = Map::new();
    item.insert("kind".into(), "event".into());
    item.insert("sequence".into(), sequence.into());
    item.insert("event".into(), Value::Object(event));
    let item = Value::Object(item);
    Some(Event {
        sequence,
        thread_id,
        run_id,
        kind,
        item,
    })
}

/// The payload a stored row reads as: a subagent prompt stored once, at its anchor, put back.
const RESTORED_PAYLOAD: &str = "CASE
    WHEN orchestration_events.event_type IN ('subagent.updated', 'turn-item.updated')
      AND json_type(orchestration_events.payload_json, '$.promptSequence') = 'integer'
    THEN json_set(
      json_remove(orchestration_events.payload_json, '$.promptSequence'),
      '$.prompt',
      (SELECT json_extract(anchor.payload_json, '$.prompt')
       FROM orchestration_events AS anchor
       WHERE anchor.sequence = json_extract(orchestration_events.payload_json, '$.promptSequence'))
    )
    ELSE orchestration_events.payload_json
  END";

/// The thread's events after `after` through `through`, at most `limit` rows read, oldest
/// first, as `readAgentEvents` pages through them, and the last row's sequence, which a type
/// the replay skips still advances.
pub fn read(
    transaction: &Transaction<'_>,
    thread_id: &str,
    after: i64,
    through: i64,
    limit: i64,
) -> rusqlite::Result<(Vec<Event>, i64)> {
    let sql = format!(
        "SELECT sequence, event_id, stream_id, event_type, occurred_at,
        {RESTORED_PAYLOAD} AS payload_json, metadata_json
      FROM orchestration_events
      WHERE sequence > ?1
        AND sequence <= ?2
        AND (application_event_version = 2 AND aggregate_kind = 'thread')
        AND stream_id = ?3
      ORDER BY sequence ASC
      LIMIT ?4"
    );
    let mut statement = transaction.prepare_cached(&sql)?;
    let mut events = Vec::new();
    let mut cursor = after;
    let mut remaining = limit;
    while remaining > 0 {
        let page = remaining.min(PAGE);
        let rows: Vec<(i64, String, String, String, String, String, String)> = statement
            .query_map(rusqlite::params![cursor, through, thread_id, page], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let count = rows.len() as i64;
        let last = rows.last().map(|row| row.0);
        for (sequence, id, thread, kind, occurred_at, payload, metadata) in rows {
            events.extend(event(
                sequence,
                id,
                thread,
                kind,
                &occurred_at,
                &payload,
                &metadata,
            ));
        }
        remaining -= count;
        if let Some(last) = last {
            cursor = last;
        }
        match last {
            Some(last) if count == page && last < through => {}
            _ => break,
        }
    }
    Ok((events, cursor))
}

/// `latestAgentSequence` for one thread.
pub fn latest_sequence(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<i64> {
    transaction
        .prepare_cached(
            "SELECT MAX(sequence) AS sequence
      FROM orchestration_events INDEXED BY idx_orchestration_events_agent_stream_sequence
      WHERE application_event_version = 2
        AND aggregate_kind = 'thread'
        AND stream_id = ?1",
        )?
        .query_row([thread_id], |row| row.get::<_, Option<i64>>(0))
        .map(Option::unwrap_or_default)
}

/// `prunedThroughSequence`.
pub fn pruned_through(transaction: &Transaction<'_>) -> rusqlite::Result<i64> {
    transaction
        .prepare_cached(
            "SELECT last_sequence FROM orchestration_v2_projection_metadata
    WHERE projection_name = 'event-log-pruned-through'",
        )?
        .query_row([], |row| row.get::<_, i64>(0))
        .optional()
        .map(Option::unwrap_or_default)
}

/// `getAgentReplayStats`.
pub struct ReplayStats {
    pub event_count: i64,
    pub raw_payload_bytes: i64,
    pub has_create_event: bool,
}

pub fn replay_stats(
    transaction: &Transaction<'_>,
    thread_id: &str,
    after: i64,
    through: i64,
) -> rusqlite::Result<ReplayStats> {
    let sql = format!(
        "SELECT
        COUNT(*) AS \"eventCount\",
        COALESCE(SUM(octet_length(payload_json)), 0) AS \"rawPayloadBytes\",
        COALESCE(MAX(event_type = 'thread.created'), 0) AS \"hasCreateEvent\"
      FROM (
        SELECT {RESTORED_PAYLOAD} AS payload_json, event_type
        FROM orchestration_events
        WHERE aggregate_kind = 'thread'
          AND stream_id = ?1
          AND application_event_version = 2
          AND sequence > ?2
          AND sequence <= ?3
        ORDER BY sequence ASC
        LIMIT ?4
      )"
    );
    transaction.prepare_cached(&sql)?.query_row(
        rusqlite::params![thread_id, after, through, MAX_REPLAY_EVENTS + 1],
        |row| {
            Ok(ReplayStats {
                event_count: row.get(0)?,
                raw_payload_bytes: row.get(1)?,
                has_create_event: row.get::<_, i64>(2)? != 0,
            })
        },
    )
}

/// Whether the thread has a shell, as `getThreadShell` finds one: a thread row not deleted.
pub fn has_shell(transaction: &Transaction<'_>, thread_id: &str) -> rusqlite::Result<bool> {
    transaction
        .prepare_cached(
            "SELECT 1 FROM orchestration_v2_projection_threads \
             WHERE thread_id = ?1 AND deleted_at IS NULL",
        )?
        .query_row([thread_id], |_| Ok(()))
        .optional()
        .map(|row| row.is_some())
}

/// `coalescibleUpdateKey`: streaming updates that replace the whole entity they name.
fn coalescible_key(event: &Event) -> Option<String> {
    let payload = &event.item["event"]["payload"];
    let prefix = format!(
        "{}\u{0}{}\u{0}{}",
        event.thread_id,
        event.run_id.as_deref().unwrap_or(""),
        event.kind
    );
    let text = |key: &str| payload.get(key).and_then(Value::as_str);
    let streaming = payload.get("streaming") == Some(&Value::Bool(true));
    match event.kind.as_str() {
        "message.updated" => (text("role") == Some("assistant") && streaming)
            .then(|| format!("{prefix}\u{0}{}", text("id").unwrap_or_default())),
        "turn-item.updated" if text("status") == Some("running") => {
            let kind = text("type").unwrap_or_default();
            let coalesces = match kind {
                "assistant_message" | "reasoning" => streaming,
                "command_execution" | "file_change" | "file_search" | "web_search"
                | "dynamic_tool" => true,
                _ => false,
            };
            coalesces.then(|| format!("{prefix}\u{0}{kind}\u{0}{}", text("id").unwrap_or_default()))
        }
        _ => None,
    }
}

/// `coalesceLiveUpdatedEvents`: each update keeps its place, a later one for the same entity
/// drops it.
pub fn coalesce(events: Vec<Event>) -> Vec<Event> {
    let mut latest: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut pending: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let mut superseded = std::collections::HashSet::new();
    for (index, event) in events.iter().enumerate() {
        let Some(key) = coalescible_key(event) else {
            latest.clear();
            pending.clear();
            continue;
        };
        if pending
            .get(&event.kind)
            .is_some_and(|pending| *pending != key)
        {
            latest.clear();
        }
        pending.insert(event.kind.clone(), key.clone());
        if let Some(previous) = latest.insert(key, index) {
            superseded.insert(previous);
        }
    }
    events
        .into_iter()
        .enumerate()
        .filter(|(index, _)| !superseded.contains(index))
        .map(|(_, event)| event)
        .collect()
}

/// `threadReplayEncodedBytes`: the replay's JSON size, stopping once past the limit.
pub fn encoded_bytes(events: &[Event]) -> i64 {
    let mut total = 0_i64;
    for event in events {
        total += js::json_bytes(&event.item) as i64;
        if total > MAX_REPLAY_BYTES {
            break;
        }
    }
    total
}
