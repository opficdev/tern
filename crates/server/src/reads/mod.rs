//! The stateless reads: host resources, filesystem browsing, project file
//! reads and search, and a folder's Git branches. They only read the disk, so Rust answers them in
//! place of upstream, word for word.
//!
//! Each method takes its project folder as `cwd` in the payload, as
//! upstream's does, so no upstream state is read to answer it. Upstream's
//! own folders matter in two places: reads refuse its state files, and the
//! host's free disk space is measured where it keeps its data. The proxy
//! learns them from upstream's base folder and answers those methods only
//! when that folder's runtime file names the upstream it forwards to.

pub mod browse;
pub(crate) mod collation;
pub(crate) mod git;
pub mod host;
pub mod index;
pub mod listing;
pub mod metadata;
pub mod node;
pub mod read_file;
pub mod refs;
pub mod wire;

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use serde_json::Value;

use crate::shadow::enrich::Enrichment;
use crate::shadow::identity;
use crate::store::{Store, Timing};

/// What Rust does with a read it was routed.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// The value its `Exit` succeeds with.
    Value(Value),
    /// The error its `Exit` fails with.
    Failure(Value),
    /// Let upstream answer it after all.
    Forward,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Read {
    HostResources,
    Browse,
    Metadata,
    ReadFile,
    ListEntries,
    ListIgnoredFiles,
    SearchEntries,
    SearchContents,
    ListRefs,
}

/// What the reads share across sockets.
pub struct Reads {
    /// `os.homedir()` of this process, which shares upstream's user.
    home: Option<String>,
    /// Upstream's base folder (`T3CODE_HOME`), as given or as the `t3` CLI
    /// picks it.
    base_dir: Option<String>,
    /// The port upstream listens on, which its runtime file names.
    upstream_port: u16,
    pub(crate) indexes: index::Indexes,
    host: host::HostState,
    /// Upstream's database and secrets, read-only, followed from the first
    /// time something needs them.
    store: Option<LazyStore>,
}

struct LazyStore {
    base_dir: Option<PathBuf>,
    upstream_port: u16,
    store: OnceLock<Store>,
    /// Repository identities for the shell, kept as upstream keeps them.
    enrichment: OnceLock<Enrichment>,
}

impl Reads {
    pub fn new(base_dir: Option<PathBuf>, upstream_port: u16) -> Arc<Self> {
        let store = LazyStore {
            base_dir: base_dir.clone(),
            upstream_port,
            store: OnceLock::new(),
            enrichment: OnceLock::new(),
        };
        Arc::new(Self {
            home: std::env::home_dir().and_then(|home| home.to_str().map(str::to_owned)),
            base_dir: base_dir.and_then(|dir| dir.to_str().map(str::to_owned)),
            upstream_port,
            indexes: index::Indexes::default(),
            host: host::HostState::default(),
            store: Some(store),
        })
    }

    /// For tests: a fixed home and upstream folders.
    pub fn with_paths(home: &str, base_dir: Option<&str>, upstream_port: u16) -> Arc<Self> {
        Arc::new(Self {
            home: Some(home.to_owned()),
            base_dir: base_dir.map(str::to_owned),
            upstream_port,
            indexes: index::Indexes::default(),
            host: host::HostState::default(),
            store: None,
        })
    }

    /// Upstream's database, followed while upstream runs. `None` in tests
    /// built with fixed paths.
    ///
    /// The store starts on the first call, so a proxy nobody calls a Rust
    /// method through holds no connection to upstream's database. That call
    /// blocks while the store first looks for upstream, so make it off the
    /// async threads.
    pub fn store(&self) -> Option<&Store> {
        let lazy = self.store.as_ref()?;
        Some(lazy.store.get_or_init(|| {
            Store::follow(lazy.base_dir.clone(), lazy.upstream_port, Timing::default())
        }))
    }

    /// The project enrichment the shell reads, started with the store. `None` in tests built with
    /// fixed paths.
    pub fn enrichment(&self) -> Option<&Enrichment> {
        let lazy = self.store.as_ref()?;
        Some(
            lazy.enrichment
                .get_or_init(|| Enrichment::new(identity::Tools::system())),
        )
    }

    fn home(&self) -> Option<&str> {
        self.home.as_deref()
    }

