//! Own mode's workspace: terminals, which upstream's terminal manager runs in the provider
//! bridge (`bridge/src/terminals.ts`).
//!
//! The tests need Node and an installed upstream checkout, and start shells, so each runs with a
//! scratch home whose profiles pin `PATH` to Node and the system's folders, and a scratch `TMPDIR`:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<empty scratch dir> \
//!   cargo test -p tern-server --test own_workspace -- --ignored <test> --nocapture
//! ```

mod harness;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tern_server::bridge;
use tern_server::own::{self, Own};

use harness::replay::*;
use harness::*;

const DISPATCH: &str = "orchestration.dispatchCommand";

/// The shell profiles a login shell reads, each pinned to `path`, so a terminal never reaches
/// the developer's tools (`/etc/zprofile`'s `path_helper` adds Homebrew's folder before them).
const PROFILES: &[&str] = &[
    ".zshenv",
    ".zprofile",
    ".zshrc",
    ".zlogin",
    ".bash_profile",
    ".profile",
    ".bashrc",
];

/// A scratch home whose shell profiles keep `PATH` to `path`.
fn pinned_home(home: &Path, path: &str) {
    std::fs::create_dir_all(home).unwrap();
    for profile in PROFILES {
        std::fs::write(home.join(profile), format!("export PATH='{path}'\n")).unwrap();
    }
}

fn bridge_command(node: &Path, checkout: &Path, scratch: &Path) -> bridge::Command {
    let home = scratch.join("bridge-home");
    let tmp = scratch.join("bridge-tmp");
    std::fs::create_dir_all(&tmp).unwrap();
    let path = format!("{}:/usr/bin:/bin", node.parent().unwrap().display());
    pinned_home(&home, &path);
    let mut command = own::source_bridge(node, checkout)
        .env("HOME", &home)
        .env("PATH", path)
        .env("SHELL", "/bin/zsh")
        .env("TMPDIR", &tmp);
    command.clear_env = true;
    command
}

struct Setup {
    own: Arc<Own>,
    address: String,
    root: PathBuf,
}

async fn setup() -> Setup {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    std::fs::create_dir_all(root.join("main")).unwrap();
    let base = scratch.join("own");
    std::fs::create_dir_all(base.join("userdata")).unwrap();
    std::fs::write(
        base.join("userdata/settings.json"),
        settings(&node, &checkout).to_string(),
    )
    .unwrap();
    let (own, address) = start_own(&base).await;
    own.attach_bridge(bridge_command(&node, &checkout, &scratch));
    let mut socket = open(&address).await;
    let project = json!({ "type": "project.create", "commandId": "s-p-main", "projectId": "p-main", "title": "Main", "workspaceRoot": root.join("main") });
    assert_eq!(
        call(&mut socket, 1, "projects.mutate", &project).await["_tag"],
        "Success"
    );
    Setup { own, address, root }
}

/// The text a terminal stream printed so far.
fn printed(items: &[Value]) -> String {
    items
        .iter()
        .filter(|item| item["type"] == "output")
        .filter_map(|item| item["data"].as_str())
        .collect()
}

/// Terminals in own mode: one opens in the thread's project folder and runs what is written to
/// it, the metadata stream lists it, `terminal.close` stops it, and deleting the thread stops
/// the terminals it still has (`terminal.cleanup`).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the file's comment"]
async fn terminals() {
    let Setup { own, address, root } = setup().await;
    let mut socket = open(&address).await;
    let exit = call(
        &mut socket,
        2,
        DISPATCH,
        &create_thread("t-term", "multi-turn"),
    )
    .await;
    assert_eq!(exit["_tag"], "Success", "{exit}");

    let mut metadata_socket = open(&address).await;
    start_stream(
        &mut metadata_socket,
        1,
        "subscribeTerminalMetadata",
        &json!({}),
    )
    .await;
    let mut metadata = Streamed::default();
    collect(
        &mut metadata_socket,
        1,
        &mut metadata,
        |items| !items.is_empty(),
        Duration::from_secs(60),
    )
    .await;
    assert_eq!(
        metadata.items[0]["type"], "snapshot",
        "{:?}",
        metadata.items
    );

    let cwd = root.join("main");
    let attach = |terminal: &str| {
        json!({
            "threadId": "t-term",
            "terminalId": terminal,
            "cwd": cwd,
            "cols": 80,
            "rows": 24,
        })
    };
    start_stream(&mut socket, 3, "terminal.attach", &attach("first")).await;
    let mut first = Streamed::default();
    collect(
        &mut socket,
        3,
        &mut first,
        |items| {
            items
                .iter()
                .any(|item| item["type"] == "started" || item["type"] == "snapshot")
        },
        Duration::from_secs(60),
    )
    .await;
    assert!(first.exit.is_none(), "{:?}", first.exit);

    let write = json!({ "threadId": "t-term", "terminalId": "first", "data": "echo tern-$((40+2)) \"$PWD\"\r" });
    let exit = call(&mut socket, 4, "terminal.write", &write).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    let expected = format!("tern-42 {}", cwd.display());
    collect(
        &mut socket,
        3,
        &mut first,
        |items| printed(items).contains(&expected),
        Duration::from_secs(30),
    )
    .await;
    assert!(
        printed(&first.items).contains(&expected),
        "{}",
        printed(&first.items)
    );

    collect(
        &mut metadata_socket,
        1,
        &mut metadata,
        |items| {
            items
                .iter()
                .any(|item| item["type"] == "upsert" && item["terminal"]["terminalId"] == "first")
        },
        Duration::from_secs(30),
    )
    .await;
    assert!(
        metadata
            .items
            .iter()
            .any(|item| item["type"] == "upsert" && item["terminal"]["terminalId"] == "first"),
        "{:?}",
        metadata.items
    );

    let resize = json!({ "threadId": "t-term", "terminalId": "first", "cols": 100, "rows": 30 });
    let exit = call(&mut socket, 5, "terminal.resize", &resize).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    let close = json!({ "threadId": "t-term", "terminalId": "first", "deleteHistory": true });
    let exit = call(&mut socket, 6, "terminal.close", &close).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    collect(
        &mut socket,
        3,
        &mut first,
        |items| {
            items
                .iter()
                .any(|item| item["type"] == "closed" || item["type"] == "exited")
        },
        Duration::from_secs(30),
    )
    .await;

    // A terminal the thread still has when it is deleted stops with it.
    let mut second_socket = open(&address).await;
    start_stream(&mut second_socket, 1, "terminal.attach", &attach("second")).await;
    let mut second = Streamed::default();
    collect(
        &mut second_socket,
        1,
        &mut second,
        |items| {
            items
                .iter()
                .any(|item| item["type"] == "started" || item["type"] == "snapshot")
        },
        Duration::from_secs(60),
    )
    .await;
    let delete =
        json!({ "type": "thread.delete", "commandId": "s-t-term-delete", "threadId": "t-term" });
    let exit = call(&mut socket, 7, DISPATCH, &delete).await;
    assert_eq!(exit["_tag"], "Success", "{exit}");
    let started = Instant::now();
    while !metadata
        .items
        .iter()
        .any(|item| item["type"] == "remove" && item["terminalId"] == "second")
    {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the deleted thread's terminal stayed: {:?}",
            metadata.items
        );
        collect(
            &mut metadata_socket,
            1,
            &mut metadata,
            |_| false,
            Duration::from_millis(500),
        )
        .await;
    }
    drop(own);
}
