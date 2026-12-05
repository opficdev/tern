//! Own mode's V1 transcript import against upstream's.
//!
//! `differential` makes a scratch upstream's database hold V1 threads (rows in the V1 tables,
//! as a T3 Code from before V2 left them), runs upstream's shell import on it alone
//! (`fixtures/reconcile-legacy-shells.ts`), which leaves their transcripts pending, and copies
//! it three times:
//!
//! - upstream starts on it and imports the transcripts in the background, as it does at start;
//! - own mode starts on a copy and does the same;
//! - own mode starts on another copy without the background import, so the script's reads and
//!   commands import each thread when they first touch it.
//!
//! The same script then runs through all three, and every table and answer is compared:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> [TERN_RECORD=1] \
//!   cargo test -p tern-server --test own_legacy_import -- --ignored differential --nocapture
//! ```
//!
//! The script imports the threads in the order upstream's background import takes them, and
//! only its last commands write events of their own, so the three files hold the same events
//! under the same sequences. `TERN_RECORD=1` records the pending file's rows, the cursor the
//! script pages from, and digests of upstream's answers and tables into
//! `fixtures/own-legacy-import.json`; `own_mode_matches_the_recorded_upstream` replays the
//! script on own mode alone, imports on demand, in every test run.

mod harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};
use tern_server::own;

use harness::*;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/own-legacy-import.json"
);

const DISPATCH: &str = "orchestration.dispatchCommand";
const MUTATE: &str = "projects.mutate";
const SUBSCRIBE: &str = "orchestration.subscribeThread";
const HISTORY: &str = "history";
const PROTOCOL: (&str, &str) = ("x-t3-orchestration-protocol", "2");

/// Tables a server writes for itself, which the recording leaves out.
const SKIPPED: &[&str] = &[
    "auth_sessions",
    "auth_pairing_links",
    "effect_sql_migrations",
];

/// Tables triggers fill as rows land, which the recorded seed leaves out so loading it does not
/// count rows twice.
const DERIVED: &[&str] = &[
    "orchestration_v2_projection_thread_item_counts",
    "orchestration_v2_projection_turn_item_counts",
];

/// The V1 threads, in the order upstream's background import takes them.
const THREADS: &[&str] = &[
    "v-a-plain",
    "v-b-attach",
    "v-c-links",
    "v-d-many",
    "v-e-archived",
    "v-f-visit",
    "v-y-pin",
    "v-zz-a",
    "v-zz-b",
];

// ---- The V1 rows ----

/// A time `seconds` after an hour ago, as V1 wrote times. Recent, so upstream's auto-settle,
/// which settles threads idle for days when it starts, leaves the threads alone.
fn at(seconds: i64) -> String {
    let base = jiff::Timestamp::now().as_second() / 60 * 60 - 3_600;
    jiff::Timestamp::from_second(base + seconds)
        .unwrap()
        .strftime("%Y-%m-%dT%H:%M:%S%.3fZ")
        .to_string()
}

/// One V1 message: id, role, text, attachments, streaming.
type Message = (String, &'static str, String, Option<&'static str>, bool);

fn v1_thread(connection: &rusqlite::Connection, id: &str, project: &str, fields: &[(&str, &str)]) {
    connection
        .execute(
            "INSERT INTO projection_threads (thread_id, project_id, title, model_selection_json, \
             runtime_mode, interaction_mode, created_at, updated_at) \
             VALUES (?1, ?2, ?3, '{\"instanceId\":\"codex\",\"model\":\"gpt-5.4\"}', \
             'full-access', 'default', ?4, ?5)",
            rusqlite::params![id, project, format!("Legacy {id}"), at(0), at(30)],
        )
        .unwrap();
    for (column, value) in fields {
        connection
            .execute(
                &format!("UPDATE projection_threads SET {column} = ?2 WHERE thread_id = ?1"),
                rusqlite::params![id, value],
            )
            .unwrap();
    }
}

