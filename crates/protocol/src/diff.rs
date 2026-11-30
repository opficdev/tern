//! What a thread's runs changed in its files, as Git patches.
//!
//! Ported from `upstream/packages/contracts/src/checkpointDiff.ts`. The server
//! diffs the checkpoints taken after two runs, so a range of turn counts
//! names the runs whose changes it holds.

use serde::{Deserialize, Serialize};

use crate::ids::ThreadId;

/// Takes a [`GetTurnDiffInput`] and returns a [`TurnDiff`]. The whole
/// thread's changes are the range from turn count 0, which upstream's
/// `orchestration.getFullThreadDiff` asks for the same way.
pub const GET_TURN_DIFF: &str = "orchestration.getTurnDiff";

/// Ends a patch the server cut off at its size limit.
pub const TRUNCATED_MARKER: &str = "\n\n[truncated]";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GetTurnDiffInput {
    pub thread_id: ThreadId,
    /// The turn count before the first run of the range.
    pub from_turn_count: u64,
    /// The turn count after its last run, at least `from_turn_count`.
    pub to_turn_count: u64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnDiff {
    /// The thread folder's own patch, empty when it is not a Git repository.
    pub diff: String,
    /// Tracked repositories that changed in the range.
    #[serde(default)]
    pub repositories: Vec<RepositoryDiff>,
}

/// One tracked repository's patch in a thread that reaches several.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryDiff {
    pub name: String,
    /// The repository folder from the thread's folder, `/`-separated. It may
    /// start with `../`.
    pub relative_path: String,
    /// Paths are relative to the repository, as Git prints them.
    pub diff: String,
}
