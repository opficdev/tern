//! The server tern paired with, kept between launches.
//!
//! The server's origin lives in `~/Library/Application Support/tern/server.json`.
//! Its session token lives in the login Keychain, as a generic password for
//! service `tern` whose account is the origin. Versions before that kept the
//! token in the file too; loading moves it into the Keychain.

use std::fs;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::PathBuf;

use serde_json::json;
use tern_client::Endpoint;

/// Why the store would not read, keep or delete a token, as it explains it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreError(pub String);

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<StoreError> for std::io::Error {
    fn from(error: StoreError) -> Self {
        std::io::Error::other(error.0)
    }
}

/// Where session tokens are kept, by the origin of their server.
pub trait TokenStore {
    /// The token kept for `origin`, or `None` when there is none.
    fn get(&self, origin: &str) -> Result<Option<String>, StoreError>;
    /// Keeps `token` for `origin`, in place of any other.
    fn set(&self, origin: &str, token: &str) -> Result<(), StoreError>;
    /// Forgets the token for `origin`. Nothing kept is as good as forgotten.
    fn delete(&self, origin: &str) -> Result<(), StoreError>;
}

#[cfg(target_os = "macos")]
mod keychain {
    use security_framework::passwords;

    use super::{StoreError, TokenStore};

    /// `errSecItemNotFound`.
    const NOT_FOUND: i32 = -25300;

    /// The login Keychain.
    pub struct Keychain {
        service: String,
    }

    impl Keychain {
        pub fn new() -> Self {
            // Debug builds can keep their tokens apart from the installed app's.
            #[cfg(debug_assertions)]
            if let Ok(service) = std::env::var("TERN_KEYCHAIN_SERVICE") {
                return Self { service };
            }
            Self {
                service: "tern".to_owned(),
            }
        }
    }

    fn refused(error: security_framework::base::Error) -> StoreError {
        StoreError(error.to_string())
    }

    impl TokenStore for Keychain {
        fn get(&self, origin: &str) -> Result<Option<String>, StoreError> {
            match passwords::get_generic_password(&self.service, origin) {
                Ok(bytes) => String::from_utf8(bytes)
                    .map(Some)
                    .map_err(|error| StoreError(error.to_string())),
                Err(error) if error.code() == NOT_FOUND => Ok(None),
                Err(error) => Err(refused(error)),
            }
        }

        fn set(&self, origin: &str, token: &str) -> Result<(), StoreError> {
            passwords::set_generic_password(&self.service, origin, token.as_bytes())
                .map_err(refused)
        }

        fn delete(&self, origin: &str) -> Result<(), StoreError> {
            match passwords::delete_generic_password(&self.service, origin) {
                Err(error) if error.code() != NOT_FOUND => Err(refused(error)),
                _ => Ok(()),
            }
        }
    }
}

/// Off macOS, where tern only builds for CI: the token in a file of its own
/// beside `server.json`, readable only by the user. It holds one server's.
#[cfg(not(target_os = "macos"))]
mod token_file {
    use std::fs;

    use super::{StoreError, TokenStore, dir, write_private};

    pub struct TokenFile;

    fn refused(error: std::io::Error) -> StoreError {
        StoreError(error.to_string())
    }

    impl TokenStore for TokenFile {
        fn get(&self, _origin: &str) -> Result<Option<String>, StoreError> {
            let Some(dir) = dir() else { return Ok(None) };
            match fs::read_to_string(dir.join("token")) {
                Ok(token) => Ok(Some(token)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(error) => Err(refused(error)),
            }
        }

        fn set(&self, _origin: &str, token: &str) -> Result<(), StoreError> {
            let dir = dir().ok_or_else(|| StoreError("HOME is not set".to_owned()))?;
            write_private(&dir.join("token"), token).map_err(refused)
        }

        fn delete(&self, _origin: &str) -> Result<(), StoreError> {
            let Some(dir) = dir() else { return Ok(()) };
            match fs::remove_file(dir.join("token")) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(refused(error)),
                _ => Ok(()),
            }
        }
    }
}

