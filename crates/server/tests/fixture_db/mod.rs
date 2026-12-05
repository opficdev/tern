//! A database file that recorded fixture rows are written to, read through the [`Source`] the
//! ported reads take, as own mode's database is.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use rusqlite::Connection;
use tern_server::store::{ReadError, Snapshot, Source};

const BASELINE: &str = include_str!("../../../server-store/src/baseline/statev2-baseline.sql");

/// A new database at the baseline under `dir`, and the connection that writes it.
pub fn create(dir: &Path) -> (Reader, Connection) {
    let path = dir.join("statev2.sqlite");
    let writer = Connection::open(&path).unwrap();
    writer
        .execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")
        .unwrap();
    writer.execute_batch(BASELINE).unwrap();
    (Reader(path), writer)
}

/// Reads the file, each read in one transaction.
pub struct Reader(pub PathBuf);

impl Source for Reader {
    fn view<T>(
        &self,
        read: impl FnOnce(&Snapshot<'_>) -> rusqlite::Result<T>,
    ) -> Result<T, ReadError> {
        let connection = Connection::open(&self.0)?;
        let transaction = connection.unchecked_transaction()?;
        let value = read(&Snapshot::owned(&transaction))?;
        transaction.commit()?;
        Ok(value)
    }
}

/// [`Reader`] as a shell stream follows it: a commit reaches the stream once the test says so
/// ([`Live::committed`]).
#[derive(Clone)]
pub struct Live {
    reader: std::sync::Arc<Reader>,
    commits: std::sync::Arc<tokio::sync::watch::Sender<u64>>,
}

impl Live {
    pub fn new(path: PathBuf) -> Self {
        Self {
            reader: std::sync::Arc::new(Reader(path)),
            commits: std::sync::Arc::new(tokio::sync::watch::channel(0).0),
        }
    }

    /// Tells the streams following it that something was committed.
    pub fn committed(&self) {
        self.commits.send_modify(|count| *count += 1);
    }
}

impl Source for Live {
    fn view<T>(
        &self,
        read: impl FnOnce(&Snapshot<'_>) -> rusqlite::Result<T>,
    ) -> Result<T, ReadError> {
        self.reader.view(read)
    }
}

impl tern_server::orchestration::shell::stream::Feed for Live {
    type Commits = tokio::sync::watch::Receiver<u64>;

    fn commits(&self) -> Self::Commits {
        self.commits.subscribe()
    }
}
