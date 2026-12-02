//! The store's thread: it follows the upstream server that the proxy forwards
//! to, opens its database when it runs, and polls `PRAGMA data_version` to
//! learn of commits.

use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Instant;

use rusqlite::Connection;
use serde_json::Value;

use super::baseline::{self, Mismatch};
use super::{OpenDb, Shared, Status, Timing};

/// The upstream server whose database the store reads.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    path: PathBuf,
    /// The database's device and inode. Rolling back a service update
    /// replaces the file while upstream is stopped.
    identity: (u64, u64),
    /// The server's pid and start time from its runtime file, which change
    /// when it restarts and may have migrated the file.
    owner: (u64, String),
}

/// Upstream's database, when its runtime file under the base folder names
/// the port the proxy forwards to and the process in it still runs. Upstream
/// removes the file when it stops, but a killed server leaves it behind.
fn target(base_dir: &Path, port: u16) -> Option<Target> {
    // `dev` when upstream runs in development mode, `userdata` otherwise.
    ["userdata", "dev"].into_iter().find_map(|name| {
        let state_dir = base_dir.join(name);
        let text = std::fs::read_to_string(state_dir.join("server-runtime.json")).ok()?;
        let state: Value = serde_json::from_str(&text).ok()?;
        if state.get("port")?.as_u64()? != u64::from(port) {
            return None;
        }
        let pid = state.get("pid")?.as_u64()?;
        if !is_running(pid) {
            return None;
        }
        let path = state_dir.join("statev2.sqlite");
        let metadata = std::fs::metadata(&path).ok()?;
        Some(Target {
            path,
            identity: (metadata.dev(), metadata.ino()),
            owner: (pid, state.get("startedAt")?.as_str()?.to_owned()),
        })
    })
}

pub(super) fn is_running(pid: u64) -> bool {
    let Some(pid) = i32::try_from(pid)
        .ok()
        .and_then(rustix::process::Pid::from_raw)
    else {
        return false;
    };
    match rustix::process::test_kill_process(pid) {
        Ok(()) => true,
        Err(error) => error == rustix::io::Errno::PERM,
    }
}

/// The database while the store reads it.
struct Following {
    target: Target,
    db: Arc<OpenDb>,
    /// The connection the poller holds, apart from the readers.
    poller: Connection,
    data_version: i64,
}

enum Opened {
    Open(Following),
    Refused(Mismatch),
}

pub(super) fn run(shared: Arc<Shared>, base_dir: Option<PathBuf>, port: u16, timing: Timing) {
    let Some(base_dir) = base_dir else {
        shared.looked();
        return;
    };
    let mut following: Option<Following> = None;
    let mut generation = 0;
    let mut followed_at: Option<Instant> = None;
    while !shared.stop.load(Ordering::Acquire) {
        if followed_at.is_none_or(|at| at.elapsed() >= timing.follow) {
            followed_at = Some(Instant::now());
            let target = target(&base_dir, port);
            let same = matches!((&following, &target), (Some(open), Some(target)) if open.target == *target);
            if !same {
                following = None;
                let status = match target.map(|target| open(target, generation + 1)) {
                    None => Status::Closed,
                    Some(Err(error)) => {
                        tracing::debug!(%error, "cannot read upstream's database");
                        Status::Closed
                    }
                    Some(Ok(Opened::Refused(mismatch))) => Status::Refused(mismatch),
                    Some(Ok(Opened::Open(open))) => {
                        generation = open.db.generation;
                        tracing::info!(path = %open.target.path.display(), "reading upstream's database");
                        following = Some(open);
                        Status::Open {
                            generation,
                            commits: 0,
                        }
                    }
                };
                if let Status::Refused(mismatch) = &status
                    && *shared.status.borrow() != status
                {
                    tracing::warn!(%mismatch, "not reading upstream's database");
                }
                shared.set(following.as_ref().map(|open| open.db.clone()), status);
            }
            shared.looked();
        }
        if let Some(open) = &mut following {
            match poll(open) {
                Ok(Poll::Same) => {}
                Ok(Poll::Committed) => shared.status.send_modify(|status| {
                    if let Status::Open { commits, .. } = status {
                        *commits += 1;
                    }
                }),
                // A migration under a running server, such as by the `t3`
                // CLI, or a stop: follow again on the next turn.
                Ok(Poll::SchemaChanged | Poll::Stopped) => {
                    following = None;
                    followed_at = None;
                    shared.set(None, Status::Closed);
                    continue;
                }
                Err(error) => {
                    tracing::debug!(%error, "lost upstream's database");
                    following = None;
                    shared.set(None, Status::Closed);
                }
            }
        }
        let watched = shared.status.receiver_count() > 0;
        thread::park_timeout(if following.is_some() && watched {
            timing.poll
        } else {
            timing.follow
        });
    }
}

fn open(target: Target, generation: u64) -> rusqlite::Result<Opened> {
    let poller = super::connect(&target.path)?;
    let transaction = poller.unchecked_transaction()?;
    let checked = baseline::check(&transaction)?;
    let (data_version, schema_version) = versions(&transaction)?;
    transaction.commit()?;
    if let Err(mismatch) = checked {
        return Ok(Opened::Refused(mismatch));
    }
    Ok(Opened::Open(Following {
        db: Arc::new(OpenDb::new(
            target.path.clone(),
            target.identity,
            target.owner.0,
            schema_version,
            generation,
        )),
        target,
        poller,
        data_version,
    }))
}

enum Poll {
    Same,
    Committed,
    SchemaChanged,
    /// Upstream exited, and a launcher may replace the file next.
    Stopped,
}

/// One statement, so one short read transaction: `data_version` changes
/// when another connection commits, and the schema cookie when one changes
/// the schema. Neither reads a page of the file.
fn poll(open: &mut Following) -> rusqlite::Result<Poll> {
    if !is_running(open.db.pid) {
        return Ok(Poll::Stopped);
    }
    let (data_version, schema_version) = versions(&open.poller)?;
    if schema_version != open.db.schema_version {
        return Ok(Poll::SchemaChanged);
    }
    if data_version == open.data_version {
        return Ok(Poll::Same);
    }
    open.data_version = data_version;
    Ok(Poll::Committed)
}

fn versions(connection: &Connection) -> rusqlite::Result<(i64, i64)> {
    connection
        .prepare_cached(
            "SELECT d.data_version, s.schema_version \
             FROM pragma_data_version AS d, pragma_schema_version AS s",
        )?
        .query_row([], |row| Ok((row.get(0)?, row.get(1)?)))
}
