//! Rust's shadow answer to `orchestration.getArchivedShellSnapshot`, checked byte for byte
//! against the frame a scratch upstream sent for the same rows (`fixtures/record-shell.ts`), on
//! a database built from the schema recorded at the baseline, and the cases Rust leaves to
//! upstream.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::Duration;

use rusqlite::Connection;
use rusqlite::types::Value as Sql;
use serde_json::value::RawValue;
use serde_json::{Map, Value};
use tern_server::envelope;
use tern_server::shadow::enrich::{Available, Enrichment, Resolve};
use tern_server::shadow::identity::{Identity, Root};
use tern_server::shadow::shell::stream;
use tern_server::shadow::{self, Forward, Shadow, Sources};
use tern_server::store::{Store, Timing};

const BASELINE: &str = include_str!("fixtures/statev2-baseline.sql");
const ROWS: &str = include_str!("fixtures/shell-rows.json");
const PORT: u16 = 3913;

const TIMING: Timing = Timing {
    follow: Duration::from_millis(20),
    poll: Duration::from_millis(5),
};

/// Tables whose rows the projection's triggers write; the recorded rows replace what the
/// triggers wrote while the others went in.
const COUNTS: &[&str] = &[
    "orchestration_v2_projection_turn_item_counts",
    "orchestration_v2_projection_thread_item_counts",
];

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
        let rows: Value = serde_json::from_str(ROWS).unwrap();
        let tables = rows["tables"].as_object().unwrap();
        let insert = |table: &str, rows: &Value| {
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
        };
        for (table, rows) in tables {
            if !COUNTS.contains(&table.as_str()) {
                insert(table, rows);
            }
        }
        for table in COUNTS {
            writer.execute(&format!("DELETE FROM {table}"), []).unwrap();
            insert(table, &tables[*table]);
        }
        let state = serde_json::json!({
            "version": 1,
            "pid": std::process::id(),
            "port": PORT,
            "startedAt": "2026-12-02T05:53:52.204Z",
        });
        std::fs::write(
            dir.path().join("userdata/server-runtime.json"),
            state.to_string(),
        )
        .unwrap();
        Self { dir, writer }
    }

    fn store(&self) -> Store {
        Store::follow(Some(self.dir.path().to_owned()), PORT, TIMING)
    }

    fn edit_thread(&self, id: &str, edit: impl FnOnce(&mut Map<String, Value>)) {
        let payload: String = self
            .writer
            .query_row(
                "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
                [id],
                |row| row.get(0),
            )
            .unwrap();
        let mut payload: Value = serde_json::from_str(&payload).unwrap();
        edit(payload.as_object_mut().unwrap());
        self.writer
            .execute(
                "UPDATE orchestration_v2_projection_threads SET payload_json = ?1 WHERE thread_id = ?2",
                (payload.to_string(), id),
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

/// The recorded call: its request and the frame upstream answered it with.
fn recorded() -> (String, String) {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "../protocol/tests/fixtures/shadow-archived-shell.jsonl",
    ]
    .iter()
    .collect();
    let frames: Vec<String> = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| {
            let line: Value = serde_json::from_str(line).unwrap();
            line["frame"].as_str().unwrap().to_owned()
        })
        .collect();
    (frames[0].clone(), frames[1].clone())
}

fn recorded_value(exit: &str) -> Value {
    let exit: Value = serde_json::from_str(exit).unwrap();
    exit["exit"]["value"].clone()
}

/// Stands in for Git: the identities upstream resolved, by workspace root.
struct Recorded(HashMap<String, Identity>);

impl Recorded {
    fn from(answer: &Value) -> Self {
        Self(
            answer["projects"]
                .as_array()
                .unwrap()
                .iter()
                .map(|project| {
                    let identity = match &project["repositoryIdentity"] {
                        Value::Object(map) => Identity::Found(map.clone()),
                        _ => Identity::None,
                    };
                    (
                        project["workspaceRoot"].as_str().unwrap().to_owned(),
                        identity,
                    )
                })
                .collect(),
        )
    }
}