    /// Upstream's folders, when its runtime file under the base folder names
    /// the upstream the proxy forwards to. Read each time, so a restarted
    /// upstream is followed.
    fn server_paths(&self) -> Option<ServerPaths> {
        let base_dir = self.base_dir.as_deref()?;
        // `dev` when upstream runs in development mode, `userdata` otherwise.
        let state_dirs: Vec<String> = ["userdata", "dev"]
            .into_iter()
            .map(|name| node::join(&[base_dir, name]))
            .filter(|state_dir| runtime_port(state_dir) == Some(self.upstream_port))
            .collect();
        (!state_dirs.is_empty()).then(|| ServerPaths {
            base_dir: base_dir.to_owned(),
            state_dirs,
        })
    }

    /// Flags a folder's indexes for a rescan, as upstream does after it
    /// writes a file there.
    pub fn refresh(self: &Arc<Self>, cwd: String) {
        let reads = self.clone();
        tokio::task::spawn_blocking(move || reads.indexes.refresh(&reads, &cwd));
    }
}

fn runtime_port(state_dir: &str) -> Option<u16> {
    let text = std::fs::read_to_string(Path::new(state_dir).join("server-runtime.json")).ok()?;
    let state: Value = serde_json::from_str(&text).ok()?;
    u16::try_from(state.get("port")?.as_u64()?).ok()
}

/// Upstream's folders.
pub struct ServerPaths {
    pub base_dir: String,
    /// Usually one; both when a stale runtime file names the same port.
    state_dirs: Vec<String>,
}

impl ServerPaths {
    /// The folders of a base folder own mode serves itself.
    pub fn own(base_dir: &Path, state_dir: &Path) -> Self {
        Self {
            base_dir: base_dir.to_string_lossy().into_owned(),
            state_dirs: vec![state_dir.to_string_lossy().into_owned()],
        }
    }

    pub fn worktrees_dir(&self) -> String {
        node::join(&[&self.base_dir, "worktrees"])
    }

    /// Upstream's `isServerInternalPath`: its secrets and databases, which
    /// file reads do not serve.
    pub fn is_internal(&self, file: &str) -> bool {
        let file = real_path_or_resolved(file);
        // macOS does not resolve `/dev/fd/N` to the open file's path.
        if node::is_within_root(&file, "/dev/fd") {
            return true;
        }
        self.state_dirs.iter().any(|state_dir| {
            let secrets = real_path_or_resolved(&node::join(&[state_dir, "secrets"]));
            let state_dir = real_path_or_resolved(state_dir);
            node::is_within_root(&file, &secrets)
                || (node::dirname(&file) == state_dir && node::basename(&file).contains(".sqlite"))
        })
    }
}

/// Native `realpath`, or the path resolved when it cannot be.
fn real_path_or_resolved(path: &str) -> String {
    real_path(path)
        .ok()
        .or_else(|| node::resolve(&[path]))
        .unwrap_or_else(|| path.to_owned())
}

/// A folder's children in the order Node's `readdir` gives them: libuv's
/// `scandir` sorts names byte by byte.
pub fn read_dir(path: &str) -> std::io::Result<Vec<std::fs::DirEntry>> {
    use std::os::unix::ffi::OsStrExt;
    let mut children: Vec<std::fs::DirEntry> =
        std::fs::read_dir(path)?.filter_map(Result::ok).collect();
    children.sort_by(|left, right| {
        left.file_name()
            .as_bytes()
            .cmp(right.file_name().as_bytes())
    });
    Ok(children)
}

/// `fs.realpath` as a string.
pub fn real_path(path: &str) -> std::io::Result<String> {
    std::fs::canonicalize(path).map(|path| path.to_string_lossy().into_owned())
}

/// Answers one read, off the async threads since each one blocks on the
/// disk or on Git.
pub async fn answer(
    read: Read,
    payload: Option<&serde_json::value::RawValue>,
    reads: &Arc<Reads>,
) -> Outcome {
    let Some(payload) =
        payload.and_then(|payload| serde_json::from_str::<Value>(payload.get()).ok())
    else {
        return Outcome::Forward;
    };
    let reads = reads.clone();
    tokio::task::spawn_blocking(move || match read {
        Read::HostResources => host::answer(&reads, &payload),
        Read::Browse => browse::answer(&reads, &payload),
        Read::Metadata => metadata::answer(&reads, &payload),
        Read::ReadFile => read_file::answer(&reads, &payload),
        Read::ListEntries => listing::list_entries(&reads, &payload),
        Read::ListIgnoredFiles => listing::list_ignored_files(&reads, &payload),
        Read::SearchEntries => index::search_entries(&reads, &payload),
        Read::SearchContents => index::search_contents(&reads, &payload),
        Read::ListRefs => refs::answer(&reads, &payload),
    })
    .await
    .unwrap_or(Outcome::Forward)
}
