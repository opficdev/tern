//! Committing a folder's changes, pushing them and opening a pull request,
//! as one action the server runs step by step.
//!
//! Ported from `GitRunStackedAction*` and `GitActionProgressEvent` in
//! `upstream/packages/contracts/src/git.ts`. Only the fields tern reads or
//! sends are here.

use serde::{Deserialize, Serialize};

use crate::ids::{ProjectId, ThreadId};

/// Takes a [`RunStackedActionInput`] and streams [`ActionProgressEvent`]s
/// until the action finishes or fails.
pub const GIT_RUN_STACKED_ACTION: &str = "git.runStackedAction";

/// The steps an action takes, each only when there is something to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StackedAction {
    Commit,
    Push,
    /// Pushes first when the branch has commits its remote does not.
    CreatePr,
    CommitPush,
    CommitPushPr,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunStackedActionInput {
    /// Names the action in its progress events.
    pub action_id: String,
    pub cwd: String,
    pub action: StackedAction,
    /// The server writes one when it is left out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit_message: Option<String>,
    /// Commits on a new branch named from the commit, rather than on the
    /// branch checked out.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub feature_branch: bool,
    /// The thread the work belongs to, which a pull request it creates links
    /// to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<ProjectId>,
}

/// A step of an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionPhase {
    Branch,
    Commit,
    Push,
    Pr,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ActionProgressEvent {
    #[serde(rename_all = "camelCase")]
    ActionStarted { action_id: String },
    #[serde(rename_all = "camelCase")]
    PhaseStarted {
        action_id: String,
        phase: ActionPhase,
    },
    /// A Git hook, such as `pre-commit`, started.
    #[serde(rename_all = "camelCase")]
    HookStarted {
        action_id: String,
        hook_name: String,
    },
    /// A line a hook or Git printed.
    #[serde(rename_all = "camelCase")]
    HookOutput { action_id: String, text: String },
    #[serde(rename_all = "camelCase")]
    HookFinished { action_id: String },
    #[serde(rename_all = "camelCase")]
    ActionFinished {
        action_id: String,
        result: RunStackedActionResult,
    },
    #[serde(rename_all = "camelCase")]
    ActionFailed { action_id: String, message: String },
    /// A kind a newer server added.
    #[serde(other)]
    Other,
}

impl ActionProgressEvent {
    /// The action the event is about, unless the server added its kind
    /// after tern.
    pub fn action_id(&self) -> Option<&str> {
        match self {
            ActionProgressEvent::ActionStarted { action_id }
            | ActionProgressEvent::PhaseStarted { action_id, .. }
            | ActionProgressEvent::HookStarted { action_id, .. }
            | ActionProgressEvent::HookOutput { action_id, .. }
            | ActionProgressEvent::HookFinished { action_id }
            | ActionProgressEvent::ActionFinished { action_id, .. }
            | ActionProgressEvent::ActionFailed { action_id, .. } => Some(action_id),
            ActionProgressEvent::Other => None,
        }
    }
}

/// What each step of an action did.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunStackedActionResult {
    pub branch: BranchStep,
    pub commit: CommitStep,
    pub push: PushStep,
    pub pr: PrStep,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BranchStep {
    pub status: StepStatus,
    /// The branch it created.
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommitStep {
    pub status: StepStatus,
    #[serde(default)]
    pub commit_sha: Option<String>,
    #[serde(default)]
    pub subject: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PushStep {
    pub status: StepStatus,
    /// The remote branch it pushed to, such as `origin/feature`.
    #[serde(default)]
    pub upstream_branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrStep {
    pub status: StepStatus,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub number: Option<u64>,
}

/// How a step ended. Each step uses some of these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    Created,
    Pushed,
    /// A pull request was open for the branch already.
    OpenedExisting,
    SkippedNoChanges,
    SkippedUpToDate,
    SkippedNotRequested,
    /// A status a newer server added.
    #[serde(other)]
    Other,
}
