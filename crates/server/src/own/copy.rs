//! The copy own mode takes of a T3 Code database (`docs/server-orchestration.md`,
//! "Decided: own mode takes a copy"), made as upstream copies its V1 file
//! into V2 (`persistence/initializeV2Database.ts`): `VACUUM INTO` a snapshot
//! in a temporary folder beside the destination, then link the snapshot into
//! place, so the destination is either missing or whole.
//!
//! The snapshot's ledger is checked before it is published: own mode writes
//! only upstream's schema at tern's baseline, so a file another version
//! migrated is refused and nothing is left behind. tern takes the copy from
//! the T3 home the first time it starts own mode ([`copy_home`]).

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
    copy_database_then(source, state_dir, |_| Ok(()))
}

/// [`copy_database`], with `change` made to the snapshot once its ledger checks out and before
/// it is published, so the copy is published with the change or not at all.
fn copy_database_then(
    source: &Path,
    state_dir: &Path,
    change: impl FnOnce(&Connection) -> rusqlite::Result<()>,
) -> Result<PathBuf, CopyError> {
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

    let copy = Connection::open_with_flags(&snapshot, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    let checked = baseline::check(&copy)?;
    checked.map_err(CopyError::Mismatch)?;
    change(&copy)?;
    drop(copy);

    match std::fs::hard_link(&snapshot, &destination) {
        Ok(()) => Ok(destination),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(CopyError::Exists(destination))
        }
        Err(error) => Err(error.into()),
    }
}

/// What upstream's server makes of a settings file, as the bridge's check
/// (`bin.mjs __check-settings`) says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsVerdict {
    /// Upstream reads the file as it is.
    Reads,
    /// Upstream rejects the file and reads its defaults instead.
    Rejects,
    /// No bridge could check it; own mode reads what parses.
    Unchecked,
}

/// What upstream reads in place of a settings file it rejects: the defaults,
/// with the opt-in choices the file may have held turned off
/// (`decodeSettingsFile` in `serverSettings.ts`).
const REJECTED_SETTINGS: &str = r#"{
  "continueThreadsAfterServerUpdate": false,
  "usageHistoryRetentionDays": "unlimited",
  "requireConnectDeviceApproval": true,
  "enablePreviewTunnel": false,
  "enableAgentBrowserAccess": false,
  "defaultRuntimeMode": "approval-required"
}
"#;

/// The files beside the database that own mode reads, copied with it: the
/// server's settings and keybindings, its secrets (the signing key, the
/// secret store providers keep credentials in), the environment id threads
/// were made under, and the files messages carry.
const BESIDE: [&str; 4] = [
    "keybindings.json",
    "secrets",
    "environment-id",
    "attachments",
];
const SETTINGS: &str = "settings.json";

/// What [`copy_home`] did.
#[derive(Debug, PartialEq, Eq)]
pub enum Copied {
    /// The folder already holds a database, so nothing was copied.
    Already,
    /// The T3 home holds no database; own mode starts a new one.
    Nothing,
    /// The T3 home's data was copied, with what upstream made of its settings.
    Copied(SettingsVerdict),
}

/// Copies a T3 home's data into own mode's base folder once, the first time
/// own mode opens it (`docs/server-orchestration.md`, "Decided: own mode takes
/// a copy"). Scheduled tasks come over turned off. The database goes last and marks the copy
/// done: a copy refused
/// for another baseline leaves no database, so the next start tries again, and
/// files copied before it are copied again over themselves.
///
/// `check` says what upstream makes of the settings file. A rejected file is
/// replaced with what upstream reads instead.
pub fn copy_home(
    t3_home: &Path,
    base_dir: &Path,
    check: impl FnOnce(&Path) -> SettingsVerdict,
) -> Result<Copied, CopyError> {
    let state_dir = base_dir.join("userdata");
    if state_dir.join(db::FILE_NAME).try_exists()? {
        return Ok(Copied::Already);
    }
    let source = t3_home.join("userdata");
    if !source.join(db::FILE_NAME).try_exists()? {
        return Ok(Copied::Nothing);
    }
    std::fs::create_dir_all(&state_dir)?;
    for name in BESIDE {
        copy_tree(&source.join(name), &state_dir.join(name))?;
    }
    let settings = source.join(SETTINGS);
    let verdict = if settings.try_exists()? {
        let verdict = check(&settings);
        match verdict {
            SettingsVerdict::Rejects => {
                std::fs::write(state_dir.join(SETTINGS), REJECTED_SETTINGS)?;
            }
            SettingsVerdict::Reads | SettingsVerdict::Unchecked => {
                std::fs::copy(&settings, state_dir.join(SETTINGS))?;
            }
        }
        verdict
    } else {
        SettingsVerdict::Reads
    };
    copy_database_then(
        &source.join(db::FILE_NAME),
        &state_dir,
        disable_scheduled_tasks,
    )?;
    Ok(Copied::Copied(verdict))
}

