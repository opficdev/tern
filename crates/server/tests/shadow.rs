//! Rust's shadow answers to `orchestration.getTurnItem`, checked byte for
//! byte against frames a scratch upstream server sent for the same rows
//! (`fixtures/record-turn-items.ts`), on a database built from the schema
//! recorded at the baseline.

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::Connection;
use serde::Deserialize;
use serde_json::value::RawValue;
use tern_server::envelope;
use tern_server::shadow::{self, Forward, Shadow};
use tern_server::store::{Store, Timing};

const BASELINE: &str = include_str!("fixtures/statev2-baseline.sql");
const ROWS: &str = include_str!("fixtures/turn-items.json");
const PORT: u16 = 3912;

const TIMING: Timing = Timing {
    follow: Duration::from_millis(20),
    poll: Duration::from_millis(5),
};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    thread_id: String,
    item_id: String,
    #[serde(rename = "type")]
    kind: String,
    payload: String,
}

/// A base folder whose runtime file names this process on `PORT`, with the
/// recorded rows in its database, and the connection standing in for
/// upstream's writer.
struct Upstream {
    dir: tempfile::TempDir,
    writer: Connection,
}

impl Upstream {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let state = dir.path().join("userdata");
        std::fs::create_dir(&state).unwrap();
        let writer = Connection::open(state.join("statev2.sqlite")).unwrap();
        writer
            .execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")
            .unwrap();
        writer.execute_batch(BASELINE).unwrap();
        let rows: Vec<Row> = serde_json::from_str(ROWS).unwrap();
        for (ordinal, row) in rows.iter().enumerate() {
            writer
                .execute(
                    "INSERT INTO orchestration_v2_projection_turn_items \
                     (turn_item_id, thread_id, ordinal, type, status, updated_at, payload_json) \
                     VALUES (?1, ?2, ?3, ?4, 'completed', '', ?5)",
                    (
                        &row.item_id,
                        &row.thread_id,
                        ordinal as i64,
                        &row.kind,
                        &row.payload,
                    ),
                )
                .unwrap();
        }
        let upstream = Self { dir, writer };
        upstream.run(PORT);
        upstream
    }

    fn run(&self, port: u16) {
        let state = serde_json::json!({
            "version": 1,
            "pid": std::process::id(),
            "port": port,
            "startedAt": "2026-12-02T05:53:52.204Z",
        });
        std::fs::write(
            self.dir.path().join("userdata/server-runtime.json"),
            state.to_string(),
        )
        .unwrap();
    }

    fn store(&self) -> Store {
        Store::follow(Some(self.dir.path().to_owned()), PORT, TIMING)
    }
}

fn answer(store: &Store, payload: &str) -> Result<serde_json::Value, Forward> {
    let payload = RawValue::from_string(payload.to_owned()).unwrap();
    shadow::answer(
        Shadow::TurnItem,
        Some(&payload),
        shadow::Sources {
            store: Some(store),
            enrichment: None,
        },
    )
}

/// The recorded calls: each request and the frame upstream answered it with.
fn recorded() -> Vec<(String, String)> {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "../protocol/tests/fixtures/shadow-turn-items.jsonl",
    ]
    .iter()
    .collect();
    let frames: Vec<String> = std::fs::read_to_string(Path::new(&path))
        .unwrap()
        .lines()
        .map(|line| {
            let line: serde_json::Value = serde_json::from_str(line).unwrap();
            line["frame"].as_str().unwrap().to_owned()
        })
        .collect();
    frames
        .chunks(2)
        .map(|pair| (pair[0].clone(), pair[1].clone()))
        .collect()
}

#[test]
fn answers_every_turn_item_tern_fetches_as_upstream_sent_it() {
    let upstream = Upstream::new();
    let store = upstream.store();
    let mut answered = 0;
    for (request, exit) in recorded() {
        let messages = envelope::read_frame(&request).unwrap();
        let (id, payload) = (
            messages[0].id.clone().unwrap(),
            messages[0].payload.unwrap().get(),
        );
        let input: serde_json::Value = serde_json::from_str(payload).unwrap();
        let item = input["itemId"].as_str();
        match answer(&store, payload) {
            Ok(value) => {
                assert_eq!(envelope::success_exit(&id, &value), exit, "{item:?}");
                answered += 1;
            }
            // Types tern does not fetch, and payloads upstream refuses, are
            // upstream's to answer.
            Err(why) => assert!(
                matches!(
                    (item, why),
                    (Some("reasoning"), Forward::Row) | (None, Forward::Payload)
                ),
                "{item:?} went upstream: {why:?}"
            ),
        }
    }
    assert_eq!(answered, 12);
}

#[test]
fn a_thread_whose_transcript_upstream_still_imports_goes_upstream() {
    let upstream = Upstream::new();
    let store = upstream.store();
    let payload = r#"{"threadId":"thread-shadow","itemId":"command-short"}"#;
    upstream
        .writer
        .execute(
            "INSERT INTO orchestration_v2_legacy_imports \
             (thread_id, source_updated_at, shell_imported_at) VALUES ('thread-shadow', '', '')",
            [],
        )
        .unwrap();
    assert_eq!(answer(&store, payload), Err(Forward::Writes));
    // Once imported, upstream reads without writing, and so does Rust.
    upstream
        .writer
        .execute(
            "UPDATE orchestration_v2_legacy_imports SET transcript_imported_at = 'now'",
            [],
        )
        .unwrap();
    assert!(answer(&store, payload).is_ok());
}

#[test]
fn reads_go_upstream_while_the_store_does_not_read() {
    let upstream = Upstream::new();
    let store = upstream.store();
    let payload = r#"{"threadId":"thread-shadow","itemId":"command-short"}"#;
    assert!(answer(&store, payload).is_ok());
    // The runtime file names another server: this one stopped.
    upstream.run(PORT + 1);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while answer(&store, payload).is_ok() {
        assert!(
            std::time::Instant::now() < deadline,
            "the store kept reading"
        );
        std::thread::sleep(TIMING.follow);
    }
    assert_eq!(answer(&store, payload), Err(Forward::Store));
    let none = RawValue::from_string(payload.to_owned()).unwrap();
    assert_eq!(
        shadow::answer(Shadow::TurnItem, Some(&none), shadow::Sources::default()),
        Err(Forward::Store)
    );
}

#[test]
fn a_new_commit_is_read_at_once() {
    let upstream = Upstream::new();
    let store = upstream.store();
    let payload = r#"{"threadId":"thread-shadow","itemId":"command-short"}"#;
    let before = answer(&store, payload).unwrap();
    upstream
        .writer
        .execute(
            "UPDATE orchestration_v2_projection_turn_items \
             SET payload_json = replace(payload_json, 'cargo test', 'cargo check') \
             WHERE turn_item_id = 'command-short'",
            [],
        )
        .unwrap();
    // No poll interval: every read starts at the newest commit.
    let after = answer(&store, payload).unwrap();
    assert_eq!(before["item"]["input"], "cargo test -p demo");
    assert_eq!(after["item"]["input"], "cargo check -p demo");
}
