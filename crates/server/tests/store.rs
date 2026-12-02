//! The read-only store against databases built from the schema recorded from
//! a scratch upstream (`tests/fixtures/statev2-baseline.sql`), with a writer
//! that uses upstream's pragmas standing in for the upstream server.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use rusqlite::Connection;
use rusqlite::config::DbConfig;
use tern_server::store::{Mismatch, ReadError, Status, Store, Timing};
use tokio::sync::watch;

const BASELINE: &str = include_str!("fixtures/statev2-baseline.sql");
const PORT: u16 = 3911;

const TIMING: Timing = Timing {
    follow: Duration::from_millis(20),
    poll: Duration::from_millis(5),
};

/// A base folder with upstream's database and a runtime file naming
/// `PORT` and this test's process.
struct Upstream {
    dir: tempfile::TempDir,
    writer: Connection,
}

impl Upstream {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("userdata")).unwrap();
        let writer = writer(&dir.path().join("userdata/statev2.sqlite"));
        let upstream = Self { dir, writer };
        upstream.run(std::process::id(), PORT);
        upstream
    }

    fn base_dir(&self) -> PathBuf {
        self.dir.path().to_owned()
    }

    fn database(&self) -> PathBuf {
        self.dir.path().join("userdata/statev2.sqlite")
    }

    fn runtime_file(&self) -> PathBuf {
        self.dir.path().join("userdata/server-runtime.json")
    }

    /// Writes the runtime file as upstream does when it starts.
    fn run(&self, pid: u32, port: u16) {
        let state = serde_json::json!({
            "version": 1,
            "pid": pid,
            "host": "127.0.0.1",
            "port": port,
            "origin": format!("http://127.0.0.1:{port}"),
            "startedAt": format!("2026-12-02T04:09:44.{:03}Z", pid % 1000),
        });
        std::fs::write(self.runtime_file(), state.to_string()).unwrap();
    }

    fn store(&self) -> Store {
        Store::follow(Some(self.base_dir()), PORT, TIMING)
    }
}

/// A connection with upstream's pragmas (`persistence/Sqlite.ts`) on a new
/// database at the baseline.
fn writer(path: &Path) -> Connection {
    let writer = Connection::open(path).unwrap();
    writer
        .execute_batch(
            "PRAGMA busy_timeout = 5000; PRAGMA foreign_keys = ON; PRAGMA auto_vacuum = INCREMENTAL;
             PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;",
        )
        .unwrap();
    writer.execute_batch(BASELINE).unwrap();
    writer
}

fn commit(writer: &Connection, n: usize) {
    writer
        .execute(
            "INSERT INTO orchestration_v2_projection_metadata \
             (projection_name, schema_version, last_sequence, updated_at) VALUES (?1, 2, ?2, '')",
            (format!("test-{n}"), n as i64),
        )
        .unwrap();
}

async fn wait_for(
    changes: &mut watch::Receiver<Status>,
    mut test: impl FnMut(&Status) -> bool,
) -> Status {
    tokio::time::timeout(
        Duration::from_secs(10),
        changes.wait_for(|status| test(status)),
    )
    .await
    .expect("the status changes in time")
    .expect("the store lives")
    .clone()
}

fn is_open(status: &Status) -> bool {
    matches!(status, Status::Open { .. })
}

fn migrations(store: &Store) -> Result<i64, ReadError> {
    store.read(|snapshot| {
        snapshot.query_row("SELECT COUNT(*) FROM effect_sql_migrations", [], |row| {
            row.get(0)
        })
    })
}

#[tokio::test]
async fn reads_a_database_at_the_baseline() {
    let upstream = Upstream::new();
    let store = upstream.store();
    let mut changes = store.changes();
    let status = wait_for(&mut changes, |status| *status != Status::Closed).await;
    assert_eq!(
        status,
        Status::Open {
            generation: 1,
            commits: 0
        }
    );
    assert_eq!(migrations(&store).unwrap(), 120);
}

#[tokio::test]
async fn refuses_a_ledger_other_than_the_baseline() {
    for (edit, head) in [
        (
            "INSERT INTO effect_sql_migrations (migration_id, name) VALUES (121, 'Newer')",
            (121, "Newer"),
        ),
        (
            "DELETE FROM effect_sql_migrations WHERE migration_id = 120",
            (119, "WorkflowRunSubject"),
        ),
        (
            "UPDATE effect_sql_migrations SET name = 'ForkOnly' WHERE migration_id = 120",
            (120, "ForkOnly"),
        ),
    ] {
        let upstream = Upstream::new();
        upstream.writer.execute(edit, []).unwrap();
        let store = upstream.store();
        let mut changes = store.changes();
        let status = wait_for(&mut changes, |status| *status != Status::Closed).await;
        assert_eq!(
            status,
            Status::Refused(Mismatch::Ledger {
                head: Some((head.0, head.1.to_owned()))
            }),
            "{edit}"
        );
        assert!(matches!(migrations(&store), Err(ReadError::Unavailable)));
    }
}

