//! Committing the thread's work, pushing it and opening a pull request, from
//! a row of the thread panel's Git section, as upstream's Git actions
//! control does.

use tern_git::git_actions::{self, Outcome, Progress, Request, Summary};
use tern_git_view::git_actions::{
    RunAction, action_icon, action_label, commit_dialog, menu_label, progress_label,
    push_to_default_dialog, reason_text,
};
use tern_protocol::git::{ActionProgressEvent, StackedAction};
use tern_protocol::vcs::VcsStatus;

use super::*;
use tern_git_view::text::t;

/// How long the line that reports a finished action stays.
const REPORT_TIME: std::time::Duration = std::time::Duration::from_secs(10);

/// The Git state of the thread on screen.
#[derive(Default)]
pub(super) struct ThreadGit {
    /// The folder whose state was asked for last, with the end of the
    /// thread's latest run then, so a run that ends reads it again.
    asked: Option<(String, Option<String>)>,
    /// The state of the folder read last.
    status: Option<(String, VcsStatus)>,
    running: Option<Running>,
    /// What the last action did, in which folder, for a while.
    report: Option<(String, Summary)>,
    _report_expiry: Option<Task<()>>,
    /// The branch each folder read had checked out, which a thread's hover
    /// card compares with the thread's.
    branches: std::collections::HashMap<String, Option<String>>,
}

struct Running {
    id: String,
    cwd: String,
    progress: Progress,
}

impl Workspace {
    /// The thread on screen, its project and the folder it works in.
    pub(super) fn git_target(&self) -> Option<(ThreadId, ProjectId, String)> {
        if self.draft.is_some() {
            return None;
        }
        let thread = self.selected_thread()?;
        let folder = self.thread_folder()?;
        Some((thread.id.clone(), thread.project_id.clone(), folder))
    }

    /// The state of the thread's folder, once read.
    pub(super) fn git_status(&self) -> Option<&VcsStatus> {
        let (_, _, folder) = self.git_target()?;
        let (cwd, status) = self.thread_git.status.as_ref()?;
        (*cwd == folder).then_some(status)
    }

    /// Reads the state of the thread's folder, unless it was read since the
    /// thread's latest run ended.
    pub(super) fn sync_git(&mut self) {
        let key = self.git_target().map(|(_, _, folder)| {
            let ended = self
                .selected_thread()
                .and_then(|thread| thread.latest_run_completed_at.clone());
            (folder, ended)
        });
        if key == self.thread_git.asked {
            return;
        }
        if let (Some((folder, _)), Some(backend)) = (&key, self.backend()) {
            backend.git_status(folder.clone());
        }
        self.thread_git.asked = key;
    }

    /// The branch `folder` had checked out when it was read last.
    pub(super) fn folder_branch(&self, folder: &str) -> Option<&str> {
        self.thread_git.branches.get(folder)?.as_deref()
    }

    /// Reads which branch the project's folder has checked out, for the
    /// hover card of `thread`, a thread on the active server that works in
    /// that folder on a branch.
    pub(super) fn ask_folder_branch(&self, thread: &ThreadId) {
        let shell = self.shell();
        let Some(thread) = shell.threads.iter().find(|row| &row.id == thread) else {
            return;
        };
        if thread.worktree_path.is_some() || thread.branch.is_none() {
            return;
        }
        let folder = shell
            .projects
            .iter()
            .find(|project| project.id == thread.project_id)
            .map(|project| project.workspace_root.clone());
        if let (Some(folder), Some(backend)) = (folder, self.backend()) {
            backend.git_status(folder);
        }
    }

    /// Reads the state of the thread's folder again, as after an action or
    /// work outside tern.
    pub(super) fn refresh_git(&mut self) {
        self.thread_git.asked = None;
        self.sync_git();
    }

    /// Forgets the Git state, for another server.
    pub(super) fn reset_git(&mut self) {
        self.thread_git = ThreadGit::default();
    }

