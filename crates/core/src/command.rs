//! Builds the commands the UI sends.
//!
//! Ported from `dispatchThreadMessage` in
//! `upstream/packages/client-runtime/src/operations/commands.ts`.

use std::collections::BTreeMap;

use tern_protocol::command::{
    Command, CreatedBy, CreationSource, DispatchMode, ForkPoint, UserInputAnswer,
};
use tern_protocol::ids::{CommandId, MessageId, RunId, RuntimeRequestId, ThreadId};
use tern_protocol::thread::ApprovalDecision;
use uuid::Uuid;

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

pub fn delete_thread(thread: ThreadId) -> Command {
    Command::ThreadDelete {
        command_id: new_id(),
        thread_id: thread,
    }
}

/// A new command's id.
pub fn new_id() -> CommandId {
    CommandId(Uuid::new_v4().to_string())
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
}
