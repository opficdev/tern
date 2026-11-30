//! Searching threads by what was said in them.
//!
//! Ported from `upstream/packages/contracts/src/threadSearch.ts` and
//! `OrchestrationV2SearchThreadsInput` in `orchestrationV2.ts`.

use serde::{Deserialize, Serialize};

use crate::ids::{MessageId, ProjectId, ThreadId};

/// Takes a [`SearchThreadsInput`] and returns a [`SearchThreadsResult`].
pub const SEARCH_THREADS: &str = "orchestration.searchThreads";

/// The longest query the server takes, in characters.
pub const QUERY_MAX_LENGTH: usize = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SearchThreadsInput {
    /// Trimmed, two to [`QUERY_MAX_LENGTH`] characters.
    pub query: String,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct SearchThreadsResult {
    pub matches: Vec<ThreadSearchMatch>,
}

/// A thread with a message that matches, best first.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSearchMatch {
    pub thread_id: ThreadId,
    pub project_id: ProjectId,
    /// Where in the message the words are, at most 240 characters.
    pub snippet: String,
    #[serde(default)]
    pub message_id: Option<MessageId>,
}
