//! Own mode's server side of the thread tools against upstream's (PR 19a): the launches and
//! messages only agents send, compared table by table once every run settled.
//!
//! `differential` seeds a scratch upstream whose only provider is the Replay agent with a project
//! in a Git repository that has an `origin`, an empty thread, an idle one, one for a running turn
//! and one that ran a turn (left alone after the seed, as its provider session lives on only
//! upstream), copies its database to own mode, and runs the same script through both:
//!
//! - over the RPC socket, the launch shapes own mode refused before: one without a thread id,
//!   one whose first message has no id, and one that reuses the empty thread (again, then
//!   refused for a used thread and without a thread id);
//! - the thread tools: upstream answers them on `/mcp` with an MCP client session; own mode, whose
//!   `/mcp` does not serve them yet (step 4), gets the requests upstream's handlers make of the
//!   server (`threads.launch`, `threads.checkWorktreeBase`, `threads.send`, `threads.wait`,
//!   `threads.settle`, `threads.dispatch`), with the ids upstream's handlers made, read from
//!   upstream's database. That is an agent's launch into the project's folder and into a new
//!   worktree from `origin/main` on a named branch (whose setup script an agent below Full access
//!   does not run), a send to an idle thread and to a running one, a wait, and a settle and an
//!   unsettle.
//!
//! Upstream's worktree and branch are removed before own mode makes its own, and both servers'
//! homes read the same in the comparison. Run it with an installed upstream checkout and Node:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> TERN_HARNESS_DIR=<scratch dir> \
//!   T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_agent_threads -- --ignored differential --nocapture
//! ```

mod harness;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, Full};
use hyper_util::client::legacy::Client;
use hyper_util::rt::TokioExecutor;
use rusqlite::Connection;
use serde_json::{Value, json};
use tern_server::bridge;
use tern_server::own::threads::Answer;
use tern_server::own::{self, Own};

use harness::replay::*;
use harness::*;

const LAUNCH: &str = "orchestration.launchThread";
const DISPATCH: &str = "orchestration.dispatchCommand";
/// An MCP client session's modes (`clientModeCeiling`), which its tools' requests carry.
const LIMIT: &str = r#"{"runtimeMode":"approval-required","interactionMode":"default"}"#;

/// Values that differ between two runs of one turn: how long a plan step took.
static DURATION: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#"(\\?"durationMs\\?":)\d+"#).unwrap());

/// Checkpoint refs name a hash of the thread id, which holds an allocated thread id's random part.
static CHECKPOINT_REF: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"(refs/t3/orchestration-v2/checkpoints/)[A-Za-z0-9_-]+").unwrap()
});

fn query(db: &Path, sql: &str) -> i64 {
    Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .and_then(|connection| connection.query_row(sql, [], |row| row.get(0)))
        .unwrap_or(0)
}

