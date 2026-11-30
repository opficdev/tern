//! A project's branches: listing them, switching to one, and creating one.
//!
//! Ported from `VcsRef`, `VcsListRefs*`, `VcsSwitchRef*` and `VcsCreateRef*`
//! in `upstream/packages/contracts/src/git.ts`. Only the fields tern reads or
//! sends are here.

use serde::{Deserialize, Serialize};

/// Takes a [`ListRefsInput`] and returns a [`ListRefsResult`].
pub const VCS_LIST_REFS: &str = "vcs.listRefs";
/// Checks a branch out. Takes a [`SwitchRefInput`] and returns a
/// [`SwitchRefResult`].
pub const VCS_SWITCH_REF: &str = "vcs.switchRef";
/// Takes a [`CreateRefInput`] and returns a [`CreateRefResult`].
pub const VCS_CREATE_REF: &str = "vcs.createRef";

/// The most refs one listing returns.
pub const LIST_REFS_MAX_LIMIT: u32 = 200;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListRefsInput {
    pub cwd: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListRefsResult {
    pub refs: Vec<VcsRef>,
    /// False for a folder that is not in a repository, which lists no refs.
    pub is_repo: bool,
    /// How many refs there are, past those listed.
    #[serde(default)]
    pub total_count: u32,
}

/// A branch, local or on a remote.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VcsRef {
    /// Such as `main`, or `origin/main` for a remote branch.
    pub name: String,
    #[serde(default)]
    pub is_remote: bool,
    /// The remote a remote branch is on, such as `origin`.
    #[serde(default)]
    pub remote_name: Option<String>,
    /// Whether it is checked out in the folder listed.
    pub current: bool,
    /// Whether it is the repository's default branch.
    pub is_default: bool,
    /// The checkout it is checked out in, if any.
    pub worktree_path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchRefInput {
    pub cwd: String,
    pub ref_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SwitchRefResult {
    /// The branch checked out now. A remote branch checks out as a local one.
    pub ref_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateRefInput {
    pub cwd: String,
    pub ref_name: String,
    /// Check the new branch out, too.
    pub switch_ref: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateRefResult {
    pub ref_name: String,
}
