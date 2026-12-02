//! Own mode's thread reads against upstream's: `orchestration.subscribeThread` (bounded and
//! whole snapshots, resumes, the completion marker and live updates after commands) and the
//! thread history route.
//!
//! `differential` seeds a scratch upstream server whose provider is the dev Replay agent, so
//! threads get real runs, messages and work items without a paid model. It copies the database
//! for own mode, makes the same reads of both and compares every item, exit and page:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> [TERN_UPSTREAM_PORT=<port>] [TERN_RECORD=1] \
//!   cargo test -p tern-server --test own_thread_reads -- --ignored differential --nocapture
//! ```
//!
//! `TERN_RECORD=1` records the rows of a few of the threads and digests of upstream's answers to
//! their reads into `fixtures/own-thread-reads.json`; `own_mode_matches_the_recorded_upstream`
//! loads those rows into a new database and makes the same reads of own mode alone.

mod harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use regex::Regex;
use rusqlite::Connection;
use serde_json::{Value, json};
use tern_server::own;

use harness::*;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/own-thread-reads.json"
);

const DISPATCH: &str = "orchestration.dispatchCommand";
const SUBSCRIBE: &str = "orchestration.subscribeThread";
const PROTOCOL: (&str, &str) = ("x-t3-orchestration-protocol", "2");

/// Tables a server writes for itself, which the recording leaves out.
const SKIPPED: &[&str] = &[
    "auth_sessions",
    "auth_pairing_links",
    "effect_sql_migrations",
];

/// The seeded threads: the Replay scenario each runs and how many messages it gets.
const THREADS: &[(&str, &str, usize)] = &[
    ("t-empty", "showcase", 0),
    ("t-show", "showcase", 2),
    ("t-todo", "todo-list", 2),
    ("t-multi", "multi-turn", 3),
    ("t-command", "command-output", 1),
    ("t-approval", "approval", 1),
    ("t-question", "question", 1),
    ("t-heavy", "bench-heavy", 1),
    ("t-long", "multi-turn", 48),
    ("t-paged", "multi-turn", 12),
    ("t-live", "showcase", 1),
];

/// The threads the recording keeps, so the fixture stays small: `t-paged` has one older page.
const RECORDED: &[&str] = &["t-empty", "t-show", "t-command", "t-question", "t-paged"];

// ---- Seeding ----

fn settings(node: &Path, checkout: &Path) -> Value {
    json!({
        "providerInstances": {
            "devReplay": {
                "displayName": "Replay (dev)",
                "driver": "acpRegistry",
                "config": {
                    "source": "local",
                    "commandPath": node,
                    "commandArgs": [checkout.join("apps/server/scripts/dev-replay-agent.ts")],
                },
            },
        },
    })
}

fn create_thread(thread: &str, scenario: &str) -> Value {
    json!({
        "type": "thread.create",
        "commandId": format!("s-{thread}"),
        "threadId": thread,
        "projectId": "p-main",
        "title": format!("Thread {thread}"),
        "createdBy": "user",
        "creationSource": "web",
        "modelSelection": { "instanceId": "devReplay", "model": scenario },
        // The approval scenario asks only when approvals are required.
        "runtimeMode": if scenario == "approval" { "approval-required" } else { "full-access" },
        "interactionMode": "default",
        "branch": null,
        "worktreePath": null,
    })
}

fn message(thread: &str, index: usize) -> Value {
    json!({
        "type": "message.dispatch",
        "commandId": format!("s-{thread}-m{index}"),
        "threadId": thread,
        "messageId": format!("m-{thread}-{index}"),
        "text": format!("Message {index} to {thread}"),
        "attachments": [],
        "createdBy": "user",
        "creationSource": "web",
        "dispatchMode": { "type": "start_immediately" },
        "deliveryIntent": "auto",
    })
}

