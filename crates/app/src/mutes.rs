//! The threads whose notifications the user muted, kept between launches.
//!
//! Notifications are tern's own, not the server's, so this lives beside
//! tern's settings in `~/Library/Application Support/tern/muted-threads.json`,
//! each thread named by [`ServerThread::key`], since ids repeat across servers.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

use gpui_kit::{App, Global};
use tern_servers::servers::ServerThread;

#[derive(Debug, Default)]
pub struct Mutes(HashSet<String>);

impl Global for Mutes {}

fn path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/tern/muted-threads.json"))
}

pub fn load() -> Mutes {
    let read = || -> Option<HashSet<String>> {
        serde_json::from_str(&fs::read_to_string(path()?).ok()?).ok()
    };
    Mutes(read().unwrap_or_default())
}

fn save(mutes: &Mutes) -> std::io::Result<()> {
    let path = path().ok_or_else(|| std::io::Error::other("HOME is not set"))?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut keys: Vec<&String> = mutes.0.iter().collect();
    keys.sort();
    fs::write(path, serde_json::to_string(&keys)?)
}

pub fn is_muted(thread: &ServerThread, cx: &App) -> bool {
    cx.try_global::<Mutes>()
        .is_some_and(|mutes| mutes.0.contains(&thread.key()))
}

/// Mutes `thread` or unmutes it, and keeps that for the next launch.
pub fn toggle(thread: &ServerThread, cx: &mut App) {
    let mutes = cx.default_global::<Mutes>();
    let key = thread.key();
    if !mutes.0.remove(&key) {
        mutes.0.insert(key);
    }
    // A choice that cannot be saved still holds until the app quits.
    let _ = save(mutes);
}
