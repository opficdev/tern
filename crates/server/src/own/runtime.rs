//! The runtime file (`userdata/server-runtime.json`, `serverRuntimeState.ts`): while own mode
//! serves a folder, it says where, so the `t3` CLI and tern find the running server as they
//! find upstream's. It is written once the listener is bound and removed when own mode stops.
//! A file left by a process that died names a pid that no longer runs, which readers check.

use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde_json::json;

use crate::store::baseline::SERVER_VERSION;

pub const FILE_NAME: &str = "server-runtime.json";

pub fn path(state_dir: &Path) -> PathBuf {
    state_dir.join(FILE_NAME)
}

/// `PersistedServerRuntimeState` for a server listening on `address`: the origin names the
/// address, or 127.0.0.1 when it listens on every interface.
pub fn state(address: SocketAddr, pid: u32, started_at: &str) -> serde_json::Value {
    let host = if address.ip().is_unspecified() {
        "127.0.0.1".to_owned()
    } else if address.is_ipv6() {
        format!("[{}]", address.ip())
    } else {
        address.ip().to_string()
    };
    json!({
        "version": 1,
        "pid": pid,
        "host": address.ip().to_string(),
        "port": address.port(),
        "origin": format!("http://{host}:{}", address.port()),
        "startedAt": started_at,
        "serverVersion": SERVER_VERSION,
    })
}

/// Writes the file whole through a rename, as `writeFileStringAtomically` does.
pub fn write(state_dir: &Path, state: &serde_json::Value) -> io::Result<()> {
    std::fs::create_dir_all(state_dir)?;
    let temp = state_dir.join(format!(".{FILE_NAME}.{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&temp, format!("{state}\n"))?;
    std::fs::rename(&temp, path(state_dir)).inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })
}

/// Removes the file when it still names this process, so a server that took the folder since
/// keeps its own.
pub fn clear(state_dir: &Path, pid: u32) {
    let file = path(state_dir);
    let ours = std::fs::read_to_string(&file)
        .ok()
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .is_some_and(|state| state["pid"] == pid);
    if ours {
        let _ = std::fs::remove_file(file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_where_it_listens_and_is_cleared_only_by_its_process() {
        let state_dir = tempfile::tempdir().unwrap();
        let address: SocketAddr = "127.0.0.1:3780".parse().unwrap();
        write(
            state_dir.path(),
            &state(address, 41, "2026-12-03T00:00:00.000Z"),
        )
        .unwrap();
        let text = std::fs::read_to_string(path(state_dir.path())).unwrap();
        let written: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(written["origin"], "http://127.0.0.1:3780");
        assert_eq!(written["port"], 3780);
        assert_eq!(written["version"], 1);
        clear(state_dir.path(), 42);
        assert!(path(state_dir.path()).exists());
        clear(state_dir.path(), 41);
        assert!(!path(state_dir.path()).exists());
        let any: SocketAddr = "0.0.0.0:3780".parse().unwrap();
        assert_eq!(state(any, 1, "")["origin"], "http://127.0.0.1:3780");
    }
}