#[cfg(target_os = "macos")]
fn store() -> keychain::Keychain {
    keychain::Keychain::new()
}

#[cfg(not(target_os = "macos"))]
fn store() -> token_file::TokenFile {
    token_file::TokenFile
}

fn dir() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/tern"))
}

fn path() -> Option<PathBuf> {
    Some(dir()?.join("server.json"))
}

/// Writes `text` to `path`, readable only by the user.
fn write_private(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(text.as_bytes())
}

/// What `server.json` holds.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SavedFile {
    origin: String,
    /// Left by versions that kept the token in the file.
    token: Option<String>,
}

fn read_file() -> Option<SavedFile> {
    let text = fs::read_to_string(path()?).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some(SavedFile {
        origin: value.get("origin")?.as_str()?.to_owned(),
        token: value
            .get("token")
            .and_then(|token| token.as_str())
            .map(str::to_owned),
    })
}

fn write_file(origin: &str) -> std::io::Result<()> {
    let path = path().ok_or_else(|| std::io::Error::other("HOME is not set"))?;
    write_private(&path, &json!({ "origin": origin }).to_string())
}

/// What loading found, and whether `server.json` should lose its token.
#[derive(Debug, PartialEq, Eq)]
struct Loaded {
    endpoint: Result<Option<Endpoint>, StoreError>,
    /// The token moved into the store, so the file no longer needs it.
    strip_token: bool,
}

/// Reads the saved server from what the file holds and what `store` keeps,
/// moving a token the file still holds into `store`.
fn load_from(file: Option<SavedFile>, store: &impl TokenStore) -> Loaded {
    let Some(SavedFile { origin, token }) = file else {
        return Loaded {
            endpoint: Ok(None),
            strip_token: false,
        };
    };
    match token {
        // The file only holds a token tern wrote before it used the store, so
        // it is at least as new as the stored one. If the store refuses it,
        // the file keeps it and the next launch tries again.
        Some(token) => Loaded {
            strip_token: store.set(&origin, &token).is_ok(),
            endpoint: Ok(Some(Endpoint {
                origin,
                bearer_token: token,
            })),
        },
        None => Loaded {
            endpoint: store.get(&origin).map(|token| {
                token.map(|bearer_token| Endpoint {
                    origin,
                    bearer_token,
                })
            }),
            strip_token: false,
        },
    }
}

/// The saved server, or `None` when there is none. An error means the store
/// would not give its token, so the server has to be paired again.
pub fn load() -> Result<Option<Endpoint>, StoreError> {
    let loaded = load_from(read_file(), &store());
    if loaded.strip_token
        && let Ok(Some(endpoint)) = &loaded.endpoint
    {
        // If this fails the file keeps the token, and the next launch moves
        // it again.
        let _ = write_file(&endpoint.origin);
    }
    loaded.endpoint
}

pub fn save(endpoint: &Endpoint) -> std::io::Result<()> {
    let store = store();
    // A server paired before keeps no token behind.
    if let Some(old) = read_file()
        && old.origin != endpoint.origin
    {
        let _ = store.delete(&old.origin);
    }
    store.set(&endpoint.origin, &endpoint.bearer_token)?;
    write_file(&endpoint.origin)
}

/// Forgets the saved server if it holds `token`, so a refused token from
/// `TERN_TOKEN` leaves a saved one alone.
pub fn forget_token(token: &str) {
    if load().is_ok_and(|saved| saved.is_some_and(|saved| saved.bearer_token == token)) {
        forget();
    }
}