    /// Takes in a folder's state, if it is still the thread's.
    pub(super) fn receive_git_status(&mut self, cwd: String, result: Result<VcsStatus, String>) {
        if let Ok(status) = &result {
            self.thread_git
                .branches
                .insert(cwd.clone(), status.ref_name.clone());
        }
        if self.thread_git.asked.as_ref().map(|(folder, _)| folder) != Some(&cwd) {
            return;
        }
        // A folder that cannot be read shows no control.
        self.thread_git.status = result.ok().map(|status| (cwd, status));
    }

    /// Follows a step of the running action.
    pub(super) fn git_progress(&mut self, event: ActionProgressEvent, cx: &mut Context<Self>) {
        let Some(running) = self.thread_git.running.as_mut() else {
            return;
        };
        if event.action_id() != Some(running.id.as_str()) {
            return;
        }
        match running.progress.apply(event) {
            Some(Outcome::Finished(summary)) => self.end_git_action(Ok(summary), cx),
            Some(Outcome::Failed(reason)) => self.end_git_action(Err(reason), cx),
            None => {}
        }
    }

    /// Ends the running action whose stream ended without saying how, as
    /// when the server refused it.
    pub(super) fn git_action_ended(
        &mut self,
        action_id: &str,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if self
            .thread_git
            .running
            .as_ref()
            .is_some_and(|running| running.id == action_id)
        {
            let result = match error {
                Some(reason) => Err(reason),
                None => Ok(Summary::default()),
            };
            self.end_git_action(result, cx);
        }
    }

