//! Rust's answers to `orchestration.searchThreads`, checked byte for byte against frames
//! a scratch upstream sent for the same rows (`fixtures/record-search.ts`), with its search
//! index and without it, on a database built from the schema recorded at the baseline, and the
//! cases Rust does not answer.

mod fixture_db;

use std::path::PathBuf;

use fixture_db::Reader;
use rusqlite::Connection;
use rusqlite::types::Value as Sql;
use serde_json::Value;
use tern_server_projection::search::{self, Input, Refusal};
use tern_server_wire::envelope;

const ROWS: &str = include_str!("fixtures/search-rows.json");

/// The recorded rows in a scratch database, and the connection that writes it.
struct Upstream {
    _dir: tempfile::TempDir,
    reader: Reader,
    writer: Connection,
}

impl Upstream {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (reader, writer) = fixture_db::create(dir.path());
        let rows: Value = serde_json::from_str(ROWS).unwrap();
        // In the recorded order, so the index's triggers see each thread before its messages.
        for (table, rows) in rows["tables"].as_object().unwrap() {
            for row in rows.as_array().unwrap() {
                let row = row.as_object().unwrap();
                let columns: Vec<&str> = row.keys().map(String::as_str).collect();
                let sql = format!(
                    "INSERT INTO {table} ({}) VALUES ({})",
                    columns.join(", "),
                    vec!["?"; columns.len()].join(", ")
                );
                let values: Vec<Sql> = row.values().map(sql_value).collect();
                writer
                    .execute(&sql, rusqlite::params_from_iter(values))
                    .unwrap();
            }
        }
        Self {
            _dir: dir,
            reader,
            writer,
        }
    }

    fn store(&self) -> &Reader {
        &self.reader
    }

    /// As on an SQLite without FTS5 trigrams, or after `record-search.ts` drops it.
    fn drop_index(&self) {
        self.writer
            .execute_batch(
                "DROP TRIGGER orchestration_v2_message_search_insert;
                 DROP TRIGGER orchestration_v2_message_search_update;
                 DROP TRIGGER orchestration_v2_message_search_delete;
                 DROP TABLE orchestration_v2_message_search;",
            )
            .unwrap();
    }
}

fn sql_value(value: &Value) -> Sql {
    match value {
        Value::Null => Sql::Null,
        Value::Number(n) if n.is_i64() => Sql::Integer(n.as_i64().unwrap()),
        Value::Number(n) => Sql::Real(n.as_f64().unwrap()),
        Value::String(text) => Sql::Text(text.clone()),
        other => panic!("a column holds {other}"),
    }
}

/// A recorded search: the request, when it was sent, and the frame upstream answered it with.
struct Call {
    request: String,
    at: f64,
    exit: String,
}

fn recorded(file: &str) -> Vec<Call> {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "../protocol/tests/fixtures",
        file,
    ]
    .iter()
    .collect();
    let lines: Vec<Value> = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    lines
        .chunks(2)
        .map(|pair| Call {
            request: pair[0]["frame"].as_str().unwrap().to_owned(),
            at: pair[0]["at"].as_f64().unwrap(),
            exit: pair[1]["frame"].as_str().unwrap().to_owned(),
        })
        .collect()
}

/// Checks every recorded call: Rust answers each success byte for byte, and reads no payload
/// upstream refused. Returns how many it answered.
fn replay(store: &Reader, file: &str) -> usize {
    let mut answered = 0;
    for call in recorded(file) {
        let messages = envelope::read_frame(&call.request).unwrap();
        let (id, payload) = (
            messages[0].id.clone().unwrap(),
            messages[0].payload.unwrap(),
        );
        let input: Value = serde_json::from_str(payload.get()).unwrap();
        let exit: Value = serde_json::from_str(&call.exit).unwrap();
        let succeeded = exit["exit"]["_tag"] == "Success";
        match Input::read(&input) {
            Some(read) => {
                assert!(succeeded, "{input} is refused upstream");
                let value = search::answer(store, &read, call.at)
                    .unwrap_or_else(|why| panic!("{input} was not answered: {why:?}"));
                assert_eq!(envelope::success_exit(&id, &value), call.exit, "{input}");
                answered += 1;
            }
            // A payload upstream refused, or older settled rows, which Rust does not add.
            None => assert!(
                !succeeded || input.get("olderSettledBefore").is_some(),
                "{input} was not read"
            ),
        }
    }
    answered
}

