//! Preparing images to send with a message.
//!
//! The limits are upstream's, from `chatAttachment.ts`.

use base64::Engine;
use tern_protocol::attachments::ImageUpload;

/// The largest image a provider takes.
pub const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;
/// The most images in one message.
pub const MAX_ATTACHMENTS: usize = 100;
/// The most image bytes in one message.
pub const MAX_TOTAL_IMAGE_BYTES: u64 = 80 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AttachError {
    #[error("{0} is not a PNG, JPEG, GIF or WebP image")]
    NotAnImage(String),
    #[error("{0} is larger than 10 MiB")]
    TooLarge(String),
    #[error("a message takes up to 100 images")]
    TooMany,
    #[error("images can total up to 80 MiB per message")]
    TooMuch,
}

/// The image type a file name says, among those providers take.
fn mime_type(name: &str) -> Option<&'static str> {
    let extension = name.rsplit_once('.')?.1.to_ascii_lowercase();
    match extension.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// The upload for an image file named `name` that holds `bytes`.
pub fn image(name: &str, bytes: &[u8]) -> Result<ImageUpload, AttachError> {
    let mime_type = mime_type(name).ok_or_else(|| AttachError::NotAnImage(name.to_owned()))?;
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

/// Whether `next` can join the images already attached.
pub fn check_more(attached: &[ImageUpload], next: &ImageUpload) -> Result<(), AttachError> {
    if attached.len() >= MAX_ATTACHMENTS {
        return Err(AttachError::TooMany);
    }
    let total: u64 = attached.iter().map(|image| image.size_bytes).sum();
    if total + next.size_bytes > MAX_TOTAL_IMAGE_BYTES {
        return Err(AttachError::TooMuch);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_an_image_as_a_data_url() {
        let upload = image("Shot.PNG", b"abc").unwrap();
        assert_eq!(upload.mime_type, "image/png");
        assert_eq!(upload.size_bytes, 3);
        assert_eq!(upload.data_url, "data:image/png;base64,YWJj");
        assert_eq!(image("photo.jpeg", b"x").unwrap().mime_type, "image/jpeg");
    }

    #[test]
    fn refuses_what_providers_do_not_take() {
        assert_eq!(
            image("notes.txt", b"x"),
            Err(AttachError::NotAnImage("notes.txt".into()))
        );
        assert_eq!(
            image("noextension", b"x"),
            Err(AttachError::NotAnImage("noextension".into()))
        );
        let big = vec![0; MAX_IMAGE_BYTES as usize + 1];
        assert_eq!(
            image("big.png", &big),
            Err(AttachError::TooLarge("big.png".into()))
        );
    }

    #[test]
    fn a_message_has_room_for_so_many_images() {
        let one = image("a.png", b"x").unwrap();
        assert_eq!(check_more(&[], &one), Ok(()));
        let full = vec![one.clone(); MAX_ATTACHMENTS];
        assert_eq!(check_more(&full, &one), Err(AttachError::TooMany));

        let mut heavy = one.clone();
        heavy.size_bytes = MAX_IMAGE_BYTES;
        let eight = vec![heavy.clone(); 8];
        assert_eq!(check_more(&eight, &one), Err(AttachError::TooMuch));
    }
}
