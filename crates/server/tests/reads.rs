//! Rust's answers to the stateless reads, checked against frames recorded
//! from a real upstream server on the same workspace (`support::seed`).

mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde_json::Value;
use serde_json::value::RawValue;
use tern_server::reads::{self, Outcome, Read, Reads};

/// Builds the seed under `TERN_SEED_DIR`, for recording fixtures.
#[test]
#[ignore = "writes to TERN_SEED_DIR, for recording fixtures"]
fn seed_for_recording() {
    let dir = std::env::var_os("TERN_SEED_DIR").expect("set TERN_SEED_DIR");
    support::seed(Path::new(&dir));
}

const UPSTREAM_PORT: u16 = 3791;

/// A seeded workspace and an upstream base folder whose runtime file names
/// the upstream, as the recording had.
struct World {
    _dirs: [tempfile::TempDir; 2],
    seed: String,
    base: String,
    reads: Arc<Reads>,
}

impl World {
    fn new() -> Self {
        let seed_dir = tempfile::tempdir().unwrap();
        let base_dir = tempfile::tempdir().unwrap();
        let seed = real(seed_dir.path());
        let base = real(base_dir.path());
        support::seed(Path::new(&seed));
        let state = Path::new(&base).join("userdata");
        std::fs::create_dir_all(state.join("secrets")).unwrap();
        std::fs::write(state.join("statev2.sqlite"), b"SQLite format 3\0").unwrap();
        std::fs::write(
            state.join("server-runtime.json"),
            format!(r#"{{"version":1,"pid":1,"port":{UPSTREAM_PORT},"origin":"http://127.0.0.1:{UPSTREAM_PORT}","startedAt":"2026-12-01T00:00:00.000Z"}}"#),
        )
        .unwrap();
        let reads = Reads::with_paths("/HOME", Some(&base), UPSTREAM_PORT);
        Self {
            _dirs: [seed_dir, base_dir],
            seed,
            base,
            reads,
        }
    }

    /// Puts this world's folders where a recorded frame names `/SEED` and
    /// `/BASE`.
    fn fill(&self, text: &str) -> String {
        let escape = |path: &str| serde_json::to_string(path).unwrap();
        let escape = |path: &str| escape(path)[1..escape(path).len() - 1].to_owned();
        let platform = match std::env::consts::OS {
            "macos" => "darwin",
            other => other,
        };
        text.replace("/SEED", &escape(&self.seed))
            .replace("/BASE", &escape(&self.base))
            .replace("'darwin'", &format!("'{platform}'"))
            .replace(
                r#""platform":"darwin""#,
                &format!(r#""platform":"{platform}""#),
            )
    }

    fn answer(&self, read: Read, payload: &Value) -> Outcome {
        let payload = RawValue::from_string(payload.to_string()).unwrap();
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(reads::answer(read, Some(&payload), &self.reads))
    }
}

fn real(path: &Path) -> String {
    std::fs::canonicalize(path)
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned()
}

/// A recorded call: the method, its payload, and how upstream ended it.
struct Call {
    method: String,
    payload: Value,
    exit: Value,
}

fn recorded(name: &str, world: &World) -> Vec<Call> {
    let path: PathBuf = [
        env!("CARGO_MANIFEST_DIR"),
        "../protocol/tests/fixtures",
        name,
    ]
    .iter()
    .collect();
    let text = std::fs::read_to_string(path).unwrap();
    let frames: Vec<Value> = text
        .lines()
        .map(|line| {
            let line: Value = serde_json::from_str(line).unwrap();
            serde_json::from_str(&world.fill(line["frame"].as_str().unwrap())).unwrap()
        })
        .collect();
    frames
        .chunks(2)
        .map(|pair| Call {
            method: pair[0]["tag"].as_str().unwrap().to_owned(),
            payload: pair[0]["payload"].clone(),
            exit: pair[1]["exit"].clone(),
        })
        .collect()
}

fn read_of(method: &str) -> Read {
    match method {
        "server.getHostResources" => Read::HostResources,
        "filesystem.browse" => Read::Browse,
        "filesystem.getMetadata" => Read::Metadata,
        "projects.readFile" => Read::ReadFile,
        "projects.listEntries" => Read::ListEntries,
        "projects.listIgnoredFiles" => Read::ListIgnoredFiles,
        "projects.searchEntries" => Read::SearchEntries,
        "projects.searchContents" => Read::SearchContents,
        other => panic!("{other} is not a read"),
    }
}

/// The recorded exit as Rust's outcome would be.
fn expected(exit: &Value) -> Outcome {
    match exit["_tag"].as_str() {
        Some("Success") => Outcome::Value(exit["value"].clone()),
        _ => Outcome::Failure(exit["cause"][0]["error"].clone()),
    }
}

/// Checks every recorded call of a fixture.
fn check(name: &str) {
    let world = World::new();
    for call in recorded(name, &world) {
        let actual = world.answer(read_of(&call.method), &call.payload);
        assert_eq!(
            actual,
            expected(&call.exit),
            "{} {}",
            call.method,
            call.payload
        );
    }
}

#[test]
fn host_resources_carry_upstreams_fields() {
    let world = World::new();
    let calls = recorded("reads-host-resources.jsonl", &world);
    let Outcome::Value(actual) = world.answer(Read::HostResources, &calls[0].payload) else {
        panic!("expected a sample");
    };
    let Outcome::Value(expected) = expected(&calls[0].exit) else {
        panic!("expected a recorded sample");
    };
    let shape = |value: &Value| -> Vec<(String, bool)> {
        value
            .as_object()
            .unwrap()
            .iter()
            .map(|(key, value)| (key.clone(), value.is_number() || value.is_null()))
            .collect()
    };
    assert_eq!(shape(&actual), shape(&expected));
    let utilization = actual["cpuUtilization"].as_f64().unwrap();
    assert!((0.0..=1.0).contains(&utilization));
    assert!(actual["cpuCount"].as_u64().unwrap() > 0);
    assert!(actual["availableMemoryBytes"].as_u64() <= actual["totalMemoryBytes"].as_u64());
    assert!(actual["diskFreeBytes"].as_u64() <= actual["diskTotalBytes"].as_u64());
}

#[test]
fn host_resources_are_left_to_upstream_without_its_base_folder() {
    let reads = Reads::with_paths("/HOME", Some("/nonexistent"), UPSTREAM_PORT);
    let payload = RawValue::from_string("{}".to_owned()).unwrap();
    let outcome = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(reads::answer(Read::HostResources, Some(&payload), &reads));
    assert_eq!(outcome, Outcome::Forward);
}

#[test]
fn browsing_and_metadata_answer_as_upstream() {
    check("reads-browse.jsonl");
}

#[test]
fn file_reads_answer_as_upstream() {
    check("reads-read-file.jsonl");
}

#[test]
fn listings_answer_as_upstream() {
    check("reads-listing.jsonl");
}

#[test]
fn entry_searches_rank_and_filter_as_upstream() {
    check("reads-search-entries.jsonl");
}

#[test]
fn content_searches_answer_as_upstream_once_indexed() {
    let world = World::new();
    let calls = recorded("reads-search-contents.jsonl", &world);
    // The recording warmed the content index first, so fff answered.
    let warm = serde_json::json!({
        "cwd": world.seed.clone() + "/demo",
        "query": "warm",
        "limit": 50,
        "caseSensitive": false,
        "wholeWord": false,
        "useRegex": false,
    });
    world.answer(Read::SearchContents, &warm);
    std::thread::sleep(std::time::Duration::from_secs(3));
    for call in calls {
        let actual = world.answer(read_of(&call.method), &call.payload);
        assert_eq!(actual, expected(&call.exit), "{}", call.payload);
    }
}
