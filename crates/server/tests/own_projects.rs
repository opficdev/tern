//! Own mode's project writes against upstream's.
//!
//! `differential` is the harness (`docs/server-orchestration.md`, "Phase 2"):
//! it runs one command script against a scratch upstream server and against
//! own mode on a copy of that server's database, then compares every table
//! row by row, with ids and times left out, and the answers. It needs an
//! upstream checkout with its packages installed and Node at the version
//! upstream pins:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> [TERN_RECORD=1] \
//!   cargo test -p tern-server --test own_projects -- --ignored differential --nocapture
//! ```
//!
//! It runs in two rounds. The first starts from upstream's new database and
//! is what `TERN_RECORD=1` records into `fixtures/own-projects.json`; the
//! second first gives upstream projects with fields own mode does not write
//! yet (scripts, an icon, a pin), copies the database again, and changes
//! those projects through both. `own_mode_matches_the_recorded_upstream`
//! replays the first round against own mode alone and compares it with the
//! recording.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::TcpStream as StdTcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use regex::Regex;
use rusqlite::types::ValueRef;
use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use tern_server::own::{self, Own};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/own-projects.json"
);
/// The workspace root as fixtures name it.
const ROOT: &str = "/W";
/// The tables project commands write.
const TABLES: &[&str] = &[
    "orchestration_events",
    "orchestration_command_receipts",
    "projection_projects",
];
/// Tables upstream writes on its own while it runs, which no command here
/// touches: sessions and pairing links for its clients.
const RUNTIME_TABLES: &[&str] = &["auth_sessions", "auth_pairing_links"];

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

// ---- The workspace and the scripts ----

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=tern",
            "-c",
            "user.email=tern@example.invalid",
        ])
        .args(["-c", "init.defaultBranch=main"])
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .expect("git runs");
    assert!(status.success(), "git {args:?} in {}", dir.display());
}

fn repository(path: &Path) {
    std::fs::create_dir_all(path).unwrap();
    git(path, &["init", "-q"]);
}

/// The folders the scripts make projects of. `alpha` holds repositories a
/// project finds and ones it must not; `container` only holds a bare
/// repository and its worktree, which upstream refuses as a project.
fn build_workspace(root: &Path) {
    let alpha = root.join("alpha");
    repository(&alpha.join("a-repo"));
    repository(&alpha.join("pkg/nested"));
    repository(&alpha.join("skip"));
    repository(&alpha.join("sub"));
    repository(&alpha.join("node_modules/dep"));
    repository(&alpha.join(".hidden"));
    std::fs::write(
        alpha.join("t3.json"),
        r#"{ "ignoreRepositories": ["skip"] }"#,
    )
    .unwrap();
    std::fs::write(
        alpha.join(".gitmodules"),
        "[submodule \"sub\"]\n\tpath = sub\n",
    )
    .unwrap();
    std::fs::write(
        alpha.join("alpha.code-workspace"),
        "{ // folders\n  \"folders\": [\n    { \"path\": \"a-repo\", \"name\": \"Listed A\" },\n    { \"path\": \"../outside\" },\n  ],\n}\n",
    )
    .unwrap();
    repository(&root.join("outside-repo"));
    std::os::unix::fs::symlink(root.join("outside-repo"), alpha.join("linked")).unwrap();
    std::fs::create_dir_all(root.join("outside")).unwrap();
    for plain in ["beta", "gamma", "delta"] {
        std::fs::create_dir_all(root.join(plain)).unwrap();
    }
    std::fs::write(root.join("file.txt"), "not a folder\n").unwrap();

    let origin = root.join("origin");
    repository(&origin);
    std::fs::write(origin.join("README"), "origin\n").unwrap();
    git(&origin, &["add", "README"]);
    git(&origin, &["commit", "-q", "-m", "first"]);
    let container = root.join("container");
    std::fs::create_dir_all(&container).unwrap();
    git(
        root,
        &["clone", "-q", "--bare", "origin", "container/.bare"],
    );
    std::fs::write(container.join(".git"), "gitdir: ./.bare\n").unwrap();
    git(
        &container,
        &["--git-dir=.bare", "worktree", "add", "-q", "main"],
    );
}

fn step(command: &str, mutation: Value) -> (String, Value) {
    (command.to_owned(), mutation)
}

fn create(command: &str, project: &str, title: &str, root: &str) -> (String, Value) {
    step(
        command,
        json!({
            "type": "project.create",
            "commandId": command,
            "projectId": project,
            "title": title,
            "workspaceRoot": root,
        }),
    )
}

