//! Own mode's shell reads against upstream's: `orchestration.getTurnItem`,
//! `orchestration.getArchivedShellSnapshot` with project enrichment,
//! `orchestration.searchThreads`, and `orchestration.subscribeShell` from the start, resumed and
//! live, before and after commands.
//!
//! `differential` seeds a scratch upstream server whose provider is the dev Replay agent, in
//! projects whose folders are Git repositories with remotes on a public forge, on a host no CLI
//! knows, and none. It copies the database for own mode, makes the same reads of both and
//! compares every answer as text:
//!
//! ```sh
//! TERN_UPSTREAM_DIR=<installed checkout> TERN_NODE=<node 26.13.1> \
//! TERN_HARNESS_DIR=<scratch dir> [TERN_UPSTREAM_PORT=<port>] [TERN_RECORD=1] \
//!   cargo test -p tern-server --test own_shell_reads -- --ignored differential --nocapture
//! ```
//!
//! `TERN_RECORD=1` records the seeded rows and digests of upstream's answers into
//! `fixtures/own-shell-reads.json`; `own_mode_matches_the_recorded_upstream` loads those rows
//! into a new database and makes the same reads of own mode alone.

mod harness;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};
use tern_server::own;

use harness::replay::*;
use harness::*;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/own-shell-reads.json"
);

const DISPATCH: &str = "orchestration.dispatchCommand";
const TURN_ITEM: &str = "orchestration.getTurnItem";
const ARCHIVED: &str = "orchestration.getArchivedShellSnapshot";
const SEARCH: &str = "orchestration.searchThreads";
const SHELL: &str = "orchestration.subscribeShell";

/// Tables a server writes for itself, and the counts triggers keep as the replay loads the turn
/// items, which the recording leaves out.
const SKIPPED: &[&str] = &[
    "auth_sessions",
    "auth_pairing_links",
    "effect_sql_migrations",
    "orchestration_v2_projection_thread_item_counts",
    "orchestration_v2_projection_turn_item_counts",
];

/// The turn item types own mode reads, which tern fetches.
const PORTED: &[&str] = &["command_execution", "file_change", "dynamic_tool"];

/// Each project's folder and the remote its repository has, if it is one.
const PROJECTS: &[(&str, &str, Option<&str>)] = &[
    (
        "p-main",
        "main",
        Some("https://github.com/tern-test/main.git"),
    ),
    // A host no source control CLI claims here, which upstream's refine leaves as it is.
    (
        "p-forge",
        "forge",
        Some("git@code.example.invalid:team/forge.git"),
    ),
    ("p-lab", "lab", Some("https://gitlab.com/tern-test/lab.git")),
    ("p-plain", "plain", None),
    // Renamed and deleted by the commands once its identity is known.
    (
        "p-spare",
        "spare",
        Some("https://github.com/tern-test/spare.git"),
    ),
    ("p-gone", "gone", None),
    // Made by the commands between the two rounds of reads.
    ("p-new", "new", Some("https://github.com/tern-test/new.git")),
    ("p-extra", "extra", None),
];

/// The projects the seeding creates.
fn seeded_projects()
-> impl Iterator<Item = &'static (&'static str, &'static str, Option<&'static str>)> {
    PROJECTS
        .iter()
        .filter(|(project, ..)| !["p-gone", "p-new", "p-extra"].contains(project))
}

/// The seeded threads: project, Replay scenario, and the text of each message.
const THREADS: &[(&str, &str, &str, &[&str])] = &[
    (
        "t-show",
        "p-main",
        "showcase",
        &[
            "Fix the sidebar scroll in the 사이드바 panel",
            "Café résumé, naïve façade",
        ],
    ),
    (
        "t-command",
        "p-main",
        "command-output",
        &["Run the database migration plan"],
    ),
    (
        "t-todo",
        "p-forge",
        "todo-list",
        &[
            "Write a parser for the lighthouse config",
            "Then parse the lighthouse report",
        ],
    ),
    (
        "t-heavy",
        "p-lab",
        "bench-heavy",
        &["Render the heavy benchmark"],
    ),
    ("t-quiet", "p-plain", "showcase", &[]),
    ("t-idle", "p-main", "showcase", &[]),
    (
        "t-old",
        "p-plain",
        "showcase",
        &["An old thread about kettles"],
    ),
];

