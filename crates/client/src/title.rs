//! Asking the server for a new thread title, and reading how it went.
//!
//! Ported from `armTitleRegeneration` and `waitForTitleRegenerationOutcome`
//! in `upstream/packages/client-runtime/src/state/threadCommands.ts`.

use tern_protocol::command::Command;
use tern_protocol::ids::{CommandId, ThreadId};
use tern_protocol::shell::{ThreadShell, TitleRegenerationStatus};
use uuid::Uuid;

/// The command that asks for a new title for `thread`, and its id, which the
/// outcome carries.
pub fn regenerate(thread: ThreadId) -> (CommandId, Command) {
    let id = CommandId(Uuid::new_v4().to_string());
    let command = Command::ThreadRegenerateTitle {
        command_id: id.clone(),
        thread_id: thread,
        regenerate_title: true,
    };
    (id, command)
}

/// How the title generation `request` asked for ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    Renamed,
    /// The title already fit, so the server kept it.
    Kept,
    /// Why it failed.
    Failed(String),
}

/// How `request` ended on `thread`, or `None` while it is under way.
pub fn outcome(thread: &ThreadShell, request: &CommandId) -> Option<Outcome> {
    let last = thread
        .last_title_regeneration
        .as_ref()
        .filter(|last| &last.request_id == request)?;
    Some(match last.status {
        TitleRegenerationStatus::Renamed => Outcome::Renamed,
        TitleRegenerationStatus::Unchanged => Outcome::Kept,
        TitleRegenerationStatus::Failed | TitleRegenerationStatus::Unknown => Outcome::Failed(
            last.message
                .clone()
                .unwrap_or_else(|| "Title generation failed.".to_owned()),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::shell::LastTitleRegeneration;

    fn thread() -> ThreadShell {
        let mut shell = crate::Shell::default();
        include_str!("../../protocol/tests/fixtures/shell-stream.jsonl")
            .lines()
            .flat_map(|frame| tern_protocol::rpc::decode_frame(frame).unwrap())
            .flat_map(|message| match message {
                tern_protocol::rpc::ServerMessage::Chunk { values, .. } => values,
                other => panic!("expected only chunks, got {other:?}"),
            })
            .take(1)
            .for_each(|value| {
                shell.apply(serde_json::from_value(value).unwrap());
            });
        shell.threads.remove(0)
    }

    fn ended(status: TitleRegenerationStatus, message: Option<&str>) -> ThreadShell {
        let mut row = thread();
        row.last_title_regeneration = Some(LastTitleRegeneration {
            request_id: CommandId("mine".into()),
            status,
            message: message.map(str::to_owned),
        });
        row
    }

    #[test]
    fn reads_the_outcome_of_its_own_request_only() {
        let mine = CommandId("mine".into());
        let row = ended(TitleRegenerationStatus::Renamed, None);
        assert_eq!(outcome(&row, &mine), Some(Outcome::Renamed));
        // An earlier request's outcome means this one is still under way.
        assert_eq!(outcome(&row, &CommandId("later".into())), None);
        assert_eq!(outcome(&thread(), &mine), None);
    }

    #[test]
    fn a_kept_title_and_a_failure_say_so() {
        let mine = CommandId("mine".into());
        let row = ended(TitleRegenerationStatus::Unchanged, None);
        assert_eq!(outcome(&row, &mine), Some(Outcome::Kept));
        let row = ended(TitleRegenerationStatus::Failed, Some("No model"));
        assert_eq!(
            outcome(&row, &mine),
            Some(Outcome::Failed("No model".into()))
        );
        let row = ended(TitleRegenerationStatus::Failed, None);
        assert_eq!(
            outcome(&row, &mine),
            Some(Outcome::Failed("Title generation failed.".into()))
        );
    }
}
