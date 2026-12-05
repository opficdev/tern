//! Own mode's recovery of background work a restart cut against upstream's
//! (`RestartBackgroundNote.ts`), compared table by table and by the prompts the agent received.
//!
//! The agent is `fixtures/fake-claude-agent-acp.mjs`. A scratch upstream runs two threads and is
//! killed: `t-roster` has a turn holding a native subagent (HOLD-SUBAGENT) while a shell an
//! earlier turn started is still listed on its provider thread, and `t-awaited` finished its
//! turn while a background task it waits on is still listed. The provider threads' task lists
//! are written into the killed server's database, as the Claude adapter reports them, since the
//! fake agent speaks ACP, which reports none. Upstream starts again on that database and own mode
//! recovers a copy; then each thread gets a message. It runs with continuing a cut turn
//! (`continueThreadsAfterServerUpdate`) off, where the next turn carries the note, and on, where
//! the continuation does.
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> T3CODE_PROVIDER_COMMIT_BATCHING=false \
//!   cargo test -p tern-server --test own_restart_note -- --ignored differential --nocapture
//! ```

mod harness;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};
use tern_server::bridge;
use tern_server::own::turns::continuation;
use tern_server::own::{self, Own};

use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";
const INSTANCE: &str = "claudeFake";
const AGENT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/fake-claude-agent-acp.mjs"
);

/// What upstream's text says where tern's names no product.
const UPSTREAM_WORDS: [(&str, &str); 3] = [
    ("the T3 server restarted", "the server restarted"),
    (
        "T3 Code restarted and resumed this turn",
        continuation::SUMMARY,
    ),
    (
        "T3 Code restarted and stopped background work",
        continuation::STOPPED_SUMMARY,
    ),
];

/// Values that differ between two runs of one turn: how long a plan step took.
static DURATION: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r#"(\\?"durationMs\\?":)\d+"#).unwrap());

/// Both threads continue at once when continuing is on, so where their events land among each
/// other's in the log depends on timing; each thread's stream keeps its order.
static POSITION: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r#"(\\?"(?:sequence|result_sequence|promptSequence)\\?":)\d+"#).unwrap()
});

/// The time in a reconcile's command id, which an event id carries percent-encoded.
static ENCODED_TIME: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
    regex::Regex::new(r"\d{4}-\d{2}-\d{2}T\d{2}%3A\d{2}%3A\d{2}\.\d+Z").unwrap()
});

fn upstream_words(text: &str) -> String {
    UPSTREAM_WORDS
        .iter()
        .fold(text.to_owned(), |text, (upstream, tern)| {
            text.replace(upstream, tern)
        })
}

fn query(db: &Path, sql: &str) -> i64 {
    Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .and_then(|connection| connection.query_row(sql, [], |row| row.get(0)))
        .unwrap_or(0)
}

