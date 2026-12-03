//! A thread's projection row: `OrchestrationV2AppThreadJson` in `payload_json`, with the columns
//! `ProjectionStoreV2.apply` writes beside it.
//!
//! Commands change a thread as upstream's decider does, by copying the decoded thread and setting
//! fields, and upstream encodes the result with its schema. So Rust keeps the stored payload as a
//! map, changes keys in it, and writes the schema's fields back in the schema's order: optional
//! fields only when set, defaulted ones always. Nested values are kept as stored, which is how
//! upstream's encoder wrote them under the pinned ledger.

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Map, Value};

use crate::orchestration::shell::schemas::opens;
use crate::orchestration::shell::thread::exact_json;

#[derive(Clone, Copy)]
enum Presence {
    Required,
    /// `withDecodingDefault(null)`: a missing key reads as `null`.
    Defaulted,
    Optional,
}

use Presence::{Defaulted, Optional, Required};

/// `OrchestrationV2AppThread`'s fields in order (`OrchestrationV2CreationFields` first).
const FIELDS: &[(&str, Presence)] = &[
    ("createdBy", Required),
    ("creationSource", Required),
    ("id", Required),
    ("projectId", Required),
    ("title", Required),
    ("providerInstanceId", Required),
    ("modelSelection", Required),
    ("runtimeMode", Required),
    ("interactionMode", Required),
    ("branch", Required),
    ("worktreePath", Required),
    ("linkedPullRequest", Optional),
    ("pullRequests", Optional),
    ("branchPullRequest", Optional),
    ("issues", Optional),
    ("activeProviderThreadId", Required),
    ("historyOrigin", Optional),
    ("linkOrigin", Optional),
    ("delegatedFrom", Optional),
    ("workflowRun", Optional),
    ("lineage", Required),
    ("forkedFrom", Required),
    ("createdAt", Required),
    ("updatedAt", Required),
    ("archivedAt", Required),
    ("settledOverride", Defaulted),
    ("settledAt", Defaulted),
    ("unsettledAt", Optional),
    ("snoozedUntil", Optional),
    ("snoozedAt", Optional),
    ("lastSnoozeWakeAt", Optional),
    ("limitRecovery", Optional),
    ("guestShare", Optional),
    ("pinnedAt", Optional),
    ("autoSettleDisabledAt", Optional),
    ("pinOrderKey", Optional),
    ("activeOrderKey", Optional),
    ("tags", Optional),
    ("toolOverrides", Optional),
    ("lastVisitedAt", Defaulted),
    ("opens", Optional),
    ("titleRegeneration", Optional),
    ("lastTitleRegeneration", Optional),
    ("titleRenamed", Optional),
    ("rollbackRequestId", Optional),
    ("rollbackFailure", Optional),
    ("rollbackUnrestored", Optional),
    ("deletedAt", Required),
];

/// `OrchestrationV2AppThread`'s field names in order.
pub fn field_order() -> impl Iterator<Item = &'static str> {
    FIELDS.iter().map(|(key, _)| *key)
}

/// A decoded thread: its fields by key, as the decider reads and sets them.
#[derive(Debug, Clone, PartialEq)]
pub struct Thread(pub Map<String, Value>);

/// Why a stored thread is not changed in Rust: its payload is not one upstream's encoder wrote
/// under the pinned ledger, so Rust could not write it back the same way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreadable;

impl Thread {
    /// Decodes a stored payload, as `decodeThreadPayload` does with what Rust ports.
    pub fn decode(payload: &str) -> Result<Self, Unreadable> {
        let value = exact_json(payload).map_err(|_| Unreadable)?;
        let Value::Object(object) = value else {
            return Err(Unreadable);
        };
        let thread = Self(object);
        // Every required field is there, so encoding cannot fail later.
        thread.encode()?;
        Ok(thread)
    }