fn rename(command: &str, project: &str, title: &str) -> (String, Value) {
    step(
        command,
        json!({ "type": "project.update", "commandId": command, "projectId": project, "title": title }),
    )
}

fn delete(command: &str, project: &str) -> (String, Value) {
    step(
        command,
        json!({ "type": "project.delete", "commandId": command, "projectId": project, "force": true }),
    )
}

/// The first round: every outcome of the commands tern sends.
fn script(root: &Path) -> Vec<(String, Value)> {
    let at = |name: &str| root.join(name).to_string_lossy().into_owned();
    vec![
        create("c-alpha", "p-alpha", "Alpha", &at("alpha")),
        create("c-beta", "p-beta", "Beta", &at("beta")),
        // A retry answers with the first outcome and writes nothing.
        create("c-beta", "p-beta", "Beta", &at("beta")),
        // Another project on the same folder.
        create("c-beta-2", "p-beta-2", "Beta again", &at("beta")),
        // The same project twice.
        create("c-alpha-2", "p-alpha", "Alpha", &at("gamma")),
        // Folders that are missing or not folders.
        create("c-missing", "p-missing", "Missing", &at("missing")),
        create("c-file", "p-file", "File", &at("file.txt")),
        create("c-container", "p-container", "Container", &at("container")),
        // Inputs are trimmed and paths resolved.
        create(
            "c-gamma",
            "p-gamma",
            "  Gamma  ",
            &format!("  {}/../gamma/  ", at("gamma")),
        ),
        rename("c-rename", "p-alpha", "Alpha renamed"),
        rename("c-rename", "p-alpha", "Alpha renamed"),
        rename("c-rename-missing", "p-nowhere", "Nowhere"),
        // A command id a create used, sent with a rename.
        rename("c-gamma", "p-gamma", "Reused id"),
        delete("c-delete-beta", "p-beta"),
        delete("c-delete-beta-2", "p-beta"),
        rename("c-rename-deleted", "p-beta", "Gone"),
        delete("c-delete-nowhere", "p-nowhere"),
        // Its folder is free again.
        create("c-beta-3", "p-beta-3", "Beta returns", &at("beta")),
    ]
}

/// Projects with what own mode does not write yet, made through upstream
/// only before the second round's copy.
fn seed(root: &Path) -> Vec<(String, Value)> {
    let delta = root.join("delta").to_string_lossy().into_owned();
    vec![
        step(
            "s-create",
            json!({
                "type": "project.create",
                "commandId": "s-create",
                "projectId": "p-seeded",
                "title": "Seeded",
                "workspaceRoot": delta,
                "scripts": [{ "id": "test", "name": "Test", "command": "echo test", "icon": "test", "runOnWorktreeCreate": false }],
            }),
        ),
        step(
            "s-update",
            json!({
                "type": "project.update",
                "commandId": "s-update",
                "projectId": "p-seeded",
                "projectIcon": { "kind": "monogram", "text": "Sd", "color": "blue" },
                "pinned": true,
                "autoPull": true,
            }),
        ),
    ]
}

/// The second round: tern's commands on the seeded project.
fn seeded_script() -> Vec<(String, Value)> {
    vec![
        rename("c-seeded-rename", "p-seeded", "Seeded renamed"),
        delete("c-seeded-delete", "p-seeded"),
    ]
}

// ---- Talking to a server ----

async fn connect(address: &str, token: &str) -> Socket {
    let mut request = address.into_client_request().unwrap();
    request
        .headers_mut()
        .insert("authorization", format!("Bearer {token}").parse().unwrap());
    tokio_tungstenite::connect_async(request).await.unwrap().0
}