impl Resolve for Recorded {
    fn root(&self, cwd: &str) -> Option<Root> {
        Some(Root {
            path: cwd.to_owned(),
            bare: false,
        })
    }

    fn identity(&self, root: &Root) -> Identity {
        self.0.get(&root.path).cloned().unwrap_or(Identity::None)
    }
}

/// Asks for every root and waits until each lookup finished, as upstream's had.
fn warm(enrichment: &Enrichment, roots: &[String]) {
    let mut changes = enrichment.changes();
    let mut waiting = roots.len();
    for root in roots {
        assert!(matches!(
            enrichment.get_available(root),
            Available::Known {
                resolved: false,
                ..
            }
        ));
    }
    while waiting > 0 {
        changes.blocking_recv().unwrap();
        waiting -= 1;
    }
}

fn roots(answer: &Value) -> Vec<String> {
    answer["projects"]
        .as_array()
        .unwrap()
        .iter()
        .map(|project| project["workspaceRoot"].as_str().unwrap().to_owned())
        .collect()
}

fn answer(store: &Store, enrichment: &Enrichment, payload: &str) -> Result<Value, Forward> {
    let payload = RawValue::from_string(payload.to_owned()).unwrap();
    shadow::answer(
        Shadow::ArchivedShell,
        Some(&payload),
        Sources {
            store: Some(store),
            enrichment: Some(enrichment),
        },
    )
}

#[test]
fn answers_the_archived_shell_as_upstream_sent_it() {
    let upstream = Upstream::new();
    let store = upstream.store();
    let (request, exit) = recorded();
    let recorded = recorded_value(&exit);
    let enrichment = Enrichment::new(Recorded::from(&recorded));
    warm(&enrichment, &roots(&recorded));
    let messages = envelope::read_frame(&request).unwrap();
    let id = messages[0].id.clone().unwrap();
    let value = answer(&store, &enrichment, messages[0].payload.unwrap().get()).unwrap();
    assert_eq!(envelope::success_exit(&id, &value), exit);
}

#[test]
fn before_any_lookup_finishes_every_identity_is_null() {
    let upstream = Upstream::new();
    let store = upstream.store();
    let mut expected = recorded_value(&recorded().1);
    let enrichment = Enrichment::new(Recorded::from(&expected));
    for project in expected["projects"].as_array_mut().unwrap() {
        project["repositoryIdentity"] = Value::Null;
    }
    assert_eq!(answer(&store, &enrichment, "{}").unwrap(), expected);
}

struct Unsure;

impl Resolve for Unsure {
    fn root(&self, cwd: &str) -> Option<Root> {
        Some(Root {
            path: cwd.to_owned(),
            bare: false,
        })
    }

    fn identity(&self, _: &Root) -> Identity {
        Identity::Unsure
    }
}

#[test]
fn an_identity_upstream_could_refine_goes_upstream() {
    let upstream = Upstream::new();
    let store = upstream.store();
    let recorded = recorded_value(&recorded().1);
    let enrichment = Enrichment::new(Unsure);
    warm(&enrichment, &roots(&recorded));
    assert_eq!(answer(&store, &enrichment, "{}"), Err(Forward::Enrichment));
}

