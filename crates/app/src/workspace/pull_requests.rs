//! The thread's pull request: its tab in the panel, its mark in the title
//! bar, copying its number, and the dialog that checks a pull request out
//! for a new thread.

use std::time::Duration;

use tern_client::branches::{Choice, Workspace as Place};
use tern_client::panel::{PanelTab, ToolTab};
use tern_client::pull_request::{self, DisplayState};
use tern_protocol::pull_request::{
    PrepareMode, PreparePullRequestThreadInput, PreparePullRequestThreadResult,
    PullRequestRefInput, ResolvedPullRequest, ThreadPullRequestLink,
};
use tern_protocol::shell::ProjectShell;

use super::*;
use crate::pull_request_panel::{self, PullRequestEvent, PullRequestPanel};

/// How long typing rests before the dialog looks the reference up, as
/// upstream waits.
const LOOKUP_DELAY: Duration = Duration::from_millis(450);

impl Workspace {
    /// The pull request the thread on screen is about, with its project.
    pub(super) fn thread_pull_request(&self) -> Option<(ProjectId, ThreadPullRequestLink)> {
        let thread = self.selected_thread()?;
        #[cfg(debug_assertions)]
        if let Some(link) = pull_request_panel::fake::link(self.shell(), thread) {
            return Some((thread.project_id.clone(), link));
        }
        let link = pull_request::current(&thread.pull_requests)?.clone();
        Some((thread.project_id.clone(), link))
    }