#[tokio::test]
async fn reads_projections_at_a_version_it_knows() {
    for (version, expected) in [
        // A new database, before upstream commits its first event.
        (Some(1), None),
        (Some(2), None),
        (Some(3), Some(Mismatch::ProjectionVersion(Some(3)))),
        (None, Some(Mismatch::ProjectionVersion(None))),
    ] {
        let upstream = Upstream::new();
        match version {
            Some(version) => upstream.writer.execute(
                "UPDATE orchestration_v2_projection_metadata SET schema_version = ?1 \
                 WHERE projection_name = 'thread-projections'",
                [version],
            ),
            None => upstream.writer.execute(
                "DELETE FROM orchestration_v2_projection_metadata \
                 WHERE projection_name = 'thread-projections'",
                [],
            ),
        }
        .unwrap();
        let store = upstream.store();
        let mut changes = store.changes();
        let status = wait_for(&mut changes, |status| *status != Status::Closed).await;
        match expected {
            None => assert!(is_open(&status), "{version:?}: {status:?}"),
            Some(mismatch) => assert_eq!(status, Status::Refused(mismatch), "{version:?}"),
        }
    }
}

#[tokio::test]
async fn reads_only_while_the_upstream_it_forwards_to_runs() {
    let upstream = Upstream::new();
    upstream.run(std::process::id(), PORT + 1);
    let store = upstream.store();
    let mut changes = store.changes();
    tokio::time::sleep(TIMING.follow * 5).await;
    assert_eq!(store.status(), Status::Closed);

    // A server that was killed leaves its runtime file behind.
    let mut exited = std::process::Command::new("true").spawn().unwrap();
    exited.wait().unwrap();
    upstream.run(exited.id(), PORT);
    tokio::time::sleep(TIMING.follow * 5).await;
    assert_eq!(store.status(), Status::Closed);

    upstream.run(std::process::id(), PORT);
    wait_for(&mut changes, is_open).await;

    // Upstream removes its runtime file when it stops.
    std::fs::remove_file(upstream.runtime_file()).unwrap();
    wait_for(&mut changes, |status| *status == Status::Closed).await;
    assert!(matches!(migrations(&store), Err(ReadError::Unavailable)));

    // A killed server: reads stop at once, before the next look at the
    // runtime file, since a launcher may replace the file next.
    let mut server = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    upstream.run(server.id(), PORT);
    let hourly = Duration::from_secs(3600);
    let slow = Store::follow(
        Some(upstream.base_dir()),
        PORT,
        Timing {
            follow: hourly,
            poll: hourly,
        },
    );
    wait_for(&mut slow.changes(), is_open).await;
    assert_eq!(migrations(&slow).unwrap(), 120);
    server.kill().unwrap();
    server.wait().unwrap();
    assert!(matches!(migrations(&slow), Err(ReadError::Unavailable)));
}

#[tokio::test]
async fn opens_again_when_upstream_restarts_or_its_file_is_replaced() {
    let upstream = Upstream::new();
    let store = upstream.store();
    let mut changes = store.changes();
    wait_for(&mut changes, is_open).await;

    // A restart, which may have migrated the file.
    let mut other = std::process::Command::new("sleep")
        .arg("30")
        .spawn()
        .unwrap();
    upstream.run(other.id(), PORT);
    let status = wait_for(&mut changes, |status| {
        matches!(status, Status::Open { generation: 2, .. })
    })
    .await;
    assert_eq!(
        status,
        Status::Open {
            generation: 2,
            commits: 0
        }
    );

    // Rolling back a service update replaces the file, its WAL and shared
    // memory while upstream is stopped.
    std::fs::remove_file(upstream.runtime_file()).unwrap();
    wait_for(&mut changes, |status| *status == Status::Closed).await;
    let Upstream { dir, writer: old } = upstream;
    drop(old);
    let replacement = dir.path().join("userdata/replacement.sqlite");
    let replacement_writer = writer(&replacement);
    commit(&replacement_writer, 1);
    drop(replacement_writer);
    std::fs::rename(&replacement, dir.path().join("userdata/statev2.sqlite")).unwrap();
    let upstream = Upstream {
        writer: Connection::open(dir.path().join("userdata/statev2.sqlite")).unwrap(),
        dir,
    };
    upstream.run(other.id(), PORT);
    wait_for(&mut changes, |status| {
        matches!(status, Status::Open { generation: 3, .. })
    })
    .await;
    let rows: i64 = store
        .read(|snapshot| {
            assert_eq!(snapshot.generation(), 3);
            snapshot.query_row(
                "SELECT COUNT(*) FROM orchestration_v2_projection_metadata WHERE projection_name = 'test-1'",
                [],
                |row| row.get(0),
            )
        })
        .unwrap();
    assert_eq!(rows, 1);
    other.kill().unwrap();
    other.wait().unwrap();
}