#[test]
fn rows_rust_does_not_port_go_upstream() {
    type Edit = fn(&Upstream);
    let cases: &[(&str, Edit)] = &[
        ("a pending runtime request", |upstream| {
            upstream
                .writer
                .execute(
                    "INSERT INTO orchestration_v2_projection_runtime_requests \
                     (runtime_request_id, thread_id, node_id, kind, status, created_at, payload_json) \
                     VALUES ('rq', 't-plain', 'n', 'approval', 'pending', '', '{}')",
                    [],
                )
                .unwrap();
        }),
        ("pending background work", |upstream| {
            upstream
                .writer
                .execute(
                    "UPDATE orchestration_v2_projection_provider_threads \
                     SET payload_json = json_set(payload_json, '$.pendingBackgroundTasks', \
                       json('[{\"taskId\":\"t\",\"kind\":\"command\"}]')) \
                     WHERE provider_thread_id = 'pt-done-codex'",
                    [],
                )
                .unwrap();
        }),
        ("a linked issue", |upstream| {
            upstream.edit_thread("t-plain", |thread| {
                thread.insert("issues".to_owned(), serde_json::json!([{ "id": "1" }]));
            });
        }),
        ("a workflow run", |upstream| {
            upstream.edit_thread("t-plain", |thread| {
                thread.insert("workflowRun".to_owned(), serde_json::json!({}));
            });
        }),
        ("a time not written by toISOString", |upstream| {
            upstream.edit_thread("t-plain", |thread| {
                thread.insert(
                    "createdAt".to_owned(),
                    Value::String("2026-12-02T06:53:43Z".to_owned()),
                );
            });
        }),
        ("a model upstream would refuse", |upstream| {
            upstream.edit_thread("t-plain", |thread| {
                thread.insert(
                    "modelSelection".to_owned(),
                    serde_json::json!({ "instanceId": "codex", "model": "  " }),
                );
            });
        }),
    ];
    for (case, edit) in cases {
        let upstream = Upstream::new();
        edit(&upstream);
        let store = upstream.store();
        let enrichment = Enrichment::new(Unsure);
        assert_eq!(
            answer(&store, &enrichment, "{}"),
            Err(Forward::Row),
            "{case}"
        );
    }
}

#[test]
fn rows_of_active_and_deleted_threads_do_not_matter() {
    let upstream = Upstream::new();
    // An active thread waiting on the user is not in the archive, so Rust still answers.
    upstream
        .writer
        .execute(
            "INSERT INTO orchestration_v2_projection_runtime_requests \
             (runtime_request_id, thread_id, node_id, kind, status, created_at, payload_json) \
             VALUES ('rq', 't-active', 'n', 'approval', 'pending', '', '{}')",
            [],
        )
        .unwrap();
    let store = upstream.store();
    let expected = recorded_value(&recorded().1);
    let enrichment = Enrichment::new(Recorded::from(&expected));
    warm(&enrichment, &roots(&expected));
    assert_eq!(answer(&store, &enrichment, "{}").unwrap(), expected);
}

#[test]
fn payloads_upstream_refuses_and_closed_stores_go_upstream() {
    let upstream = Upstream::new();
    let store = upstream.store();
    let enrichment = Enrichment::new(Unsure);
    assert_eq!(answer(&store, &enrichment, "[]"), Err(Forward::Payload));
    assert_eq!(answer(&store, &enrichment, "null"), Err(Forward::Payload));
    let payload = RawValue::from_string("{}".to_owned()).unwrap();
    assert_eq!(
        shadow::answer(Shadow::ArchivedShell, Some(&payload), Sources::default()),
        Err(Forward::Store)
    );
}

// ---- The shell stream ----

/// The recorded `subscribeShell` calls: each request with the chunks upstream sent up to its
/// completion marker.
fn recorded_streams() -> Vec<(String, Vec<String>)> {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "../protocol/tests/fixtures/shadow-shell-stream.jsonl",
    ]
    .iter()
    .collect();
    let mut calls: Vec<(String, Vec<String>)> = Vec::new();
    for line in std::fs::read_to_string(path).unwrap().lines() {
        let line: Value = serde_json::from_str(line).unwrap();
        let frame = line["frame"].as_str().unwrap().to_owned();
        match line["dir"].as_str().unwrap() {
            "client" => calls.push((frame, Vec::new())),
            _ => calls.last_mut().unwrap().1.push(frame),
        }
    }
    calls
}

