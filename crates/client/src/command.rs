//! Builds the commands the UI sends.
//!
//! Ported from `dispatchThreadMessage` in
//! `upstream/packages/client-runtime/src/operations/commands.ts`.

use std::collections::BTreeMap;

use tern_protocol::command::{
    Command, CreatedBy, CreationSource, DeliveryIntent, DispatchMode, ForkPoint, UserInputAnswer,
};
use tern_protocol::ids::{CommandId, MessageId, RunId, RuntimeRequestId, ThreadId};
use tern_protocol::shell::ModelSelection;
use tern_protocol::thread::ApprovalDecision;
use uuid::Uuid;

use crate::dispatch;

/// The command that sends `text` to `thread`, or `None` when there is nothing
/// to send. The text goes as typed, blank lines and all.
///
/// `mode` says what it does to a run under way, as upstream's
/// `dispatchThreadMessage`: a queued message waits for the run and starts
/// after it; any other starts now and steers the run, or, with `Auto`, lets
/// the server choose.
///
/// With `images`, an empty text is enough: the images are the message.
pub fn send_message(
    thread: ThreadId,
    text: &str,
    images: bool,
    mode: dispatch::DispatchMode,
) -> Option<Command> {
    if text.trim().is_empty() && !images {
        return None;
    }
    let (dispatch_mode, delivery_intent) = match mode {
        dispatch::DispatchMode::Auto => {
            (DispatchMode::StartImmediately, Some(DeliveryIntent::Auto))
        }
        dispatch::DispatchMode::Steer => {
            (DispatchMode::StartImmediately, Some(DeliveryIntent::Steer))
        }
        dispatch::DispatchMode::Queue => (DispatchMode::QueueAfterActive, None),
    };
    Some(Command::MessageDispatch {
        command_id: CommandId(Uuid::new_v4().to_string()),
        thread_id: thread,
        message_id: MessageId(Uuid::new_v4().to_string()),
        text: text.to_owned(),
        attachments: Vec::new(),
        context: None,
        created_by: CreatedBy::User,
        creation_source: CreationSource::Web,
        dispatch_mode,
        delivery_intent,
        manual_continuation_of_run_id: None,
    })
}