    /// The payload upstream's encoder writes for this thread.
    pub fn encode(&self) -> Result<Map<String, Value>, Unreadable> {
        let mut out = Map::new();
        for (key, presence) in FIELDS {
            match (self.0.get(*key), presence) {
                (Some(value), _) if *key == "opens" => {
                    out.insert((*key).to_owned(), opens(value));
                }
                (Some(value), _) => {
                    out.insert((*key).to_owned(), value.clone());
                }
                (None, Defaulted) => {
                    out.insert((*key).to_owned(), Value::Null);
                }
                (None, Optional) => {}
                (None, Required) => return Err(Unreadable),
            }
        }
        Ok(out)
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        self.0.get(key).and_then(Value::as_str)
    }

    /// `thread.key != null`: set and not `null`.
    pub fn has(&self, key: &str) -> bool {
        self.0.get(key).is_some_and(|value| !value.is_null())
    }

    pub fn id(&self) -> &str {
        self.text("id").unwrap_or_default()
    }

    pub fn provider_instance_id(&self) -> Option<&str> {
        self.text("providerInstanceId")
    }

    pub fn set(&mut self, key: &str, value: Value) {
        self.0.insert(key.to_owned(), value);
    }

    pub fn remove(&mut self, key: &str) {
        self.0.shift_remove(key);
    }

    /// A time field as milliseconds, when set.
    pub fn millis(&self, key: &str) -> Option<i64> {
        self.text(key).and_then(parse_millis)
    }

    pub fn deleted(&self) -> bool {
        self.has("deletedAt")
    }

    pub fn archived(&self) -> bool {
        self.has("archivedAt")
    }

    pub fn settled_override(&self) -> Option<&str> {
        self.text("settledOverride")
    }
}

/// `DateTime.make(text)` as milliseconds: an ISO 8601 time. Upstream also takes what
/// `new Date(text)` takes; tern sends ISO times only.
pub fn parse_millis(text: &str) -> Option<i64> {
    text.parse::<Timestamp>()
        .ok()
        .map(|time| time.as_millisecond())
}

/// A time as `toISOString` writes it.
pub fn iso(millis: i64) -> String {
    let time = Timestamp::from_millisecond(millis).unwrap_or(Timestamp::UNIX_EPOCH);
    super::super::projects::format_iso(time)
}

/// `getThread`: the stored thread, deleted ones included. `Err` when its payload cannot be
/// written back exactly.
pub fn read(
    transaction: &Transaction<'_>,
    thread_id: &str,
) -> rusqlite::Result<Option<Result<Thread, Unreadable>>> {
    let payload: Option<String> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))
        .optional()?;
    Ok(payload.map(|payload| Thread::decode(&payload)))
}

/// `ProjectionStoreV2.apply` for a thread event: the row from the encoded payload.
/// A new fork keeps which of its source's runs it inherited, as they were when it forked
/// (`fork_run_ids_json`, which `thread.created` sets).
pub fn record_fork_runs(
    transaction: &Transaction<'_>,
    payload: &Map<String, Value>,
) -> rusqlite::Result<()> {
    let Some(fork) = payload
        .get("forkedFrom")
        .filter(|fork| fork["type"] == "run")
    else {
        return Ok(());
    };
    transaction
        .prepare_cached(
            "UPDATE orchestration_v2_projection_threads SET fork_run_ids_json = ( \
               SELECT json_group_array(run_id) FROM orchestration_v2_projection_runs \
               WHERE thread_id = ?2 AND ordinal <= ( \
                 SELECT ordinal FROM orchestration_v2_projection_runs \
                 WHERE thread_id = ?2 AND run_id = ?3) \
                 AND status <> 'rolled_back') \
             WHERE thread_id = ?1 AND fork_run_ids_json IS NULL",
        )?
        .execute(params![
            payload.get("id").and_then(Value::as_str),
            fork["threadId"].as_str(),
            fork["runId"].as_str(),
        ])?;
    Ok(())
}