    /// Shows the Pull Request tab, or hides it when it shows.
    pub(super) fn toggle_pull_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = PanelTab::Tool(ToolTab::PullRequest);
        if self.panel_tabs.is_active(&tab) {
            self.close_panel_tab(&tab, cx);
        } else {
            self.open_pull_request(window, cx);
        }
    }

    /// Shows the Pull Request tab.
    pub(super) fn open_pull_request(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pull_request.is_none() {
            let panel = cx.new(|_| PullRequestPanel::new());
            let events = cx.subscribe_in(&panel, window, |this, _, event, window, cx| {
                this.pull_request_event(event, window, cx)
            });
            self.pull_request = Some((panel, events));
        }
        self.panel_tabs.open(
            PanelTab::Tool(ToolTab::PullRequest),
            &prefs::get(cx).panel_tools,
        );
        self.sync_pull_request(cx);
        cx.notify();
    }

    /// Tells the Pull Request tab, if open, which pull request the thread
    /// on screen is about.
    pub(super) fn sync_pull_request(&mut self, cx: &mut Context<Self>) {
        let Some((panel, _)) = &self.pull_request else {
            return;
        };
        let link = self.thread_pull_request();
        panel.update(cx, |panel, cx| panel.show(link, cx));
    }

    fn pull_request_event(
        &mut self,
        event: &PullRequestEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            PullRequestEvent::LoadChecks(reference) => {
                #[cfg(debug_assertions)]
                if let (Some(result), Some((panel, _))) = (
                    pull_request_panel::fake::checks(reference),
                    &self.pull_request,
                ) {
                    panel.update(cx, |panel, cx| panel.receive(reference, result, cx));
                    return;
                }
                if let Some(backend) = self.backend() {
                    backend.pull_request_checks(reference.clone());
                }
            }
            PullRequestEvent::CheckOut => self.open_checkout_dialog(window, cx),
        }
    }

    /// Copies the number of the thread's pull request, as upstream's
    /// Command-Shift-K does.
    pub(super) fn copy_pull_request_number(&mut self, cx: &mut Context<Self>) {
        if let Some((_, link)) = self.thread_pull_request() {
            menus::copy_text(&format!("#{}", link.number), cx);
        }
    }

    /// The mark of the thread's pull request beside its title: its state's
    /// icon and its number, which open its tab.
    pub(super) fn render_pull_request_mark(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (_, link) = self.thread_pull_request()?;
        let state = link
            .snapshot
            .as_ref()
            .map_or(DisplayState::Open, |snapshot| {
                DisplayState::of(snapshot.state, snapshot.is_draft)
            });
        let color = pull_request_panel::tone_color(state.tone(), cx);
        let hover = cx.theme().accent;
        let tooltip = SharedString::from((t(cx).show_pull_request_tooltip)(link.number));
        Some(
            h_flex()
                .id("pull-request-mark")
                .flex_none()
                .gap_1()
                .px_1p5()
                .py_0p5()
                .rounded_md()
                .text_xs()
                .text_color(color)
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .child(
                    Icon::empty()
                        .path(pull_request_panel::state_icon(state))
                        .size_3(),
                )
                .child(format!("#{}", link.number))
                .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
                .on_click(cx.listener(|this, _, window, cx| this.open_pull_request(window, cx)))
                .into_any_element(),
        )
    }

    /// The project on screen: the new thread's, the selected thread's, or
    /// else the first.
    fn project_here(&self) -> Option<&ProjectShell> {
        let id = self.draft.clone().or_else(|| {
            self.selected_thread()
                .map(|thread| thread.project_id.clone())
        });
        let projects = &self.shell().projects;
        match id {
            Some(id) => projects.iter().find(|project| project.id == id),
            None => projects.first(),
        }
    }

    /// Opens the dialog that checks a pull request out for a new thread in
    /// the project on screen.
    pub(super) fn open_checkout_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(project), Some(backend)) = (self.project_here(), self.backend()) else {
            return;
        };
        let (project, cwd, backend) = (
            project.id.clone(),
            project.workspace_root.clone(),
            backend.clone(),
        );
        let workspace = cx.weak_entity();
        let dialog = cx.new(|cx| CheckoutDialog::new(project, cwd, backend, workspace, window, cx));
        let focus = std::cell::Cell::new(true);
        window.open_dialog(cx, move |modal, window, cx| {
            if focus.replace(false) {
                dialog.read(cx).input.focus_handle(cx).focus(window, cx);
            }
            let t = t(cx);
            let state = dialog.read(cx);
            let ready = state.found().is_some() && state.preparing.is_none();
            let preparing = state.preparing;
            let (local, worktree, confirm) = (dialog.clone(), dialog.clone(), dialog.clone());
            modal
                .centered()
                .w(px(520.))
                .title(t.checkout_pull_request_title)
                .child(dialog.clone())
                .on_ok(move |_, window, cx| {
                    confirm.update(cx, |dialog, cx| {
                        dialog.check_out(PrepareMode::Worktree, window, cx)
                    });
                    false
                })
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().trigger(|button| button.label(t.cancel)))
                        .child(
                            Button::new("check-out-here")
                                .outline()
                                .label(t.check_out_here)
                                .disabled(!ready)
                                .loading(preparing == Some(PrepareMode::Local))
                                .on_click(move |_, window, cx| {
                                    local.update(cx, |dialog, cx| {
                                        dialog.check_out(PrepareMode::Local, window, cx)
                                    })
                                }),
                        )
                        .child(
                            Button::new("check-out-in-worktree")
                                .primary()
                                .label(t.check_out_in_new_worktree)
                                .disabled(!ready)
                                .loading(preparing == Some(PrepareMode::Worktree))
                                .on_click(move |_, window, cx| {
                                    worktree.update(cx, |dialog, cx| {
                                        dialog.check_out(PrepareMode::Worktree, window, cx)
                                    })
                                }),
                        ),
                )
        });
    }

    /// Opens a new thread in `project` on the branch a pull request was
    /// checked out on, in the worktree made for it if one was.
    fn start_on_pull_request(
        &mut self,
        project: ProjectId,
        prepared: PreparePullRequestThreadResult,
        cx: &mut Context<Self>,
    ) {
        self.new_thread(project, cx);
        let workspace = prepared.worktree_path.map_or(Place::Local, Place::Worktree);
        self.set_draft_workspace(
            Choice {
                workspace,
                branch: Some(prepared.branch),
            },
            cx,
        );
        if !prepared.is_on_pull_request_head {
            self.notice = Some(t(cx).not_on_pull_request_head.into());
        }
    }
}

/// Where the dialog is with the reference typed.
enum Lookup {
    /// Nothing typed, or typing has not rested yet.
    Idle,
    /// What was typed names no pull request.
    Invalid,
    Resolving(String),
    Found(String, ResolvedPullRequest),
    Failed(String, SharedString),
}

/// The dialog's content: the reference field and what it found.
struct CheckoutDialog {
    project: ProjectId,
    cwd: String,
    backend: Backend,
    workspace: WeakEntity<Workspace>,
    input: Entity<InputState>,
    lookup: Lookup,
    /// The checkout under way, if one is.
    preparing: Option<PrepareMode>,
    error: Option<SharedString>,
    _lookup_task: Option<Task<()>>,
    _prepare_task: Option<Task<()>>,
    _input_events: Subscription,
}

impl CheckoutDialog {
    fn new(
        project: ProjectId,
        cwd: String,
        backend: Backend,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let placeholder = t(cx).checkout_pull_request_placeholder;
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let input_events = cx.subscribe_in(&input, window, |this, _, event, window, cx| {
            if let InputEvent::Change = event {
                this.typed(window, cx);
            }
        });
        Self {
            project,
            cwd,
            backend,
            workspace,
            input,
            lookup: Lookup::Idle,
            preparing: None,
            error: None,
            _lookup_task: None,
            _prepare_task: None,
            _input_events: input_events,
        }
    }

