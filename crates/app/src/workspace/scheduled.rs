//! The active server's scheduled tasks, as the settings page reaches them.

use super::*;
use tern_protocol::scheduled_task::ScheduledTask;
use tern_protocol::vcs::ListRefsResult;
use tern_scheduled::server::{self as scheduled_server, ScheduledTaskCall};
use tokio::sync::oneshot;

/// A project a task can run in.
#[derive(Debug, Clone, PartialEq)]
pub struct TaskProject {
    pub id: ProjectId,
    pub title: String,
    /// Its folder, where its branches are listed.
    pub root: String,
}

/// What the task form offers on the active server.
#[derive(Debug, Clone, Default)]
pub struct TaskChoices {
    /// Whether the server is connected, so a change can reach it.
    pub connected: bool,
    pub projects: Vec<TaskProject>,
    /// The models of the providers that can run now.
    pub models: Vec<ModelChoice>,
}

impl Workspace {
    /// Shows the active server's scheduled tasks on the settings page.
    pub(super) fn show_scheduled(&mut self, cx: &mut Context<Self>) {
        let state = self.servers.active().map(|server| server.scheduled.clone());
        cx.set_global(ScheduledTasksShown(state));
    }

    fn task_choices(&self) -> TaskChoices {
        TaskChoices {
            connected: self.status() == Some(&ConnectionStatus::Connected),
            projects: self
                .shell()
                .projects
                .iter()
                .filter(|project| project.archived_at.is_none())
                .map(|project| TaskProject {
                    id: project.id.clone(),
                    title: project.title.clone(),
                    root: project.workspace_root.clone(),
                })
                .collect(),
            models: self.models.clone(),
        }
    }

    /// Opens the settings at the scheduled tasks, and the form for a new one
    /// when `new` says so.
    pub fn open_scheduled_tasks(&mut self, new: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings(window, cx);
        if let Some((page, _)) = &self.settings {
            page.update(cx, |page, cx| page.show_scheduled_tasks(new, window, cx));
        }
    }

    /// Leaves the settings for `thread`, if it is still listed.
    fn open_run_thread(&mut self, thread: ThreadId, window: &mut Window, cx: &mut Context<Self>) {
        if !self.shell().threads.iter().any(|row| row.id == thread) {
            return;
        }
        self.settings = None;
        self.focus_before_settings = None;
        self.focus_handle.focus(window, cx);
        self.select(Some(thread), cx);
    }
}

fn workspace(cx: &App) -> Option<Entity<Workspace>> {
    cx.try_global::<Links>()
        .and_then(|Links(workspace)| workspace.upgrade())
}

/// The projects and models a task can use on the active server.
pub fn task_choices(cx: &App) -> TaskChoices {
    workspace(cx).map_or_else(TaskChoices::default, |workspace| {
        workspace.read(cx).task_choices()
    })
}

/// The model a new task in `project` starts with, as a new thread there
/// would.
pub fn default_task_model(project: &ProjectId, cx: &App) -> Option<ModelSelection> {
    let workspace = workspace(cx)?;
    let workspace = workspace.read(cx);
    new_thread::settings(workspace.shell(), project, workspace.providers())
        .map(|(model, _, _)| model)
}

/// The thread `task`'s latest run went to, if it is listed.
pub fn latest_run_thread(task: &ScheduledTask, cx: &App) -> Option<ThreadId> {
    let workspace = workspace(cx)?;
    let threads = &workspace.read(cx).shell().threads;
    tern_scheduled::schedule::latest_run_thread(task, threads).cloned()
}

/// Sends a change to a scheduled task to the active server. `None` when
/// there is no server to send it to.
pub fn call_scheduled(
    call: ScheduledTaskCall,
    cx: &App,
) -> Option<impl Future<Output = Result<(), String>> + use<>> {
    let workspace = workspace(cx)?;
    let backend = workspace.read(cx).backend()?.clone();
    Some(scheduled_server::call(&backend, call))
}

/// Lists the branches of `cwd` on the active server.
pub fn find_refs(
    cwd: String,
    cx: &App,
) -> Option<oneshot::Receiver<Result<ListRefsResult, String>>> {
    let workspace = workspace(cx)?;
    let backend = workspace.read(cx).backend()?.clone();
    Some(backend.find_refs(cwd))
}

/// The title of `thread` on the server on screen, when the sidebar holds it.
pub fn thread_title(thread: &ThreadId, cx: &App) -> Option<String> {
    workspace(cx)?
        .read(cx)
        .shell()
        .threads
        .iter()
        .find(|row| &row.id == thread)
        .map(|row| row.title.trim().to_owned())
        .filter(|title| !title.is_empty())
}

/// Leaves the settings for `thread`.
pub fn open_thread(thread: ThreadId, window: &mut Window, cx: &mut App) {
    if let Some(workspace) = workspace(cx) {
        workspace.update(cx, |workspace, cx| {
            workspace.open_run_thread(thread, window, cx)
        });
    }
}