/// Sends one request and returns its exit, answering pings meanwhile.
async fn call(socket: &mut Socket, id: u64, method: &str, payload: &Value) -> Value {
    let request = json!({ "_tag": "Request", "id": id.to_string(), "tag": method, "payload": payload, "headers": [] });
    socket
        .send(Message::text(request.to_string()))
        .await
        .unwrap();
    let key = id.to_string();
    loop {
        let message = tokio::time::timeout(Duration::from_secs(60), socket.next())
            .await
            .expect("an answer in time")
            .expect("the socket is open")
            .unwrap();
        let Message::Text(text) = message else {
            continue;
        };
        let value: Value = serde_json::from_str(&text).unwrap();
        for message in value.as_array().cloned().unwrap_or_else(|| vec![value]) {
            match message["_tag"].as_str() {
                Some("Ping") => {
                    socket
                        .send(Message::text(r#"{"_tag":"Pong"}"#))
                        .await
                        .unwrap();
                }
                Some("Exit") if message["requestId"] == key.as_str() => {
                    return message["exit"].clone();
                }
                _ => {}
            }
        }
    }
}

async fn run(socket: &mut Socket, steps: &[(String, Value)]) -> Vec<Value> {
    let mut replies = Vec::new();
    for (index, (name, mutation)) in steps.iter().enumerate() {
        let exit = call(socket, index as u64 + 1, "projects.mutate", mutation).await;
        replies.push(json!({ "step": name, "exit": exit }));
    }
    // Upstream syncs a project's folders in the background after reading it.
    tokio::time::sleep(Duration::from_secs(1)).await;
    replies
}

async fn start_own(base_dir: &Path) -> (Arc<Own>, String) {
    let token = own::new_token().unwrap();
    let own = Own::open(base_dir, base_dir, token.clone()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("ws://{}/ws", listener.local_addr().unwrap());
    tokio::spawn(own::serve(listener, own.clone()));
    (own, connect_address(address, token))
}

fn connect_address(address: String, token: String) -> String {
    format!("{address}#{token}")
}

async fn open(address_and_token: &str) -> Socket {
    let (address, token) = address_and_token.split_once('#').unwrap();
    connect(address, token).await
}

// ---- Reading and comparing tables ----

static TIME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(?:\.\d+)?Z?").unwrap());
static UUID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}").unwrap()
});

/// Text with the workspace root, times and random ids taken out.
fn normalize(text: &str, root: &Path) -> String {
    let text = text.replace(&*root.to_string_lossy(), ROOT);
    let text = TIME.replace_all(&text, "<time>");
    UUID.replace_all(&text, "<uuid>").into_owned()
}

fn normalize_value(value: &Value, root: &Path) -> Value {
    serde_json::from_str(&normalize(&value.to_string(), root)).unwrap()
}