    /// The pull request found for what the field holds now.
    fn found(&self) -> Option<(&str, &ResolvedPullRequest)> {
        match &self.lookup {
            Lookup::Found(reference, found) => Some((reference, found)),
            _ => None,
        }
    }

    /// Looks up what was typed once typing rests.
    fn typed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let value = self.input.read(cx).value().to_string();
        let reference = pull_request::parse_reference(&value);
        let looked_up = match &self.lookup {
            Lookup::Resolving(reference)
            | Lookup::Found(reference, _)
            | Lookup::Failed(reference, _) => Some(reference),
            _ => None,
        };
        if reference.is_some() && reference.as_ref() == looked_up {
            return;
        }
        self.lookup = Lookup::Idle;
        self.error = None;
        let (backend, cwd) = (self.backend.clone(), self.cwd.clone());
        let empty = value.trim().is_empty();
        self._lookup_task = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(LOOKUP_DELAY).await;
            let Some(reference) = reference else {
                let _ = this.update(cx, |this, cx| {
                    this.lookup = if empty { Lookup::Idle } else { Lookup::Invalid };
                    cx.notify();
                });
                return;
            };
            let _ = this.update(cx, |this, cx| {
                this.lookup = Lookup::Resolving(reference.clone());
                cx.notify();
            });
            let answer = backend.resolve_pull_request(PullRequestRefInput {
                cwd,
                reference: reference.clone(),
            });
            let result = answer
                .await
                .unwrap_or_else(|_| Err("the connection closed".to_owned()));
            let _ = this.update(cx, |this, cx| {
                this.lookup = match result {
                    Ok(found) => Lookup::Found(reference, found),
                    Err(error) => Lookup::Failed(reference, error.into()),
                };
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Checks the pull request found out, then opens a new thread on it.
    fn check_out(&mut self, mode: PrepareMode, window: &mut Window, cx: &mut Context<Self>) {
        if self.preparing.is_some() {
            return;
        }
        let Some((reference, _)) = self.found() else {
            return;
        };
        let answer = self
            .backend
            .prepare_pull_request_thread(PreparePullRequestThreadInput {
                cwd: self.cwd.clone(),
                reference: reference.to_owned(),
                mode,
                thread_id: None,
            });
        self.preparing = Some(mode);
        self.error = None;
        let (project, workspace) = (self.project.clone(), self.workspace.clone());
        self._prepare_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = answer
                .await
                .unwrap_or_else(|_| Err("the connection closed".to_owned()));
            let _ = this.update_in(cx, |this, window, cx| {
                this.preparing = None;
                match result {
                    Ok(prepared) => {
                        window.close_dialog(cx);
                        let _ = workspace.update(cx, |workspace, cx| {
                            workspace.start_on_pull_request(project, prepared, cx)
                        });
                    }
                    Err(error) => {
                        this.error = Some((t(cx).could_not_check_out_pull_request)(&error).into());
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for CheckoutDialog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = t(cx);
        let theme = cx.theme().clone();
        let muted = theme.muted_foreground;
        let status = match &self.lookup {
            Lookup::Idle => None,
            Lookup::Invalid => Some(
                div()
                    .text_sm()
                    .text_color(theme.danger)
                    .child(t.checkout_pull_request_invalid)
                    .into_any_element(),
            ),
            Lookup::Resolving(_) => Some(
                h_flex()
                    .gap_2()
                    .text_sm()
                    .text_color(muted)
                    .child(Spinner::new().small())
                    .child(t.looking_up_pull_request)
                    .into_any_element(),
            ),
            Lookup::Failed(_, error) => Some(
                div()
                    .text_sm()
                    .text_color(theme.danger)
                    .child((t.could_not_find_pull_request)(error))
                    .into_any_element(),
            ),
            Lookup::Found(_, found) => Some(
                v_flex()
                    .gap_1()
                    .p_2()
                    .rounded_md()
                    .border_1()
                    .border_color(theme.border)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(pull_request_panel::state_badge(
                                DisplayState::of(found.state, false),
                                cx,
                            ))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(format!("#{}", found.number)),
                            ),
                    )
                    .child(div().text_sm().font_semibold().child(found.title.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .truncate()
                            .child(format!("{} ← {}", found.base_branch, found.head_branch)),
                    )
                    .into_any_element(),
            ),
        };
        v_flex()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(t.checkout_pull_request_body),
            )
            .child(Input::new(&self.input))
            .children(status)
            .children(
                self.error
                    .clone()
                    .map(|error| div().text_sm().text_color(theme.danger).child(error)),
            )
    }
}
