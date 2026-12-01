//! Connection to a tern or upstream server.
//!
//! Ported from the parts of `upstream/packages/client-runtime` tern needs. The
//! crate knows nothing about the UI, so it runs in tests without GPUI.

pub mod activity;
pub mod cli;
pub mod command;
mod connection;
pub mod context;
pub mod file_links;
pub mod file_picker;
pub mod image_viewer;
pub mod keymap;
pub mod markdown;
pub mod mcp;
pub mod menus;
pub mod message_rail;
pub mod modes;
pub mod notifications;
pub mod outgoing;
pub mod palette;
pub mod panel;
pub mod project_search;
pub mod provider_status;
pub mod questions;
pub mod rewind;
pub mod shell;
mod thread;
pub mod timeline;
pub mod timestamps;
pub mod tone;
pub mod tool_output;
pub mod user_message;
pub mod work_log;

pub use connection::{ConnectError, Connection, Endpoint, RpcError, Subscription};
pub use shell::{Shell, ThreadActivity, has_unseen_completion, is_settled, matches_query};
pub use thread::{
    Author, Message, PendingApproval, PendingQuestions, QueuedMessage, Sender, SentAttachment,
    Thread,
};
