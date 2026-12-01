//! Connection to a tern or upstream server.
//!
//! Ported from the parts of `upstream/packages/client-runtime` tern needs. The
//! crate knows nothing about the UI, so it runs in tests without GPUI.

pub mod activity;
pub mod archive;
pub mod attachments;
pub mod claude_accounts;
pub mod claude_sign_in;
pub mod cli;
pub mod command;
pub mod composer_attachments;
pub mod composer_menu;
mod connection;
pub mod context;
pub mod dispatch;
pub mod drafts;
pub mod file_links;
pub mod file_picker;
pub mod folders;
pub mod image_viewer;
pub mod keymap;
pub mod local_server;
pub mod markdown;
pub mod mcp;
pub mod menus;
pub mod message_rail;
pub mod model_picker;
pub mod models;
pub mod modes;
pub mod new_thread;
pub mod notifications;
pub mod pairing;
pub mod palette;
pub mod panel;
pub mod pin_order;
pub mod project;
pub mod project_search;
pub mod provider_settings;
pub mod provider_status;
pub mod questions;
pub mod relocate;
pub mod rewind;
pub mod scheduled_tasks;
pub mod search;
pub mod selection;
pub mod servers;
pub mod shell;
pub mod sidebar;
pub mod snooze;
pub mod terminal;
mod thread;
pub mod timeline;
pub mod timestamps;
pub mod title;
pub mod tone;
pub mod tool_output;
pub mod undo;
pub mod usage_limits;
pub mod user_message;
pub mod visits;
pub mod work_log;

pub use connection::{ConnectError, Connection, Endpoint, RpcError, Subscription};
pub use shell::{Shell, ThreadActivity, has_unseen_completion, is_settled, matches_query};
pub use thread::{
    Author, Message, PendingApproval, PendingQuestions, QueuedMessage, Sender, SentAttachment,
    Thread,
};
