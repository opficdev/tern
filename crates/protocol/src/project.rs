//! Changes to the projects a server keeps.
//!
//! Ported from `ProjectMutation` in `upstream/packages/contracts/src/project.ts`.
//! Only the mutations and fields tern sends are here.

use serde::{Deserialize, Serialize};

use crate::ids::{CommandId, ProjectId};

/// Takes a [`ReadFileInput`] and returns a [`ReadFileResult`].
pub const READ_FILE: &str = "projects.readFile";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadFileInput {
    /// The folder a relative path is read from.
    pub cwd: String,
    /// A path relative to `cwd`, or an absolute path on the server.
    pub relative_path: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReadFileResult {
    pub relative_path: String,
    pub contents: String,
    /// Whether the server cut the contents short.
    pub truncated: bool,
}

/// Takes a [`ProjectMutation`]. tern reads nothing from the reply: the change
/// arrives on the shell stream.
pub const PROJECTS_MUTATE: &str = "projects.mutate";

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum ProjectMutation {
    #[serde(rename = "project.create", rename_all = "camelCase")]
    Create {
        command_id: CommandId,
        project_id: ProjectId,
        title: String,
        /// The folder the project works in, as an absolute path on the server.
        workspace_root: String,
    },
    #[serde(rename = "project.update", rename_all = "camelCase")]
    Rename {
        command_id: CommandId,
        project_id: ProjectId,
        title: String,
    },
    /// Removes the project from the server. Its folder stays on disk.
    #[serde(rename = "project.delete", rename_all = "camelCase")]
    Delete {
        command_id: CommandId,
        project_id: ProjectId,
        /// Remove it even while it has threads, which go with it.
        force: bool,
    },
}
