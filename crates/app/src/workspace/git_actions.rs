//! Committing the thread's work, pushing it and opening a pull request, from
//! a control in the top bar, as upstream's Git actions control does.

use gpui_kit::component::button::DropdownButton;
use gpui_kit::component::input::{Textarea, TextareaState};
use tern_client::git_actions::{
    self, Label as ActionLabel, MenuItem, Outcome, Progress, Reason, Request, Summary,
};
use tern_protocol::git::{ActionPhase, ActionProgressEvent, StackedAction};
use tern_protocol::vcs::VcsStatus;

use super::*;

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
        if git_actions::commits(action) {
            let can_branch = git_actions::can_use_feature_branch(action, status.as_ref());
            commit_dialog(
                workspace,
                action,
                label,
                default_branch,
                can_branch,
                window,
                cx,
            );
        } else if let Some(branch) = default_branch {
            push_to_default_dialog(workspace, action, label, branch, window, cx);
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

    /// The Git control of the thread on screen: the action its folder's
    /// state suggests, with the others in its menu, or how the one running
    /// is going.
    pub(super) fn render_git_actions(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, _, folder) = self.git_target()?;
        let status = self.git_status().filter(|status| status.is_repo)?;
        let t = t(cx);
        let running = self
            .thread_git
            .running
            .as_ref()
            .filter(|running| running.cwd == folder);
        if let Some(running) = running {
            let progress = &running.progress;
            let label = match (&progress.hook, progress.phase) {
                (Some(hook), _) => (t.git_running_hook)(hook),
                (None, Some(ActionPhase::Branch)) => t.git_creating_branch.to_owned(),
                (None, Some(ActionPhase::Commit)) => t.git_committing.to_owned(),
                (None, Some(ActionPhase::Push)) => t.git_pushing.to_owned(),
                (None, Some(ActionPhase::Pr)) => t.git_creating_pr.to_owned(),
                (None, None) => t.git_starting.to_owned(),
            };
            // A spinner in the button's place, saying what runs.
            let tooltip = match &progress.output {
                Some(output) => format!("{label}: {output}"),
                None => label,
            };
            let button = Button::new("git-action")
                .ghost()
                .small()
                .loading(true)
                .icon(Lucide::GitCommitHorizontal)
                .tooltip(tooltip);
            return Some(button.into_any_element());
        }
        let busy = self.thread_git.running.is_some();
        let quick = git_actions::quick_action(Some(status), busy);
        let label = action_label(quick.label, cx);
        let reason = quick.reason.map(|reason| reason_text(reason, cx));
        // An icon, as the top bar's other buttons, naming the action and
        // why it cannot run in its tooltip.
        let tooltip = match reason {
            Some(reason) => format!("{label}: {reason}"),
            None => label.to_owned(),
        };
        let button = Button::new("git-action")
            .ghost()
            .small()
            .icon(action_icon(quick.label))
            .tooltip(tooltip)
            .on_click(cx.listener(move |this, _, window, cx| match quick.action {
                Some(action) => this.start_git_action(action, label, window, cx),
                // Nothing to run says why, as upstream's hint does.
                None => {
                    this.notice = reason.map(SharedString::from);
                    cx.notify();
                }
            }));
        let items = git_actions::menu(Some(status), busy);
        // Stashing runs the local git, so it shows only for a server on this
        // Mac.
        let stashes = self
            .offers_stashes()
            .then(|| self.stash_push_blocked(cx).is_none());
        let workspace = cx.weak_entity();
        let control = DropdownButton::new("git-actions")
            .button(button)
            .menu_accessibility_label(t.git_more_actions)
            .dropdown_menu(move |menu, _, cx| {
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
                let t = l10n::t(cx);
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
        let report = self
            .thread_git
            .report
            .as_ref()
            .filter(|(cwd, _)| *cwd == folder)
            .map(|(_, summary)| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child((t.git_report)(summary))
            });
        Some(
            h_flex()
                .min_w_0()
                .gap_2()
                .children(report)
                .child(control)
                .into_any_element(),
        )
    }
}