pub fn forget() {
    if let Some(file) = read_file() {
        // A token the store would not delete is useless without the file.
        let _ = store().delete(&file.origin);
    }
    if let Some(path) = path() {
        // Nothing saved is as good as forgotten.
        let _ = fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use super::*;

    #[derive(Default)]
    struct MemoryStore {
        tokens: RefCell<HashMap<String, String>>,
        refuses: bool,
    }

    impl MemoryStore {
        fn holding(origin: &str, token: &str) -> Self {
            let store = Self::default();
            store
                .tokens
                .borrow_mut()
                .insert(origin.to_owned(), token.to_owned());
            store
        }

        fn locked(mut self) -> Self {
            self.refuses = true;
            self
        }

        fn token(&self, origin: &str) -> Option<String> {
            self.tokens.borrow().get(origin).cloned()
        }
    }

    impl TokenStore for MemoryStore {
        fn get(&self, origin: &str) -> Result<Option<String>, StoreError> {
            if self.refuses {
                return Err(StoreError("locked".to_owned()));
            }
            Ok(self.token(origin))
        }

        fn set(&self, origin: &str, token: &str) -> Result<(), StoreError> {
            if self.refuses {
                return Err(StoreError("locked".to_owned()));
            }
            self.tokens
                .borrow_mut()
                .insert(origin.to_owned(), token.to_owned());
            Ok(())
        }

        fn delete(&self, origin: &str) -> Result<(), StoreError> {
            if self.refuses {
                return Err(StoreError("locked".to_owned()));
            }
            self.tokens.borrow_mut().remove(origin);
            Ok(())
        }
    }

    const ORIGIN: &str = "ws://127.0.0.1:3773";

    fn file(token: Option<&str>) -> Option<SavedFile> {
        Some(SavedFile {
            origin: ORIGIN.to_owned(),
            token: token.map(str::to_owned),
        })
    }

    fn endpoint(token: &str) -> Result<Option<Endpoint>, StoreError> {
        Ok(Some(Endpoint {
            origin: ORIGIN.to_owned(),
            bearer_token: token.to_owned(),
        }))
    }

    #[test]
    fn nothing_saved_loads_nothing() {
        let store = MemoryStore::holding(ORIGIN, "stray");
        let loaded = load_from(None, &store);
        assert_eq!(loaded.endpoint, Ok(None));
        assert!(!loaded.strip_token);
        assert_eq!(store.token(ORIGIN).as_deref(), Some("stray"));
    }

    #[test]
    fn a_token_in_the_file_moves_into_the_store() {
        let store = MemoryStore::default();
        let loaded = load_from(file(Some("old")), &store);
        assert_eq!(loaded.endpoint, endpoint("old"));
        assert!(loaded.strip_token);
        assert_eq!(store.token(ORIGIN).as_deref(), Some("old"));
    }

    #[test]
    fn a_token_in_the_file_replaces_the_stored_one() {
        let store = MemoryStore::holding(ORIGIN, "stored");
        let loaded = load_from(file(Some("file")), &store);
        assert_eq!(loaded.endpoint, endpoint("file"));
        assert!(loaded.strip_token);
        assert_eq!(store.token(ORIGIN).as_deref(), Some("file"));
    }

    #[test]
    fn a_locked_store_leaves_the_token_in_the_file_and_stays_connected() {
        let store = MemoryStore::default().locked();
        let loaded = load_from(file(Some("old")), &store);
        assert_eq!(loaded.endpoint, endpoint("old"));
        assert!(!loaded.strip_token);
    }

    #[test]
    fn a_migrated_file_reads_the_token_from_the_store() {
        let store = MemoryStore::holding(ORIGIN, "stored");
        let loaded = load_from(file(None), &store);
        assert_eq!(loaded.endpoint, endpoint("stored"));
        assert!(!loaded.strip_token);
    }

    #[test]
    fn a_token_missing_from_the_store_asks_for_pairing() {
        let store = MemoryStore::holding("ws://elsewhere:3773", "other");
        let loaded = load_from(file(None), &store);
        assert_eq!(loaded.endpoint, Ok(None));
        assert!(!loaded.strip_token);
    }

    #[test]
    fn a_locked_store_with_a_migrated_file_reports_why() {
        let store = MemoryStore::holding(ORIGIN, "stored").locked();
        let loaded = load_from(file(None), &store);
        assert_eq!(loaded.endpoint, Err(StoreError("locked".to_owned())));
        assert!(!loaded.strip_token);
    }
}