#[tokio::test]
async fn counts_upstreams_commits_while_watched() {
    let upstream = Upstream::new();
    let store = upstream.store();
    let mut changes = store.changes();
    wait_for(&mut changes, is_open).await;
    for n in 1..=3 {
        commit(&upstream.writer, n);
        let status = wait_for(
            &mut changes,
            |status| matches!(status, Status::Open { commits, .. } if *commits >= n as u64),
        )
        .await;
        assert_eq!(
            status,
            Status::Open {
                generation: 1,
                commits: n as u64
            }
        );
    }
    // Its own reads are not commits.
    migrations(&store).unwrap();
    tokio::time::sleep(TIMING.poll * 10).await;
    assert_eq!(
        store.status(),
        Status::Open {
            generation: 1,
            commits: 3
        }
    );
}

#[tokio::test]
async fn checks_the_file_again_after_a_migration() {
    let upstream = Upstream::new();
    let store = upstream.store();
    let mut changes = store.changes();
    wait_for(&mut changes, is_open).await;
    // A newer `t3` CLI migrating the file under the running server.
    upstream
        .writer
        .execute_batch(
            "BEGIN; CREATE TABLE newer (id INTEGER PRIMARY KEY);
             INSERT INTO effect_sql_migrations (migration_id, name) VALUES (121, 'Newer'); COMMIT;",
        )
        .unwrap();
    let status = wait_for(&mut changes, |status| matches!(status, Status::Refused(_))).await;
    assert_eq!(
        status,
        Status::Refused(Mismatch::Ledger {
            head: Some((121, "Newer".to_owned()))
        })
    );
}

#[tokio::test]
async fn reads_consistent_snapshots_without_blocking_upstreams_writes() {
    let upstream = Upstream::new();
    let store = upstream.store();
    let mut changes = store.changes();
    wait_for(&mut changes, is_open).await;

    let path = upstream.database();
    let done = Arc::new(AtomicBool::new(false));
    let written = Arc::new(AtomicUsize::new(0));
    let writing = {
        let (done, written) = (done.clone(), written.clone());
        std::thread::spawn(move || {
            // Readers never hold a lock a writer waits on, so it fails
            // instead of waiting.
            let writer = Connection::open(&path).unwrap();
            writer.busy_timeout(Duration::ZERO).unwrap();
            let mut n = 0;
            while !done.load(Ordering::Relaxed) {
                n += 1;
                writer
                    .execute_batch(&format!(
                        "BEGIN IMMEDIATE;
                         INSERT INTO orchestration_v2_projection_metadata VALUES ('a-{n}', 2, {n}, '');
                         INSERT INTO orchestration_v2_projection_metadata VALUES ('b-{n}', 2, {n}, '');
                         COMMIT;"
                    ))
                    .expect("upstream's write never waits on the store");
                written.store(n, Ordering::Relaxed);
            }
        })
    };

    let store_for_reads = store.clone();
    let reads = tokio::task::spawn_blocking(move || {
        for _ in 0..100 {
            let (a, b): (i64, i64) = store_for_reads
                .read(|snapshot| {
                    let count = |prefix: &str| {
                        snapshot.query_row(
                            "SELECT COUNT(*) FROM orchestration_v2_projection_metadata \
                             WHERE projection_name LIKE ?1",
                            [format!("{prefix}-%")],
                            |row| row.get::<_, i64>(0),
                        )
                    };
                    let a = count("a")?;
                    std::thread::sleep(Duration::from_millis(1));
                    Ok((a, count("b")?))
                })
                .unwrap();
            assert_eq!(a, b, "one read sees one commit");
        }
    });
    reads.await.unwrap();
    done.store(true, Ordering::Relaxed);
    writing.join().unwrap();
    assert!(written.load(Ordering::Relaxed) > 0);
    let status = wait_for(
        &mut changes,
        |status| matches!(status, Status::Open { commits, .. } if *commits > 0),
    )
    .await;
    assert!(is_open(&status));
}

#[tokio::test]
async fn never_checkpoints_upstreams_wal() {
    let upstream = Upstream::new();
    upstream
        .writer
        .execute_batch("PRAGMA wal_autocheckpoint = 0;")
        .unwrap();
    commit(&upstream.writer, 1);
    let wal = upstream.dir.path().join("userdata/statev2.sqlite-wal");
    let before = std::fs::metadata(&wal).unwrap().len();
    let database = std::fs::read(upstream.database()).unwrap();

    let Upstream { dir, writer } = upstream;
    writer
        .set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)
        .unwrap();
    drop(writer);
    let store = Store::follow(Some(dir.path().to_owned()), PORT, TIMING);
    let mut changes = store.changes();
    wait_for(&mut changes, is_open).await;
    assert_eq!(migrations(&store).unwrap(), 120);
    // The store's connections are now the file's last ones.
    drop(changes);
    drop(store);
    tokio::time::sleep(TIMING.follow * 5).await;

    assert_eq!(std::fs::metadata(&wal).unwrap().len(), before);
    assert_eq!(
        std::fs::read(dir.path().join("userdata/statev2.sqlite")).unwrap(),
        database
    );
}