/// Waits until `sql` counts something.
async fn until(db: &Path, what: &str, sql: &str) {
    let started = Instant::now();
    while query(db, sql) == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "never had {what}"
        );
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// Waits until no run is under way and no effect is left.
async fn quiet(db: &Path) {
    let started = Instant::now();
    let mut calm = 0;
    while calm < 5 {
        let busy = query(
            db,
            "SELECT (SELECT COUNT(*) FROM orchestration_v2_projection_runs \
               WHERE status IN ('preparing', 'starting', 'running')) \
             + (SELECT COUNT(*) FROM orchestration_v2_effect_outbox WHERE status IN ('pending', 'running'))",
        );
        calm = if busy == 0 { calm + 1 } else { 0 };
        assert!(
            started.elapsed() < Duration::from_secs(300),
            "the threads did not settle"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

fn rows(db: &Path, sql: &str) -> Vec<Value> {
    let connection =
        Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let mut statement = connection.prepare(sql).unwrap();
    statement
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .map(|text| serde_json::from_str(&text.unwrap()).unwrap_or(Value::Null))
        .collect()
}

fn receipts(db: &Path) -> BTreeSet<String> {
    rows(
        db,
        "SELECT json_quote(command_id) FROM orchestration_command_receipts",
    )
    .into_iter()
    .filter_map(|id| id.as_str().map(str::to_owned))
    .collect()
}

/// The receipts a step wrote, oldest first, with their command types.
fn new_receipts(db: &Path, before: &BTreeSet<String>) -> Vec<(String, String)> {
    rows(
        db,
        "SELECT json_array(command_id, command_type) FROM orchestration_command_receipts \
         ORDER BY result_sequence, accepted_at",
    )
    .into_iter()
    .filter_map(|row| Some((row[0].as_str()?.to_owned(), row[1].as_str()?.to_owned())))
    .filter(|(id, _)| !before.contains(id))
    .collect()
}

fn record(db: &Path, table: &str, key: &str, id: &str) -> Value {
    rows(
        db,
        &format!(
            "SELECT payload_json FROM {table} WHERE {key} = '{}'",
            id.replace('\'', "''")
        ),
    )
    .into_iter()
    .next()
    .unwrap_or(Value::Null)
}

/// An MCP session on one server.
struct McpClient {
    port: u16,
    token: String,
    session: Option<String>,
    client: Client<hyper_util::client::legacy::connect::HttpConnector, Full<Bytes>>,
}

impl McpClient {
    async fn post(&mut self, message: &Value) -> Value {
        let mut request = hyper::Request::post(format!("http://127.0.0.1:{}/mcp", self.port))
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .header("authorization", format!("Bearer {}", self.token));
        if let Some(session) = &self.session {
            request = request
                .header("mcp-session-id", session)
                .header("mcp-protocol-version", "2025-06-18");
        }
        let request = request
            .body(Full::new(Bytes::from(message.to_string())))
            .unwrap();
        let response = self.client.request(request).await.unwrap();
        if let Some(session) = response.headers().get("mcp-session-id") {
            self.session = Some(session.to_str().unwrap().to_owned());
        }
        let body = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&body).unwrap_or(Value::Null)
    }

    async fn open(port: u16, token: &str) -> Self {
        let mut client = Self {
            port,
            token: token.to_owned(),
            session: None,
            client: Client::builder(TokioExecutor::new()).build_http(),
        };
        client
            .post(&json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "harness", "version": "1" } } }))
            .await;
        client
            .post(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
            .await;
        client
    }

    async fn call(&mut self, name: &str, arguments: Value) -> Value {
        let answer = self
            .post(&json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": name, "arguments": arguments } }))
            .await;
        assert!(answer["result"]["isError"] != true, "{name}: {answer}");
        answer["result"]["structuredContent"].clone()
    }
}

fn answer(answer: Answer) -> Value {
    match answer {
        Answer::Exit(Ok(value)) => json!({ "ok": value }),
        Answer::Exit(Err(error)) => json!({ "error": error }),
        Answer::Defect(defect) => json!({ "defect": defect }),
    }
}

/// The RPC launches both servers take: the shapes only agents sent before, over the socket.
async fn socket_launches(address: &str, db: &Path) -> Vec<Value> {
    let mut socket = open(address).await;
    let launch = |command: &str, thread: Option<&str>, message: Option<&str>| {
        let mut input = json!({
            "commandId": command,
            "projectId": "p-main",
            "title": format!("Launch {command}"),
            "generateTitle": false,
            "modelSelection": { "instanceId": "devReplay", "model": "multi-turn" },
            "runtimeMode": "approval-required",
            "interactionMode": "default",
            "workspaceStrategy": { "type": "root" },
            "initialMessage": { "text": format!("First message of {command}"), "attachments": [] },
        });
        if let Some(thread) = thread {
            input["threadId"] = json!(thread);
        }
        if let Some(message) = message {
            input["initialMessage"]["messageId"] = json!(message);
        }
        input
    };
    let mut replies = Vec::new();
    let steps = [
        ("no thread id", launch("c-noid", None, Some("m-noid"))),
        ("no message id", launch("c-nomsg", Some("t-nomsg"), None)),
        ("reuse", {
            let mut input = launch("c-reuse", Some("t-empty"), Some("m-reuse"));
            input["reuseExistingThread"] = json!(true);
            input
        }),
        ("reuse again", {
            let mut input = launch("c-reuse", Some("t-empty"), Some("m-reuse"));
            input["reuseExistingThread"] = json!(true);
            input
        }),
        ("reuse a used thread", {
            let mut input = launch("c-reuse-used", Some("t-used"), Some("m-reuse-used"));
            input["reuseExistingThread"] = json!(true);
            input
        }),
        ("reuse without a thread id", {
            let mut input = launch("c-reuse-noid", None, Some("m-reuse-noid"));
            input["reuseExistingThread"] = json!(true);
            input
        }),
    ];
    for (index, (step, input)) in steps.into_iter().enumerate() {
        let mut exit = call(&mut socket, index as u64 + 10, LAUNCH, &input).await;
        // The projection's run moves on while the answer is read.
        exit["value"]["projection"] = json!("<projection>");
        replies.push(json!({ "step": step, "exit": exit }));
        quiet(db).await;
    }
    replies
}

