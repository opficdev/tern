//! The user's settings for this Mac, kept between launches.
//!
//! They live in `~/Library/Application Support/tern/settings.json`, beside
//! the saved server.

use std::fs;
use std::path::PathBuf;

use gpui_kit::{App, Global};
use serde_json::json;
use tern_client::file_links::OpenWith;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Prefs {
    /// Where files named in the conversation open.
    pub open_files_with: OpenWith,
}

impl Global for Prefs {}

fn path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/tern/settings.json"))
}

pub fn load() -> Prefs {
    let read = || -> Option<Prefs> {
        let text = fs::read_to_string(path()?).ok()?;
        let value: serde_json::Value = serde_json::from_str(&text).ok()?;
        Some(Prefs {
            open_files_with: value
                .get("openFilesWith")
                .and_then(|key| OpenWith::from_key(key.as_str()?))
                .unwrap_or_default(),
        })
    };
    read().unwrap_or_default()
}

fn save(prefs: Prefs) -> std::io::Result<()> {
    let path = path().ok_or_else(|| std::io::Error::other("HOME is not set"))?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let text = json!({ "openFilesWith": prefs.open_files_with.key() }).to_string();
    fs::write(path, text)
}

pub fn get(cx: &App) -> Prefs {
    cx.try_global::<Prefs>().copied().unwrap_or_default()
}

/// Sets where files open, and keeps it for the next launch.
pub fn set_open_files_with(choice: OpenWith, cx: &mut App) {
    let prefs = Prefs {
        open_files_with: choice,
    };
    cx.set_global(prefs);
    // A setting that cannot be saved still holds until the app quits.
    let _ = save(prefs);
}
