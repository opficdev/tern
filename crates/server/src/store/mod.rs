//! The read-only store: upstream's `statev2.sqlite`, read next to the
//! upstream server that writes it, for the shadow reads of
//! `docs/server-orchestration.md`.
//!
//! - It reads only while the upstream the proxy forwards to runs, and only a
//!   file whose migration ledger and projection version match the baseline in
//!   `UPSTREAM_REF` (`baseline`). Otherwise every read stays upstream's.
//! - It never writes: connections are read-only and `query_only`, never take
//!   a write lock, never run migrations, and never checkpoint, not even on
//!   close. Reads are short transactions, so upstream's checkpoints keep
//!   rewinding the WAL.
//! - It learns of upstream's commits by polling `PRAGMA data_version`
//!   (`follow`), only while someone watches `changes`.

pub mod baseline;
mod follow;

use std::collections::HashMap;
use std::ops::Deref;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags};
use tokio::sync::watch;

pub use baseline::Mismatch;

/// Idle read connections kept for reuse. Upstream keeps four readers.
const IDLE_READERS: usize = 4;

/// How long `Store::follow` waits for the store's first look at upstream.
/// Opening the file and checking its ledger takes milliseconds.
const FIRST_LOOK: Duration = Duration::from_secs(1);

/// How long a read waits on a lock. A WAL reader waits only while another
/// connection recovers the WAL or restarts it, and a read that waits longer
/// is better forwarded.
const BUSY_TIMEOUT: Duration = Duration::from_millis(250);

/// What the store reads now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// The upstream the proxy forwards to does not run, or its database
    /// cannot be opened.
    Closed,
    /// Upstream's database does not match the baseline.
    Refused(Mismatch),
    /// Reading. `generation` counts the times the store opened a database,
    /// which happens again when upstream restarts or its file is replaced;
    /// `commits` counts the commits seen since, while someone watched.
    Open { generation: u64, commits: u64 },
}

/// How often the store looks for upstream and polls for its commits.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Reading upstream's runtime file, which names the server and its port.
    /// A restart takes upstream seconds, so once a second keeps up.
    pub follow: Duration,
    /// Polling `data_version` while someone watches `changes`. A shell
    /// update trails upstream's commit by at most this.
    pub poll: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            follow: Duration::from_secs(1),
            poll: Duration::from_millis(20),
        }
    }
}

/// Why a read did not run.
#[derive(Debug)]
pub enum ReadError {
    /// The store does not read now (see `Status`), or the file changed under
    /// it. Forward the request.
    Unavailable,
    Sqlite(rusqlite::Error),
}

impl From<rusqlite::Error> for ReadError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

/// A consistent view of upstream's database: every query in one read sees
/// the same commit.
pub struct Snapshot<'a> {
    connection: &'a Connection,
    generation: u64,
}

impl<'a> Snapshot<'a> {
    /// A view through a connection own mode holds, inside a transaction it
    /// opened. Own mode never reopens its file, so its generation is 0.
    pub fn owned(connection: &'a Connection) -> Self {
        Self {
            connection,
            generation: 0,
        }
    }
}

impl Snapshot<'_> {
    /// The opening this snapshot was read from. Sequences read in one
    /// generation may not hold in the next, since the file may be another.
    pub fn generation(&self) -> u64 {
        self.generation
    }
}

impl Deref for Snapshot<'_> {
    type Target = Connection;

    fn deref(&self) -> &Connection {
        self.connection
    }
}

/// Where a read that runs in one transaction gets its snapshot: the proxy's [`Store`] of
/// upstream's file, or own mode's database (`own::db`). The shadow reads take either.
pub trait Source: Send + Sync + 'static {
    /// Runs `read` in one read transaction. It blocks, so call it off the async threads.
    fn view<T>(
        &self,
        read: impl FnOnce(&Snapshot<'_>) -> rusqlite::Result<T>,
    ) -> Result<T, ReadError>;
}