/// Every table's rows as normalized JSON lines, sorted.
fn dump(db: &Path, root: &Path, only: Option<&[&str]>) -> BTreeMap<String, Vec<String>> {
    let connection = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let tables: Vec<String> = connection
        .prepare(
            "SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%' \
             AND sql NOT LIKE 'CREATE VIRTUAL TABLE%' ORDER BY name",
        )
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    let mut dumped = BTreeMap::new();
    for table in tables {
        if only.is_some_and(|only| !only.contains(&table.as_str())) {
            continue;
        }
        let mut statement = connection
            .prepare(&format!("SELECT * FROM \"{table}\""))
            .unwrap();
        let columns: Vec<String> = statement.column_names().map(ToOwned::to_owned).collect();
        let mut rows: Vec<String> = statement
            .query_map([], |row| {
                let mut object = serde_json::Map::new();
                for (index, column) in columns.iter().enumerate() {
                    let value = match row.get_ref(index)? {
                        ValueRef::Null => Value::Null,
                        ValueRef::Integer(value) => json!(value),
                        ValueRef::Real(value) => json!(value),
                        ValueRef::Text(text) => json!(String::from_utf8_lossy(text)),
                        ValueRef::Blob(blob) => json!(format!("<{} bytes>", blob.len())),
                    };
                    object.insert(column.clone(), value);
                }
                Ok(normalize(&Value::Object(object).to_string(), root))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        rows.sort();
        dumped.insert(table, rows);
    }
    dumped
}

/// Every row in one dump and not the other, by table.
fn table_differences(
    upstream: &BTreeMap<String, Vec<String>>,
    own: &BTreeMap<String, Vec<String>>,
) -> Vec<String> {
    let mut differences = Vec::new();
    let names: std::collections::BTreeSet<&String> = upstream.keys().chain(own.keys()).collect();
    for name in names {
        if RUNTIME_TABLES.contains(&name.as_str()) {
            continue;
        }
        let empty = Vec::new();
        let (left, right) = (
            upstream.get(name).unwrap_or(&empty),
            own.get(name).unwrap_or(&empty),
        );
        for row in left.iter().filter(|row| !right.contains(row)) {
            differences.push(format!("{name}: only upstream has {row}"));
        }
        for row in right.iter().filter(|row| !left.contains(row)) {
            differences.push(format!("{name}: only own mode has {row}"));
        }
    }
    differences
}

fn reply_differences(upstream: &[Value], own: &[Value]) -> Vec<String> {
    upstream
        .iter()
        .zip(own)
        .filter(|(upstream, own)| upstream["exit"] != own["exit"])
        .map(|(upstream, own)| {
            format!(
                "{}: upstream answered {}, own mode {}",
                upstream["step"], upstream["exit"], own["exit"]
            )
        })
        .collect()
}

fn settings_text(base_dir: &Path) -> Option<String> {
    std::fs::read_to_string(base_dir.join("userdata/settings.json")).ok()
}

/// Keys upstream's settings normalization writes whenever it saves the
/// file, which own mode leaves to PR 15.
const NORMALIZED_SETTINGS: &[&str] = &["projectSettingsFolded", "idleCompaction"];

/// The settings without what upstream's normalization adds, a missing file
/// reading as `{}`.
fn comparable_settings(text: Option<&str>) -> Value {
    let mut settings: Value = text
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_else(|| json!({}));
    if let Some(settings) = settings.as_object_mut() {
        for key in NORMALIZED_SETTINGS {
            settings.remove(*key);
        }
    }
    settings
}

// ---- The recorded comparison ----

#[tokio::test(flavor = "multi_thread")]
async fn own_mode_matches_the_recorded_upstream() {
    let recorded: Value = serde_json::from_str(&std::fs::read_to_string(FIXTURE).unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("workspace");
    build_workspace(&root);
    let base = dir.path().join("own");
    let (own, address) = start_own(&base).await;
    let mut socket = open(&address).await;
    let replies = run(&mut socket, &script(&root)).await;
    let tables = dump(own.db.path(), &root, Some(TABLES));
    let recorded_tables: BTreeMap<String, Vec<String>> =
        serde_json::from_value(recorded["tables"].clone()).unwrap();
    let mut differences = table_differences(&recorded_tables, &tables);
    let replies: Vec<Value> = replies
        .iter()
        .map(|reply| normalize_value(reply, &root))
        .collect();
    let recorded_replies = recorded["replies"].as_array().unwrap();
    differences.extend(reply_differences(recorded_replies, &replies));
    assert!(
        differences.is_empty(),
        "own mode differs from the recording:\n{}",
        differences.join("\n")
    );
}

// ---- The harness ----

/// A scratch upstream server, stopped when dropped.
struct Upstream {
    child: Child,
    port: u16,
    token: String,
    base_dir: PathBuf,
}

impl Drop for Upstream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn answers_http(port: u16) -> bool {
    let Ok(mut stream) = StdTcpStream::connect(("127.0.0.1", port)) else {
        return false;
    };
    let _ =
        stream.write_all(b"GET /.well-known/t3/environment HTTP/1.0\r\nHost: 127.0.0.1\r\n\r\n");
    let mut head = [0; 12];
    stream.read_exact(&mut head).is_ok() && head.ends_with(b"200")
}

fn start_upstream(checkout: &Path, node: &Path, scratch: &Path) -> Upstream {
    let home = scratch.join("upstream-home");
    let base_dir = scratch.join("upstream");
    std::fs::create_dir_all(&home).unwrap();
    let port = free_port();
    let log = std::fs::File::create(scratch.join("upstream.log")).unwrap();
    let node_command = |args: &[&str]| {
        let mut command = Command::new(node);
        command
            .current_dir(checkout)
            .env("HOME", &home)
            .env_remove("T3CODE_HOME")
            .arg("apps/server/src/bin.ts")
            .args(args)
            .arg("--base-dir")
            .arg(&base_dir);
        command
    };
    let child = node_command(&["serve", "--host", "127.0.0.1", "--port", &port.to_string()])
        .stdout(log.try_clone().unwrap())
        .stderr(log)
        .spawn()
        .unwrap();
    let mut upstream = Upstream {
        child,
        port,
        token: String::new(),
        base_dir: base_dir.clone(),
    };
    for _ in 0..120 {
        if answers_http(port) {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    assert!(
        answers_http(port),
        "upstream did not start; see upstream.log"
    );
    // Upstream folds and writes its settings once it has started.
    for _ in 0..40 {
        if settings_text(&upstream.base_dir).is_some() {
            break;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    let output = node_command(&["auth", "session", "issue", "--token-only"])
        .output()
        .unwrap();
    assert!(output.status.success(), "a token is issued");
    upstream.token = String::from_utf8(output.stdout).unwrap().trim().to_owned();
    upstream
}

fn scratch_dir() -> PathBuf {
    let dir = PathBuf::from(
        std::env::var("TERN_HARNESS_DIR").expect("TERN_HARNESS_DIR names a scratch folder"),
    );
    let live = std::env::home_dir().unwrap().join(".t3");
    assert!(
        !dir.starts_with(&live),
        "the harness never runs in {}",
        live.display()
    );
    std::fs::create_dir_all(&dir).unwrap();
    let dir = std::fs::canonicalize(&dir).unwrap();
    assert!(
        std::fs::read_dir(&dir).unwrap().next().is_none(),
        "TERN_HARNESS_DIR must be empty"
    );
    dir
}

/// Runs `steps` against both servers and compares what they wrote.
async fn compare_round(
    label: &str,
    upstream: &Upstream,
    own_base: &Path,
    root: &Path,
    steps: &[(String, Value)],
) -> (Vec<String>, BTreeMap<String, Vec<String>>, Vec<Value>) {
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    own::copy::copy_database(&upstream_db, &own_base.join("userdata")).unwrap();
    // Both start from upstream's settings, so the round shows what each
    // command writes there.
    let upstream_settings = settings_text(&upstream.base_dir);
    if let Some(settings) = &upstream_settings {
        std::fs::write(own_base.join("userdata/settings.json"), settings).unwrap();
    }
    let (own, own_address) = start_own(own_base).await;

    let mut upstream_socket = connect(
        &format!(
            "ws://127.0.0.1:{}/ws?orchestrationProtocol=2",
            upstream.port
        ),
        &upstream.token,
    )
    .await;
    let mut own_socket = open(&own_address).await;
    let upstream_replies = run(&mut upstream_socket, steps).await;
    let own_replies = run(&mut own_socket, steps).await;

    let upstream_tables = dump(&upstream_db, root, None);
    let own_tables = dump(own.db.path(), root, None);
    let mut differences = table_differences(&upstream_tables, &own_tables);
    let normalized = |replies: &[Value]| -> Vec<Value> {
        replies
            .iter()
            .map(|reply| normalize_value(reply, root))
            .collect()
    };
    let upstream_replies = normalized(&upstream_replies);
    differences.extend(reply_differences(
        &upstream_replies,
        &normalized(&own_replies),
    ));
    let (upstream_after, own_after) = (settings_text(&upstream.base_dir), settings_text(own_base));
    if upstream_after != own_after {
        let line = format!("settings.json: upstream {upstream_after:?}, own mode {own_after:?}");
        if comparable_settings(upstream_after.as_deref())
            == comparable_settings(own_after.as_deref())
        {
            eprintln!(
                "{label}: known difference, upstream's settings normalization (PR 15): {line}"
            );
        } else {
            differences.push(line);
        }
    }
    eprintln!("{label}: {} differences", differences.len());
    for difference in &differences {
        eprintln!("  {difference}");
    }
    let recorded = TABLES
        .iter()
        .map(|table| ((*table).to_owned(), upstream_tables[*table].clone()))
        .collect();
    (differences, recorded, upstream_replies)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").unwrap_or_else(|_| "node".to_owned()));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    build_workspace(&root);
    let upstream = start_upstream(&checkout, &node, &scratch);
    // Upstream holds the owner lock own mode takes, so the two never serve
    // one folder at once.
    assert!(matches!(
        Own::open(&upstream.base_dir, &scratch, String::new()),
        Err(own::OpenError::Lock(own::lock::LockError::Owned(_)))
    ));

    let (mut differences, tables, replies) = compare_round(
        "first round",
        &upstream,
        &scratch.join("own-1"),
        &root,
        &script(&root),
    )
    .await;
    if std::env::var_os("TERN_RECORD").is_some() {
        let recorded = json!({ "tables": tables, "replies": replies });
        std::fs::write(
            FIXTURE,
            serde_json::to_string_pretty(&recorded).unwrap() + "\n",
        )
        .unwrap();
        eprintln!("recorded {FIXTURE}");
    }

    let mut socket = connect(
        &format!(
            "ws://127.0.0.1:{}/ws?orchestrationProtocol=2",
            upstream.port
        ),
        &upstream.token,
    )
    .await;
    for exit in run(&mut socket, &seed(&root)).await {
        assert_eq!(exit["exit"]["_tag"], "Success", "seeding: {exit}");
    }
    let (second, _, _) = compare_round(
        "second round",
        &upstream,
        &scratch.join("own-2"),
        &root,
        &seeded_script(),
    )
    .await;
    differences.extend(second);
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}