/// An enrichment holding the identities upstream had when it recorded.
fn warmed() -> Enrichment {
    let recorded = recorded_value(&recorded().1);
    let enrichment = Enrichment::new(Recorded::from(&recorded));
    warm(&enrichment, &roots(&recorded));
    enrichment
}

fn start(
    store: &Store,
    enrichment: &Enrichment,
    payload: Value,
) -> Result<stream::Start, stream::Handoff> {
    let input = stream::Input::read(&payload).expect("Rust answers this input");
    store
        .read(|snapshot| stream::start(snapshot, enrichment, &input))
        .unwrap()
}

impl Upstream {
    /// Commits an application event, as upstream's event sink appends one.
    fn event(&self, kind: &str, stream_id: &str, event_type: &str, payload: Value) -> i64 {
        self.writer
            .execute(
                "INSERT INTO orchestration_events (event_id, aggregate_kind, stream_id, \
                 stream_version, event_type, occurred_at, command_id, causation_event_id, \
                 correlation_id, actor_kind, payload_json, metadata_json, application_event_version) \
                 VALUES (lower(hex(randomblob(8))), ?1, ?2, \
                   (SELECT COALESCE(MAX(stream_version), 0) + 1 FROM orchestration_events \
                    WHERE aggregate_kind = ?1 AND stream_id = ?2), \
                   ?3, '2026-12-02T08:00:00.000Z', NULL, NULL, NULL, 'server', ?4, '{}', 2)",
                (kind, stream_id, event_type, payload.to_string()),
            )
            .unwrap();
        self.writer.last_insert_rowid()
    }

    /// Renames a thread as upstream does: its row and its event in one commit. Committed apart,
    /// a stream could read the earlier event with the later row and then skip the later event as
    /// unchanged.
    fn rename(&self, id: &str, title: &str) -> i64 {
        self.writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        self.edit_thread(id, |thread| {
            thread.insert("title".to_owned(), Value::String(title.to_owned()));
        });
        self.writer
            .execute(
                "UPDATE orchestration_v2_projection_threads SET title = ?1 WHERE thread_id = ?2",
                (title, id),
            )
            .unwrap();
        let sequence = self.event(
            "thread",
            id,
            "thread.metadata-updated",
            serde_json::json!({}),
        );
        self.writer.execute_batch("COMMIT").unwrap();
        sequence
    }
}

#[test]
fn streams_the_shell_and_a_resume_as_upstream_sent_them() {
    let upstream = Upstream::new();
    let store = upstream.store();
    let enrichment = warmed();
    let calls = recorded_streams();
    assert_eq!(calls.len(), 2);
    for (request, frames) in calls {
        let messages = envelope::read_frame(&request).unwrap();
        let id = messages[0].id.clone().unwrap();
        let payload: Value = serde_json::from_str(messages[0].payload.unwrap().get()).unwrap();
        let Ok(stream::Start::Items { chunks, .. }) = start(&store, &enrichment, payload.clone())
        else {
            panic!("Rust answers {payload}");
        };
        let sent: Vec<String> = chunks
            .iter()
            .map(|chunk| envelope::chunk(&id, chunk))
            .collect();
        assert_eq!(sent, frames, "{payload}");
    }
}

