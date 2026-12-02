//! When the thread's agent may have changed the files of its folder, as
//! upstream's `deriveWorkspaceMutationId`
//! (`upstream/packages/client-runtime/src/state/threadDetail.ts`) tells the
//! file views to read them again. File changes say so, and commands and
//! tools count too, as they can change files without saying which.

use tern_protocol::thread::{ThreadProjection, TurnItemContent, TurnItemStatus};

/// A key that changes each time a step that may change files finishes, or
/// a checkpoint is taken. `None` while there has been neither.
pub fn key(projection: &ThreadProjection) -> Option<String> {
    let step = projection
        .visible_turn_items
        .iter()
        .rev()
        .map(|row| &row.item)
        .find(|item| {
            matches!(
                item.content,
                TurnItemContent::CommandExecution { .. }
                    | TurnItemContent::FileChange { .. }
                    | TurnItemContent::DynamicTool { .. }
            ) && !matches!(
                item.status,
                TurnItemStatus::Pending | TurnItemStatus::Running | TurnItemStatus::Waiting
            )
        })
        .map(|item| item.id.as_str());
    let checkpoint = projection
        .checkpoints
        .last()
        .map(|checkpoint| format!("{}:{:?}", checkpoint.id, checkpoint.status));
    if step.is_none() && checkpoint.is_none() {
        return None;
    }
    Some(format!(
        "{}\u{0}{}",
        step.unwrap_or_default(),
        checkpoint.unwrap_or_default()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Thread;
    use tern_protocol::rpc::{ServerMessage, decode_frame};
    use tern_protocol::thread::ThreadStreamItem;

    /// The recorded `showcase` turn after it ended: a file change and a
    /// command among its steps, and a checkpoint after it.
    fn recorded() -> ThreadProjection {
        let mut thread = Thread::default();
        include_str!("../../protocol/tests/fixtures/thread-stream.jsonl")
            .lines()
            .flat_map(|frame| decode_frame(frame).unwrap())
            .flat_map(|message| match message {
                ServerMessage::Chunk { values, .. } => values,
                other => panic!("expected only chunks, got {other:?}"),
            })
            .map(|value| serde_json::from_value::<ThreadStreamItem>(value).unwrap())
            .for_each(|item| {
                thread.apply(item);
            });
        thread.projection.unwrap()
    }

    fn last_changing_step(projection: &ThreadProjection) -> usize {
        projection
            .visible_turn_items
            .iter()
            .rposition(|row| {
                matches!(
                    row.item.content,
                    TurnItemContent::CommandExecution { .. } | TurnItemContent::FileChange { .. }
                )
            })
            .unwrap()
    }

    #[test]
    fn changes_when_a_step_that_may_change_files_finishes() {
        let mut projection = recorded();
        let done = key(&projection).unwrap();

        // While the last such step runs, the one before it is the key's.
        let last = last_changing_step(&projection);
        projection.visible_turn_items[last].item.status = TurnItemStatus::Running;
        let running = key(&projection).unwrap();
        assert_ne!(running, done);

        // It finishing changes the key back.
        projection.visible_turn_items[last].item.status = TurnItemStatus::Failed;
        assert_eq!(key(&projection).unwrap(), done);

        // Steps that cannot change files leave it alone.
        projection.visible_turn_items.truncate(last + 1);
        assert_eq!(key(&projection).unwrap(), done);
    }

    #[test]
    fn a_new_checkpoint_changes_it_and_a_thread_with_neither_has_none() {
        let mut projection = recorded();
        let before = key(&projection);
        let mut checkpoint = projection.checkpoints.last().unwrap().clone();
        checkpoint.id = "another".into();
        projection.checkpoints.push(checkpoint);
        assert_ne!(key(&projection), before);

        projection.checkpoints.clear();
        projection.visible_turn_items.retain(|row| {
            !matches!(
                row.item.content,
                TurnItemContent::CommandExecution { .. }
                    | TurnItemContent::FileChange { .. }
                    | TurnItemContent::DynamicTool { .. }
            )
        });
        assert_eq!(key(&projection), None);
    }
}
