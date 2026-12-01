//! Images and files sent with a message.
//!
//! Ported from `UploadChatImageAttachment`, `ChatFileAttachment` and
//! `PersistChatAttachments*` in `upstream/packages/contracts/src/chatAttachment.ts`,
//! and `AttachmentCreateUploadUrl*` and `AssetCreateUrl*` in `assets.ts`.
//! Images go to the server inline, as data URLs; other files are uploaded to
//! a URL it hands out.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::ids::{MessageId, ThreadId};

/// Takes a [`PersistChatAttachments`] and returns a [`PersistedAttachments`].
/// A message then carries what it returns.
pub const PERSIST_CHAT_ATTACHMENTS: &str = "assets.persistChatAttachments";

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PersistChatAttachments {
    pub thread_id: ThreadId,
    pub message_id: MessageId,
    pub attachments: Vec<ImageUpload>,
}

/// An image to store, inline as a data URL.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename = "image", rename_all = "camelCase")]
pub struct ImageUpload {
    pub name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub data_url: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct PersistedAttachments {
    /// The stored attachments, in the order of the uploads. tern passes them on
    /// to the message without reading them.
    pub attachments: Vec<Value>,
}

/// Something to send with a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Attachment {
    Image(ImageUpload),
    File(FileUpload),
}

impl Attachment {
    pub fn name(&self) -> &str {
        match self {
            Attachment::Image(image) => &image.name,
            Attachment::File(file) => &file.name,
        }
    }

    pub fn size_bytes(&self) -> u64 {
        match self {
            Attachment::Image(image) => image.size_bytes,
            Attachment::File(file) => file.bytes.len() as u64,
        }
    }
}

/// A file other than an image, with its contents, to upload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileUpload {
    pub name: String,
    pub mime_type: String,
    pub bytes: Vec<u8>,
}

/// Takes a [`CreateUploadUrlInput`] and returns an [`UploadUrl`]: where to
/// POST the file's bytes.
pub const CREATE_UPLOAD_URL: &str = "attachments.createUploadUrl";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateUploadUrlInput {
    /// Always `file`.
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub name: String,
    pub mime_type: String,
    pub size_bytes: u64,
}

impl CreateUploadUrlInput {
    pub fn file(file: &FileUpload) -> Self {
        Self {
            kind: "file",
            name: file.name.clone(),
            mime_type: file.mime_type.clone(),
            size_bytes: file.bytes.len() as u64,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadUrl {
    pub attachment_id: String,
    /// Such as `/api/attachments/upload/…`, on the server's HTTP origin.
    pub relative_url: String,
}

/// The attachment a message carries for an uploaded file.
pub fn file_attachment(id: &str, file: &FileUpload) -> Value {
    json!({
        "type": "file",
        "id": id,
        "name": file.name,
        "mimeType": file.mime_type,
        "sizeBytes": file.bytes.len(),
    })
}

/// Takes a [`CreateAssetUrlInput`] and returns an [`AssetUrl`]: where to GET
/// a stored attachment, such as an image a message carries.
pub const CREATE_ASSET_URL: &str = "assets.createUrl";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CreateAssetUrlInput {
    pub resource: AssetResource,
}

impl CreateAssetUrlInput {
    /// A stored attachment, to show inline.
    pub fn attachment(id: &str) -> Self {
        Self {
            resource: AssetResource::Attachment {
                attachment_id: id.to_owned(),
                disposition: "inline",
            },
        }
    }
}

/// What an asset URL is for. Only the kinds tern asks for are here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "_tag")]
pub enum AssetResource {
    #[serde(rename = "attachment", rename_all = "camelCase")]
    Attachment {
        attachment_id: String,
        /// `inline` or `attachment`, a download.
        disposition: &'static str,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssetUrl {
    /// Such as `/api/assets/…`, on the server's HTTP origin.
    pub relative_url: String,
}
