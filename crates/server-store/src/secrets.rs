//! Own mode's secrets: files in `userdata/secrets`, as upstream's `ServerSecretStore` keeps
//! them. Each is `<name>.bin`, mode 0600, in a folder of mode 0700, and is published with a
//! link from a temporary file so a concurrent reader never sees one half written.

use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The secrets folder of a state folder.
pub fn dir(state_dir: &Path) -> PathBuf {
    state_dir.join("secrets")
}

fn path(secrets_dir: &Path, name: &str) -> PathBuf {
    secrets_dir.join(format!("{name}.bin"))
}

fn prepare(secrets_dir: &Path) -> io::Result<()> {
    std::fs::create_dir_all(secrets_dir)?;
    std::fs::set_permissions(secrets_dir, std::fs::Permissions::from_mode(0o700))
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

/// Random bytes from the system.
pub fn random(bytes: usize) -> io::Result<Vec<u8>> {
    let mut buffer = vec![0_u8; bytes];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut buffer)?;
    Ok(buffer)
}

/// `create`: publishes `value` as secret `name`, failing with `AlreadyExists` when it exists.
pub fn create(secrets_dir: &Path, name: &str, value: &[u8]) -> io::Result<()> {
    prepare(secrets_dir)?;
    let target = path(secrets_dir, name);
    let temp = secrets_dir.join(format!("{name}.bin.{}.tmp", uuid::Uuid::new_v4()));
    let published = (|| {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)?;
        file.write_all(value)?;
        file.sync_all()?;
        std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600))?;
        std::fs::hard_link(&temp, &target)
    })();
    let _ = std::fs::remove_file(&temp);
    published
}

/// `getOrCreateRandom`: the stored secret, or a new random one of `bytes` bytes. An empty
/// file, which older builds could leave, is replaced.
pub fn get_or_create(secrets_dir: &Path, name: &str, bytes: usize) -> io::Result<Vec<u8>> {
    prepare(secrets_dir)?;
    let target = path(secrets_dir, name);
    match read_secret(&target)? {
        Some(secret) if !secret.is_empty() => return Ok(secret),
        Some(_) => std::fs::remove_file(&target)?,
        None => {}
    }
    let secret = random(bytes)?;
    match create(secrets_dir, name, &secret) {
        Ok(()) => Ok(secret),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => read_secret(&target)?
            .filter(|secret| !secret.is_empty())
            .ok_or_else(|| io::Error::other("the secret was removed while it was made")),
        Err(error) => Err(error),
    }
}

/// Refuses a name with a path separator, which would leave the folder (`resolveSecretPath`).
fn checked(name: &str) -> io::Result<()> {
    if name.contains(['/', '\\', '\0']) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("Refused secret {name:?}: a secret name cannot contain a path separator."),
        ));
    }
    Ok(())
}

/// `get`: the secret `name`, or `None` when it is not stored.
pub fn get(secrets_dir: &Path, name: &str) -> io::Result<Option<Vec<u8>>> {
    checked(name)?;
    read_secret(&path(secrets_dir, name))
}

/// `set`: writes `value` as secret `name`, replacing what was there, through a temporary file
/// renamed into place.
pub fn set(secrets_dir: &Path, name: &str, value: &[u8]) -> io::Result<()> {
    checked(name)?;
    prepare(secrets_dir)?;
    let target = path(secrets_dir, name);
    let temp = secrets_dir.join(format!("{name}.bin.{}.tmp", uuid::Uuid::new_v4()));
    let written = (|| {
        std::fs::write(&temp, value)?;
        std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600))?;
        std::fs::rename(&temp, &target)?;
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600))
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    written
}

/// `remove`: deletes secret `name`; one that is not stored is already gone.
pub fn remove(secrets_dir: &Path, name: &str) -> io::Result<()> {
    checked(name)?;
    match std::fs::remove_file(path(secrets_dir, name)) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// `ProviderCredentialStore.make`'s secret for a provider credential binding: the hash keeps any
/// binding inside one file name.
pub fn credential_name(namespace: &str, binding_id: &str) -> String {
    let tuple = format!(
        "{}:{namespace}{binding_id}",
        namespace.encode_utf16().count()
    );
    format!(
        "provider-auth-{}",
        tern_server_wire::encoding::sha256_hex(tuple.as_bytes())
    )
}
