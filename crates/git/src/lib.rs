//! Git, GPUI-free: where a new thread works and on which branch, what a
//! thread's runs changed, Git patches, committing, pushing and opening a pull
//! request, a thread's pull request, and the stashes of its folder.

pub mod branches;
pub mod changes;
pub mod diff;
pub mod git_actions;
pub mod pull_request;
pub mod stash;