/// Turns every scheduled task in the copy off, so T3 Code and tern never both run one; the user
/// turns on in tern the ones tern should run. A task turned off has no next run, as
/// `scheduledTasks.setEnabled` leaves it.
fn disable_scheduled_tasks(copy: &Connection) -> rusqlite::Result<()> {
    copy.execute(
        "UPDATE scheduled_tasks SET enabled = 0, next_run_at = NULL WHERE enabled != 0",
        [],
    )
    .map(drop)
}

/// Copies a file, or a folder and what it holds, over what `to` holds.
/// Missing sources are skipped. On APFS a file copy is a clone.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    let metadata = match std::fs::symlink_metadata(from) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if metadata.is_dir() {
        std::fs::create_dir_all(to)?;
        std::fs::set_permissions(to, metadata.permissions())?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        }
    } else if metadata.is_file() {
        std::fs::copy(from, to)?;
    }
    Ok(())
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

    fn t3_home(dir: &Path) -> PathBuf {
        let home = dir.join("t3");
        let state = home.join("userdata");
        let db = Database::open(&state).unwrap();
        db.write(|tx| {
            tx.execute(
                "INSERT INTO scheduled_tasks (task_id, title, prompt, enabled, schedule_json, \
                 project_id, workspace_strategy_json, model_selection_json, runtime_mode, \
                 interaction_mode, created_by, creation_source, created_at, updated_at, \
                 next_run_at, last_run_status, run_count) VALUES ('task', 'Daily', 'Go', 1, '{}', \
                 'p', '{}', '{}', 'full-access', 'default', 'user', 'web', 't', 't', 'next', \
                 'never', 0)",
                [],
            )
        })
        .unwrap();
        drop(db);
        std::fs::write(
            state.join(SETTINGS),
            r#"{"defaultRuntimeMode":"full-access"}"#,
        )
        .unwrap();
        std::fs::create_dir_all(state.join("secrets")).unwrap();
        std::fs::write(state.join("secrets/server-signing-key.bin"), b"key").unwrap();
        std::fs::create_dir_all(state.join("attachments/thread")).unwrap();
        std::fs::write(state.join("attachments/thread/a.png"), b"png").unwrap();
        std::fs::write(state.join("environment-id"), "env").unwrap();
        home
    }

    #[test]
    fn the_first_start_copies_the_t3_home_once() {
        let dir = tempfile::tempdir().unwrap();
        let home = t3_home(dir.path());
        let base = dir.path().join("tern");
        let copied = copy_home(&home, &base, |_| SettingsVerdict::Reads).unwrap();
        assert_eq!(copied, Copied::Copied(SettingsVerdict::Reads));
        let state = base.join("userdata");
        for name in [
            db::FILE_NAME,
            SETTINGS,
            "secrets/server-signing-key.bin",
            "attachments/thread/a.png",
            "environment-id",
        ] {
            assert!(state.join(name).exists(), "{name}");
        }
        let task: (i64, Option<String>) = Database::open(&state)
            .unwrap()
            .read(|tx| {
                tx.query_row(
                    "SELECT enabled, next_run_at FROM scheduled_tasks",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
            })
            .unwrap();
        assert_eq!(task, (0, None), "tasks come over turned off");
        // Changes on either side after the copy stay there.
        std::fs::write(home.join("userdata").join(SETTINGS), "{}").unwrap();
        let again = copy_home(&home, &base, |_| unreachable!()).unwrap();
        assert_eq!(again, Copied::Already);
        assert_eq!(
            std::fs::read_to_string(state.join(SETTINGS)).unwrap(),
            r#"{"defaultRuntimeMode":"full-access"}"#
        );
    }

    #[test]
    fn settings_upstream_rejects_are_read_as_upstream_reads_them() {
        let dir = tempfile::tempdir().unwrap();
        let home = t3_home(dir.path());
        let base = dir.path().join("tern");
        let copied = copy_home(&home, &base, |_| SettingsVerdict::Rejects).unwrap();
        assert_eq!(copied, Copied::Copied(SettingsVerdict::Rejects));
        let settings: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(base.join("userdata").join(SETTINGS)).unwrap(),
        )
        .unwrap();
        assert_eq!(settings["defaultRuntimeMode"], "approval-required");
    }

    #[test]
    fn a_t3_home_without_a_database_copies_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("tern");
        let copied = copy_home(&dir.path().join("none"), &base, |_| unreachable!()).unwrap();
        assert_eq!(copied, Copied::Nothing);
        assert!(!base.exists());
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
        // A whole home off the baseline leaves no database, so own mode does not start on it.
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join("userdata")).unwrap();
        std::fs::copy(&source, home.join("userdata").join(db::FILE_NAME)).unwrap();
        let base = dir.path().join("tern");
        assert!(matches!(
            copy_home(&home, &base, |_| SettingsVerdict::Reads),
            Err(CopyError::Mismatch(_))
        ));
        assert!(!base.join("userdata").join(db::FILE_NAME).exists());
    }
}
