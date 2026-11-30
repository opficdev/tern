//! The server tern paired with, kept between launches.
//!
//! It lives in `~/Library/Application Support/tern/server.json`, readable only
//! by the user, since it holds the session token.

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use serde_json::json;
use tern_client::Endpoint;

fn path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/tern/server.json"))
}

pub fn load() -> Option<Endpoint> {
    let text = fs::read_to_string(path()?).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some(Endpoint {
        origin: value.get("origin")?.as_str()?.to_owned(),
        bearer_token: value.get("token")?.as_str()?.to_owned(),
    })
}

pub fn save(endpoint: &Endpoint) -> std::io::Result<()> {
    let path = path().ok_or_else(|| std::io::Error::other("HOME is not set"))?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let text = json!({ "origin": endpoint.origin, "token": endpoint.bearer_token }).to_string();
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&path)?;
    file.write_all(text.as_bytes())
}

/// Forgets the saved server if it holds `token`, so a refused token from
/// `TERN_TOKEN` leaves a saved one alone.
pub fn forget_token(token: &str) {
    if load().is_some_and(|saved| saved.bearer_token == token) {
        forget();
    }
}

pub fn forget() {
    if let Some(path) = path() {
        // Nothing saved is as good as forgotten.
        let _ = fs::remove_file(path);
    }
}