pub fn write(transaction: &Transaction<'_>, payload: &Map<String, Value>) -> rusqlite::Result<()> {
    let text = |key: &str| payload.get(key).and_then(Value::as_str);
    transaction
        .prepare_cached(
            "INSERT INTO orchestration_v2_projection_threads (thread_id, project_id, title, \
             default_provider, provider_instance_id, runtime_mode, interaction_mode, \
             active_provider_thread_id, created_at, updated_at, archived_at, deleted_at, payload_json) \
             VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12) \
             ON CONFLICT(thread_id) DO UPDATE SET project_id = excluded.project_id, \
             title = excluded.title, default_provider = excluded.default_provider, \
             provider_instance_id = excluded.provider_instance_id, \
             runtime_mode = excluded.runtime_mode, interaction_mode = excluded.interaction_mode, \
             active_provider_thread_id = excluded.active_provider_thread_id, \
             created_at = excluded.created_at, updated_at = excluded.updated_at, \
             archived_at = excluded.archived_at, deleted_at = excluded.deleted_at, \
             payload_json = excluded.payload_json",
        )?
        .execute(params![
            text("id"),
            text("projectId"),
            text("title"),
            text("providerInstanceId"),
            text("runtimeMode"),
            text("interactionMode"),
            text("activeProviderThreadId"),
            text("createdAt"),
            text("updatedAt"),
            text("archivedAt"),
            text("deletedAt"),
            Value::Object(payload.clone()).to_string(),
        ])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const STORED: &str = r#"{"createdBy":"user","creationSource":"web","id":"t1","projectId":"p1","title":"One","providerInstanceId":"codex","modelSelection":{"instanceId":"codex","model":"gpt-5.5"},"runtimeMode":"full-access","interactionMode":"default","branch":null,"worktreePath":null,"pullRequests":[],"activeProviderThreadId":null,"lineage":{"parentThreadId":null,"relationshipToParent":null,"rootThreadId":"t1"},"forkedFrom":null,"createdAt":"2026-12-02T07:56:46.080Z","updatedAt":"2026-12-02T07:56:46.080Z","archivedAt":null,"settledOverride":null,"settledAt":null,"snoozedUntil":null,"snoozedAt":null,"lastVisitedAt":null,"deletedAt":null}"#;

    #[test]
    fn fields_set_by_a_command_go_where_the_schema_puts_them() {
        let mut thread = Thread::decode(STORED).unwrap();
        // Set last, as a decider's spread would.
        thread.set("titleRegeneration", Value::Null);
        thread.set("guestShare", Value::Null);
        thread.set(
            "archivedAt",
            Value::String("2026-12-02T08:00:00.000Z".into()),
        );
        let encoded = Value::Object(thread.encode().unwrap()).to_string();
        let keys: Vec<&str> = encoded
            .split("\"")
            .collect::<Vec<_>>()
            .windows(2)
            .filter(|pair| pair[1].starts_with(':'))
            .map(|pair| pair[0])
            .collect();
        let at = |key: &str| keys.iter().position(|candidate| *candidate == key).unwrap();
        assert!(at("snoozedAt") < at("guestShare"));
        assert!(at("guestShare") < at("lastVisitedAt"));
        assert!(at("lastVisitedAt") < at("titleRegeneration"));
        assert!(at("titleRegeneration") < at("deletedAt"));
    }

    #[test]
    fn missing_defaulted_fields_are_written_as_null() {
        let stored = STORED.replace(r#""settledOverride":null,"settledAt":null,"#, "");
        let encoded = Thread::decode(&stored).unwrap().encode().unwrap();
        assert_eq!(encoded["settledOverride"], Value::Null);
        assert_eq!(encoded["settledAt"], Value::Null);
    }

    #[test]
    fn a_payload_serde_would_print_otherwise_is_not_changed() {
        let stored = STORED.replace(r#""title":"One""#, r#""title":"\u004fne""#);
        assert_eq!(Thread::decode(&stored), Err(Unreadable));
    }
}
