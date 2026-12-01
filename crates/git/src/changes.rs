//! What a thread's runs changed in its files, by turn, and which changes
//! the Changes panel shows.
//!
//! Ported from `deriveThreadCheckpointSummaries` in
//! `upstream/packages/client-runtime/src/state/threadCheckpoints.ts` and the
//! turn scope of `upstream/apps/web/src/components/DiffPanel.tsx`. A turn is
//! a run that ended with a checkpoint; its turn count is the run's ordinal.

use std::collections::HashMap;

use tern_protocol::ids::{RunId, TurnItemId};
use tern_protocol::thread::{Checkpoint, ProjectedTurnItem, TurnItemContent, TurnItemVisibility};

/// What one turn changed, across the thread's folder and the repositories
/// it reaches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TurnChanges {
    pub run_id: RunId,
    pub turn_count: u64,
    pub files: u64,
    pub additions: u64,
    pub deletions: u64,
}

/// The thread's turns, latest first.
pub fn turns(checkpoints: &[Checkpoint]) -> Vec<TurnChanges> {
    let mut turns: Vec<TurnChanges> = Vec::new();
    let mut by_run: HashMap<&RunId, usize> = HashMap::new();
    for checkpoint in checkpoints {
        let (Some(run), Some(turn_count)) = (&checkpoint.run_id, checkpoint.app_run_ordinal) else {
            continue;
        };
        let (files, additions, deletions) = match checkpoint.files_total {
            Some(total) => (total.count, total.additions, total.deletions),
            None => checkpoint.files.iter().fold((0, 0, 0), |sum, file| {
                (sum.0 + 1, sum.1 + file.additions, sum.2 + file.deletions)
            }),
        };
        // A repository the turn reached has a checkpoint of its own for the run.
        let index = *by_run.entry(run).or_insert_with(|| {
            turns.push(TurnChanges {
                run_id: run.clone(),
                turn_count,
                files: 0,
                additions: 0,
                deletions: 0,
            });
            turns.len() - 1
        });
        let turn = &mut turns[index];
        turn.files += files;
        turn.additions += additions;
        turn.deletions += deletions;
    }
    turns.sort_by_key(|turn| std::cmp::Reverse(turn.turn_count));
    turns
}

/// Which changes the panel shows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Scope {
    /// Everything the thread's runs changed.
    #[default]
    Thread,
    /// What one turn changed, by its turn count.
    Turn(u64),
}

impl Scope {
    /// The scope to show of `turns`, latest first: this one, or the latest
    /// turn when its turn is gone, as after a rewind.
    pub fn resolve(self, turns: &[TurnChanges]) -> Scope {
        match self {
            Scope::Turn(count) if !turns.iter().any(|turn| turn.turn_count == count) => turns
                .first()
                .map_or(Scope::Thread, |latest| Scope::Turn(latest.turn_count)),
            scope => scope,
        }
    }

    /// The range of turn counts whose changes this scope holds, as
    /// `orchestration.getTurnDiff` takes it, or `None` when there is nothing
    /// to diff yet.
    pub fn range(self, turns: &[TurnChanges]) -> Option<(u64, u64)> {
        match self.resolve(turns) {
            Scope::Thread => {
                let latest = turns.first()?.turn_count;
                (latest > 0).then_some((0, latest))
            }
            Scope::Turn(count) => Some((count.saturating_sub(1), count)),
        }
    }
}