#[test]
fn each_committed_event_updates_its_aggregate() {
    let upstream = Upstream::new();
    let store = upstream.store();
    let enrichment = warmed();
    let Ok(stream::Start::Items {
        cursor, subagents, ..
    }) = start(&store, &enrichment, serde_json::json!({}))
    else {
        panic!("Rust answers the snapshot");
    };
    let mut follow = stream::Follow::new(cursor, subagents);
    let mut next = || {
        store
            .read(|snapshot| follow.next(snapshot, &enrichment))
            .unwrap()
            .unwrap()
            .0
    };

    let renamed = upstream.rename("t-active", "Renamed");
    let archived = upstream.event(
        "thread",
        "t-plain",
        "thread.metadata-updated",
        serde_json::json!({}),
    );
    let deleted = upstream.event(
        "thread",
        "t-deleted",
        "thread.deleted",
        serde_json::json!({}),
    );
    let project = upstream.event(
        "project",
        "p-widgets",
        "project.meta-updated",
        serde_json::json!({}),
    );
    let gone = upstream.event(
        "project",
        "p-notes",
        "project.deleted",
        serde_json::json!({}),
    );
    let child = upstream.event(
        "thread",
        "t-child",
        "thread.created",
        serde_json::json!({ "lineage": { "relationshipToParent": "subagent" } }),
    );
    let items = next();
    let summary: Vec<(String, i64, String)> = items
        .iter()
        .map(|item| {
            (
                item["kind"].as_str().unwrap().to_owned(),
                item["sequence"].as_i64().unwrap(),
                [
                    &item["thread"]["id"],
                    &item["threadId"],
                    &item["project"]["id"],
                    &item["projectId"],
                ]
                .into_iter()
                .find_map(Value::as_str)
                .unwrap()
                .to_owned(),
            )
        })
        .collect();
    let expect = |kind: &str, sequence, id: &str| (kind.to_owned(), sequence, id.to_owned());
    assert_eq!(
        summary,
        [
            expect("thread.updated", renamed, "t-active"),
            // Archived, deleted and never projected threads leave the active list.
            expect("thread.removed", archived, "t-plain"),
            expect("thread.removed", deleted, "t-deleted"),
            expect("project.updated", project, "p-widgets"),
            expect("project.removed", gone, "p-notes"),
            expect("thread.removed", child, "t-child"),
        ]
    );
    assert_eq!(items[0]["thread"]["title"], "Renamed");
    assert_eq!(items[0]["location"], "active");
    // The project carries the identity upstream resolved.
    assert!(items[3]["project"]["repositoryIdentity"].is_object());

    // A subagent's transcript stays off the shell, but a card it waits on does not.
    upstream.event("thread", "t-child", "node.updated", serde_json::json!({}));
    upstream.event(
        "thread",
        "t-child",
        "message.updated",
        serde_json::json!({}),
    );
    assert_eq!(next(), Vec::<Value>::new());
    let card = upstream.event(
        "thread",
        "t-child",
        "turn-item.updated",
        serde_json::json!({ "type": "secret_request" }),
    );
    assert_eq!(next()[0]["sequence"], card);

    // An event that changes nothing the shell shows is not sent again within five seconds.
    upstream.event(
        "thread",
        "t-active",
        "thread.visit-recorded",
        serde_json::json!({}),
    );
    assert_eq!(next(), Vec::<Value>::new());
    let changed = upstream.rename("t-active", "Again");
    assert_eq!(next()[0]["sequence"], changed);
}

