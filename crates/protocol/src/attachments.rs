//! Images sent with a message.
//!
//! Ported from `UploadChatImageAttachment` and `PersistChatAttachments*` in
//! `upstream/packages/contracts/src/chatAttachment.ts`.

use serde::{Deserialize, Serialize};
use serde_json::Value;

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
