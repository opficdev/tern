//! Builds the commands the UI sends.
//!
//! Ported from `dispatchThreadMessage` in
//! `upstream/packages/client-runtime/src/operations/commands.ts`.

use std::collections::BTreeMap;

use tern_protocol::command::{
    Command, CreatedBy, CreationSource, DeliveryIntent, DispatchMode, UserInputAnswer,
};
use tern_protocol::ids::{CommandId, MessageId, RuntimeRequestId, ThreadId};
use tern_protocol::thread::ApprovalDecision;
use uuid::Uuid;

/// The command that sends `text` to `thread`, or `None` when there is nothing
/// to send. The text goes as typed, blank lines and all.
///
/// It sends the web client's default: start now, and let the server decide
/// whether a message that arrives during a run steers it or waits for it.
pub fn send_message(thread: ThreadId, text: &str) -> Option<Command> {
    if text.trim().is_empty() {
        return None;
    }
    Some(Command::MessageDispatch {
        command_id: CommandId(Uuid::new_v4().to_string()),
        thread_id: thread,
        message_id: MessageId(Uuid::new_v4().to_string()),
        text: text.to_owned(),
        attachments: Vec::new(),
        created_by: CreatedBy::User,
        creation_source: CreationSource::Web,
        dispatch_mode: DispatchMode::StartImmediately,
        delivery_intent: DeliveryIntent::Auto,
    })
}

/// The command that answers an approval.
pub fn respond_to_approval(
    thread: ThreadId,
    request: RuntimeRequestId,
    decision: ApprovalDecision,
) -> Command {
    Command::RuntimeRequestRespond {
        command_id: CommandId(Uuid::new_v4().to_string()),
        thread_id: thread,
        request_id: request,
        decision: Some(decision),
        answers: None,
    }
}

/// The command that stops what a thread is doing.
///
/// The web client sends this when it names no run, on a server that offers it,
/// as every server at the baseline does.
pub fn stop_thread(thread: ThreadId) -> Command {
    Command::ThreadStop {
        command_id: CommandId(Uuid::new_v4().to_string()),
        thread_id: thread,
    }
}

/// The command that answers questions, keyed by question id.
pub fn answer_questions(
    thread: ThreadId,
    request: RuntimeRequestId,
    answers: BTreeMap<String, UserInputAnswer>,
) -> Command {
    Command::RuntimeRequestRespond {
        command_id: CommandId(Uuid::new_v4().to_string()),
        thread_id: thread,
        request_id: request,
        decision: None,
        answers: Some(answers),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn thread() -> ThreadId {
        ThreadId("thread".into())
    }

    #[test]
    fn blank_text_is_not_sent() {
        assert_eq!(send_message(thread(), ""), None);
        assert_eq!(send_message(thread(), " \n\t "), None);
    }

    #[test]
    fn text_goes_as_typed() {
        let Some(Command::MessageDispatch { text, .. }) = send_message(thread(), "\n  hi  \n")
        else {
            panic!("expected a message");
        };
        assert_eq!(text, "\n  hi  \n");
    }

    #[test]
    fn each_message_gets_its_own_ids() {
        let ids = |command| match command {
            Some(Command::MessageDispatch {
                command_id,
                message_id,
                ..
            }) => (command_id, message_id),
            other => panic!("expected a message, got {other:?}"),
        };
        let (first_command, first_message) = ids(send_message(thread(), "hi"));
        let (second_command, second_message) = ids(send_message(thread(), "hi"));
        assert_ne!(first_command, second_command);
        assert_ne!(first_message, second_message);
    }
}