impl<T: Source> Source for Arc<T> {
    fn view<U>(
        &self,
        read: impl FnOnce(&Snapshot<'_>) -> rusqlite::Result<U>,
    ) -> Result<U, ReadError> {
        T::view(self, read)
    }
}

impl Source for Store {
    fn view<T>(
        &self,
        read: impl FnOnce(&Snapshot<'_>) -> rusqlite::Result<T>,
    ) -> Result<T, ReadError> {
        self.read(read)
    }
}

/// The handle the proxy keeps. Clones share one thread, which stops when the
/// last clone is dropped.
#[derive(Clone)]
pub struct Store(Arc<Handle>);

struct Handle {
    shared: Arc<Shared>,
    thread: thread::Thread,
}

impl Drop for Handle {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        self.thread.unpark();
    }
}

struct Shared {
    db: Mutex<Option<Arc<OpenDb>>>,
    status: watch::Sender<Status>,
    stop: AtomicBool,
    /// Set once the thread first looked for upstream.
    looked: (Mutex<bool>, Condvar),
}

impl Shared {
    fn looked(&self) {
        *self
            .looked
            .0
            .lock()
            .expect("the store lock is not poisoned") = true;
        self.looked.1.notify_all();
    }

    fn set(&self, db: Option<Arc<OpenDb>>, status: Status) {
        if db.is_none() && matches!(*self.status.borrow(), Status::Open { .. }) {
            tracing::info!("stopped reading upstream's database");
        }
        *self.db.lock().expect("the store lock is not poisoned") = db;
        self.status.send_if_modified(|current| {
            let changed = *current != status;
            *current = status;
            changed
        });
    }

    fn current(&self) -> Option<Arc<OpenDb>> {
        self.db
            .lock()
            .expect("the store lock is not poisoned")
            .clone()
    }
}

/// One opening of the database.
struct OpenDb {
    path: PathBuf,
    identity: (u64, u64),
    /// The upstream server's pid. It exits before anything replaces the
    /// file, so a read checks it rather than wait for the next follow.
    pid: u64,
    /// The schema cookie the baseline was checked against.
    schema_version: i64,
    generation: u64,
    idle: Mutex<Vec<Connection>>,
    /// Secrets read from the state folder, by name. Upstream loads its
    /// secrets once when it starts, so one opening keeps what it read.
    secrets: Mutex<HashMap<&'static str, Arc<[u8]>>>,
}

impl OpenDb {
    fn new(
        path: PathBuf,
        identity: (u64, u64),
        pid: u64,
        schema_version: i64,
        generation: u64,
    ) -> Self {
        Self {
            path,
            identity,
            pid,
            schema_version,
            generation,
            idle: Mutex::new(Vec::new()),
            secrets: Mutex::default(),
        }
    }

    /// A reader, checked to open the same file the store checked.
    fn reader(&self) -> Result<Connection, ReadError> {
        if let Some(connection) = self.idle.lock().expect("the pool is not poisoned").pop() {
            return Ok(connection);
        }
        let connection = connect(&self.path)?;
        let metadata = std::fs::metadata(&self.path).map_err(|_| ReadError::Unavailable)?;
        if (metadata.dev(), metadata.ino()) != self.identity {
            return Err(ReadError::Unavailable);
        }
        Ok(connection)
    }
}

/// A connection that can only read: no write lock, no migration, and no
/// checkpoint when it closes, even as the file's last connection.
fn connect(path: &Path) -> rusqlite::Result<Connection> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    connection.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    connection.pragma_update(None, "query_only", true)?;
    connection.busy_timeout(BUSY_TIMEOUT)?;
    Ok(connection)
}