/// Threads archived once seeded.
const ARCHIVED_THREADS: &[&str] = &["t-todo", "t-quiet", "t-old"];

fn create_project(project: &str, root: &Path, folder: &str) -> Value {
    json!({ "type": "project.create", "commandId": format!("s-{project}"), "projectId": project, "title": format!("Project {folder}"), "workspaceRoot": root.join(folder) })
}

fn thread_command(id: &str, kind: &str, thread: &str) -> Value {
    json!({ "type": kind, "commandId": id, "threadId": thread })
}

/// The project folders, as Git repositories with their remotes.
fn make_folders(root: &Path) {
    for (_, folder, remote) in PROJECTS {
        let path = root.join(folder);
        std::fs::create_dir_all(&path).unwrap();
        if let Some(remote) = remote {
            git(&path, &["init", "-q"]);
            git(&path, &["remote", "add", "origin", remote]);
        }
    }
}

async fn seed(socket: &mut Socket, db: &Path, root: &Path) {
    let mut id = 1000;
    let mut send = async |socket: &mut Socket, payload: Value| {
        id += 1;
        let method = if payload["type"]
            .as_str()
            .is_some_and(|kind| kind.starts_with("project."))
        {
            "projects.mutate"
        } else {
            DISPATCH
        };
        let exit = call(socket, id, method, &payload).await;
        assert_eq!(exit["_tag"], "Success", "seeding {payload}: {exit}");
    };
    for (project, folder, _) in seeded_projects() {
        send(socket, create_project(project, root, folder)).await;
    }
    // A deleted project, which no snapshot lists.
    send(socket, create_project("p-gone", root, "gone")).await;
    send(
        socket,
        json!({ "type": "project.delete", "commandId": "s-delete-p-gone", "projectId": "p-gone", "force": true }),
    )
    .await;
    for (thread, project, scenario, _) in THREADS {
        let mut payload = create_thread(thread, scenario);
        payload["projectId"] = json!(project);
        send(socket, payload).await;
    }
    for (thread, _, _, texts) in THREADS {
        for (index, text) in texts.iter().enumerate() {
            let mut payload = message(thread, index);
            payload["text"] = json!(text);
            send(socket, payload).await;
            settle(db, thread, index + 1).await;
        }
    }
    tokio::time::sleep(Duration::from_secs(2)).await;
    for thread in ARCHIVED_THREADS {
        send(
            socket,
            thread_command(&format!("s-archive-{thread}"), "thread.archive", thread),
        )
        .await;
    }
}

// ---- The reads ----

type Observation = (String, Value);

