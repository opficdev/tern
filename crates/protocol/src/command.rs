//! Commands a client dispatches to change a thread.
//!
//! Ported from `OrchestrationV2Command` in
//! `upstream/packages/contracts/src/orchestrationV2.ts`. Only the commands and
//! fields tern sends are here.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ids::{CommandId, MessageId, RuntimeRequestId, ThreadId};
use crate::thread::ApprovalDecision;

/// Takes a [`Command`] and returns a [`DispatchResult`].
pub const DISPATCH_COMMAND: &str = "orchestration.dispatchCommand";

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum Command {
    /// Sends a user message to a thread.
    #[serde(rename = "message.dispatch", rename_all = "camelCase")]
    MessageDispatch {
        /// The server applies a command once, so sending the same id again,
        /// after a dropped connection, is safe.
        command_id: CommandId,
        thread_id: ThreadId,
        message_id: MessageId,
        text: String,
        /// Always empty: tern does not attach files yet.
        attachments: Vec<()>,
        created_by: CreatedBy,
        creation_source: CreationSource,
        dispatch_mode: DispatchMode,
        delivery_intent: DeliveryIntent,
    },
    /// Stops every run of a thread, and the tasks it delegated.
    #[serde(rename = "thread.stop", rename_all = "camelCase")]
    ThreadStop {
        command_id: CommandId,
        thread_id: ThreadId,
    },
    /// Answers an approval with a decision, or questions with answers.
    #[serde(rename = "runtime-request.respond", rename_all = "camelCase")]
    RuntimeRequestRespond {
        command_id: CommandId,
        thread_id: ThreadId,
        request_id: RuntimeRequestId,
        #[serde(skip_serializing_if = "Option::is_none")]
        decision: Option<ApprovalDecision>,
        /// Keyed by question id. A skipped optional question has no entry.
        #[serde(skip_serializing_if = "Option::is_none")]
        answers: Option<BTreeMap<String, UserInputAnswer>>,
    },
}

/// The answer to one question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum UserInputAnswer {
    One(String),
    /// For a question that takes several choices. Empty means "none of these".
    Many(Vec<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CreatedBy {
    User,
}

/// The surface a command came from. tern reports itself as the web client,
/// the one it was ported from, until upstream has a value for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CreationSource {
    Web,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DispatchMode {
    StartImmediately,
}

/// With [`DispatchMode::StartImmediately`], how the server delivers a message
/// that arrives while a run is under way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryIntent {
    /// Steer the run, or queue the message after it, whichever the provider
    /// supports at that moment.
    Auto,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct DispatchResult {
    /// The sequence of the last event the command produced.
    pub sequence: u64,
}