/// Waits until none of the thread's runs is under way, or one waits on the user.
async fn settle(db: &Path, thread: &str, runs: usize) {
    let started = Instant::now();
    loop {
        let (count, busy): (i64, i64) = Connection::open_with_flags(
            db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .and_then(|connection| {
            connection.query_row(
                "SELECT COUNT(*), COALESCE(SUM(status IN ('preparing', 'queued', 'starting', 'running')), 0) \
                 * NOT EXISTS (SELECT 1 FROM orchestration_v2_projection_runtime_requests \
                   WHERE thread_id = ?1 AND resolved_at IS NULL) \
                 FROM orchestration_v2_projection_runs WHERE thread_id = ?1",
                [thread],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        })
        .unwrap_or((0, 1));
        if count as usize >= runs && busy == 0 {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(300),
            "{thread} did not settle: {count} runs, {busy} busy"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn seed(socket: &mut Socket, db: &Path, root: &Path) {
    let mut id = 1000;
    let mut send = async |socket: &mut Socket, payload: Value| {
        id += 1;
        let method = if payload["type"] == "project.create" {
            "projects.mutate"
        } else {
            DISPATCH
        };
        let exit = call(socket, id, method, &payload).await;
        assert_eq!(exit["_tag"], "Success", "seeding {payload}: {exit}");
    };
    send(
        socket,
        json!({ "type": "project.create", "commandId": "s-p-main", "projectId": "p-main", "title": "Main", "workspaceRoot": root.join("main") }),
    )
    .await;
    for (thread, scenario, _) in THREADS {
        send(socket, create_thread(thread, scenario)).await;
    }
    for (thread, _, messages) in THREADS {
        for index in 0..*messages {
            send(socket, message(thread, index)).await;
            settle(db, thread, index + 1).await;
        }
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
}

// ---- The reads ----

/// One observation: a stream's items and exit, or a page's status and body.
type Observation = (String, Value);

static TRACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""traceId":"[0-9a-f]+""#).unwrap());

fn normalize_observation(value: &Value, root: &Path) -> Value {
    let text = TRACE
        .replace_all(&value.to_string(), r#""traceId":"<trace>""#)
        .into_owned();
    serde_json::from_str(&normalize(&text, root)).unwrap()
}

fn subscribe_payload(thread: &str, after: Option<i64>, bounded: bool) -> Value {
    let mut payload = json!({
        "threadId": thread,
        "requestCompletionMarker": true,
        "acceptBoundedSnapshot": bounded,
    });
    if let Some(after) = after {
        payload["afterSequence"] = json!(after);
    }
    payload
}

fn synchronized(items: &[Value]) -> bool {
    items.iter().any(|item| item["kind"] == "synchronized")
}

/// Opens a subscription on a new socket and reads it until it is synchronized or ends.
async fn opening(address: &str, payload: &Value) -> Streamed {
    let mut socket = open(address).await;
    let mut streamed = Streamed::default();
    start_stream(&mut socket, 1, SUBSCRIBE, payload).await;
    collect(
        &mut socket,
        1,
        &mut streamed,
        synchronized,
        Duration::from_secs(20),
    )
    .await;
    streamed
}

fn observed(streamed: &Streamed) -> Value {
    json!({ "items": streamed.items, "exit": streamed.exit })
}

/// The sequences of a thread's events, oldest first.
fn sequences(db: &Path, thread: &str) -> Vec<i64> {
    let connection =
        Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    connection
        .prepare("SELECT sequence FROM orchestration_events WHERE stream_id = ?1 ORDER BY sequence")
        .unwrap()
        .query_map([thread], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

/// The cursors a resume is tried from: none of the thread's events yet, one, half of them,
/// all but three and all.
fn resume_points(sequences: &[i64]) -> Vec<i64> {
    let mut points = vec![0];
    if let (Some(first), Some(last)) = (sequences.first(), sequences.last()) {
        points.extend([
            *first,
            sequences[sequences.len() / 2],
            sequences[sequences.len().saturating_sub(4)],
            *last,
        ]);
    }
    points.dedup();
    points
}

fn history_path(thread: &str, cursor: &str) -> String {
    let cursor: String = url::form_urlencoded::byte_serialize(cursor.as_bytes()).collect();
    format!("/api/orchestration/threads/{thread}/history?cursor={cursor}")
}

fn history_cursor(items: &[Value]) -> Option<String> {
    items
        .iter()
        .find_map(|item| item["historyCursor"].as_str().map(ToOwned::to_owned))
}

/// An HTTP header's name and value.
type Header<'a> = (&'a str, &'a str);

/// Where reads go, and which threads they read: `paged` has older pages.
struct Target<'a> {
    address: &'a str,
    port: u16,
    token: &'a str,
    threads: &'a [&'a str],
    paged: &'a str,
}

/// Every read but the live ones: what a server answers from the same database.
async fn reads(target: &Target<'_>, resumes: &BTreeMap<String, Vec<i64>>) -> Vec<Observation> {
    let Target {
        address,
        port,
        token,
        threads,
        paged: long,
    } = *target;
    let mut observations = Vec::new();
    let bearer = format!("Bearer {token}");
    let auth = ("authorization", bearer.as_str());
    for thread in threads.iter().copied().chain(["t-missing"]) {
        let bounded = opening(address, &subscribe_payload(thread, None, true)).await;
        observations.push((format!("{thread} bounded"), observed(&bounded)));
        let whole = opening(address, &subscribe_payload(thread, None, false)).await;
        observations.push((format!("{thread} whole"), observed(&whole)));
        for after in resumes.get(thread).into_iter().flatten() {
            let resumed = opening(address, &subscribe_payload(thread, Some(*after), true)).await;
            observations.push((format!("{thread} after {after}"), observed(&resumed)));
        }
        // Older pages, each from the cursor the one before it gave.
        let mut cursor = history_cursor(&bounded.items);
        let mut page = 0;
        while let Some(at) = cursor.take()
            && page < 8
        {
            let (status, body) =
                http_get(port, &history_path(thread, &at), &[auth, PROTOCOL]).await;
            let body: Value = serde_json::from_str(&body).unwrap_or(Value::String(body));
            cursor = body["nextCursor"].as_str().map(ToOwned::to_owned);
            observations.push((
                format!("{thread} history {page}"),
                json!({ "status": status, "body": body }),
            ));
            page += 1;
        }
    }
    // A cursor for another thread, and requests the route turns away.
    let bounded = opening(address, &subscribe_payload(long, None, true)).await;
    let cursor = history_cursor(&bounded.items).unwrap_or_default();
    let requests: Vec<(&str, String, Vec<Header>)> = vec![
        (
            "other thread's cursor",
            history_path("t-show", &cursor),
            vec![auth, PROTOCOL],
        ),
        (
            "missing thread",
            history_path("t-missing", &cursor),
            vec![auth, PROTOCOL],
        ),
        (
            "garbage cursor",
            history_path(long, "garbage"),
            vec![auth, PROTOCOL],
        ),
        (
            "blank cursor",
            history_path(long, "  "),
            vec![auth, PROTOCOL],
        ),
        (
            "no cursor",
            format!("/api/orchestration/threads/{long}/history"),
            vec![auth, PROTOCOL],
        ),
        ("no protocol", history_path(long, &cursor), vec![auth]),
        (
            "wrong protocol",
            history_path(long, &cursor),
            vec![auth, (PROTOCOL.0, "1")],
        ),
        ("no token", history_path(long, &cursor), vec![PROTOCOL]),
        (
            "wrong token",
            history_path(long, &cursor),
            vec![("authorization", "Bearer wrong"), PROTOCOL],
        ),
    ];
    for (name, path, headers) in requests {
        let (status, body) = http_get(port, &path, &headers).await;
        let body: Value = serde_json::from_str(&body).unwrap_or(Value::String(body));
        observations.push((
            format!("history: {name}"),
            json!({ "status": status, "body": body }),
        ));
    }
    observations
}

/// The commands sent while two threads are watched. Own mode leaves detaching a provider
/// session to PR 9a, so archive and delete go to a thread that never ran.
fn live_commands() -> Vec<Value> {
    let command = |id: &str, kind: &str, thread: &str, extra: Value| {
        let mut payload = json!({ "type": kind, "commandId": id, "threadId": thread });
        for (key, value) in extra.as_object().unwrap() {
            payload[key] = value.clone();
        }
        payload
    };
    vec![
        command(
            "l-rename",
            "thread.metadata.update",
            "t-empty",
            json!({ "title": "Live" }),
        ),
        command("l-pin", "thread.pin", "t-empty", json!({})),
        command("l-archive", "thread.archive", "t-empty", json!({})),
        command("l-unarchive", "thread.unarchive", "t-empty", json!({})),
        command("l-unpin", "thread.unpin", "t-empty", json!({})),
        command("l-pin-show", "thread.pin", "t-show", json!({})),
        command(
            "l-plan",
            "thread.interaction-mode.set",
            "t-show",
            json!({ "interactionMode": "plan" }),
        ),
        command("l-unread", "thread.mark-unread", "t-show", json!({})),
        command(
            "l-rename-show",
            "thread.metadata.update",
            "t-show",
            json!({ "title": "Shown" }),
        ),
        command("l-delete", "thread.delete", "t-empty", json!({})),
    ]
}

/// Watches two threads, sends the commands and reads what each subscription got after it was
/// synchronized; then subscribes to the deleted thread.
async fn live(address: &str) -> Vec<Observation> {
    let mut watched = Vec::new();
    for (thread, bounded) in [("t-empty", true), ("t-show", false)] {
        let mut socket = open(address).await;
        let mut streamed = Streamed::default();
        start_stream(
            &mut socket,
            1,
            SUBSCRIBE,
            &subscribe_payload(thread, None, bounded),
        )
        .await;
        collect(
            &mut socket,
            1,
            &mut streamed,
            synchronized,
            Duration::from_secs(20),
        )
        .await;
        assert!(synchronized(&streamed.items), "{thread} synchronized");
        watched.push((thread, socket, streamed.items.len(), streamed));
    }
    let mut commands = open(address).await;
    let mut observations = Vec::new();
    for (index, payload) in live_commands().iter().enumerate() {
        let exit = call(&mut commands, index as u64 + 1, DISPATCH, payload).await;
        observations.push((format!("live: {}", payload["commandId"]), exit));
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    for (thread, mut socket, opened, mut streamed) in watched {
        collect(
            &mut socket,
            1,
            &mut streamed,
            |_| false,
            Duration::from_secs(3),
        )
        .await;
        let after = json!({ "items": streamed.items[opened..], "exit": streamed.exit });
        observations.push((format!("live: {thread} after commands"), after));
    }
    let deleted = opening(address, &subscribe_payload("t-empty", None, true)).await;
    observations.push(("live: deleted thread".to_owned(), observed(&deleted)));
    observations
}

fn differences(upstream: &[Observation], own: &[Observation]) -> Vec<String> {
    let mut differences = Vec::new();
    if upstream.len() != own.len() {
        differences.push(format!(
            "upstream made {} observations, own mode {}",
            upstream.len(),
            own.len()
        ));
    }
    for ((name, upstream), (own_name, own)) in upstream.iter().zip(own) {
        if name != own_name {
            differences.push(format!("{name}: own mode observed {own_name} in its place"));
        } else if upstream != own {
            differences.push(format!(
                "{name}:\n    upstream {}\n    own mode {}",
                first_difference(upstream, own),
                first_difference(own, upstream)
            ));
        }
    }
    differences
}

/// The part of `left` around where it first differs from `right`.
fn first_difference(left: &Value, right: &Value) -> String {
    let (left, right) = (left.to_string(), right.to_string());
    let at = left
        .bytes()
        .zip(right.bytes())
        .position(|(left, right)| left != right)
        .unwrap_or(left.len().min(right.len()));
    let start = left.floor_char_boundary(at.saturating_sub(120));
    let end = left.ceil_char_boundary((at + 240).min(left.len()));
    format!("…{}… ({} bytes)", &left[start..end], left.len())
}

fn normalized(observations: Vec<Observation>, root: &Path) -> Vec<Observation> {
    observations
        .into_iter()
        .map(|(name, value)| (name, normalize_observation(&value, root)))
        .collect()
}

// ---- Recording ----

/// Every table's rows, the workspace root taken out, so a replay can load them.
fn raw_rows(db: &Path, root: &Path) -> BTreeMap<String, Vec<Value>> {
    let connection =
        Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let tables: Vec<String> = connection
        .prepare(
            // `sqlite_sequence` too: new events continue the recorded sequences, rows of threads
            // left out or not.
            "SELECT name FROM sqlite_schema WHERE type = 'table' \
             AND (name NOT LIKE 'sqlite_%' OR name = 'sqlite_sequence') \
             AND sql NOT LIKE 'CREATE VIRTUAL TABLE%' ORDER BY name",
        )
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let mut rows_by_table = BTreeMap::new();
    for table in tables {
        // The search index's tables rebuild from the messages.
        if SKIPPED.contains(&table.as_str()) || table.contains("_search_") {
            continue;
        }
        // A table without a rowid keeps its primary key's order.
        let order = if connection
            .prepare(&format!("SELECT rowid FROM \"{table}\" LIMIT 0"))
            .is_ok()
        {
            "rowid"
        } else {
            "1"
        };
        let mut statement = connection
            .prepare(&format!("SELECT * FROM \"{table}\" ORDER BY {order}"))
            .unwrap();
        let columns: Vec<String> = statement.column_names().map(ToOwned::to_owned).collect();
        let rows: Vec<Value> = statement
            .query_map([], |row| {
                let mut object = serde_json::Map::new();
                for (index, column) in columns.iter().enumerate() {
                    let value = match row.get_ref(index)? {
                        rusqlite::types::ValueRef::Null => Value::Null,
                        rusqlite::types::ValueRef::Integer(value) => json!(value),
                        rusqlite::types::ValueRef::Real(value) => json!(value),
                        rusqlite::types::ValueRef::Text(text) => json!(
                            String::from_utf8_lossy(text).replace(&*root.to_string_lossy(), ROOT)
                        ),
                        rusqlite::types::ValueRef::Blob(_) => panic!("{table} holds a blob"),
                    };
                    object.insert(column.clone(), value);
                }
                Ok(Value::Object(object))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        if !rows.is_empty() {
            rows_by_table.insert(table, rows);
        }
    }
    rows_by_table
}

/// Loads recorded rows into a database, the workspace root put back.
fn load_rows(db: &Path, root: &Path, tables: &BTreeMap<String, Vec<Value>>) {
    let mut connection = Connection::open(db).unwrap();
    let transaction = connection.transaction().unwrap();
    for (table, rows) in tables {
        transaction
            .execute(&format!("DELETE FROM \"{table}\""), [])
            .unwrap();
        for row in rows {
            let object = row.as_object().unwrap();
            let columns: Vec<String> = object.keys().map(|key| format!("\"{key}\"")).collect();
            let marks: Vec<String> = (1..=object.len())
                .map(|index| format!("?{index}"))
                .collect();
            let values: Vec<rusqlite::types::Value> = object
                .values()
                .map(|value| match value {
                    Value::Null => rusqlite::types::Value::Null,
                    Value::Number(number) if number.is_i64() => {
                        rusqlite::types::Value::Integer(number.as_i64().unwrap())
                    }
                    Value::Number(number) => rusqlite::types::Value::Real(number.as_f64().unwrap()),
                    Value::String(text) => {
                        rusqlite::types::Value::Text(text.replace(ROOT, &root.to_string_lossy()))
                    }
                    other => panic!("{table} holds {other}"),
                })
                .collect();
            transaction
                .execute(
                    &format!(
                        "INSERT INTO \"{table}\" ({}) VALUES ({})",
                        columns.join(", "),
                        marks.join(", ")
                    ),
                    rusqlite::params_from_iter(values),
                )
                .unwrap();
        }
    }
    transaction.commit().unwrap();
}

fn resumes_for(db: &Path) -> BTreeMap<String, Vec<i64>> {
    THREADS
        .iter()
        .map(|(thread, ..)| ((*thread).to_owned(), resume_points(&sequences(db, thread))))
        .collect()
}

/// The rows of the recorded threads, and those of no thread.
fn recorded_rows(rows: BTreeMap<String, Vec<Value>>) -> BTreeMap<String, Vec<Value>> {
    let other_thread = |row: &Value| {
        ["thread_id", "stream_id"].iter().any(|column| {
            row[*column].as_str().is_some_and(|thread| {
                THREADS.iter().any(|(seeded, ..)| *seeded == thread) && !RECORDED.contains(&thread)
            })
        })
    };
    rows.into_iter()
        .map(|(table, rows)| {
            (
                table,
                rows.into_iter().filter(|row| !other_thread(row)).collect(),
            )
        })
        .collect()
}

/// FNV-1a over an observation's JSON, with its length: the recording keeps these, not the
/// answers, which the differential compares in full.
fn digests(observations: &[Observation]) -> Vec<Observation> {
    observations
        .iter()
        .map(|(name, value)| {
            let text = value.to_string();
            let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
            });
            (
                name.clone(),
                json!({ "fnv": format!("{hash:016x}"), "bytes": text.len() }),
            )
        })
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

// ---- The recorded comparison ----

#[tokio::test(flavor = "multi_thread")]
async fn own_mode_matches_the_recorded_upstream() {
    let recorded: Value = serde_json::from_str(&std::fs::read_to_string(FIXTURE).unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    std::fs::create_dir_all(root.join("main")).unwrap();
    let base = dir.path().join("own");
    {
        let db = own::db::Database::open(&base.join("userdata")).unwrap();
        let path = db.path().to_owned();
        drop(db);
        let seed: BTreeMap<String, Vec<Value>> =
            serde_json::from_value(recorded["seed"].clone()).unwrap();
        load_rows(&path, &root, &seed);
    }
    let resumes: BTreeMap<String, Vec<i64>> =
        serde_json::from_value(recorded["resumes"].clone()).unwrap();
    let (_own, address) = start_own(&base).await;
    let target = Target {
        address: &address,
        port: own_port(&address),
        token: own_token(&address),
        threads: RECORDED,
        paged: "t-paged",
    };
    let mut observations = reads(&target, &resumes).await;
    observations.extend(live(&address).await);
    let recorded: Vec<Observation> =
        serde_json::from_value(recorded["observations"].clone()).unwrap();
    let observations = normalized(observations, &root);
    let differences = differences(&recorded, &digests(&observations));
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
    std::fs::create_dir_all(root.join("main")).unwrap();
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    std::fs::write(
        userdata.join("settings.json"),
        settings(&node, &checkout).to_string(),
    )
    .unwrap();
    let upstream = start_upstream(&checkout, &node, &scratch);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );

    let started = Instant::now();
    let mut socket = open(&upstream_address).await;
    seed(&mut socket, &upstream_db, &root).await;
    eprintln!("seeded in {:.0} s", started.elapsed().as_secs_f64());
    drop(socket);
    let seeded = raw_rows(&upstream_db, &root);
    let resumes = resumes_for(&upstream_db);

    let own_base = scratch.join("own");
    own::copy::copy_database(&upstream_db, &own_base.join("userdata")).unwrap();
    std::fs::write(
        own_base.join("userdata/settings.json"),
        settings_text(&upstream.base_dir).unwrap(),
    )
    .unwrap();
    let (_own, own_address) = start_own(&own_base).await;

    let all: Vec<&str> = THREADS.iter().map(|(thread, ..)| *thread).collect();
    let upstream_target = Target {
        address: &upstream_address,
        port: upstream.port,
        token: &upstream.token,
        threads: &all,
        paged: "t-long",
    };
    let own_target = Target {
        address: &own_address,
        port: own_port(&own_address),
        token: own_token(&own_address),
        threads: &all,
        paged: "t-long",
    };
    let mut upstream_observations = reads(&upstream_target, &resumes).await;
    let mut own_observations = reads(&own_target, &resumes).await;
    // What the replay reads, before the live commands change the threads.
    let mut recording = Vec::new();
    if std::env::var_os("TERN_RECORD").is_some() {
        let target = Target {
            threads: RECORDED,
            paged: "t-paged",
            ..upstream_target
        };
        recording = reads(&target, &resumes).await;
    }
    let upstream_live = live(&upstream_address).await;
    recording.extend(upstream_live.iter().cloned());
    upstream_observations.extend(upstream_live);
    own_observations.extend(live(&own_address).await);

    let upstream_observations = normalized(upstream_observations, &root);
    let own_observations = normalized(own_observations, &root);
    for (name, observations) in [
        ("upstream", &upstream_observations),
        ("own", &own_observations),
    ] {
        let lines: Vec<String> = observations
            .iter()
            .map(|observation| serde_json::to_string(observation).unwrap())
            .collect();
        std::fs::write(scratch.join(format!("{name}.jsonl")), lines.join("\n")).unwrap();
    }
    let differences = differences(&upstream_observations, &own_observations);
    eprintln!("{} differences", differences.len());
    for difference in &differences {
        eprintln!("  {difference}");
    }
    if std::env::var_os("TERN_RECORD").is_some() {
        let resumes: BTreeMap<&String, &Vec<i64>> = resumes
            .iter()
            .filter(|(thread, _)| RECORDED.contains(&thread.as_str()))
            .collect();
        let recorded = json!({
            "seed": recorded_rows(seeded),
            "resumes": resumes,
            "observations": digests(&normalized(recording, &root)),
        });
        std::fs::write(FIXTURE, serde_json::to_string(&recorded).unwrap() + "\n").unwrap();
        eprintln!("recorded {FIXTURE}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}

// ---- Measuring ----

/// Projects and threads beside the seeded ones, so there are 20 projects and 1,000 threads.
async fn seed_filler(socket: &mut Socket, root: &Path) {
    let mut id = 100_000;
    for project in 1..20 {
        let folder = root.join(format!("project-{project}"));
        std::fs::create_dir_all(&folder).unwrap();
        id += 1;
        let payload = json!({ "type": "project.create", "commandId": format!("f-p-{project}"), "projectId": format!("p-{project}"), "title": format!("Project {project}"), "workspaceRoot": folder });
        let exit = call(socket, id, "projects.mutate", &payload).await;
        assert_eq!(exit["_tag"], "Success", "{exit}");
    }
    for thread in THREADS.len()..1000 {
        id += 1;
        let mut payload = create_thread(&format!("t-filler-{thread}"), "showcase");
        payload["projectId"] = json!(format!("p-{}", 1 + thread % 19));
        let exit = call(socket, id, DISPATCH, &payload).await;
        assert_eq!(exit["_tag"], "Success", "{exit}");
    }
}

/// Milliseconds from connecting to the completion marker of a bounded subscription.
async fn time_opening(address: &str, thread: &str) -> f64 {
    let started = Instant::now();
    let streamed = opening(address, &subscribe_payload(thread, None, true)).await;
    assert!(
        synchronized(&streamed.items),
        "{thread}: {:?}",
        streamed.exit
    );
    started.elapsed().as_secs_f64() * 1000.0
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

async fn measure_server(label: &str, address: &str, port: u16, token: &str) {
    const ROUNDS: usize = 20;
    for (name, thread) in [("small", "t-show"), ("large", "t-long")] {
        let mut times = Vec::new();
        for _ in 0..ROUNDS {
            times.push(time_opening(address, thread).await);
        }
        eprintln!(
            "{label}: subscribeThread {name} ({thread}) connect to synchronized, median {:.1} ms",
            median(times)
        );
    }
    let opened = opening(address, &subscribe_payload("t-long", None, true)).await;
    let cursor = history_cursor(&opened.items).expect("t-long has older pages");
    let bearer = format!("Bearer {token}");
    let mut times = Vec::new();
    for _ in 0..ROUNDS {
        let started = Instant::now();
        let (status, _) = http_get(
            port,
            &history_path("t-long", &cursor),
            &[("authorization", &bearer), PROTOCOL],
        )
        .await;
        assert_eq!(status, 200);
        times.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    eprintln!(
        "{label}: history page (t-long), median {:.1} ms",
        median(times)
    );
}

/// Subscription and history latency and memory with 20 projects and 1,000 threads, upstream
/// against `tern-server --own` on a copy. Run it with release builds:
///
/// ```sh
/// TERN_UPSTREAM_DIR=… TERN_NODE=… TERN_HARNESS_DIR=<empty scratch dir> [TERN_UPSTREAM_PORT=…] \
///   [TERN_OWN_LISTEN=127.0.0.1:<port>] \
///   cargo test --release -p tern-server --test own_thread_reads -- --ignored measure --nocapture
/// ```
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the comment"]
async fn measure() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let listen = std::env::var("TERN_OWN_LISTEN").unwrap_or_else(|_| "127.0.0.1:3951".to_owned());
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    std::fs::create_dir_all(root.join("main")).unwrap();
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    std::fs::write(
        userdata.join("settings.json"),
        settings(&node, &checkout).to_string(),
    )
    .unwrap();
    let upstream = start_upstream(&checkout, &node, &scratch);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let mut socket = open(&upstream_address).await;
    seed(&mut socket, &upstream_db, &root).await;
    seed_filler(&mut socket, &root).await;
    drop(socket);
    tokio::time::sleep(Duration::from_secs(2)).await;

    let own_base = scratch.join("own");
    own::copy::copy_database(&upstream_db, &own_base.join("userdata")).unwrap();
    let mut server = std::process::Command::new(env!("CARGO_BIN_EXE_tern-server"))
        .args(["--listen", &listen, "--own"])
        .arg(&own_base)
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    eprintln!("tern-server: pid {}", server.id());
    let mut lines = std::io::BufRead::lines(std::io::BufReader::new(server.stderr.take().unwrap()));
    let (address, token) = loop {
        let line = lines
            .next()
            .expect("tern-server prints its address")
            .unwrap();
        if let Some(rest) = line.strip_prefix("TERN_SERVER=") {
            let (address, token) = rest.split_once(" TERN_TOKEN=").unwrap();
            break (format!("{address}/ws"), token.to_owned());
        }
    };
    std::thread::spawn(move || lines.for_each(drop));
    let own_address = format!("{address}#{token}");
    eprintln!(
        "RSS before: upstream {} MB, tern-server {} MB",
        rss_kb(upstream.pid()) / 1024,
        rss_kb(server.id()) / 1024
    );
    for _ in 0..2 {
        measure_server(
            "upstream",
            &upstream_address,
            upstream.port,
            &upstream.token,
        )
        .await;
        measure_server("tern-server", &own_address, own_port(&own_address), &token).await;
    }
    eprintln!(
        "RSS after: upstream {} MB, tern-server {} MB",
        rss_kb(upstream.pid()) / 1024,
        rss_kb(server.id()) / 1024
    );
    let _ = server.kill();
    let _ = server.wait();
}