#[test]
fn a_cursor_upstream_could_not_replay_gets_a_snapshot() {
    let pruned = |upstream: &Upstream| {
        upstream
            .writer
            .execute(
                "INSERT INTO orchestration_v2_projection_metadata VALUES \
                 ('event-log-pruned-through', 1, 50, '')",
                [],
            )
            .unwrap();
    };
    let large = |upstream: &Upstream| {
        let text = "x".repeat(8 * 1024 * 1024);
        upstream.event(
            "project",
            "p-widgets",
            "project.meta-updated",
            serde_json::json!({ "x": text }),
        );
    };
    let far = |upstream: &Upstream| {
        upstream.writer.execute_batch("BEGIN").unwrap();
        for _ in 0..1_001 {
            upstream.event(
                "project",
                "p-widgets",
                "project.meta-updated",
                serde_json::json!({}),
            );
        }
        upstream.writer.execute_batch("COMMIT").unwrap();
    };
    type Edit = fn(&Upstream);
    let cases: [(&str, Edit, i64); 4] = [
        ("past the pruned history", pruned, 48),
        ("over the replay budget", large, 48),
        ("more than 1,000 events back", far, 48),
        ("ahead of the head", |_| {}, 1_000),
    ];
    for (case, edit, after) in cases {
        let upstream = Upstream::new();
        edit(&upstream);
        let store = upstream.store();
        let enrichment = warmed();
        let snapshot = start(
            &store,
            &enrichment,
            serde_json::json!({ "afterSequence": after }),
        );
        let Ok(stream::Start::Items { chunks, .. }) = snapshot else {
            panic!("{case}: a snapshot");
        };
        assert_eq!(chunks[0][0]["kind"], "snapshot", "{case}");
        assert!(
            !chunks[0][0]["snapshot"]["threads"]
                .as_array()
                .unwrap()
                .is_empty(),
            "{case}"
        );
        let fallback = serde_json::json!({ "afterSequence": after, "httpSnapshotFallback": true });
        assert!(
            matches!(
                start(&store, &enrichment, fallback),
                Ok(stream::Start::Required)
            ),
            "{case}"
        );
    }
    // Up to the head, a resume replays.
    let upstream = Upstream::new();
    let store = upstream.store();
    let Ok(stream::Start::Items { chunks, .. }) = start(
        &store,
        &warmed(),
        serde_json::json!({ "afterSequence": 54 }),
    ) else {
        panic!("a resume");
    };
    assert!(
        chunks
            .iter()
            .flatten()
            .all(|item| item["snapshot"]["threads"] == serde_json::json!([]))
    );
}

#[test]
fn rows_rust_does_not_port_send_the_stream_upstream() {
    let upstream = Upstream::new();
    upstream
        .writer
        .execute(
            "INSERT INTO orchestration_v2_projection_runtime_requests \
             (runtime_request_id, thread_id, node_id, kind, status, created_at, payload_json) \
             VALUES ('rq', 't-active', 'n', 'approval', 'pending', '', '{}')",
            [],
        )
        .unwrap();
    let store = upstream.store();
    assert!(matches!(
        start(&store, &warmed(), serde_json::json!({})),
        Err(stream::Handoff::Row(_))
    ));
    let enrichment = Enrichment::new(Unsure);
    warm(&enrichment, &roots(&recorded_value(&recorded().1)));
    let upstream = Upstream::new();
    assert!(matches!(
        start(&upstream.store(), &enrichment, serde_json::json!({})),
        Err(stream::Handoff::Enrichment)
    ));
}

/// What the stream sent: chunks, its end, or the call handed upstream.
#[derive(Debug, PartialEq)]
enum Sent {
    Chunk(Vec<Value>),
    Finish,
    HandOff(Option<Value>),
}

struct Link(tokio::sync::mpsc::UnboundedSender<Sent>);

impl stream::Link for Link {
    async fn chunk(&self, values: Vec<Value>) {
        let _ = self.0.send(Sent::Chunk(values));
    }

    async fn finish(&self) {
        let _ = self.0.send(Sent::Finish);
    }

    async fn hand_off(&self, _why: stream::Handoff, payload: Option<Value>) {
        let _ = self.0.send(Sent::HandOff(payload));
    }
}