/// The command that resumes `run` of `thread`, which a usage limit stopped,
/// as upstream's Resume does: the server sends its own prompt to go on, so
/// the run picks up where it stopped, on whatever account is signed in now.
pub fn continue_run(thread: ThreadId, run: RunId) -> Command {
    Command::MessageDispatch {
        command_id: new_id(),
        thread_id: thread,
        message_id: MessageId(Uuid::new_v4().to_string()),
        text: String::new(),
        attachments: Vec::new(),
        context: None,
        created_by: CreatedBy::User,
        creation_source: CreationSource::Web,
        dispatch_mode: DispatchMode::StartImmediately,
        delivery_intent: None,
        manual_continuation_of_run_id: Some(run),
    }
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

/// The command that renames a thread, or `None` when the new title is blank
/// or the same as the current one. Titles are trimmed, as the server requires.
pub fn rename_thread(thread: ThreadId, current: &str, title: &str) -> Option<Command> {
    let title = title.trim();
    if title.is_empty() || title == current.trim() {
        return None;
    }
    Some(Command::ThreadRename {
        command_id: new_id(),
        thread_id: thread,
        title: title.to_owned(),
    })
}

pub fn archive_thread(thread: ThreadId) -> Command {
    Command::ThreadArchive {
        command_id: new_id(),
        thread_id: thread,
    }
}

pub fn pin_thread(thread: ThreadId, order_key: Option<String>) -> Command {
    Command::ThreadPin {
        command_id: new_id(),
        thread_id: thread,
        order_key,
    }
}

pub fn reorder_pin(thread: ThreadId, order_key: String) -> Command {
    Command::ThreadPinReorder {
        command_id: new_id(),
        thread_id: thread,
        order_key,
    }
}

pub fn reorder_active(thread: ThreadId, order_key: String) -> Command {
    Command::ThreadActiveReorder {
        command_id: new_id(),
        thread_id: thread,
        order_key,
    }
}

pub fn unpin_thread(thread: ThreadId) -> Command {
    Command::ThreadUnpin {
        command_id: new_id(),
        thread_id: thread,
    }
}

/// Records that the user saw `thread`. `search_query` is the palette query
/// that picked it, when it opened from search.
pub fn visit(
    thread: ThreadId,
    visited_at: String,
    opened: bool,
    search_query: Option<String>,
) -> Command {
    Command::ThreadVisit {
        command_id: new_id(),
        thread_id: thread,
        visited_at,
        opened,
        search_query,
    }
}

pub fn mark_unread(thread: ThreadId) -> Command {
    Command::ThreadMarkUnread {
        command_id: new_id(),
        thread_id: thread,
    }
}

pub fn settle_thread(thread: ThreadId) -> Command {
    Command::ThreadSettle {
        command_id: new_id(),
        thread_id: thread,
    }
}

pub fn unsettle_thread(thread: ThreadId) -> Command {
    Command::ThreadUnsettle {
        command_id: new_id(),
        thread_id: thread,
        reason: tern_protocol::command::UnsettleReason::User,
        restore_unsettled_at: None,
    }
}

/// Brings a settled thread back as undoing its settle does: at the active
/// anchor `unsettled_at` it had, or none, instead of at the top.
pub fn restore_unsettled(thread: ThreadId, unsettled_at: Option<String>) -> Command {
    Command::ThreadUnsettle {
        command_id: new_id(),
        thread_id: thread,
        reason: tern_protocol::command::UnsettleReason::User,
        restore_unsettled_at: Some(unsettled_at),
    }
}

pub fn snooze_thread(thread: ThreadId, until: String) -> Command {
    Command::ThreadSnooze {
        command_id: new_id(),
        thread_id: thread,
        snoozed_until: until,
    }
}

pub fn wake_thread(thread: ThreadId) -> Command {
    Command::ThreadUnsnooze {
        command_id: new_id(),
        thread_id: thread,
        reason: tern_protocol::command::UnsettleReason::User,
    }
}

pub fn unarchive_thread(thread: ThreadId) -> Command {
    Command::ThreadUnarchive {
        command_id: new_id(),
        thread_id: thread,
    }
}

pub fn delete_thread(thread: ThreadId) -> Command {
    Command::ThreadDelete {
        command_id: new_id(),
        thread_id: thread,
    }
}

fn new_id() -> CommandId {
    CommandId(Uuid::new_v4().to_string())
}

/// The command that moves a thread to `model`, or `None` when it is on it.
pub fn set_model(
    thread: ThreadId,
    current: &ModelSelection,
    model: ModelSelection,
) -> Option<Command> {
    (current != &model).then(|| Command::ThreadModelSet {
        command_id: new_id(),
        thread_id: thread,
        model_selection: model,
    })
}

/// The command that sets a thread's runtime mode, or `None` when it is in it.
pub fn set_runtime_mode(thread: ThreadId, current: &str, mode: &str) -> Option<Command> {
    (current != mode).then(|| Command::ThreadRuntimeModeSet {
        command_id: new_id(),
        thread_id: thread,
        runtime_mode: mode.to_owned(),
    })
}

/// The command that sets a thread's interaction mode, or `None` when it is in it.
pub fn set_interaction_mode(thread: ThreadId, current: &str, mode: &str) -> Option<Command> {
    (current != mode).then(|| Command::ThreadInteractionModeSet {
        command_id: new_id(),
        thread_id: thread,
        interaction_mode: mode.to_owned(),
    })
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

/// The command that forks `source` at the end of `run` into a new thread, and
/// that thread's id. The new thread is titled after the source, as the web
/// client does.
pub fn fork_thread(source: ThreadId, run: RunId, title: &str) -> (ThreadId, Command) {
    let target = ThreadId(Uuid::new_v4().to_string());
    let title = title.trim();
    let command = Command::ThreadFork {
        command_id: new_id(),
        created_by: CreatedBy::User,
        creation_source: CreationSource::Web,
        source_thread_id: source,
        target_thread_id: target.clone(),
        source_point: ForkPoint::Run { run_id: run },
        title: (!title.is_empty()).then(|| format!("{title} fork")),
    };
    (target, command)
}

/// The command that lets a held queue go on.
pub fn resume_queue(thread: ThreadId) -> Command {
    Command::QueueResume {
        command_id: new_id(),
        thread_id: thread,
    }
}

/// The command that changes a queued message's text to `text`, or `None` when
/// it is the same, or blank with nothing attached to send instead. The text
/// goes as typed, as a new message's does.
pub fn edit_queued(
    thread: ThreadId,
    message: &crate::QueuedMessage<'_>,
    text: &str,
) -> Option<Command> {
    if text == message.text || (text.trim().is_empty() && message.attachments.is_empty()) {
        return None;
    }
    Some(Command::QueuedRunEdit {
        command_id: new_id(),
        thread_id: thread,
        run_id: message.run.clone(),
        text: text.to_owned(),
    })
}

/// The command that sends a queued message into the run under way, or `None`
/// when that run cannot take it.
pub fn steer_queued(thread: ThreadId, message: &crate::QueuedMessage<'_>) -> Option<Command> {
    let target = message.steer_into?;
    Some(Command::QueuedMessagePromoteToSteer {
        command_id: new_id(),
        thread_id: thread,
        queued_run_id: message.run.clone(),
        target_run_id: target.clone(),
    })
}

/// The command that drops a queued message before its run starts.
pub fn cancel_queued(thread: ThreadId, run: RunId) -> Command {
    Command::QueuedRunCancel {
        command_id: new_id(),
        thread_id: thread,
        run_id: run,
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
    use crate::dispatch::DispatchMode::{Auto, Queue, Steer};

    fn thread() -> ThreadId {
        ThreadId("thread".into())
    }

    #[test]
    fn a_rename_needs_a_new_title() {
        assert_eq!(rename_thread(thread(), "Old", "  "), None);
        assert_eq!(rename_thread(thread(), "Old", " Old "), None);
        let Some(Command::ThreadRename { title, .. }) = rename_thread(thread(), "Old", "  New  ")
        else {
            panic!("expected a rename");
        };
        assert_eq!(title, "New");
    }

    #[test]
    fn a_setting_already_in_place_is_not_sent() {
        assert_eq!(set_runtime_mode(thread(), "auto", "auto"), None);
        assert!(set_runtime_mode(thread(), "auto", "full-access").is_some());
        assert_eq!(set_interaction_mode(thread(), "plan", "plan"), None);
        let model = |name: &str| {
            ModelSelection(serde_json::json!({ "instanceId": "codex", "model": name }))
        };
        assert_eq!(set_model(thread(), &model("a"), model("a")), None);
        assert!(set_model(thread(), &model("a"), model("b")).is_some());
    }

    #[test]
    fn a_fork_is_titled_after_its_source() {
        let title = |source: &str| match fork_thread(thread(), RunId("run".into()), source).1 {
            Command::ThreadFork { title, .. } => title,
            other => panic!("expected a fork, got {other:?}"),
        };
        assert_eq!(title(" Fix login "), Some("Fix login fork".into()));
        assert_eq!(title("  "), None);
    }

    #[test]
    fn a_fork_goes_to_the_thread_it_names() {
        let (target, command) = fork_thread(thread(), RunId("run".into()), "T");
        let Command::ThreadFork {
            target_thread_id, ..
        } = command
        else {
            panic!("expected a fork");
        };
        assert_eq!(target, target_thread_id);
        assert_ne!(target, thread());
    }

    #[test]
    fn an_edit_needs_new_text_or_something_attached() {
        let run = RunId("run".into());
        let image = crate::SentAttachment {
            id: "a",
            name: "a.png",
            image: true,
        };
        let queued = |attached: bool| crate::QueuedMessage {
            run: &run,
            text: "old",
            attachments: if attached { vec![image] } else { Vec::new() },
            steer_into: None,
        };
        assert_eq!(edit_queued(thread(), &queued(false), "old"), None);
        assert_eq!(edit_queued(thread(), &queued(false), " \n "), None);
        assert!(edit_queued(thread(), &queued(true), "").is_some());
        let Some(Command::QueuedRunEdit { text, .. }) =
            edit_queued(thread(), &queued(false), " new\n")
        else {
            panic!("expected an edit");
        };
        assert_eq!(text, " new\n");
    }

    #[test]
    fn blank_text_is_not_sent() {
        assert_eq!(send_message(thread(), "", false, Auto), None);
        assert_eq!(send_message(thread(), " \n\t ", false, Auto), None);
    }

    #[test]
    fn images_need_no_text() {
        assert!(send_message(thread(), "", true, Auto).is_some());
    }

    #[test]
    fn text_goes_as_typed() {
        let Some(Command::MessageDispatch { text, .. }) =
            send_message(thread(), "\n  hi  \n", false, Auto)
        else {
            panic!("expected a message");
        };
        assert_eq!(text, "\n  hi  \n");
    }

    #[test]
    fn a_queued_message_waits_for_the_run_and_a_steer_joins_it() {
        let modes = |mode| match send_message(thread(), "hi", false, mode) {
            Some(Command::MessageDispatch {
                dispatch_mode,
                delivery_intent,
                ..
            }) => (dispatch_mode, delivery_intent),
            other => panic!("expected a message, got {other:?}"),
        };
        assert_eq!(modes(Queue), (DispatchMode::QueueAfterActive, None));
        assert_eq!(
            modes(Steer),
            (DispatchMode::StartImmediately, Some(DeliveryIntent::Steer))
        );
        assert_eq!(
            modes(Auto),
            (DispatchMode::StartImmediately, Some(DeliveryIntent::Auto))
        );
    }

    #[test]
    fn resuming_a_run_sends_no_text_and_starts_now() {
        let run = RunId("r1".into());
        match continue_run(thread(), run.clone()) {
            Command::MessageDispatch {
                text,
                dispatch_mode,
                manual_continuation_of_run_id,
                ..
            } => {
                assert_eq!(text, "");
                assert_eq!(dispatch_mode, DispatchMode::StartImmediately);
                assert_eq!(manual_continuation_of_run_id, Some(run));
            }
            other => panic!("expected a message, got {other:?}"),
        }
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
        let (first_command, first_message) = ids(send_message(thread(), "hi", false, Auto));
        let (second_command, second_message) = ids(send_message(thread(), "hi", false, Auto));
        assert_ne!(first_command, second_command);
        assert_ne!(first_message, second_message);
    }
}
