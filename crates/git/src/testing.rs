//! Fakes of a thread's changes, for tests and examples that run without a
//! server. Behind the `testing` feature.
//!
//! The patches were recorded with `git diff` in a scratch repository,
//! between three commits that stand for the checkpoints before a thread's
//! first turn and after each of its two turns.

use tern_protocol::diff::TurnDiff;
use tern_protocol::ids::RunId;

use crate::changes::TurnChanges;

/// A thread's two turns, latest first, as the recorded patches count them.
pub fn turns() -> Vec<TurnChanges> {
    vec![
        TurnChanges {
            run_id: RunId("run-2".into()),
            turn_count: 2,
            files: 3,
            additions: 3,
            deletions: 1,
        },
        TurnChanges {
            run_id: RunId("run-1".into()),
            turn_count: 1,
            files: 3,
            additions: 18,
            deletions: 2,
        },
    ]
}

/// What the server sends for the changes between two turn counts of
/// [`turns`], or `None` for a range it holds no patch of.
pub fn turn_diff(range: (u64, u64)) -> Option<TurnDiff> {
    let diff = match range {
        (0, 1) => include_str!("testing/turn-1.patch"),
        (1, 2) => include_str!("testing/turn-2.patch"),
        (0, 2) => include_str!("testing/thread.patch"),
        _ => return None,
    };
    Some(TurnDiff {
        diff: diff.to_owned(),
        repositories: Vec::new(),
    })
}