async fn until(db: &Path, what: &str, sql: &str) {
    let started = Instant::now();
    while query(db, sql) == 0 {
        assert!(
            started.elapsed() < Duration::from_secs(120),
            "never had {what}"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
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
               WHERE status IN ('preparing', 'starting', 'running', 'waiting')) \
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

/// Waits until upstream finished the recovery it runs before it takes commands.
async fn recovered(scratch: &Path) {
    let started = Instant::now();
    loop {
        let log = std::fs::read_to_string(scratch.join("upstream.log")).unwrap_or_default();
        if log.contains("V2 orchestration recovery completed") {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(60),
            "upstream did not finish its recovery"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

fn create_thread(thread: &str) -> Value {
    json!({
        "type": "thread.create",
        "commandId": format!("s-{thread}"),
        "threadId": thread,
        "projectId": format!("p-{thread}"),
        "title": format!("Thread {thread}"),
        "createdBy": "user",
        "creationSource": "web",
        "modelSelection": { "instanceId": INSTANCE, "model": "default" },
        "runtimeMode": "full-access",
        "interactionMode": "default",
        "branch": null,
        "worktreePath": null,
    })
}

fn message(thread: &str, index: usize, text: &str) -> Value {
    json!({
        "type": "message.dispatch",
        "commandId": format!("s-{thread}-m{index}"),
        "threadId": thread,
        "messageId": format!("m-{thread}-{index}"),
        "text": text,
        "attachments": [],
        "createdBy": "user",
        "creationSource": "web",
        "dispatchMode": { "type": "start_immediately" },
        "deliveryIntent": "auto",
    })
}

async fn dispatch(socket: &mut Socket, id: &mut u64, command: Value) {
    *id += 1;
    let exit = call(socket, *id, DISPATCH, &command).await;
    assert_eq!(exit["_tag"], "Success", "{command}: {exit}");
}

/// The threads under way when upstream is killed.
async fn script(address: &str, db: &Path) {
    let mut socket = open(address).await;
    let mut id = 0;
    for thread in ["t-awaited", "t-roster"] {
        dispatch(&mut socket, &mut id, create_thread(thread)).await;
        dispatch(&mut socket, &mut id, message(thread, 0, "Survey the code")).await;
        quiet(db).await;
    }
    dispatch(
        &mut socket,
        &mut id,
        message("t-roster", 1, "Survey again HOLD-SUBAGENT"),
    )
    .await;
    until(
        db,
        "a running subagent",
        "SELECT COUNT(*) FROM orchestration_v2_projection_turn_items \
         WHERE thread_id = 't-roster' AND type = 'subagent' AND status = 'running'",
    )
    .await;
}

/// The background tasks the provider threads list, as the Claude adapter reports them.
fn list_tasks(db: &Path) {
    let connection = Connection::open(db).unwrap();
    for (thread, tasks) in [
        (
            "t-roster",
            json!([{
                "command": "cargo build --release",
                "sourceThreadId": "t-roster",
                "taskId": "bg-build",
                "description": "cargo build --release",
                "runId": "run:thread:t-roster:ordinal:1",
                "kind": "command",
            }]),
        ),
        (
            "t-awaited",
            json!([{
                "sourceThreadId": "t-awaited",
                "taskId": "bg-wait",
                "description": "Wait for the deploy",
                "runId": "run:thread:t-awaited:ordinal:1",
                "awaited": true,
                "kind": "background_task",
            }]),
        ),
    ] {
        let changed = connection
            .execute(
                "UPDATE orchestration_v2_projection_provider_threads \
                 SET payload_json = json_set(payload_json, '$.pendingBackgroundTasks', json(?2)) \
                 WHERE thread_id = ?1 AND owner_node_id IS NULL",
                rusqlite::params![thread, tasks.to_string()],
            )
            .unwrap();
        assert_eq!(changed, 1, "{thread} has a provider thread");
    }
}

/// The prompts the fake agent received in logs under `home` other than `skip`, sorted.
fn prompts(home: &Path, skip: &BTreeSet<PathBuf>) -> Vec<String> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(home).unwrap().flatten() {
        let path = entry.path();
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !name.starts_with("fake-claude-agent-acp-") || skip.contains(&path) {
            continue;
        }
        for line in std::fs::read_to_string(&path).unwrap().lines() {
            let Some(frame) = line.strip_prefix("< ") else {
                continue;
            };
            let Ok(frame) = serde_json::from_str::<Value>(frame) else {
                continue;
            };
            if frame["method"] != "session/prompt" {
                continue;
            }
            let text: Vec<&str> = frame["params"]["prompt"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|block| block["text"].as_str())
                .collect();
            found.push(upstream_words(&text.join("\n")));
        }
    }
    found.sort();
    found
}

fn logs(home: &Path) -> BTreeSet<PathBuf> {
    std::fs::read_dir(home)
        .map(|entries| entries.flatten().map(|entry| entry.path()).collect())
        .unwrap_or_default()
}

/// The fake agent's command, named as Claude Agent's ACP server is.
fn agent_command(scratch: &Path, node: &Path) -> PathBuf {
    let bin = scratch.join("agent-bin");
    std::fs::create_dir_all(&bin).unwrap();
    let command = bin.join("claude-agent-acp");
    std::fs::write(
        &command,
        format!(
            "#!/bin/sh\nexec '{}' '{}' \"$@\"\n",
            node.display(),
            Path::new(AGENT).display()
        ),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&command, std::fs::Permissions::from_mode(0o755)).unwrap();
    command
}

/// The bridge own mode runs: from source, with the scratch home and only Node and the system
/// tools on its path, as the scratch upstream runs its providers.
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

/// Kills a scratch upstream with work cut, restarts it and recovers a copy in own mode, sends
/// each thread a message, and returns how the two differ.
async fn compare(checkout: &Path, node: &Path, scratch: &Path, continues: bool) -> Vec<String> {
    let root = scratch.join("workspace");
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    let settings = json!({
        "responseStreamingMode": "turn",
        "continueThreadsAfterServerUpdate": continues,
        "providerInstances": {
            INSTANCE: {
                "displayName": "Claude (fake)",
                "driver": "acpRegistry",
                "config": { "source": "local", "commandPath": agent_command(scratch, node), "commandArgs": [] },
            },
        },
    });
    std::fs::write(userdata.join("settings.json"), settings.to_string()).unwrap();
    let upstream = start_upstream(checkout, node, scratch);
    let upstream_db = upstream.base_dir.join("userdata/statev2.sqlite");
    let address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    let mut socket = open(&address).await;
    for (index, thread) in ["t-awaited", "t-roster"].into_iter().enumerate() {
        let folder = root.join(thread);
        std::fs::create_dir_all(&folder).unwrap();
        let project = json!({ "type": "project.create", "commandId": format!("s-p-{thread}"), "projectId": format!("p-{thread}"), "title": thread, "workspaceRoot": folder });
        let exit = call(&mut socket, index as u64 + 1, "projects.mutate", &project).await;
        assert_eq!(exit["_tag"], "Success", "{exit}");
    }
    drop(socket);
    script(&address, &upstream_db).await;
    // Killed as a crash would end it: nothing reconciles before it ends.
    drop(upstream);
    list_tasks(&upstream_db);
    let upstream_home = scratch.join("upstream-home");
    let before = logs(&upstream_home);

    let own_base = scratch.join("own");
    harness::copy_database(&upstream_db, &own_base.join("userdata"));
    std::fs::write(
        own_base.join("userdata/settings.json"),
        settings_text(&scratch.join("upstream")).unwrap(),
    )
    .unwrap();

    let upstream = start_upstream(checkout, node, scratch);
    recovered(scratch).await;
    quiet(&upstream_db).await;
    let (own, own_address): (std::sync::Arc<Own>, String) = start_own(&own_base).await;
    own.attach_bridge(bridge_command(node, checkout, scratch));
    own.recover(own::turns::recovery::Trigger::Startup).await;
    quiet(own.db.path()).await;

    let upstream_address = format!(
        "ws://127.0.0.1:{}/ws?orchestrationProtocol=2#{}",
        upstream.port, upstream.token
    );
    for (address, db) in [
        (upstream_address.as_str(), upstream_db.as_path()),
        (own_address.as_str(), own.db.path()),
    ] {
        let mut socket = open(address).await;
        let mut id = 0;
        dispatch(&mut socket, &mut id, message("t-roster", 2, "What next?")).await;
        quiet(db).await;
        dispatch(&mut socket, &mut id, message("t-awaited", 1, "What next?")).await;
        quiet(db).await;
    }

    let comparable_dump = |db: &Path| -> BTreeMap<String, Vec<String>> {
        dump(db, &root, None)
            .into_iter()
            // The search index's tables rebuild from the messages, and their row ids follow
            // the order concurrent messages were indexed in.
            .filter(|(table, _)| !table.contains("_search_"))
            .map(|(table, rows)| {
                let rows = rows
                    .into_iter()
                    .filter(|row| !row.contains(r#""projection_name":"event-log-prune-mark""#))
                    .map(|row| {
                        let row = ENCODED_TIME.replace_all(&row, "<time>");
                        let row = upstream_words(&DURATION.replace_all(&row, "${1}<ms>"));
                        if continues {
                            POSITION.replace_all(&row, "${1}<n>").into_owned()
                        } else {
                            row
                        }
                    })
                    .collect::<Vec<_>>();
                (table, rows)
            })
            .collect()
    };
    let mut differences = table_differences(
        &comparable_dump(&upstream_db),
        &comparable_dump(own.db.path()),
    );
    let upstream_prompts = prompts(&upstream_home, &before);
    let own_prompts = prompts(&scratch.join("bridge-home"), &BTreeSet::new());
    let noted = upstream_prompts
        .iter()
        .filter(|prompt| prompt.contains("Note: the server restarted"))
        .count();
    eprintln!(
        "{} prompts after the restart, {noted} with the note",
        upstream_prompts.len()
    );
    // The roster thread's note, by the continuation or the next turn; the awaited task's, by the
    // continuation or the next turn.
    assert_eq!(noted, 2, "{upstream_prompts:#?}");
    if upstream_prompts != own_prompts {
        differences.push(format!(
            "prompts: upstream sent {upstream_prompts:?}, own mode {own_prompts:?}"
        ));
    }
    drop(upstream);
    differences
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs upstream's checkout and Node"]
async fn differential() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let mut differences = Vec::new();
    for (name, continues) in [("off", false), ("on", true)] {
        let found = compare(&checkout, &node, &scratch.join(name), continues).await;
        eprintln!("continuation {name}: {} differences", found.len());
        differences.extend(found.into_iter().map(|line| format!("{name}: {line}")));
    }
    for difference in &differences {
        eprintln!("  {difference}");
    }
    assert!(differences.is_empty(), "{} differences", differences.len());
}