/// The turns that changed files, by the last item of the conversation their
/// run shows, where a summary of the changes follows.
pub fn after_items<'a>(
    items: &'a [ProjectedTurnItem],
    turns: &[TurnChanges],
) -> HashMap<&'a TurnItemId, TurnChanges> {
    let mut last: HashMap<&RunId, &TurnItemId> = HashMap::new();
    for row in items {
        // Inherited history belongs to the source thread's runs.
        if row.visibility == TurnItemVisibility::Inherited
            || matches!(row.item.content, TurnItemContent::Checkpoint)
        {
            continue;
        }
        if let Some(run) = &row.item.run_id {
            last.insert(run, &row.item.id);
        }
    }
    turns
        .iter()
        .filter(|turn| turn.files > 0)
        .filter_map(|turn| Some((*last.get(&turn.run_id)?, turn.clone())))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::rpc::{ServerMessage, decode_frame};
    use tern_protocol::thread::{
        CheckpointFile, CheckpointFileTotals, CheckpointStatus, ThreadProjection, ThreadStreamItem,
    };

    fn checkpoint(run: Option<&str>, turn: Option<u64>, files: &[(u64, u64)]) -> Checkpoint {
        Checkpoint {
            id: format!("{run:?}-{turn:?}"),
            scope_id: "root".into(),
            run_id: run.map(|run| RunId(run.into())),
            ordinal_within_scope: turn.unwrap_or(0),
            app_run_ordinal: turn,
            status: CheckpointStatus::Ready,
            files: files
                .iter()
                .enumerate()
                .map(|(index, (additions, deletions))| CheckpointFile {
                    path: format!("file{index}"),
                    additions: *additions,
                    deletions: *deletions,
                })
                .collect(),
            files_total: None,
        }
    }

    fn turn(run: &str, turn_count: u64, counts: (u64, u64, u64)) -> TurnChanges {
        TurnChanges {
            run_id: RunId(run.into()),
            turn_count,
            files: counts.0,
            additions: counts.1,
            deletions: counts.2,
        }
    }

    #[test]
    fn turns_come_latest_first_with_their_totals() {
        let mut cut_short = checkpoint(Some("b"), Some(2), &[(1, 1)]);
        cut_short.files_total = Some(CheckpointFileTotals {
            count: 40,
            additions: 300,
            deletions: 20,
        });
        let mut repository = checkpoint(Some("a"), Some(1), &[(5, 0)]);
        repository.scope_id = "repository".into();
        let checkpoints = [
            // The snapshot before the first run is no turn.
            checkpoint(None, None, &[]),
            checkpoint(Some("a"), Some(1), &[(3, 1), (2, 0)]),
            cut_short,
            repository,
            checkpoint(Some("c"), Some(3), &[]),
        ];
        assert_eq!(
            turns(&checkpoints),
            [
                turn("c", 3, (0, 0, 0)),
                turn("b", 2, (40, 300, 20)),
                turn("a", 1, (3, 10, 1)),
            ]
        );
    }

    #[test]
    fn a_turn_shows_its_own_run_and_the_thread_shows_them_all() {
        let turns = [turn("c", 3, (1, 1, 0)), turn("a", 1, (1, 1, 0))];
        assert_eq!(Scope::Thread.range(&turns), Some((0, 3)));
        assert_eq!(Scope::Turn(1).range(&turns), Some((0, 1)));
        assert_eq!(Scope::Turn(3).range(&turns), Some((2, 3)));
    }

    #[test]
    fn a_turn_that_is_gone_falls_back_to_the_latest() {
        let turns = [turn("c", 3, (1, 1, 0)), turn("a", 1, (1, 1, 0))];
        assert_eq!(Scope::Turn(2).resolve(&turns), Scope::Turn(3));
        assert_eq!(Scope::Turn(2).range(&turns), Some((2, 3)));
        assert_eq!(Scope::Turn(1).resolve(&turns), Scope::Turn(1));
        assert_eq!(Scope::Thread.resolve(&turns), Scope::Thread);
    }

    #[test]
    fn nothing_to_diff_before_the_first_turn() {
        assert_eq!(Scope::Thread.range(&[]), None);
        assert_eq!(Scope::Turn(4).resolve(&[]), Scope::Thread);
        assert_eq!(Scope::Turn(4).range(&[]), None);
    }

    /// The recorded showcase thread: one completed run.
    fn recorded() -> ThreadProjection {
        let mut thread = tern_conversation::Thread::default();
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

    #[test]
    fn a_summary_follows_the_last_item_of_a_run_that_changed_files() {
        let projection = recorded();
        let items = &projection.visible_turn_items;
        let run = items
            .iter()
            .find_map(|row| row.item.run_id.clone())
            .unwrap();
        let last = items
            .iter()
            .rfind(|row| {
                row.item.run_id.as_ref() == Some(&run)
                    && !matches!(row.item.content, TurnItemContent::Checkpoint)
            })
            .unwrap();
        let changed = turn(&run.0, 1, (2, 5, 1));
        let after = after_items(items, std::slice::from_ref(&changed));
        assert_eq!(after.len(), 1);
        assert_eq!(after.get(&last.item.id), Some(&changed));
        // A run that changed nothing, or one not on screen, has none.
        let unchanged = turn(&run.0, 1, (0, 0, 0));
        assert!(after_items(items, &[unchanged]).is_empty());
        assert!(after_items(items, &[turn("elsewhere", 2, (1, 1, 1))]).is_empty());
    }
}