/// A turn on `t-run` that is still running: the Replay showcase waits for its edit's approval.
async fn running_turn(address: &str, db: &Path) {
    let mut socket = open(address).await;
    let exit = call(&mut socket, 1, DISPATCH, &message("t-run", 0)).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    until(
        db,
        "the edit's approval request",
        "SELECT COUNT(*) FROM orchestration_v2_projection_runtime_requests \
         WHERE thread_id = 't-run' AND resolved_at IS NULL",
    )
    .await;
}

/// Approves every edit `t-run`'s turns ask for (the showcase asks once per turn), until none of
/// its runs is under way.
async fn approve(address: &str, db: &Path) {
    let mut socket = open(address).await;
    let started = Instant::now();
    let mut approved = 0;
    loop {
        let open_request = rows(
            db,
            "SELECT json_quote(runtime_request_id) FROM orchestration_v2_projection_runtime_requests \
             WHERE thread_id = 't-run' AND resolved_at IS NULL",
        )
        .into_iter()
        .next();
        if let Some(request) = open_request {
            approved += 1;
            let respond = json!({
                "type": "runtime-request.respond",
                "commandId": format!("s-approve-{approved}"),
                "threadId": "t-run",
                "requestId": request,
                "decision": "accept",
            });
            let exit = call(&mut socket, approved, DISPATCH, &respond).await;
            assert_eq!(exit["_tag"], "Success", "{exit}");
        } else if query(
            db,
            "SELECT COUNT(*) FROM orchestration_v2_projection_runs WHERE thread_id = 't-run' \
             AND status IN ('preparing', 'queued', 'starting', 'running', 'waiting')",
        ) == 0
        {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(180),
            "t-run did not end"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// What upstream's `t3_thread_launch` handler passed to `ThreadMessageIntake.launchThread`, read
/// back from what it committed.
fn agent_launch(db: &Path, command_id: &str) -> Value {
    let thread_id = rows(
        db,
        &format!(
            "SELECT json_quote(aggregate_id) FROM orchestration_command_receipts WHERE command_id = '{command_id}'"
        ),
    )[0]
    .as_str()
    .unwrap()
    .to_owned();
    let thread = record(
        db,
        "orchestration_v2_projection_threads",
        "thread_id",
        &thread_id,
    );
    let run = rows(
        db,
        &format!(
            "SELECT payload_json FROM orchestration_v2_projection_runs WHERE thread_id = '{thread_id}' ORDER BY ordinal LIMIT 1"
        ),
    )[0]
    .clone();
    let message = record(
        db,
        "orchestration_v2_projection_messages",
        "message_id",
        run["userMessageId"].as_str().unwrap(),
    );
    let mut input = json!({
        "commandId": command_id,
        "threadId": thread_id,
        "projectId": "p-main",
        "title": thread["title"],
        "modelSelection": thread["modelSelection"],
        "runtimeMode": thread["runtimeMode"],
        "interactionMode": thread["interactionMode"],
        "workspaceStrategy": run["workspacePreparation"],
        "initialMessage": { "messageId": message["id"], "text": message["text"], "attachments": [] },
        "createdBy": "agent",
        "creationSource": "mcp",
    });
    if thread["titleRenamed"] == true {
        input["titleRenamed"] = json!(true);
    }
    input
}

/// The tool calls on upstream, each with the server request it makes of own mode.
struct Step {
    name: &'static str,
    /// The tool and its arguments.
    tool: (&'static str, Value),
}

fn tool_steps() -> Vec<Step> {
    vec![
        Step {
            name: "launch root",
            tool: (
                "t3_thread_launch",
                json!({ "projectId": "p-main", "title": "Agent root", "message": "Work in the folder", "modelSelection": { "instanceId": "devReplay", "model": "multi-turn" }, "runtimeMode": "approval-required", "workspaceStrategy": { "type": "root" }, "clientRequestId": "agent-root" }),
            ),
        },
        Step {
            name: "launch worktree",
            tool: (
                "t3_thread_launch",
                json!({ "projectId": "p-main", "title": "Agent worktree", "message": "Work in a worktree", "modelSelection": { "instanceId": "devReplay", "model": "multi-turn" }, "runtimeMode": "approval-required", "workspaceStrategy": { "type": "worktree", "baseRef": "main", "startFromOrigin": true, "branch": "agent/feature" }, "clientRequestId": "agent-worktree" }),
            ),
        },
        Step {
            name: "send idle",
            tool: (
                "t3_thread_send",
                json!({ "threadId": "t-idle", "message": "An agent writes", "clientRequestId": "send-idle" }),
            ),
        },
        Step {
            name: "send running",
            tool: (
                "t3_thread_send",
                json!({ "threadId": "t-run", "message": "An agent joins", "clientRequestId": "send-running" }),
            ),
        },
        Step {
            name: "settle",
            tool: (
                "t3_thread_organize",
                json!({ "threadId": "t-idle", "action": "settle" }),
            ),
        },
        Step {
            name: "unsettle",
            tool: (
                "t3_thread_organize",
                json!({ "threadId": "t-idle", "action": "unsettle" }),
            ),
        },
    ]
}

/// Runs the tool steps on upstream and records, per step, the receipts it wrote.
async fn upstream_tools(
    port: u16,
    token: &str,
    db: &Path,
    address: &str,
) -> Vec<Vec<(String, String)>> {
    let mut client = McpClient::open(port, token).await;
    let mut written = Vec::new();
    for step in tool_steps() {
        if step.name == "send running" {
            running_turn(address, db).await;
        }
        let before = receipts(db);
        client.call(step.tool.0, step.tool.1.clone()).await;
        if step.name != "send running" {
            quiet(db).await;
        }
        written.push(new_receipts(db, &before));
        if step.name == "send running" {
            approve(address, db).await;
            let waited = client
                .call(
                    "t3_thread_wait",
                    json!({ "threadId": "t-run", "timeoutMs": 120000 }),
                )
                .await;
            eprintln!("upstream's wait: {waited}");
            quiet(db).await;
        }
    }
    written
}

/// The same steps in own mode, as the server requests upstream's handlers make.
async fn own_tools(
    own: &Arc<Own>,
    address: &str,
    upstream_db: &Path,
    written: &[Vec<(String, String)>],
) -> Vec<Value> {
    let db = own.db.path().to_owned();
    let limit: Value = serde_json::from_str(LIMIT).unwrap();
    let mut replies = Vec::new();
    for (step, receipts) in tool_steps().iter().zip(written) {
        let first = |kind: &str| {
            receipts
                .iter()
                .find(|(_, command_type)| command_type == kind)
                .map(|(id, _)| id.clone())
                .unwrap_or_else(|| panic!("{}: upstream wrote no {kind}: {receipts:?}", step.name))
        };
        let reply = match step.name {
            "launch root" | "launch worktree" => {
                let input = agent_launch(upstream_db, &first("thread.create"));
                let checked = answer(
                    own.threads
                        .check_launch_base(&input)
                        .await,
                );
                let mut launched = answer(own.threads.launch_agent(&input).await);
                launched["ok"]["projection"] = json!("<projection>");
                json!({ "check": checked, "launch": launched })
            }
            "send idle" | "send running" => {
                if step.name == "send running" {
                    running_turn(address, &db).await;
                }
                let command_id = first("message.dispatch");
                let thread = step.tool.1["threadId"].as_str().unwrap();
                let message = rows(
                    upstream_db,
                    &format!(
                        "SELECT json_quote(message_id) FROM orchestration_v2_projection_messages \
                         WHERE thread_id = '{thread}' AND json_extract(payload_json, '$.createdBy') = 'agent' \
                         AND json_extract(payload_json, '$.role') = 'user'"
                    ),
                )[0]
                .clone();
                let sent = answer(
                    own.threads
                        .send(&json!({
                            "projectId": "p-main",
                            "commandId": command_id,
                            "threadId": thread,
                            "messageId": message,
                            "text": step.tool.1["message"],
                            "attachments": [],
                            "mode": "auto",
                            "createdBy": "agent",
                            "creationSource": "mcp",
                            "limit": limit,
                        }))
                        .await,
                );
                let mut reply = json!({ "delivery": sent["ok"]["delivery"], "error": sent["error"] });
                if step.name == "send running" {
                    approve(address, &db).await;
                    let waited = answer(
                        own.threads
                            .wait(&json!({ "projectId": "p-main", "threadId": thread, "timeoutMs": 120000 }))
                            .await,
                    );
                    reply["wait"] = json!({
                        "status": waited["ok"]["run"]["status"],
                        "timedOut": waited["ok"]["timedOut"],
                    });
                }
                quiet(&db).await;
                reply
            }
            "settle" => answer(
                own.threads
                    .settle_thread(&json!({ "commandId": first("thread.settle"), "threadId": "t-idle", "limit": limit }))
                    .await,
            ),
            _ => answer(
                own.threads
                    .dispatch_with(
                        &json!({ "type": "thread.unsettle", "commandId": first("thread.unsettle"), "threadId": "t-idle", "reason": "user" }),
                        tern_server::own::threads::agents::limit(&json!({ "limit": limit })),
                    )
                    .await,
            ),
        };
        quiet(&db).await;
        replies.push(json!({ "step": step.name, "reply": reply }));
    }
    replies
}

fn bridge_command(node: &Path, checkout: &Path, scratch: &Path) -> bridge::Command {
    let home = scratch.join("bridge-home");
    let tmp = scratch.join("bridge-tmp");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());
    let mut command = own::source_bridge(node, checkout)
        .env("HOME", &home)
        .env("PATH", path)
        .env("TMPDIR", &tmp);
    command.clear_env = true;
    command
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn differential() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(std::env::var("RUST_LOG").unwrap_or_else(|_| "warn".to_owned()))
        .with_writer(std::io::stderr)
        .try_init();
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    let repository = root.join("main");
    harness::repository(&repository);
    std::fs::write(repository.join("README.md"), "tern\n").unwrap();
    harness::git(&repository, &["add", "."]);
    harness::git(&repository, &["commit", "-qm", "first"]);
    let origin = root.join("origin.git");
    harness::git(&root, &["init", "-q", "--bare", origin.to_str().unwrap()]);
    harness::git(
        &repository,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    harness::git(&repository, &["push", "-q", "origin", "main"]);

    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    let mut settings = settings(&node, &checkout);
    settings["responseStreamingMode"] = json!("turn");
    std::fs::write(userdata.join("settings.json"), settings.to_string()).unwrap();
    let upstream = start_upstream(&checkout, &node, &scratch);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let mut socket = open(&upstream_address).await;
    let project = json!({ "type": "project.create", "commandId": "s-p-main", "projectId": "p-main", "title": "Main", "workspaceRoot": repository });
    assert_eq!(
        call(&mut socket, 1, "projects.mutate", &project).await["_tag"],
        "Success"
    );
    for (id, thread, scenario) in [
        (2, "t-empty", "multi-turn"),
        (3, "t-idle", "multi-turn"),
        (4, "t-run", "showcase"),
        (5, "t-used", "multi-turn"),
    ] {
        let mut create = create_thread(thread, scenario);
        create["runtimeMode"] = json!("approval-required");
        assert_eq!(
            call(&mut socket, id, DISPATCH, &create).await["_tag"],
            "Success"
        );
    }
    assert_eq!(
        call(&mut socket, 6, DISPATCH, &message("t-used", 0)).await["_tag"],
        "Success"
    );
    quiet(&upstream_db).await;
    drop(socket);
    // A project copied from T3 Code carries its setup script; an agent below Full access does not
    // run it.
    Connection::open(&upstream_db)
        .unwrap()
        .execute(
            "UPDATE projection_projects SET scripts_json = ?1 WHERE project_id = 'p-main'",
            [json!([{ "id": "setup", "name": "Setup", "command": "printf ran > setup.txt", "icon": "configure", "runOnWorktreeCreate": true, "async": false }]).to_string()],
        )
        .unwrap();
    let output = Command::new(&node)
        .current_dir(&checkout)
        .env("HOME", scratch.join("upstream-home"))
        .env_remove("T3CODE_HOME")
        .args([
            "apps/server/src/bin.ts",
            "auth",
            "session",
            "issue",
            "--subject",
            "mcp-client",
            "--token-only",
            "--base-dir",
        ])
        .arg(&upstream.base_dir)
        .output()
        .unwrap();
    assert!(output.status.success(), "an MCP client session is issued");
    let token = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(str::trim)
        .rfind(|line| line.starts_with("ey"))
        .expect("a session token")
        .to_owned();
    tokio::time::sleep(Duration::from_secs(1)).await;

    let own_base = scratch.join("own");
    harness::copy_database(&upstream_db, &own_base.join("userdata"));
    std::fs::write(
        own_base.join("userdata/settings.json"),
        settings_text(&upstream.base_dir).unwrap(),
    )
    .unwrap();
    let (own, own_address): (Arc<Own>, String) = start_own(&own_base).await;
    own.attach_bridge(bridge_command(&node, &checkout, &scratch));

    let upstream_replies = socket_launches(&upstream_address, &upstream_db).await;
    let written = upstream_tools(upstream.port, &token, &upstream_db, &upstream_address).await;
    // Upstream's worktree and branch go, so own mode makes its own.
    let worktree: Option<String> = rows(
        &upstream_db,
        "SELECT json_quote(json_extract(payload_json, '$.worktreePath')) FROM orchestration_v2_projection_threads \
         WHERE json_extract(payload_json, '$.branch') = 'agent/feature'",
    )
    .into_iter()
    .next()
    .and_then(|path| path.as_str().map(str::to_owned));
    let upstream_worktree = worktree.clone().expect("upstream made the worktree");
    let ran_setup = Path::new(&upstream_worktree).join("setup.txt").exists();
    harness::git(
        &repository,
        &["worktree", "remove", "--force", &upstream_worktree],
    );
    harness::git(&repository, &["branch", "-D", "agent/feature"]);

    let own_replies = socket_launches(&own_address, own.db.path()).await;
    let own_tool_replies = own_tools(&own, &own_address, &upstream_db, &written).await;
    eprintln!("own mode's tool requests: {}", json!(own_tool_replies));

    let own_worktree: Option<String> = rows(
        own.db.path(),
        "SELECT json_quote(json_extract(payload_json, '$.worktreePath')) FROM orchestration_v2_projection_threads \
         WHERE json_extract(payload_json, '$.branch') = 'agent/feature'",
    )
    .into_iter()
    .next()
    .and_then(|path| path.as_str().map(str::to_owned));
    let mut differences = Vec::new();
    let Some(own_worktree) = own_worktree else {
        panic!("own mode made no worktree: {}", json!(own_tool_replies));
    };
    if Path::new(&own_worktree).join("setup.txt").exists() != ran_setup {
        differences.push(format!("the setup script ran upstream: {ran_setup}"));
    }
    let comparable_dump = |db: &Path, worktree: &str| -> BTreeMap<String, Vec<String>> {
        // The dump has the path normalized already.
        let worktree = normalize(worktree, &root);
        dump(db, &root, None)
            .into_iter()
            .filter(|(table, _)| !RUNTIME_TABLES.contains(&table.as_str()))
            .map(|(table, rows)| {
                let mut rows: Vec<String> = rows
                    .iter()
                    .filter(|row| !row.contains(r#""projection_name":"event-log-prune-mark""#))
                    .map(|row| {
                        let row = row.replace(&worktree, "<worktree>");
                        let row = DURATION.replace_all(&row, "${1}<ms>");
                        if row.contains("thread:project:p-main:<uuid>") {
                            CHECKPOINT_REF
                                .replace_all(&row, "${1}<thread>")
                                .into_owned()
                        } else {
                            row.into_owned()
                        }
                    })
                    .collect();
                rows.sort();
                (table, rows)
            })
            .collect()
    };
    differences.extend(table_differences(
        &comparable_dump(&upstream_db, &upstream_worktree),
        &comparable_dump(own.db.path(), &own_worktree),
    ));
    let normalized = |replies: &[Value]| -> Vec<Value> {
        replies
            .iter()
            .map(|reply| normalize_value(reply, &root))
            .collect()
    };
    differences.extend(reply_differences(
        &normalized(&upstream_replies),
        &normalized(&own_replies),
    ));
    for reply in &own_tool_replies {
        let text = reply.to_string();
        if text.contains("\"error\":{") || text.contains("\"defect\"") {
            differences.push(format!("own mode refused {text}"));
        }
    }
    eprintln!("{} differences", differences.len());
    for difference in &differences {
        eprintln!("  {difference}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}
