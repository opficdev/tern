//! Preparing images and files to send with a message.
//!
//! The limits are upstream's, from `chatAttachment.ts`.

use base64::Engine;
use tern_protocol::attachments::{Attachment, FileUpload, ImageUpload};

/// The largest image a provider takes.
pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
/// The largest other file.
pub const MAX_FILE_BYTES: u64 = 50 * 1024 * 1024;
/// The most attachments in one message.
pub const MAX_ATTACHMENTS: usize = 100;
/// The most image bytes in one message.
pub const MAX_TOTAL_IMAGE_BYTES: u64 = 80 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AttachError {
    #[error("{0} is larger than 10 MiB, the most an image can be")]
    TooLarge(String),
    #[error("{0} is larger than 50 MiB")]
    FileTooLarge(String),
    #[error("{0} is empty")]
    Empty(String),
    #[error("a message takes up to 100 attachments")]
    TooMany,
    #[error("images can total up to 80 MiB per message")]
    TooMuch,
}

/// The image type a file name says, among those providers take.
fn image_type(name: &str) -> Option<&'static str> {
    match extension(name)?.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// The type a file name says for a file that is not such an image.
fn file_type(name: &str) -> &'static str {
    match extension(name).as_deref() {
        Some("pdf") => "application/pdf",
        Some("json") => "application/json",
        Some("csv") => "text/csv",
        Some("html" | "htm") => "text/html",
        Some("md" | "markdown") => "text/markdown",
        Some(
            "txt" | "log" | "rs" | "ts" | "tsx" | "js" | "jsx" | "py" | "swift" | "go" | "toml"
            | "yaml" | "yml" | "sh" | "c" | "h" | "cpp" | "css",
        ) => "text/plain",
        Some("zip") => "application/zip",
        Some("svg") => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

fn extension(name: &str) -> Option<String> {
    Some(name.rsplit_once('.')?.1.to_ascii_lowercase())
}

/// What a file named `name` that holds `bytes` goes as: an image the provider
/// sees, or a file the agent reads.
pub fn attach(name: &str, bytes: Vec<u8>) -> Result<Attachment, AttachError> {
    if image_type(name).is_some() {
        return image(name, &bytes).map(Attachment::Image);
    }
    let size = bytes.len() as u64;
    if size == 0 {
        return Err(AttachError::Empty(name.to_owned()));
    }
    if size > MAX_FILE_BYTES {
        return Err(AttachError::FileTooLarge(name.to_owned()));
    }
    Ok(Attachment::File(FileUpload {
        name: name.to_owned(),
        mime_type: file_type(name).to_owned(),
        bytes,
    }))
}

/// The upload for an image file named `name` that holds `bytes`.
fn image(name: &str, bytes: &[u8]) -> Result<ImageUpload, AttachError> {
    let mime_type = image_type(name).unwrap_or("image/png");
    let size = bytes.len() as u64;
    if size > MAX_IMAGE_BYTES {
        return Err(AttachError::TooLarge(name.to_owned()));
    }
    let data = base64::engine::general_purpose::STANDARD.encode(bytes);
    Ok(ImageUpload {
        name: name.to_owned(),
        mime_type: mime_type.to_owned(),
        size_bytes: size,
        data_url: format!("data:{mime_type};base64,{data}"),
    })
}

/// Whether `next` can join what is already attached.
pub fn check_more(attached: &[Attachment], next: &Attachment) -> Result<(), AttachError> {
    if attached.len() >= MAX_ATTACHMENTS {
        return Err(AttachError::TooMany);
    }
    let images = |attachment: &&Attachment| matches!(attachment, Attachment::Image(_));
    let total: u64 = attached
        .iter()
        .chain([next])
        .filter(images)
        .map(Attachment::size_bytes)
        .sum();
    if total > MAX_TOTAL_IMAGE_BYTES {
        return Err(AttachError::TooMuch);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image_of(attachment: Attachment) -> ImageUpload {
        match attachment {
            Attachment::Image(image) => image,
            other => panic!("expected an image, got {other:?}"),
        }
    }

    #[test]
    fn encodes_an_image_as_a_data_url() {
        let upload = image_of(attach("Shot.PNG", b"abc".to_vec()).unwrap());
        assert_eq!(upload.mime_type, "image/png");
        assert_eq!(upload.size_bytes, 3);
        assert_eq!(upload.data_url, "data:image/png;base64,YWJj");
        let jpeg = image_of(attach("photo.jpeg", b"x".to_vec()).unwrap());
        assert_eq!(jpeg.mime_type, "image/jpeg");
    }

    #[test]
    fn any_other_file_goes_as_a_file() {
        let Ok(Attachment::File(notes)) = attach("notes.md", b"# hi".to_vec()) else {
            panic!("expected a file");
        };
        assert_eq!(notes.mime_type, "text/markdown");
        let Ok(Attachment::File(blob)) = attach("noextension", b"x".to_vec()) else {
            panic!("expected a file");
        };
        assert_eq!(blob.mime_type, "application/octet-stream");
    }

    #[test]
    fn refuses_what_is_too_big_or_empty() {
        let big = vec![0; MAX_IMAGE_BYTES as usize + 1];
        assert_eq!(
            attach("big.png", big),
            Err(AttachError::TooLarge("big.png".into()))
        );
        let huge = vec![0; MAX_FILE_BYTES as usize + 1];
        assert_eq!(
            attach("huge.zip", huge),
            Err(AttachError::FileTooLarge("huge.zip".into()))
        );
        assert_eq!(
            attach("empty.txt", Vec::new()),
            Err(AttachError::Empty("empty.txt".into()))
        );
    }

    #[test]
    fn a_message_has_room_for_so_many_attachments() {
        let one = attach("a.png", b"x".to_vec()).unwrap();
        assert_eq!(check_more(&[], &one), Ok(()));
        let full = vec![one.clone(); MAX_ATTACHMENTS];
        assert_eq!(check_more(&full, &one), Err(AttachError::TooMany));

        let mut heavy = image_of(one.clone());
        heavy.size_bytes = MAX_IMAGE_BYTES;
        let eight = vec![Attachment::Image(heavy); 8];
        assert_eq!(check_more(&eight, &one), Err(AttachError::TooMuch));
        // Files do not count toward the image total.
        let file = attach("big.log", vec![0; 1024]).unwrap();
        assert_eq!(check_more(&eight[..7], &file), Ok(()));
    }
}