#[test]
fn answers_every_search_as_upstream_sent_it() {
    let upstream = Upstream::new();
    assert_eq!(replay(upstream.store(), "shadow-search.jsonl"), 98);
}

#[test]
fn without_the_index_answers_as_upstream_does_by_scanning() {
    let upstream = Upstream::new();
    upstream.drop_index();
    assert_eq!(replay(upstream.store(), "shadow-search-scan.jsonl"), 91);
}

fn input(query: &str) -> Input {
    Input::read(&serde_json::json!({ "query": query })).unwrap()
}

fn thread_ids(answer: &Value) -> Vec<&str> {
    answer["matches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|found| found["threadId"].as_str().unwrap())
        .collect()
}

const NOW: f64 = 1_796_198_900_000.0;

#[test]
fn a_new_message_is_found_at_once() {
    let upstream = Upstream::new();
    let store = upstream.store();
    let before = search::answer(store, &input("lighthouse"), NOW).unwrap();
    assert!(thread_ids(&before).is_empty());
    upstream
        .writer
        .execute(
            "INSERT INTO orchestration_v2_projection_messages \
             (message_id, thread_id, role, streaming, created_at, updated_at, payload_json) \
             VALUES ('m-new', 't-quiet', 'user', 0, '2026-12-02T09:00:00.000Z', \
             '2026-12-02T09:00:00.000Z', '{\"text\":\"The lighthouse keeps blinking\"}')",
            [],
        )
        .unwrap();
    // No poll interval: every read starts at the newest commit.
    let after = search::answer(store, &input("lighthouse"), NOW).unwrap();
    assert_eq!(thread_ids(&after), ["t-quiet"]);
}

#[test]
fn a_time_rust_cannot_compare_as_upstream_is_refused() {
    let upstream = Upstream::new();
    let store = upstream.store();
    assert!(search::answer(store, &input("parser"), NOW).is_ok());
    // `localeCompare` and `Date.parse` read this differently from its text.
    upstream
        .writer
        .execute(
            "UPDATE orchestration_v2_projection_messages \
             SET created_at = '2026-11-18 09:00' WHERE thread_id = 't-parser'",
            [],
        )
        .unwrap();
    assert_eq!(
        search::answer(store, &input("parser"), NOW),
        Err(Refusal::Row)
    );
    // A search that never compares those messages still answers.
    assert!(search::answer(store, &input("istanbul"), NOW).is_ok());
}

#[test]
fn a_row_upstream_would_fail_to_decode_is_refused() {
    let upstream = Upstream::new();
    let store = upstream.store();
    upstream
        .writer
        .execute(
            "UPDATE orchestration_v2_projection_threads SET payload_json = \
             json_set(payload_json, '$.opens', 7) WHERE thread_id = 't-cafe'",
            [],
        )
        .unwrap();
    assert_eq!(
        search::answer(store, &input("cafe"), NOW),
        Err(Refusal::Row)
    );
}

#[test]
fn a_search_for_titles_only_reads_nothing() {
    let upstream = Upstream::new();
    let titles = Input::read(&serde_json::json!({ "query": "sidebar", "titlesOnly": true }));
    let missing = Reader(upstream.store().0.with_file_name("missing.sqlite"));
    assert_eq!(
        search::answer(&missing, &titles.unwrap(), NOW).unwrap(),
        serde_json::json!({ "matches": [] })
    );
}

#[test]
fn what_rust_does_not_answer() {
    let upstream = Upstream::new();
    let answer = |payload: Value| {
        let input = Input::read(&payload).ok_or("refused payload")?;
        search::answer(upstream.store(), &input, NOW).map_err(|_| "refused search")
    };
    assert!(answer(serde_json::json!({ "query": "sidebar" })).is_ok());
    assert_eq!(
        answer(serde_json::json!({ "query": "a" })),
        Err("refused payload")
    );
    assert_eq!(
        answer(serde_json::json!({
            "query": "sidebar",
            "olderSettledBefore": "2026-12-01T00:00:00.000Z",
        })),
        Err("refused payload")
    );
    // A query word that is only a combining mark, which Rust cannot match as upstream does.
    assert_eq!(
        search::answer(
            upstream.store(),
            &Input::read(&serde_json::json!({ "query": "\u{301} sidebar" })).unwrap(),
            NOW
        ),
        Err(Refusal::Row)
    );
}
