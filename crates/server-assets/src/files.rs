//! Files on disk as upstream's asset code reads and writes them: Node's `fs.realpath`, which
//! keeps each name as written (`resolveCanonicalFile`), opening a media file so a swapped-in link
//! or FIFO is refused (`MediaFile.ts`), and receiving an upload (`storeAttachmentUpload`).

use std::fs::{File, Metadata};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

use bytes::Bytes;
use http_body_util::BodyExt;

use super::media;
use tern_server_files::{ServerPaths, node};

/// Node's JavaScript `fs.realpath`: links resolved one name at a time, every other name kept as
/// written, so on a case-insensitive disk a name keeps the case it was given.
pub fn js_real_path(path: &str) -> io::Result<String> {
    let start = node::resolve(&[path]).ok_or_else(|| io::Error::other("a relative path"))?;
    let mut pending: Vec<String> = start
        .split('/')
        .filter(|part| !part.is_empty())
        .rev()
        .map(str::to_owned)
        .collect();
    let mut resolved = String::from("/");
    let mut links = 0;
    while let Some(part) = pending.pop() {
        let candidate = node::join(&[&resolved, &part]);
        let metadata = std::fs::symlink_metadata(&candidate)?;
        if !metadata.file_type().is_symlink() {
            resolved = candidate;
            continue;
        }
        links += 1;
        if links > 40 {
            return Err(io::Error::from_raw_os_error(62)); // ELOOP
        }
        let target = std::fs::read_link(&candidate)?;
        let target = target.to_string_lossy();
        let next = node::resolve(&[&resolved, &target]).unwrap_or_else(|| "/".to_owned());
        // The target's names are walked next, from the root, then what was left.
        pending.extend(
            next.split('/')
                .filter(|part| !part.is_empty())
                .rev()
                .map(str::to_owned),
        );
        resolved = String::from("/");
    }
    Ok(resolved)
}