/// The turn items of the seeded threads, oldest first, and whether own mode reads their type.
fn turn_items(db: &Path) -> Vec<(String, String, bool)> {
    let connection =
        Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    connection
        .prepare(
            "SELECT thread_id, turn_item_id, type FROM orchestration_v2_projection_turn_items \
             ORDER BY thread_id, turn_item_id",
        )
        .unwrap()
        .query_map([], |row| {
            let kind: String = row.get(2)?;
            Ok((row.get(0)?, row.get(1)?, PORTED.contains(&kind.as_str())))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

/// The searches tern could send: words, phrases, prefixes, scripts, filters and limits.
fn searches() -> Vec<Value> {
    let mut searches: Vec<Value> = [
        "sidebar",
        "사이드바",
        "cafe",
        "résumé",
        "\"database migration\"",
        "pars",
        "lighthouse",
        "kettles",
        "replay",
        "the",
        "nothing matches this",
    ]
    .into_iter()
    .map(|query| json!({ "query": query }))
    .collect();
    searches.extend([
        json!({ "query": "the", "limit": 2 }),
        json!({ "query": "the", "projectIds": ["p-main"] }),
        json!({ "query": "sidebar", "titlesOnly": true }),
    ]);
    searches
}

/// Waits until a snapshot names the identity of `project`, whose lookup a read or its creation
/// asked for, and a moment more for the other lookups asked for with it.
async fn warm(socket: &mut Socket, project: &str) {
    let started = Instant::now();
    loop {
        let exit = call(socket, 1, ARCHIVED, &json!({})).await;
        let known = exit["value"]["projects"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|shell| shell["id"] == project && !shell["repositoryIdentity"].is_null());
        if known {
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "no identity: {exit}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
}

/// Opens a shell stream on a new socket and reads it until it is synchronized or ends.
async fn shell_stream(address: &str, payload: &Value) -> (Socket, Streamed) {
    let mut socket = open(address).await;
    let mut streamed = Streamed::default();
    start_stream(&mut socket, 1, SHELL, payload).await;
    collect(
        &mut socket,
        1,
        &mut streamed,
        synchronized,
        Duration::from_secs(20),
    )
    .await;
    (socket, streamed)
}

fn synchronized(items: &[Value]) -> bool {
    items.iter().any(|item| item["kind"] == "synchronized")
}

fn observed(streamed: &Streamed) -> Value {
    json!({ "items": streamed.items, "exit": streamed.exit })
}

/// Waits until a shell stream opens with every project's lookup fresh, so the streams compared
/// next do not depend on when each server last looked: a lookup is fresh for a minute.
async fn fresh(address: &str) {
    let started = Instant::now();
    loop {
        let (_, streamed) =
            shell_stream(address, &json!({ "requestCompletionMarker": true })).await;
        let roots: Vec<&Value> = streamed
            .items
            .first()
            .and_then(|item| item["snapshot"]["projects"].as_array())
            .into_iter()
            .flatten()
            .map(|project| &project["workspaceRoot"])
            .collect();
        let resolved: Vec<&Value> = streamed
            .items
            .iter()
            .filter_map(|item| item["resolvedRepositoryIdentityRoots"].as_array())
            .flatten()
            .collect();
        if !roots.is_empty() && roots.iter().all(|root| resolved.contains(root)) {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "lookups did not finish: {:?}",
            streamed.items.first()
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
}

/// The shell from the start and resumed from a few cursors; returns the latest sequence.
async fn shells(address: &str, round: &str, also: &[i64]) -> (Vec<Observation>, i64) {
    fresh(address).await;
    let (_, opened) = shell_stream(address, &json!({ "requestCompletionMarker": true })).await;
    let high = opened.items[0]["snapshot"]["snapshotSequence"]
        .as_i64()
        .expect("the stream opens with a snapshot");
    let mut observations = vec![(format!("{round}: shell"), observed(&opened))];
    let mut cursors = vec![high - 40, high - 3, high];
    cursors.extend(also);
    for after in cursors {
        let payload = json!({ "afterSequence": after, "requestCompletionMarker": true });
        let (_, resumed) = shell_stream(address, &payload).await;
        observations.push((format!("{round}: shell after {after}"), observed(&resumed)));
    }
    (observations, high)
}

/// Every read, then the same reads after commands change threads and projects, which a shell
/// stream watches.
async fn reads(address: &str, root: &Path, items: &[(String, String, bool)]) -> Vec<Observation> {
    let mut socket = open(address).await;
    warm(&mut socket, "p-main").await;
    let mut observations = Vec::new();
    let mut id = 10;
    let mut next = || {
        id += 1;
        id
    };
    let mut seeded_high = 0;
    for round in ["seeded", "after commands"] {
        if round == "after commands" {
            warm(&mut socket, "p-new").await;
        }
        let exit = call(&mut socket, next(), ARCHIVED, &json!({})).await;
        observations.push((format!("{round}: archived"), exit));
        for query in searches() {
            let exit = call(&mut socket, next(), SEARCH, &query).await;
            observations.push((format!("{round}: search {query}"), exit));
        }
        if round == "after commands" {
            let (shells, _) = shells(address, round, &[seeded_high]).await;
            observations.extend(shells);
            break;
        }
        for (thread, item, ported) in items.iter().filter(|(.., ported)| *ported) {
            let exit = call(
                &mut socket,
                next(),
                TURN_ITEM,
                &json!({ "threadId": thread, "itemId": item }),
            )
            .await;
            observations.push((format!("turn item {thread} {item} {ported}"), exit));
        }
        for (name, thread, item) in [
            ("missing item", "t-show", "missing"),
            ("missing thread", "t-missing", "missing"),
        ] {
            let exit = call(
                &mut socket,
                next(),
                TURN_ITEM,
                &json!({ "threadId": thread, "itemId": item }),
            )
            .await;
            observations.push((format!("turn item: {name}"), exit));
        }
        // The whole history, half of it, and a cursor past the end, which gets a snapshot.
        let (shells, high) = shells(address, round, &[0, 200, 100_000]).await;
        observations.extend(shells);
        seeded_high = high;
        for payload in creates(root) {
            let exit = call(&mut socket, next(), "projects.mutate", &payload).await;
            observations.push((format!("command {}", payload["commandId"]), exit));
        }
        fresh(address).await;
        // A stream watches while the commands run, acknowledging each chunk as it comes, so no
        // item waits to be coalesced with a later one.
        let (mut watcher, mut watched) =
            shell_stream(address, &json!({ "requestCompletionMarker": true })).await;
        let opened = watched.items.len();
        let watching = tokio::spawn(async move {
            collect(
                &mut watcher,
                1,
                &mut watched,
                |_| false,
                Duration::from_secs(3),
            )
            .await;
            watched
        });
        for payload in commands() {
            let method = if payload["type"]
                .as_str()
                .is_some_and(|kind| kind.starts_with("project."))
            {
                "projects.mutate"
            } else {
                DISPATCH
            };
            let exit = call(&mut socket, next(), method, &payload).await;
            observations.push((format!("command {}", payload["commandId"]), exit));
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        let watched = watching.await.unwrap();
        observations.push((
            "live shell after commands".to_owned(),
            json!({ "items": watched.items[opened..], "exit": watched.exit }),
        ));
    }
    observations
}

/// The projects made before a stream watches the other commands: a project's first item races
/// the lookup its creation asks for, upstream's as much as own mode's.
fn creates(root: &Path) -> Vec<Value> {
    vec![
        json!({ "type": "project.create", "commandId": "c-create-new", "projectId": "p-new", "title": "New", "workspaceRoot": root.join("new") }),
        json!({ "type": "project.create", "commandId": "c-create-extra", "projectId": "p-extra", "title": "Extra", "workspaceRoot": root.join("extra") }),
    ]
}

/// What changes the threads and projects between the two rounds of reads, while a shell stream
/// watches. Own mode leaves detaching a provider session to PR 9a, so the archived thread is one
/// that never ran.
fn commands() -> Vec<Value> {
    vec![
        thread_command("c-archive-idle", "thread.archive", "t-idle"),
        thread_command("c-unarchive-todo", "thread.unarchive", "t-todo"),
        thread_command("c-pin-old", "thread.pin", "t-old"),
        thread_command("c-delete-quiet", "thread.delete", "t-quiet"),
        json!({ "type": "thread.metadata.update", "commandId": "c-rename-old", "threadId": "t-old", "title": "Kettles" }),
        json!({ "type": "project.update", "commandId": "c-rename-forge", "projectId": "p-forge", "title": "Forge" }),
        json!({ "type": "project.update", "commandId": "c-rename-extra", "projectId": "p-extra", "title": "Extra 2" }),
        json!({ "type": "project.delete", "commandId": "c-delete-extra", "projectId": "p-extra", "force": true }),
        json!({ "type": "project.update", "commandId": "c-rename-spare", "projectId": "p-spare", "title": "Spare" }),
        json!({ "type": "project.delete", "commandId": "c-delete-spare", "projectId": "p-spare", "force": true }),
    ]
}

/// What own mode answers for the turn items it does not read: a refusal that names the item.
async fn unported_refusals(address: &str, items: &[(String, String, bool)]) -> usize {
    let mut socket = open(address).await;
    let mut refused = 0;
    for (index, (thread, item, _)) in items.iter().filter(|(.., ported)| !*ported).enumerate() {
        let exit = call(
            &mut socket,
            index as u64 + 1,
            TURN_ITEM,
            &json!({ "threadId": thread, "itemId": item }),
        )
        .await;
        let error = &exit["cause"][0]["error"];
        assert_eq!(
            error["_tag"], "OrchestrationV2GetThreadProjectionError",
            "{exit}"
        );
        assert!(
            error["cause"]
                .as_str()
                .is_some_and(|cause| cause.contains(item.as_str())),
            "{exit}"
        );
        refused += 1;
    }
    refused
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
        } else if !same_text(upstream, own) {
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

fn normalized(observations: Vec<Observation>, root: &Path, home: &Path) -> Vec<Observation> {
    observations
        .into_iter()
        .map(|(name, value)| {
            let text = value.to_string().replace(&*home.to_string_lossy(), "/HOME");
            (name, serde_json::from_str(&normalize(&text, root)).unwrap())
        })
        .collect()
}

fn digests(observations: &[Observation]) -> Vec<Observation> {
    observations
        .iter()
        .map(|(name, value)| (name.clone(), digest(&value.to_string())))
        .collect()
}

// ---- The recorded comparison ----

#[tokio::test(flavor = "multi_thread")]
async fn own_mode_matches_the_recorded_upstream() {
    let recorded: Value = serde_json::from_str(&std::fs::read_to_string(FIXTURE).unwrap()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(dir.path()).unwrap();
    let root = dir.join("workspace");
    let home = dir.join("home");
    std::fs::create_dir_all(&home).unwrap();
    make_folders(&root);
    let base = dir.join("own");
    {
        let db = own::db::Database::open(&base.join("userdata")).unwrap();
        let path = db.path().to_owned();
        drop(db);
        let seed: BTreeMap<String, Vec<Value>> =
            serde_json::from_value(recorded["seed"].clone()).unwrap();
        load_rows(&path, &root, &seed);
    }
    let items: Vec<(String, String, bool)> =
        serde_json::from_value(recorded["items"].clone()).unwrap();
    let (_own, address) = start_own_with(&base, scratch_tools(&home)).await;
    let observations = normalized(reads(&address, &root, &items).await, &root, &home);
    let recorded: Vec<Observation> =
        serde_json::from_value(recorded["observations"].clone()).unwrap();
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
    make_folders(&root);
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    std::fs::write(
        userdata.join("settings.json"),
        settings(&node, &checkout).to_string(),
    )
    .unwrap();
    let upstream = start_upstream(&checkout, &node, &scratch);
    let home = scratch.join("upstream-home");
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
    let seeded = raw_rows(&upstream_db, &root, SKIPPED);
    let items = turn_items(&upstream_db);
    eprintln!(
        "{} turn items, {} of the types own mode reads",
        items.len(),
        items.iter().filter(|(.., ported)| *ported).count()
    );

    let own_base = scratch.join("own");
    own::copy::copy_database(&upstream_db, &own_base.join("userdata")).unwrap();
    std::fs::write(
        own_base.join("userdata/settings.json"),
        settings_text(&upstream.base_dir).unwrap(),
    )
    .unwrap();
    let (_own, own_address) = start_own_with(&own_base, scratch_tools(&home)).await;

    let refused = unported_refusals(&own_address, &items).await;
    eprintln!("own mode refused the {refused} turn items of other types");
    let upstream_observations =
        normalized(reads(&upstream_address, &root, &items).await, &root, &home);
    let own_observations = normalized(reads(&own_address, &root, &items).await, &root, &home);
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
    eprintln!(
        "{} observations, {} differences",
        upstream_observations.len(),
        differences.len()
    );
    for difference in &differences {
        eprintln!("  {difference}");
    }
    if std::env::var_os("TERN_RECORD").is_some() {
        let recorded = json!({
            "seed": seeded,
            "items": items,
            "observations": digests(&upstream_observations),
        });
        std::fs::write(FIXTURE, serde_json::to_string(&recorded).unwrap() + "\n").unwrap();
        eprintln!("recorded {FIXTURE}");
    }
    drop(upstream);
    assert!(differences.is_empty(), "{} differences", differences.len());
}

// ---- Measuring ----

/// Projects and threads beside the seeded ones, so there are 20 projects and 1,000 threads, 300
/// of them archived.
async fn seed_filler(socket: &mut Socket, root: &Path) {
    let mut id = 100_000;
    let projects = 20 - seeded_projects().count();
    for project in 0..projects {
        let folder = root.join(format!("project-{project}"));
        std::fs::create_dir_all(&folder).unwrap();
        id += 1;
        let payload = json!({ "type": "project.create", "commandId": format!("f-p-{project}"), "projectId": format!("p-{project}"), "title": format!("Project {project}"), "workspaceRoot": folder });
        let exit = call(socket, id, "projects.mutate", &payload).await;
        assert_eq!(exit["_tag"], "Success", "{exit}");
    }
    let archived = 300 - ARCHIVED_THREADS.len();
    for thread in THREADS.len()..1000 {
        id += 1;
        let thread_id = format!("t-filler-{thread}");
        let mut payload = create_thread(&thread_id, "showcase");
        payload["projectId"] = json!(format!("p-{}", thread % projects));
        let exit = call(socket, id, DISPATCH, &payload).await;
        assert_eq!(exit["_tag"], "Success", "{exit}");
        if thread - THREADS.len() < archived {
            id += 1;
            let payload =
                thread_command(&format!("f-archive-{thread}"), "thread.archive", &thread_id);
            let exit = call(socket, id, DISPATCH, &payload).await;
            assert_eq!(exit["_tag"], "Success", "{exit}");
        }
    }
}

fn median(mut values: Vec<f64>) -> f64 {
    values.sort_by(f64::total_cmp);
    values[values.len() / 2]
}

/// The median of `ROUNDS` calls on one socket, after three to warm up, in milliseconds.
async fn time_calls(socket: &mut Socket, method: &str, payload: &Value) -> (f64, usize) {
    const ROUNDS: usize = 30;
    let mut times = Vec::new();
    let mut bytes = 0;
    for round in 0..ROUNDS + 3 {
        let started = Instant::now();
        let exit = call(socket, round as u64 + 1, method, payload).await;
        let elapsed = started.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(exit["_tag"], "Success", "{method} {payload}: {exit}");
        bytes = exit["value"].to_string().len();
        if round >= 3 {
            times.push(elapsed);
        }
    }
    (median(times), bytes)
}

async fn measure_server(label: &str, address: &str, items: &[(&str, &str)], latest: i64) {
    let mut socket = open(address).await;
    let mut calls: Vec<(String, &str, Value)> = items
        .iter()
        .map(|(thread, item)| {
            (
                format!("getTurnItem {item}"),
                TURN_ITEM,
                json!({ "threadId": thread, "itemId": item }),
            )
        })
        .collect();
    calls.push(("getArchivedShellSnapshot".to_owned(), ARCHIVED, json!({})));
    for query in [
        "the",
        "사이드바",
        "\"database migration\"",
        "nothing matches this",
    ] {
        calls.push((
            format!("searchThreads {query}"),
            SEARCH,
            json!({ "query": query }),
        ));
    }
    for (name, method, payload) in calls {
        let (median, bytes) = time_calls(&mut socket, method, &payload).await;
        eprintln!("{label}: {name} ({bytes} bytes), median {median:.2} ms");
    }
    // From opening a socket to the completion marker, the snapshot included, as tern connects.
    for (name, payload) in [
        ("from the start", json!({ "requestCompletionMarker": true })),
        (
            "resumed at the latest sequence",
            json!({ "requestCompletionMarker": true, "afterSequence": latest }),
        ),
    ] {
        let mut times = Vec::new();
        let mut bytes = 0;
        for round in 0..23 {
            let started = Instant::now();
            let (_, streamed) = shell_stream(address, &payload).await;
            let elapsed = started.elapsed().as_secs_f64() * 1000.0;
            assert!(synchronized(&streamed.items), "{:?}", streamed.exit);
            bytes = serde_json::to_string(&streamed.items).unwrap().len();
            if round >= 3 {
                times.push(elapsed);
            }
        }
        eprintln!(
            "{label}: subscribeShell {name} ({bytes} bytes), connect to synchronized, median {:.2} ms",
            median(times)
        );
    }
}

/// The shell reads with 20 projects and 1,000 threads, upstream against
/// `tern-server --own` on a copy. Run it with release builds:
///
/// ```sh
/// TERN_UPSTREAM_DIR=… TERN_NODE=… TERN_HARNESS_DIR=<empty scratch dir> [TERN_UPSTREAM_PORT=…] \
///   [TERN_OWN_LISTEN=127.0.0.1:<port>] \
///   cargo test --release -p tern-server --test own_shell_reads -- --ignored measure --nocapture
/// ```
#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs an installed upstream checkout and Node; see the comment"]
async fn measure() {
    let checkout = PathBuf::from(std::env::var("TERN_UPSTREAM_DIR").expect("TERN_UPSTREAM_DIR"));
    let node = PathBuf::from(std::env::var("TERN_NODE").expect("TERN_NODE"));
    let listen = std::env::var("TERN_OWN_LISTEN").unwrap_or_else(|_| "127.0.0.1:3951".to_owned());
    let scratch = scratch_dir();
    let root = scratch.join("workspace");
    make_folders(&root);
    let userdata = scratch.join("upstream/userdata");
    std::fs::create_dir_all(&userdata).unwrap();
    std::fs::write(
        userdata.join("settings.json"),
        settings(&node, &checkout).to_string(),
    )
    .unwrap();
    let upstream = start_upstream(&checkout, &node, &scratch);
    let home = scratch.join("upstream-home");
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
    // The smallest and largest item of each type own mode reads.
    let connection =
        Connection::open_with_flags(&upstream_db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let mut items: Vec<(String, String)> = Vec::new();
    for kind in PORTED {
        for order in ["ASC", "DESC"] {
            let item = connection
                .query_row(
                    &format!(
                        "SELECT thread_id, turn_item_id FROM orchestration_v2_projection_turn_items \
                         WHERE type = ?1 ORDER BY length(payload_json) {order} LIMIT 1"
                    ),
                    [kind],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .ok();
            items.extend(item.filter(|item| !items.contains(item)));
        }
    }
    let latest: i64 = connection
        .query_row(
            "SELECT MAX(sequence) FROM orchestration_events",
            [],
            |row| row.get(0),
        )
        .unwrap();
    drop(connection);
    let items: Vec<(&str, &str)> = items
        .iter()
        .map(|(thread, item)| (thread.as_str(), item.as_str()))
        .collect();

    let own_base = scratch.join("own");
    own::copy::copy_database(&upstream_db, &own_base.join("userdata")).unwrap();
    let mut server = std::process::Command::new(env!("CARGO_BIN_EXE_tern-server"))
        .args(["--listen", &listen, "--own"])
        .arg(&own_base)
        .env("HOME", &home)
        .env_remove("XDG_CONFIG_HOME")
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
    let mut warming = open(&own_address).await;
    warm(&mut warming, "p-main").await;
    drop(warming);
    eprintln!(
        "RSS before: upstream {} MB, tern-server {} MB",
        rss_kb(upstream.pid()) / 1024,
        rss_kb(server.id()) / 1024
    );
    for _ in 0..2 {
        measure_server("upstream", &upstream_address, &items, latest).await;
        measure_server("tern-server", &own_address, &items, latest).await;
    }
    eprintln!(
        "RSS after: upstream {} MB, tern-server {} MB",
        rss_kb(upstream.pid()) / 1024,
        rss_kb(server.id()) / 1024
    );
    let _ = server.kill();
    let _ = server.wait();
}