    fn end_git_action(&mut self, result: Result<Summary, String>, cx: &mut Context<Self>) {
        let Some(running) = self.thread_git.running.take() else {
            return;
        };
        match result {
            Ok(summary) => {
                self.thread_git.report = Some((running.cwd, summary));
                self.thread_git._report_expiry = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(REPORT_TIME).await;
                    let _ = this.update(cx, |this, cx| {
                        this.thread_git.report = None;
                        cx.notify();
                    });
                }));
            }
            Err(reason) => {
                let phase = running.progress.phase;
                self.error = Some((t(cx).git_step_failed)(phase, &reason).into());
            }
        }
        self.refresh_git();
        cx.notify();
    }

    /// Starts `action` on the thread's folder: a commit asks for its message,
    /// and a push from the default branch asks first.
    fn start_git_action(
        &mut self,
        action: StackedAction,
        label: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let status = self.git_status().cloned();
        let default_branch = status
            .as_ref()
            .filter(|status| git_actions::confirms_default_branch(action, status.is_default_ref))
            .and_then(|status| status.ref_name.clone());
        let workspace = cx.weak_entity();
        let run: RunAction = std::rc::Rc::new(move |message, feature_branch, cx| {
            // The workspace outlives its dialogs.
            let _ = workspace.update(cx, |this, cx| {
                this.run_git_action(action, message, feature_branch, cx)
            });
        });
        if git_actions::commits(action) {
            let can_branch = git_actions::can_use_feature_branch(action, status.as_ref());
            commit_dialog(run, label, default_branch, can_branch, window, cx);
        } else if let Some(branch) = default_branch {
            push_to_default_dialog(run, label, branch, window, cx);
        } else {
            self.run_git_action(action, "", false, cx);
        }
    }

    fn run_git_action(
        &mut self,
        action: StackedAction,
        commit_message: &str,
        feature_branch: bool,
        cx: &mut Context<Self>,
    ) {
        let (Some((thread, project, cwd)), Some(backend)) = (self.git_target(), self.backend())
        else {
            return;
        };
        let id = git_actions::new_action_id();
        let input = Request {
            action_id: id.clone(),
            cwd: &cwd,
            action,
            commit_message,
            feature_branch,
            thread: Some(&thread),
            project: Some(&project),
        }
        .input();
        backend.run_git_action(input);
        self.thread_git.running = Some(Running {
            id,
            cwd,
            progress: Progress::default(),
        });
        self.thread_git.report = None;
        self.error = None;
        cx.notify();
    }

    /// The Git control of the thread on screen, a row of the thread
    /// panel's Git section: the action its folder's state suggests, with
    /// the others in its menu, or how the one running is going.
    pub(super) fn render_git_actions(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, _, folder) = self.git_target()?;
        let status = self.git_status().filter(|status| status.is_repo)?;
        let t = t(cx);
        let running = self
            .thread_git
            .running
            .as_ref()
            .filter(|running| running.cwd == folder);
        let theme = cx.theme();
        let (muted, hover) = (theme.muted_foreground, theme.accent);
        if let Some(running) = running {
            let progress = &running.progress;
            let label = progress_label(progress, cx);
            // A spinner in the icon's place, saying what runs.
            let tooltip = match &progress.output {
                Some(output) => format!("{label}: {output}"),
                None => label.clone(),
            };
            let spinner = div()
                .size_4()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .text_color(muted)
                .child(Spinner::new().small())
                .into_any_element();
            let line = super::thread_panel::row_with(spinner, SharedString::from(label), cx)
                .id("git-action")
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx));
            return Some(line.into_any_element());
        }
        let busy = self.thread_git.running.is_some();
        let quick = git_actions::quick_action(Some(status), busy);
        let label = action_label(quick.label, cx);
        let reason = quick.reason.map(|reason| reason_text(reason, cx));
        let items = git_actions::menu(Some(status), busy);
        // Stashing runs the local git, so it shows only for a server on this
        // Mac.
        let stashes = self
            .offers_stashes()
            .then(|| self.stash_push_blocked(cx).is_none());
        let workspace = cx.weak_entity();
        let more = Button::new("git-actions-menu")
            .ghost()
            .xsmall()
            .icon(IconName::ChevronDown)
            .tooltip(t.git_more_actions)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let menu = items.iter().fold(menu, |menu, (item, enabled)| {
                    let (item, workspace) = (*item, workspace.clone());
                    let label = menu_label(item, cx);
                    menu.item(PopupMenuItem::new(label).disabled(!enabled).on_click(
                        move |_, window, cx| {
                            let _ = workspace.update(cx, |this, cx| {
                                this.start_git_action(item.action(), label, window, cx)
                            });
                        },
                    ))
                });
                let Some(can_stash) = stashes else {
                    return menu;
                };
                let t = tern_git_view::text::t(cx);
                let (stash, show) = (workspace.clone(), workspace.clone());
                menu.separator()
                    .item(
                        PopupMenuItem::new(t.stash_changes_ellipsis)
                            .disabled(!can_stash)
                            .on_click(move |_, window, cx| {
                                let _ = stash.update(cx, |this, cx| this.ask_stash(window, cx));
                            }),
                    )
                    .item(
                        PopupMenuItem::new(t.show_stashes).on_click(move |_, _, cx| {
                            let _ = show.update(cx, |this, cx| this.open_source_control(cx));
                        }),
                    )
            });
        // The action as a row of the panel, with why it cannot run in its
        // tooltip and the other actions behind the chevron at its end.
        let tip = reason;
        let line = super::thread_panel::row(action_icon(quick.label).into(), label, cx)
            .id("git-action")
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .when_some(tip, |this, reason| {
                this.tooltip(move |window, cx| Tooltip::new(reason).build(window, cx))
            })
            .on_click(cx.listener(move |this, _, window, cx| match quick.action {
                Some(action) => this.start_git_action(action, label, window, cx),
                // Nothing to run says why, as upstream's hint does.
                None => {
                    this.notice = reason.map(SharedString::from);
                    cx.notify();
                }
            }))
            .child(more);
        let report = self
            .thread_git
            .report
            .as_ref()
            .filter(|(cwd, _)| *cwd == folder)
            .map(|(_, summary)| {
                // Under the label, past the icon's column.
                div()
                    .pl(px(36.))
                    .pr(px(10.))
                    .pb_1()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(muted)
                    .child((t.git_report)(summary))
            });
        Some(
            v_flex()
                .min_w_0()
                .child(line)
                .children(report)
                .into_any_element(),
        )
    }
}
