//! Changes to the projects a server keeps.
//!
//! Ported from `ProjectMutation` in `upstream/packages/contracts/src/project.ts`.
//! Only the mutations and fields tern sends are here.

use serde::Serialize;

use crate::ids::{CommandId, ProjectId};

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