async fn sent(received: &mut tokio::sync::mpsc::UnboundedReceiver<Sent>) -> Sent {
    tokio::time::timeout(Duration::from_secs(5), received.recv())
        .await
        .expect("the stream sends within five seconds")
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_client_gets_the_latest_shell_and_upstream_takes_what_rust_cannot_answer() {
    let upstream = Upstream::new();
    let store = tokio::task::spawn_blocking({
        let dir = upstream.dir.path().to_owned();
        move || Store::follow(Some(dir), PORT, TIMING)
    })
    .await
    .unwrap();
    let enrichment = tokio::task::spawn_blocking(warmed).await.unwrap();
    let (link, mut received) = tokio::sync::mpsc::unbounded_channel();
    let (acks, ack_received) = tokio::sync::mpsc::unbounded_channel();
    let payload =
        serde_json::json!({ "requestCompletionMarker": true, "knownProjectIdentities": "x" });
    tokio::spawn(stream::run(
        Link(link),
        ack_received,
        store,
        enrichment,
        payload,
    ));

    let Sent::Chunk(initial) = sent(&mut received).await else {
        panic!("the snapshot first");
    };
    assert_eq!(initial[0]["kind"], "snapshot");
    acks.send(()).unwrap();
    assert_eq!(
        sent(&mut received).await,
        Sent::Chunk(vec![serde_json::json!({ "kind": "synchronized" })])
    );
    acks.send(()).unwrap();

    let first = upstream.rename("t-active", "One");
    let Sent::Chunk(update) = sent(&mut received).await else {
        panic!("an update");
    };
    assert_eq!(update[0]["sequence"], first);
    // Unacknowledged, later changes of the same thread replace each other (the buffer's own
    // test checks that). Whether the stream read "Three" before the ack depends on how busy the
    // machine is, so the client may get "Two" first; either way each chunk holds the thread
    // once, and the last one holds "Three".
    upstream.rename("t-active", "Two");
    let last = upstream.rename("t-active", "Three");
    tokio::time::sleep(Duration::from_millis(200)).await;
    acks.send(()).unwrap();
    loop {
        let Sent::Chunk(latest) = sent(&mut received).await else {
            panic!("the latest update");
        };
        assert_eq!(latest.len(), 1, "{latest:?}");
        acks.send(()).unwrap();
        if latest[0]["sequence"] == last {
            assert_eq!(latest[0]["thread"]["title"], "Three");
            break;
        }
        assert_eq!(latest[0]["thread"]["title"], "Two", "{latest:?}");
    }

    // A thread that now waits on the user needs upstream: the call resumes there from the last
    // event the client has.
    upstream
        .writer
        .execute(
            "INSERT INTO orchestration_v2_projection_runtime_requests \
             (runtime_request_id, thread_id, node_id, kind, status, created_at, payload_json) \
             VALUES ('rq', 't-active', 'n', 'approval', 'pending', '', '{}')",
            [],
        )
        .unwrap();
    upstream.event(
        "thread",
        "t-active",
        "thread.metadata-updated",
        serde_json::json!({}),
    );
    assert_eq!(
        sent(&mut received).await,
        Sent::HandOff(Some(serde_json::json!({ "afterSequence": last })))
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_resume_rust_cannot_replay_asks_for_the_http_snapshot_and_ends() {
    let upstream = Upstream::new();
    let store = tokio::task::spawn_blocking({
        let dir = upstream.dir.path().to_owned();
        move || Store::follow(Some(dir), PORT, TIMING)
    })
    .await
    .unwrap();
    let (link, mut received) = tokio::sync::mpsc::unbounded_channel();
    let (acks, ack_received) = tokio::sync::mpsc::unbounded_channel();
    let payload = serde_json::json!({ "afterSequence": 1_000, "httpSnapshotFallback": true });
    tokio::spawn(stream::run(
        Link(link),
        ack_received,
        store,
        Enrichment::new(Unsure),
        payload,
    ));
    assert_eq!(
        sent(&mut received).await,
        Sent::Chunk(vec![serde_json::json!({ "kind": "snapshot-required" })])
    );
    acks.send(()).unwrap();
    assert_eq!(sent(&mut received).await, Sent::Finish);

    // Trims Rust does not port go upstream as they came.
    let (link, mut received) = tokio::sync::mpsc::unbounded_channel();
    let (_acks, ack_received) = tokio::sync::mpsc::unbounded_channel();
    let store = tokio::task::spawn_blocking({
        let dir = upstream.dir.path().to_owned();
        move || Store::follow(Some(dir), PORT, TIMING)
    })
    .await
    .unwrap();
    let payload = serde_json::json!({ "omitOlderSettled": true });
    tokio::spawn(stream::run(
        Link(link),
        ack_received,
        store,
        Enrichment::new(Unsure),
        payload,
    ));
    assert_eq!(sent(&mut received).await, Sent::HandOff(None));
}