impl Store {
    /// Follows the database of the upstream server whose runtime file under
    /// `base_dir` names `upstream_port`. It returns once the store first
    /// looked for upstream, so a read right after it finds the file open
    /// when upstream runs. It blocks, so call it off the async threads.
    pub fn follow(base_dir: Option<PathBuf>, upstream_port: u16, timing: Timing) -> Self {
        let (status, _) = watch::channel(Status::Closed);
        let shared = Arc::new(Shared {
            db: Mutex::new(None),
            status,
            stop: AtomicBool::new(false),
            looked: (Mutex::new(false), Condvar::new()),
        });
        let thread = {
            let shared = shared.clone();
            thread::Builder::new()
                .name("tern-store".to_owned())
                .spawn(move || follow::run(shared, base_dir, upstream_port, timing))
                .expect("the store thread starts")
                .thread()
                .clone()
        };
        let looked = shared
            .looked
            .0
            .lock()
            .expect("the store lock is not poisoned");
        drop(
            shared
                .looked
                .1
                .wait_timeout_while(looked, FIRST_LOOK, |looked| !*looked)
                .expect("the store lock is not poisoned"),
        );
        Self(Arc::new(Handle { shared, thread }))
    }

    pub fn status(&self) -> Status {
        self.0.shared.status.borrow().clone()
    }

    /// The status, updated on every commit upstream makes while the receiver
    /// lives. Commits are polled only while a receiver lives.
    pub fn changes(&self) -> watch::Receiver<Status> {
        let receiver = self.0.shared.status.subscribe();
        self.0.thread.unpark();
        receiver
    }

    /// A secret in upstream's state folder (`secrets/<name>.bin`), as the
    /// running upstream loaded it. It blocks, so call it off the async
    /// threads.
    pub fn secret(&self, name: &'static str) -> Result<Arc<[u8]>, ReadError> {
        let db = self.0.shared.current().ok_or(ReadError::Unavailable)?;
        if !follow::is_running(db.pid) {
            self.0.thread.unpark();
            return Err(ReadError::Unavailable);
        }
        let mut secrets = db.secrets.lock().expect("the secrets lock is not poisoned");
        if let Some(secret) = secrets.get(name) {
            return Ok(secret.clone());
        }
        let path = db
            .path
            .with_file_name("secrets")
            .join(format!("{name}.bin"));
        let secret: Arc<[u8]> = std::fs::read(path)
            .map_err(|_| ReadError::Unavailable)?
            .into();
        // Upstream never keys anything with an empty secret.
        if secret.is_empty() {
            return Err(ReadError::Unavailable);
        }
        secrets.insert(name, secret.clone());
        Ok(secret)
    }

    /// Runs `read` in one read transaction. It blocks, so call it off the
    /// async threads, and keep it short: a long read keeps upstream's
    /// checkpoints from rewinding the WAL.
    pub fn read<T>(
        &self,
        read: impl FnOnce(&Snapshot<'_>) -> rusqlite::Result<T>,
    ) -> Result<T, ReadError> {
        let db = self.0.shared.current().ok_or(ReadError::Unavailable)?;
        if !follow::is_running(db.pid) {
            self.0.thread.unpark();
            return Err(ReadError::Unavailable);
        }
        let connection = db.reader()?;
        let result = (|| {
            let transaction = connection.unchecked_transaction()?;
            // The first statement fixes the snapshot; a schema other than the
            // checked one means a migration ran since.
            let schema_version: i64 =
                transaction.query_row("PRAGMA schema_version", [], |row| row.get(0))?;
            if schema_version != db.schema_version {
                return Err(ReadError::Unavailable);
            }
            let value = read(&Snapshot {
                connection: &transaction,
                generation: db.generation,
            })?;
            transaction.commit()?;
            Ok(value)
        })();
        let current = self
            .0
            .shared
            .current()
            .is_some_and(|current| Arc::ptr_eq(&current, &db));
        if current && result.is_ok() {
            let mut idle = db.idle.lock().expect("the pool is not poisoned");
            if idle.len() < IDLE_READERS {
                idle.push(connection);
            }
        }
        result
    }
}
