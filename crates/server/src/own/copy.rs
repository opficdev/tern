//! The copy own mode takes of a T3 Code database (`docs/server-orchestration.md`,
//! "Decided: own mode takes a copy"), made as upstream copies its V1 file
//! into V2 (`persistence/initializeV2Database.ts`): `VACUUM INTO` a snapshot
//! in a temporary folder beside the destination, then link the snapshot into
//! place, so the destination is either missing or whole.
//!
//! The snapshot's ledger is checked before it is published: own mode writes
//! only upstream's schema at tern's baseline, so a file another version
//! migrated is refused and nothing is left behind. Wiring this to the live
//! folder is the cutover's (PR 16); until then it runs on scratch folders.

use std::fmt;
use std::path::{Path, PathBuf};

use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags};

use super::db;
use crate::store::baseline::{self, Mismatch};

const TEMPORARY_PREFIX: &str = ".v2-import-";

#[derive(Debug)]
pub enum CopyError {
    /// The destination already holds a database; it is never replaced.
    Exists(PathBuf),
    /// The source does not match tern's baseline.
    Mismatch(Mismatch),
    Sqlite(rusqlite::Error),
    Io(std::io::Error),
}

impl fmt::Display for CopyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exists(path) => write!(f, "{} already exists", path.display()),
            Self::Mismatch(mismatch) => {
                write!(f, "the database does not match tern's baseline: {mismatch}")
            }
            Self::Sqlite(error) => write!(f, "cannot copy the database: {error}"),
            Self::Io(error) => write!(f, "cannot copy the database: {error}"),
        }
    }
}

impl std::error::Error for CopyError {}

impl From<rusqlite::Error> for CopyError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<std::io::Error> for CopyError {
    fn from(error: std::io::Error) -> Self {
        Self::Io(error)
    }
}

/// Copies the database at `source` into `state_dir` as its `statev2.sqlite`
/// and returns the copy's path. The source is only read, and may be in use
/// by its server: the snapshot is one consistent read.
pub fn copy_database(source: &Path, state_dir: &Path) -> Result<PathBuf, CopyError> {
    let destination = state_dir.join(db::FILE_NAME);
    if destination.try_exists()? {
        return Err(CopyError::Exists(destination));
    }
    std::fs::create_dir_all(state_dir)?;
    remove_abandoned_copies(state_dir);
    let temporary = TemporaryDir::new(state_dir)?;
    let snapshot = temporary.0.join("snapshot.sqlite");

    let connection = Connection::open_with_flags(
        source,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    connection.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    // A file from before incremental vacuum keeps its mode through a page
    // copy; `VACUUM INTO` compacts the copy and turns the mode on. SQLite
    // refuses the pragma on a read-only file in WAL mode, as V2 files are,
    // and those were made with the mode on, so the copy keeps it anyway.
    if let Err(error) = connection.pragma_update(None, "auto_vacuum", "INCREMENTAL")
        && error.sqlite_error_code() != Some(rusqlite::ErrorCode::ReadOnly)
    {
        return Err(error.into());
    }
    connection.execute("VACUUM INTO ?1", [snapshot.to_string_lossy()])?;
    drop(connection);

    let copy = Connection::open_with_flags(&snapshot, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let checked = baseline::check(&copy)?;
    drop(copy);
    checked.map_err(CopyError::Mismatch)?;

    match std::fs::hard_link(&snapshot, &destination) {
        Ok(()) => Ok(destination),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(CopyError::Exists(destination))
        }
        Err(error) => Err(error.into()),
    }
}

/// A folder removed when dropped, named with this process's id so another
/// start can tell an abandoned one.
struct TemporaryDir(PathBuf);

impl TemporaryDir {
    fn new(parent: &Path) -> std::io::Result<Self> {
        let suffix: String = uuid::Uuid::new_v4().simple().to_string()[..6].to_owned();
        let path = parent.join(format!("{TEMPORARY_PREFIX}{}-{suffix}", std::process::id()));
        std::fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for TemporaryDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Removes temporary folders a copy left when its process died.
fn remove_abandoned_copies(state_dir: &Path) {
    let Ok(entries) = std::fs::read_dir(state_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(rest) = name
            .to_str()
            .and_then(|name| name.strip_prefix(TEMPORARY_PREFIX))
        else {
            continue;
        };
        let pid = rest
            .split_once('-')
            .and_then(|(pid, _)| pid.parse::<i32>().ok());
        let alive = pid
            .and_then(rustix::process::Pid::from_raw)
            .is_some_and(|pid| {
                matches!(
                    rustix::process::test_kill_process(pid),
                    Ok(()) | Err(rustix::io::Errno::PERM)
                )
            });
        if !alive {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::own::db::Database;

    fn source(dir: &Path) -> PathBuf {
        let state = dir.join("source");
        let db = Database::open(&state).unwrap();
        db.write(|tx| {
            tx.execute(
                "INSERT INTO projection_projects (project_id, title, workspace_root, scripts_json, \
                 created_at, updated_at) VALUES ('p', 'Demo', '/demo', '[]', 't', 't')",
                [],
            )
        })
        .unwrap();
        state.join(db::FILE_NAME)
    }

    #[test]
    fn the_copy_holds_the_source_and_opens_as_owned() {
        let dir = tempfile::tempdir().unwrap();
        let source = source(dir.path());
        let own = dir.path().join("own");
        let copy = copy_database(&source, &own).unwrap();
        let db = Database::open(&own).unwrap();
        assert_eq!(db.path(), copy);
        let title: String = db
            .read(|tx| {
                tx.query_row("SELECT title FROM projection_projects", [], |row| {
                    row.get(0)
                })
            })
            .unwrap();
        assert_eq!(title, "Demo");
        let leftovers: Vec<_> = std::fs::read_dir(&own)
            .unwrap()
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with(TEMPORARY_PREFIX)
            })
            .collect();
        assert!(leftovers.is_empty());
    }

    #[test]
    fn an_existing_database_is_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let source = source(dir.path());
        let own = dir.path().join("own");
        copy_database(&source, &own).unwrap();
        assert!(matches!(
            copy_database(&source, &own),
            Err(CopyError::Exists(_))
        ));
    }

    #[test]
    fn a_source_off_the_baseline_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let source = source(dir.path());
        Connection::open(&source)
            .unwrap()
            .execute(
                "INSERT INTO effect_sql_migrations (migration_id, name) VALUES (9999, 'Future')",
                [],
            )
            .unwrap();
        let own = dir.path().join("own");
        assert!(matches!(
            copy_database(&source, &own),
            Err(CopyError::Mismatch(Mismatch::Ledger { .. }))
        ));
        assert_eq!(std::fs::read_dir(&own).unwrap().count(), 0);
    }
}