/// The icon beside the top bar's Git action.
fn action_icon(label: ActionLabel) -> Lucide {
    match label {
        ActionLabel::Commit | ActionLabel::CommitPush | ActionLabel::CommitPushPr => {
            Lucide::GitCommitHorizontal
        }
        ActionLabel::Push | ActionLabel::Publish => Lucide::CloudUpload,
        ActionLabel::PushPr | ActionLabel::CreatePr => Lucide::GitPullRequest,
        ActionLabel::Pull => Lucide::ArrowDownToLine,
        ActionLabel::Sync => Lucide::RefreshCw,
    }
}

fn action_label(label: ActionLabel, cx: &App) -> &'static str {
    let t = t(cx);
    match label {
        ActionLabel::Commit => t.git_commit,
        ActionLabel::CommitPush => t.git_commit_push,
        ActionLabel::CommitPushPr => t.git_commit_push_pr,
        ActionLabel::Push => t.git_push,
        ActionLabel::PushPr => t.git_push_pr,
        ActionLabel::CreatePr => t.git_create_pr,
        ActionLabel::Pull => t.git_pull,
        ActionLabel::Sync => t.git_sync,
        ActionLabel::Publish => t.git_publish,
    }
}

fn menu_label(item: MenuItem, cx: &App) -> &'static str {
    let t = t(cx);
    match item {
        MenuItem::Commit => t.git_commit,
        MenuItem::Push => t.git_push,
        MenuItem::CreatePr => t.git_create_pr,
    }
}

fn reason_text(reason: Reason, cx: &App) -> &'static str {
    let t = t(cx);
    match reason {
        Reason::Busy => t.git_busy,
        Reason::NoStatus => t.git_no_status,
        Reason::Detached => t.git_detached,
        Reason::UpToDate => t.git_up_to_date,
        Reason::NothingToPush => t.git_nothing_to_push,
        Reason::Diverged => t.git_diverged,
        Reason::Behind => t.git_behind,
        Reason::NoRemote => t.git_no_remote,
    }
}

/// Asks for the commit message of `action`. A blank one lets the server
/// write it. On the default branch it says where the push goes, and the
/// commit can move to a new branch instead.
fn commit_dialog(
    workspace: WeakEntity<Workspace>,
    action: StackedAction,
    label: &'static str,
    default_branch: Option<String>,
    can_branch: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let placeholder = t(cx).commit_message_placeholder;
    let field = cx.new(|cx| {
        TextareaState::new(window, cx)
            .auto_grow(3, 10)
            .placeholder(placeholder)
    });
    let focus = std::cell::Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus.replace(false) {
            field.focus_handle(cx).focus(window, cx);
        }
        let t = t(cx);
        let run = |feature_branch: bool| {
            let (workspace, field) = (workspace.clone(), field.clone());
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                let message = field.read(cx).value();
                // The workspace outlives its dialogs.
                let _ = workspace.update(cx, |this, cx| {
                    this.run_git_action(action, &message, feature_branch, cx)
                });
                window.close_dialog(cx);
            }
        };
        let note = default_branch
            .as_deref()
            .map(|branch| (t.pushes_to_default_branch)(branch));
        crate::surfaces::dialog(dialog, cx)
            .title(t.commit_changes)
            .child(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(t.commit_changes_body),
                    )
                    .children(
                        note.map(|note| div().text_sm().text_color(cx.theme().warning).child(note)),
                    )
                    .child(Textarea::new(&field)),
            )
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().trigger(|button| button.label(t.cancel)))
                    .when(can_branch, |footer| {
                        footer.child(
                            Button::new("commit-on-new-branch")
                                .label(t.commit_on_new_branch)
                                .on_click(run(true)),
                        )
                    })
                    .child(
                        Button::new("commit")
                            .primary()
                            .label(label)
                            .on_click(run(false)),
                    ),
            )
    });
}

/// Asks before pushing, or opening a pull request from, the default branch.
fn push_to_default_dialog(
    workspace: WeakEntity<Workspace>,
    action: StackedAction,
    label: &'static str,
    branch: String,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let (workspace, t) = (workspace.clone(), t(cx));
        crate::surfaces::alert(alert, cx)
            .title((t.push_to_default_title)(&branch))
            .description((t.push_to_default_body)(&branch))
            .ok_text(label)
            .cancel_text(t.cancel)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                let _ = workspace.update(cx, |this, cx| this.run_git_action(action, "", false, cx));
                true
            })
    });
}