fn v1_messages(connection: &Connection, thread: &str, messages: &[Message]) {
    for (index, (id, role, text, attachments, streaming)) in messages.iter().enumerate() {
        // Two messages share a time where their ids decide the order.
        let second = if id == "a-4" { 3 } else { index };
        let time = at(60 + second as i64);
        connection
            .execute(
                "INSERT INTO projection_thread_messages (message_id, thread_id, role, text, \
                 is_streaming, created_at, updated_at, attachments_json) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7)",
                rusqlite::params![
                    id,
                    thread,
                    role,
                    text,
                    i64::from(*streaming),
                    time,
                    attachments
                ],
            )
            .unwrap();
    }
}

fn turns(prefix: &str, count: usize) -> Vec<(String, &'static str, String)> {
    (0..count)
        .flat_map(|turn| {
            [
                (
                    format!("{prefix}-{turn}-u"),
                    "user",
                    format!("Question {turn}"),
                ),
                (
                    format!("{prefix}-{turn}-a"),
                    "assistant",
                    format!("Answer {turn}"),
                ),
            ]
        })
        .collect()
}

/// Writes the V1 threads into a stopped upstream's database.
fn seed_v1(db: &Path) {
    let connection = Connection::open(db).unwrap();
    let plain = |id: &str, role: &'static str, text: &str| -> Message {
        (id.to_owned(), role, text.to_owned(), None, false)
    };
    v1_thread(&connection, "v-a-plain", "p-main", &[]);
    v1_messages(
        &connection,
        "v-a-plain",
        &[
            plain("a-1", "user", "First"),
            plain("a-2", "assistant", "Reply"),
            plain("a-3", "system", "A system note V2 leaves out"),
            (
                "a-5".to_owned(),
                "assistant",
                "Cut off".to_owned(),
                None,
                true,
            ),
            plain("a-4", "user", "Same time as the reply after it"),
            plain("a-6", "user", "Last question"),
            plain("a-7", "assistant", "Last answer"),
        ],
    );

    v1_thread(&connection, "v-b-attach", "p-main", &[]);
    v1_messages(
        &connection,
        "v-b-attach",
        &[
            (
                "b-1".to_owned(),
                "user",
                "An image".to_owned(),
                Some(
                    r#"[{"type":"image","id":" img_1 ","name":" shot.png ","mimeType":" IMAGE/png","sizeBytes":1024,"extra":true}]"#,
                ),
                false,
            ),
            plain("b-2", "assistant", "Seen"),
            (
                "b-3".to_owned(),
                "user",
                "A pasted file and an audio clip".to_owned(),
                Some(
                    r#"[{"type":"file","id":"f-1","name":"notes.txt","mimeType":"text/plain","sizeBytes":12,"source":{"_tag":"pasted-text","more":1}},{"type":"audio","id":"a-1","name":"clip.m4a","mimeType":"audio/mp4","sizeBytes":0}]"#,
                ),
                false,
            ),
            plain("b-4", "assistant", "Read"),
            (
                "b-5".to_owned(),
                "user",
                "One bad attachment drops them all".to_owned(),
                Some(
                    r#"[{"type":"image","id":"ok","name":"a.png","mimeType":"image/png","sizeBytes":1},{"type":"file","id":"bad","name":"b","mimeType":"text/plain","sizeBytes":0}]"#,
                ),
                false,
            ),
            (
                "b-6".to_owned(),
                "assistant",
                "Not a list".to_owned(),
                Some(r#"{"type":"image"}"#),
                false,
            ),
            plain("b-7", "user", "Last"),
            plain("b-8", "assistant", "Done"),
        ],
    );

    // Composer contexts: records named as the attachments are, with a key order, a padded name
    // and a record of a later version the schema drops; an assistant's, which its item leaves
    // out; and two the schema refuses, so their messages have none.
    for (message, context) in [
        (
            "b-1",
            r#"{"records":[{"kind":"image","name":" shot.png ","attachmentId":"img_1","mimeType":"image/png","sizeBytes":1024,"contextId":"img_1","label":"shot.png","version":1},{"version":1,"contextId":"thread_t-1","label":"Earlier","kind":"thread","environmentId":"env-1","threadId":"t-1","title":"Earlier"},{"version":2,"contextId":"later","label":"x","kind":"skill","name":"x"}],"version":1}"#,
        ),
        ("b-2", r#"{"version":1,"records":[]}"#),
        ("b-7", "not json"),
        ("b-8", r#"{"version":2,"records":[]}"#),
    ] {
        connection
            .execute(
                "UPDATE projection_thread_messages SET context_json = ?2 WHERE message_id = ?1",
                rusqlite::params![message, context],
            )
            .unwrap();
    }

    v1_thread(&connection, "v-c-links", "p-main", &[]);
    let links: Vec<Message> = turns("c", 15)
        .into_iter()
        .enumerate()
        .map(|(index, (id, role, text))| {
            let text = match index {
                0 => r"See [\_\_init\_\_.py](src/__init__.py) and [plain](https://example.com)"
                    .to_owned(),
                2 => r"![\*shot\*](a\ b.png) &#91;x&#93; [a &#91;b&#93;](u)".to_owned(),
                _ => text,
            };
            (id, role, text, None, false)
        })
        .collect();
    v1_messages(&connection, "v-c-links", &links);

    v1_thread(&connection, "v-d-many", "p-main", &[]);
    let many: Vec<Message> = turns("d", 65)
        .into_iter()
        .map(|(id, role, text)| (id, role, text, None, false))
        .collect();
    v1_messages(&connection, "v-d-many", &many);

    v1_thread(
        &connection,
        "v-e-archived",
        "p-main",
        &[
            ("title", "   "),
            ("runtime_mode", "weird"),
            ("interaction_mode", "plan"),
            ("archived_at", &*at(40)),
        ],
    );
    v1_messages(
        &connection,
        "v-e-archived",
        &[
            plain("e-1", "user", "One"),
            plain("e-2", "assistant", "Two"),
            plain("e-3", "user", "Three"),
            plain("e-4", "assistant", "Four"),
        ],
    );

    v1_thread(&connection, "v-f-visit", "p-main", &[]);
    v1_messages(
        &connection,
        "v-f-visit",
        &[
            plain("f-1", "user", "Hi"),
            plain("f-2", "assistant", "Hello"),
        ],
    );

    v1_thread(&connection, "v-y-pin", "p-main", &[]);
    v1_messages(
        &connection,
        "v-y-pin",
        &[
            plain("y-1", "user", "One"),
            plain("y-2", "assistant", "Two"),
            plain("y-3", "user", "Three"),
            plain("y-4", "assistant", "Four"),
        ],
    );

    v1_thread(&connection, "v-zz-a", "p-two", &[]);
    v1_messages(
        &connection,
        "v-zz-a",
        &[
            plain("za-1", "user", "Hi"),
            plain("za-2", "assistant", "Hello"),
        ],
    );
    v1_thread(&connection, "v-zz-b", "p-two", &[]);
    v1_messages(&connection, "v-zz-b", &[plain("zb-1", "user", "Alone")]);
}

// ---- The script ----

/// One request: a name for reports, its method and its payload.
type Step = (String, &'static str, Value);

fn subscribe(thread: &str, bounded: bool) -> Value {
    json!({ "threadId": thread, "requestCompletionMarker": true, "acceptBoundedSnapshot": bounded })
}

/// Every read and command the script makes, in the order upstream's import takes the threads.
/// `cursor` pages `v-c-links`.
fn script(cursor: &str) -> Vec<Step> {
    let mut steps = vec![
        ("open a".to_owned(), SUBSCRIBE, subscribe("v-a-plain", true)),
        (
            "open b whole".to_owned(),
            SUBSCRIBE,
            subscribe("v-b-attach", false),
        ),
        // The route decodes the cursor before the page imports anything.
        (
            "page c refused".to_owned(),
            HISTORY,
            json!({ "thread": "v-c-links", "cursor": "nope" }),
        ),
        (
            "page c".to_owned(),
            HISTORY,
            json!({ "thread": "v-c-links", "cursor": cursor }),
        ),
        ("open d".to_owned(), SUBSCRIBE, subscribe("v-d-many", true)),
        (
            "unpin e".to_owned(),
            DISPATCH,
            json!({ "type": "thread.unpin", "commandId": "l-unpin-e", "threadId": "v-e-archived" }),
        ),
        (
            "pin y".to_owned(),
            DISPATCH,
            json!({ "type": "thread.pin", "commandId": "l-pin-y", "threadId": "v-y-pin" }),
        ),
        (
            "delete two".to_owned(),
            MUTATE,
            json!({ "type": "project.delete", "commandId": "l-delete-two", "projectId": "p-two", "force": true }),
        ),
        // A visit does not import.
        (
            "visit f".to_owned(),
            DISPATCH,
            json!({ "type": "thread.visit", "commandId": "l-visit-f", "threadId": "v-f-visit", "visitedAt": "2026-12-02T10:00:00.000Z", "opened": true }),
        ),
        ("open f".to_owned(), SUBSCRIBE, subscribe("v-f-visit", true)),
    ];
    for thread in THREADS {
        steps.push((
            format!("read {thread}"),
            SUBSCRIBE,
            subscribe(thread, false),
        ));
    }
    steps
}

/// Where the script runs.
struct Target<'a> {
    address: &'a str,
    port: u16,
    token: &'a str,
}

async fn run(target: &Target<'_>, steps: &[Step]) -> Vec<(String, Value)> {
    let mut socket = open(target.address).await;
    let bearer = format!("Bearer {}", target.token);
    let mut observations = Vec::new();
    for (index, (name, method, payload)) in steps.iter().enumerate() {
        let id = index as u64 + 1;
        let observed = match *method {
            SUBSCRIBE => {
                let mut streamed = Streamed::default();
                start_stream(&mut socket, id, SUBSCRIBE, payload).await;
                collect(
                    &mut socket,
                    id,
                    &mut streamed,
                    |items| items.iter().any(|item| item["kind"] == "synchronized"),
                    Duration::from_secs(20),
                )
                .await;
                if streamed.exit.is_none() {
                    let interrupt = json!({ "_tag": "Interrupt", "requestId": id.to_string() });
                    use futures_util::SinkExt;
                    socket
                        .send(tokio_tungstenite::tungstenite::Message::text(
                            interrupt.to_string(),
                        ))
                        .await
                        .unwrap();
                }
                json!({ "items": streamed.items, "exit": streamed.exit })
            }
            HISTORY => {
                let cursor: String = url::form_urlencoded::byte_serialize(
                    payload["cursor"].as_str().unwrap().as_bytes(),
                )
                .collect();
                let path = format!(
                    "/api/orchestration/threads/{}/history?cursor={cursor}",
                    payload["thread"].as_str().unwrap()
                );
                let (status, body) =
                    http_get(target.port, &path, &[("authorization", &bearer), PROTOCOL]).await;
                let body: Value = serde_json::from_str(&body).unwrap_or(Value::String(body));
                json!({ "status": status, "body": body })
            }
            _ => json!({ "exit": call(&mut socket, id, method, payload).await }),
        };
        observations.push((name.clone(), observed));
    }
    observations
}

static TRACE: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#""traceId":"[0-9a-f]+""#).unwrap());
/// A visit's time in epoch milliseconds, which `normalize` would leave as bare text.
static OPENED: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#""openedAt":\d+"#).unwrap());

fn normalized(observations: Vec<(String, Value)>, root: &Path) -> Vec<(String, Value)> {
    observations
        .into_iter()
        .map(|(name, value)| {
            let text = value.to_string();
            let text = TRACE.replace_all(&text, r#""traceId":"<trace>""#);
            let text = OPENED.replace_all(&text, r#""openedAt":0"#);
            let text = normalize(&text, root);
            let value = serde_json::from_str(&text)
                .unwrap_or_else(|error| panic!("{error} in {name}: {text}"));
            (name, value)
        })
        .collect()
}

fn observation_differences(left: &[(String, Value)], right: &[(String, Value)]) -> Vec<String> {
    let mut differences: Vec<String> = left
        .iter()
        .zip(right)
        .filter(|(left, right)| left.0 != right.0 || !same_text(&left.1, &right.1))
        .map(|((name, left), (_, right))| format!("{name}: {left}\n    vs {right}"))
        .collect();
    if left.len() != right.len() {
        differences.push(format!("{} answers vs {}", left.len(), right.len()));
    }
    differences
}

/// Waits until no V1 transcript is pending and no effect waits.
async fn settled(db: &Path) {
    let started = Instant::now();
    loop {
        let connection =
            Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
        let waiting: i64 = connection
            .query_row(
                "SELECT (SELECT COUNT(*) FROM orchestration_v2_legacy_imports \
                 WHERE transcript_imported_at IS NULL) + \
                 (SELECT COUNT(*) FROM orchestration_v2_effect_outbox \
                 WHERE status IN ('pending', 'running'))",
                [],
                |row| row.get(0),
            )
            .unwrap();
        if waiting == 0 {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "{waiting} still waiting"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// The table dump, each table's rows as one digest, for the recording.
fn table_digests(dump: &BTreeMap<String, Vec<String>>) -> BTreeMap<String, Value> {
    dump.iter()
        .filter(|(table, _)| !SKIPPED.contains(&table.as_str()))
        .map(|(table, rows)| (table.clone(), digest(&rows.join("\n"))))
        .collect()
}

fn own_port(address: &str) -> u16 {
    address
        .strip_prefix("ws://127.0.0.1:")
        .and_then(|rest| rest.split('/').next())
        .and_then(|port| port.parse().ok())
        .unwrap()
}

fn own_token(address: &str) -> &str {
    address.split_once('#').unwrap().1
}

fn own_target(address: &str) -> Target<'_> {
    Target {
        address,
        port: own_port(address),
        token: own_token(address),
    }
}

// ---- The recorded comparison ----

#[tokio::test(flavor = "multi_thread")]
async fn own_mode_matches_the_recorded_upstream() {
    let recorded: Value = serde_json::from_str(&std::fs::read_to_string(FIXTURE).unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    for folder in ["main", "two"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }
    let base = dir.path().join("own");
    let db_path = {
        let db = own::db::Database::open(&base.join("userdata")).unwrap();
        let path = db.path().to_owned();
        drop(db);
        let seed: BTreeMap<String, Vec<Value>> =
            serde_json::from_value(recorded["seed"].clone()).unwrap();
        load_rows(&path, &root, &seed);
        path
    };
    let (_own, address) = start_own(&base).await;
    let cursor = recorded["cursor"].as_str().unwrap();
    let observations = normalized(run(&own_target(&address), &script(cursor)).await, &root);
    settled(&db_path).await;
    let digests: Vec<(String, Value)> = observations
        .iter()
        .map(|(name, value)| (name.clone(), digest(&value.to_string())))
        .collect();
    let expected: Vec<(String, Value)> =
        serde_json::from_value(recorded["observations"].clone()).unwrap();
    let mut differences = observation_differences(&expected, &digests);
    let tables: BTreeMap<String, Value> =
        serde_json::from_value(recorded["tables"].clone()).unwrap();
    let own_tables = table_digests(&dump(&db_path, &root, None));
    for (table, expected) in &tables {
        if own_tables.get(table) != Some(expected) {
            differences.push(format!("table {table} differs"));
        }
    }
    assert!(
        differences.is_empty(),
        "own mode differs from the recording:\n{}",
        differences.join("\n")
    );
}

// ---- The harness ----

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    for folder in ["main", "two"] {
        std::fs::create_dir_all(root.join(folder)).unwrap();
    }

    // A database upstream made, with two projects.
    let upstream = start_upstream(&checkout, &node, &scratch);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let mut socket = open(&address).await;
    for (index, (id, folder)) in [("p-main", "main"), ("p-two", "two")].iter().enumerate() {
        let exit = call(
            &mut socket,
            index as u64 + 1,
            MUTATE,
            &json!({ "type": "project.create", "commandId": format!("s-{id}"), "projectId": id, "title": id, "workspaceRoot": root.join(folder) }),
        )
        .await;
        assert_eq!(exit["_tag"], "Success", "{exit}");
    }
    drop(socket);
    eprintln!("stopping upstream (pid {})", upstream.pid());
    drop(upstream);

    // V1 threads, their shells imported and their transcripts pending.
    seed_v1(&upstream_db);
    let output = std::process::Command::new(&node)
        .current_dir(&checkout)
        .env("HOME", scratch.join("upstream-home"))
        .arg(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/reconcile-legacy-shells.ts"),
        )
        .arg(&checkout)
        .arg(&upstream_db)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    eprintln!("shells: {}", String::from_utf8_lossy(&output.stdout).trim());
    let skipped: Vec<&str> = SKIPPED.iter().chain(DERIVED).copied().collect();
    let pending = raw_rows(&upstream_db, &root, &skipped);
    let background_base = scratch.join("own-background");
    let demand_base = scratch.join("own-demand");
    for base in [&background_base, &demand_base] {
        harness::copy_database(&upstream_db, &base.join("userdata"));
    }

    let upstream = start_upstream(&checkout, &node, &scratch);
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    settled(&upstream_db).await;
    let (background, background_address) = start_own(&background_base).await;
    background.import_legacy_transcripts_later();
    let background_db = background_base.join("userdata/statev2.sqlite");
    settled(&background_db).await;
    let (_demand, demand_address) = start_own(&demand_base).await;
    let demand_db = demand_base.join("userdata/statev2.sqlite");

    let upstream_target = Target {
        address: &upstream_address,
        port: upstream.port,
        token: &upstream.token,
    };
    // The cursor `v-c-links` pages from, as upstream's bounded snapshot gives it.
    let opened = run(
        &upstream_target,
        &[("cursor".to_owned(), SUBSCRIBE, subscribe("v-c-links", true))],
    )
    .await;
    let cursor = opened[0].1["items"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|item| item["historyCursor"].as_str().map(ToOwned::to_owned))
        .expect("v-c-links has older turns");
    let steps = script(&cursor);

    let upstream_observations = normalized(run(&upstream_target, &steps).await, &root);
    settled(&upstream_db).await;
    let background_observations =
        normalized(run(&own_target(&background_address), &steps).await, &root);
    settled(&background_db).await;
    let demand_observations = normalized(run(&own_target(&demand_address), &steps).await, &root);
    settled(&demand_db).await;

    let upstream_tables = dump(&upstream_db, &root, None);
    let mut differences = Vec::new();
    for (name, observations, db) in [
        ("background", &background_observations, &background_db),
        ("on demand", &demand_observations, &demand_db),
    ] {
        for difference in observation_differences(&upstream_observations, observations) {
            differences.push(format!("{name}: {difference}"));
        }
        for difference in table_differences(&upstream_tables, &dump(db, &root, None)) {
            differences.push(format!("{name}: {difference}"));
        }
    }
    let lines: Vec<String> = upstream_observations
        .iter()
        .map(|observation| serde_json::to_string(observation).unwrap())
        .collect();
    std::fs::write(scratch.join("upstream.jsonl"), lines.join("\n")).unwrap();
    eprintln!("{} steps, {} differences", steps.len(), differences.len());
    for difference in &differences {
        eprintln!("  {difference}");
    }
    if std::env::var_os("TERN_RECORD").is_some() {
        let recorded = json!({
            "seed": pending,
            "cursor": cursor,
            "observations": upstream_observations
                .iter()
                .map(|(name, value)| (name.clone(), digest(&value.to_string())))
                .collect::<Vec<_>>(),
            "tables": table_digests(&upstream_tables),
        });
        std::fs::write(FIXTURE, serde_json::to_string(&recorded).unwrap() + "\n").unwrap();
        eprintln!("recorded {FIXTURE}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}

// ---- Measuring ----

/// 20 projects and 1,000 V1 threads of 20 messages each, written into a stopped upstream's
/// database.
fn seed_filler(db: &Path) {
    let mut connection = Connection::open(db).unwrap();
    let transaction = connection.transaction().unwrap();
    for thread in 0..1_000 {
        let id = format!("m-{thread:04}");
        v1_thread(&transaction, &id, &format!("p-{:02}", thread % 20), &[]);
        let messages: Vec<Message> = turns(&id, 10)
            .into_iter()
            .map(|(id, role, text)| (id, role, text, None, false))
            .collect();
        v1_messages(&transaction, &id, &messages);
    }
    transaction.commit().unwrap();
}

/// The time between the first and the last import a server marked done.
fn import_span_ms(db: &Path) -> i64 {
    let connection =
        Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let (first, last): (String, String) = connection
        .query_row(
            "SELECT MIN(transcript_imported_at), MAX(transcript_imported_at) \
             FROM orchestration_v2_legacy_imports",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let ms = |text: &str| text.parse::<jiff::Timestamp>().unwrap().as_millisecond();
    ms(&last) - ms(&first)
}

/// From connecting to the completion marker of a bounded subscription, in milliseconds.
async fn time_opening(address: &str, thread: &str) -> f64 {
    let started = Instant::now();
    let mut socket = open(address).await;
    let mut streamed = Streamed::default();
    start_stream(&mut socket, 1, SUBSCRIBE, &subscribe(thread, true)).await;
    collect(
        &mut socket,
        1,
        &mut streamed,
        |items| items.iter().any(|item| item["kind"] == "synchronized"),
        Duration::from_secs(20),
    )
    .await;
    assert!(streamed.exit.is_none(), "{thread} opens");
    started.elapsed().as_secs_f64() * 1000.0
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

/// Release builds against a scratch upstream:
///
/// ```sh
/// TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> TERN_HARNESS_DIR=<scratch dir> \
///   cargo test --release -p tern-server --test own_legacy_import -- --ignored measure --nocapture
/// ```
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the comment"]
async fn measure() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    let upstream = start_upstream(&checkout, &node, &scratch);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let mut socket = open(&address).await;
    for project in 0..20 {
        let id = format!("p-{project:02}");
        std::fs::create_dir_all(root.join(&id)).unwrap();
        let exit = call(
            &mut socket,
            project + 1,
            MUTATE,
            &json!({ "type": "project.create", "commandId": format!("s-{id}"), "projectId": id, "title": id, "workspaceRoot": root.join(&id) }),
        )
        .await;
        assert_eq!(exit["_tag"], "Success", "{exit}");
    }
    drop(socket);
    drop(upstream);
    seed_filler(&upstream_db);
    let output = std::process::Command::new(&node)
        .current_dir(&checkout)
        .env("HOME", scratch.join("upstream-home"))
        .arg(
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/reconcile-legacy-shells.ts"),
        )
        .arg(&checkout)
        .arg(&upstream_db)
        .output()
        .unwrap();
    assert!(output.status.success());
    eprintln!("shells: {}", String::from_utf8_lossy(&output.stdout).trim());
    let background_base = scratch.join("own-background");
    let demand_base = scratch.join("own-demand");
    for base in [&background_base, &demand_base] {
        harness::copy_database(&upstream_db, &base.join("userdata"));
    }

    let upstream = start_upstream(&checkout, &node, &scratch);
    settled(&upstream_db).await;
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    eprintln!(
        "upstream: background import of 1,000 threads took {} ms; {} MB RSS",
        import_span_ms(&upstream_db),
        rss_kb(upstream.pid()) / 1024
    );
    let mut imported = Vec::new();
    for thread in 0..20 {
        imported.push(time_opening(&upstream_address, &format!("m-{thread:04}")).await);
    }
    eprintln!(
        "upstream: opening an imported thread, median {:.1} ms",
        median(imported)
    );
    drop(upstream);

    let own_rss = || rss_kb(std::process::id()) / 1024;
    let (background, _) = start_own(&background_base).await;
    let before = own_rss();
    let started = Instant::now();
    background.import_legacy_transcripts_later();
    settled(&background_base.join("userdata/statev2.sqlite")).await;
    eprintln!(
        "own mode: background import of 1,000 threads took {} ms by its rows, {:.0} ms in all; \
         {before} MB RSS before, {} MB after",
        import_span_ms(&background_base.join("userdata/statev2.sqlite")),
        started.elapsed().as_secs_f64() * 1000.0,
        own_rss()
    );
    drop(background);

    let (_demand, demand_address) = start_own(&demand_base).await;
    let mut first = Vec::new();
    let mut again = Vec::new();
    for thread in 0..20 {
        let thread = format!("m-{thread:04}");
        first.push(time_opening(&demand_address, &thread).await);
        again.push(time_opening(&demand_address, &thread).await);
    }
    eprintln!(
        "own mode: opening a pending thread (import included), median {:.1} ms; \
         opening it again, median {:.1} ms",
        median(first),
        median(again)
    );
}
