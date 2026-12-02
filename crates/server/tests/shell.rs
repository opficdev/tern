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
