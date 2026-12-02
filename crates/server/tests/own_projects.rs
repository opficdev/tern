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

mod harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::{Value, json};
use tern_server::own::{self, Own};

use harness::*;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/own-projects.json"
);
/// The tables project commands write.
const TABLES: &[&str] = &[
    "orchestration_events",
    "orchestration_command_receipts",
    "projection_projects",
];
// ---- The workspace and the scripts ----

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