/// `resolveCanonicalFile`: the file a path names once links are resolved, or `None` when there
/// is none, it is not a regular file, or it is one of the server's own databases and secrets.
pub fn canonical_file(path: &str, paths: &ServerPaths) -> io::Result<Option<String>> {
    let canonical = match js_real_path(path) {
        Ok(canonical) => canonical,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    match std::fs::metadata(&canonical) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Ok(None),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    Ok((!paths.is_internal(&canonical)).then_some(canonical))
}

/// A media file opened by `openMediaFile`, with the metadata it was opened with.
pub struct Opened {
    file: File,
    info: Metadata,
}

fn nanos(seconds: i64, nanoseconds: i64) -> i128 {
    i128::from(seconds) * 1_000_000_000 + i128::from(nanoseconds)
}

impl Opened {
    pub fn device(&self) -> String {
        self.info.dev().to_string()
    }

    pub fn inode(&self) -> String {
        self.info.ino().to_string()
    }

    pub fn size(&self) -> u64 {
        self.info.size()
    }

    /// `mediaFileRevision`: identity, size and nanosecond times.
    pub fn revision(&self) -> String {
        format!(
            "{}:{}:{}:{}:{}",
            self.info.dev(),
            self.info.ino(),
            self.info.size(),
            nanos(self.info.mtime(), self.info.mtime_nsec()),
            nanos(self.info.ctime(), self.info.ctime_nsec())
        )
    }

    /// The modification time in whole milliseconds, as `mtimeMs` of Node's bigint stats.
    pub fn modified_ms(&self) -> i128 {
        nanos(self.info.mtime(), self.info.mtime_nsec()).div_euclid(1_000_000)
    }

    /// `readMediaFileHeader` and `readImageDimensions`.
    pub fn header_dimensions(&self) -> Option<(u32, u32)> {
        let mut header = vec![0_u8; media::DIMENSIONS_HEADER_BYTES];
        let read = std::os::unix::fs::FileExt::read_at(&self.file, &mut header, 0).ok()?;
        media::image_dimensions(&header[..read])
    }

    pub fn into_file(self) -> File {
        self.file
    }
}

/// `openMediaFile`: the regular file at `path`, opened without following a link and without
/// blocking on a FIFO, when it is still the file `path` names (and the one `identity` names).
pub fn open_media(path: &str, identity: Option<&(String, String)>) -> io::Result<Option<Opened>> {
    let same_identity = |metadata: &Metadata| {
        identity.is_none_or(|(device, inode)| {
            metadata.dev().to_string() == *device && metadata.ino().to_string() == *inode
        })
    };
    let before = std::fs::symlink_metadata(path)?;
    if !before.is_file() || before.ino() == 0 || !same_identity(&before) {
        return Ok(None);
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(
            rustix::fs::OFlags::NOFOLLOW.bits() as i32 | rustix::fs::OFlags::NONBLOCK.bits() as i32,
        )
        .open(path)?;
    let info = file.metadata()?;
    if !info.is_file()
        || info.dev() != before.dev()
        || info.ino() != before.ino()
        || !same_identity(&info)
    {
        return Ok(None);
    }
    if js_real_path(path)? != path {
        return Ok(None);
    }
    let after = std::fs::symlink_metadata(path)?;
    if !after.is_file() || info.dev() != after.dev() || info.ino() != after.ino() {
        return Ok(None);
    }
    Ok(Some(Opened { file, info }))
}

/// `readImageDimensionsFromHeader`: a file's image size, or `None` when it cannot be read.
pub fn header_dimensions(path: &str) -> Option<(u32, u32)> {
    open_media(path, None).ok()??.header_dimensions()
}

/// How receiving an upload ended.
pub enum Received {
    /// The file is in place, written now or already there with the same bytes.
    Published,
    /// The body had this many bytes, counted up to the first chunk past the size.
    WrongSize(u64),
    /// Another upload with other bytes took the name.
    AlreadyUploaded,
}

fn sha256_file(path: &str) -> io::Result<Vec<u8>> {
    let mut context = ring::digest::Context::new(&ring::digest::SHA256);
    let mut file = File::open(path)?;
    let mut buffer = vec![0_u8; 64 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        context.update(&buffer[..read]);
    }
    Ok(context.finish().as_ref().to_vec())
}

/// `link`, else a copy that never replaces: `false` when a file is already there.
fn publish(part_path: &str, final_path: &str) -> io::Result<bool> {
    match std::fs::hard_link(part_path, final_path) {
        Ok(()) => return Ok(true),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(_) => {}
    }
    let mut target = match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(final_path)
    {
        Ok(target) => target,
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(error) => return Err(error),
    };
    io::copy(&mut File::open(part_path)?, &mut target)?;
    Ok(true)
}

/// Writes an upload's body to `part_path`, taking chunks while the count stays within `size`,
/// then publishes it as `final_path` without replacing a file already there.
pub async fn receive<B>(
    size: u64,
    final_path: &str,
    part_path: &str,
    mut body: B,
) -> io::Result<Received>
where
    B: hyper::body::Body<Data = Bytes> + Unpin,
{
    std::fs::create_dir_all(node::dirname(final_path))?;
    let mut part = File::create(part_path)?;
    let mut received: u64 = 0;
    while let Some(frame) = body.frame().await {
        let frame = frame.map_err(|_| io::Error::other("the upload's body failed"))?;
        let Ok(chunk) = frame.into_data() else {
            continue;
        };
        received += chunk.len() as u64;
        if received > size {
            break;
        }
        part.write_all(&chunk)?;
    }
    part.flush()?;
    drop(part);
    if received != size {
        return Ok(Received::WrongSize(received));
    }
    if publish(part_path, final_path)? {
        return Ok(Received::Published);
    }
    if std::fs::metadata(final_path)?.len() != received
        || sha256_file(part_path)? != sha256_file(final_path)?
    {
        return Ok(Received::AlreadyUploaded);
    }
    Ok(Received::Published)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn real_paths_resolve_links_and_keep_names_as_written() {
        let dir = tempfile::tempdir().unwrap();
        let root = js_real_path(&dir.path().to_string_lossy()).unwrap();
        std::fs::create_dir(format!("{root}/Real")).unwrap();
        std::fs::write(format!("{root}/Real/a.png"), b"x").unwrap();
        std::os::unix::fs::symlink(format!("{root}/Real"), format!("{root}/link")).unwrap();
        std::os::unix::fs::symlink("../Real/a.png", format!("{root}/Real/rel.png")).unwrap();
        assert_eq!(
            js_real_path(&format!("{root}/link/a.png")).unwrap(),
            format!("{root}/Real/a.png")
        );
        assert_eq!(
            js_real_path(&format!("{root}/Real/rel.png")).unwrap(),
            format!("{root}/Real/a.png")
        );
        assert!(js_real_path(&format!("{root}/missing/a.png")).is_err());
    }

    #[test]
    fn a_link_is_not_opened_as_media() {
        let dir = tempfile::tempdir().unwrap();
        let root = js_real_path(&dir.path().to_string_lossy()).unwrap();
        std::fs::write(format!("{root}/a.png"), b"x").unwrap();
        std::os::unix::fs::symlink(format!("{root}/a.png"), format!("{root}/b.png")).unwrap();
        assert!(
            open_media(&format!("{root}/a.png"), None)
                .unwrap()
                .is_some()
        );
        assert!(
            open_media(&format!("{root}/b.png"), None)
                .unwrap()
                .is_none()
        );
        let opened = open_media(&format!("{root}/a.png"), None).unwrap().unwrap();
        let identity = (opened.device(), "1".to_owned());
        assert!(
            open_media(&format!("{root}/a.png"), Some(&identity))
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn an_upload_is_published_once_and_never_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        let body = |bytes: &'static [u8]| http_body_util::Full::new(Bytes::from_static(bytes));
        let target = format!("{root}/x.txt");
        let part = |n: u8| format!("{root}/x.txt.{n}.part");
        assert!(matches!(
            receive(5, &target, &part(1), body(b"hello")).await.unwrap(),
            Received::Published
        ));
        assert!(matches!(
            receive(5, &target, &part(2), body(b"hello")).await.unwrap(),
            Received::Published
        ));
        assert!(matches!(
            receive(5, &target, &part(3), body(b"HELLO")).await.unwrap(),
            Received::AlreadyUploaded
        ));
        assert!(matches!(
            receive(5, &target, &part(4), body(b"hello!"))
                .await
                .unwrap(),
            Received::WrongSize(6)
        ));
        assert_eq!(std::fs::read(&target).unwrap(), b"hello");
    }
}
