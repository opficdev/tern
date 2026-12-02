//! The key that signs asset and upload URLs (`AssetSigner`, `PayloadSigner.make`): a random
//! 32-byte secret `asset-access-signing-key` in `userdata/secrets`, made on first use as
//! `ServerSecretStore.getOrCreateRandom` makes one, and HMAC-SHA256 signatures as unpadded
//! base64url.

use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::auth::encoding::{base64url, base64url_encode};

const KEY_NAME: &str = "asset-access-signing-key";
const KEY_BYTES: usize = 32;

pub struct Signer {
    secrets_dir: PathBuf,
    /// Loaded on first use and kept, as upstream keeps it.
    key: Mutex<Option<ring::hmac::Key>>,
}

impl Signer {
    pub fn new(state_dir: &Path) -> Self {
        Self {
            secrets_dir: state_dir.join("secrets"),
            key: Mutex::new(None),
        }
    }

    fn key(&self) -> io::Result<ring::hmac::Key> {
        let mut key = self.key.lock().unwrap_or_else(|error| error.into_inner());
        if let Some(key) = key.as_ref() {
            return Ok(key.clone());
        }
        let secret = get_or_create(&self.secrets_dir)?;
        let loaded = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &secret);
        *key = Some(loaded.clone());
        Ok(loaded)
    }

    pub fn sign(&self, payload: &str) -> io::Result<String> {
        let tag = ring::hmac::sign(&self.key()?, payload.as_bytes());
        Ok(base64url_encode(tag.as_ref()))
    }

    pub fn verify(&self, payload: &str, signature: &str) -> io::Result<bool> {
        let Some(tag) = base64url(signature) else {
            return Ok(false);
        };
        Ok(ring::hmac::verify(&self.key()?, payload.as_bytes(), &tag).is_ok())
    }
}

fn read_secret(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match std::fs::File::open(path) {
        Ok(mut file) => {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            Ok(Some(bytes))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// `getOrCreateRandom`: the stored secret, or a new one published with a link so a concurrent
/// reader never sees it half written. An empty file, which older builds could leave, is replaced.
fn get_or_create(secrets_dir: &Path) -> io::Result<Vec<u8>> {
    std::fs::create_dir_all(secrets_dir)?;
    std::fs::set_permissions(secrets_dir, std::fs::Permissions::from_mode(0o700))?;
    let path = secrets_dir.join(format!("{KEY_NAME}.bin"));
    match read_secret(&path)? {
        Some(secret) if !secret.is_empty() => return Ok(secret),
        Some(_) => std::fs::remove_file(&path)?,
        None => {}
    }
    let mut secret = vec![0_u8; KEY_BYTES];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut secret)?;
    let temp = secrets_dir.join(format!("{KEY_NAME}.bin.{}.tmp", uuid::Uuid::new_v4()));
    let published = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        file.write_all(&secret)?;
        file.sync_all()?;
        std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600))?;
        std::fs::hard_link(&temp, &path)
    })();
    let _ = std::fs::remove_file(&temp);
    match published {
        Ok(()) => Ok(secret),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => read_secret(&path)?
            .filter(|secret| !secret.is_empty())
            .ok_or_else(|| io::Error::other("the signing key was removed while it was made")),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signatures_survive_a_restart_and_reject_other_payloads() {
        let state = tempfile::tempdir().unwrap();
        let signer = Signer::new(state.path());
        let signature = signer.sign("payload").unwrap();
        let again = Signer::new(state.path());
        assert!(again.verify("payload", &signature).unwrap());
        assert!(!again.verify("payload2", &signature).unwrap());
        assert!(!again.verify("payload", "%%").unwrap());
        let mode = std::fs::metadata(state.path().join("secrets/asset-access-signing-key.bin"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
