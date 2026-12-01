//! The stashes of the thread's folder, in the Source Control tab, and
//! stashing the working changes from the Git actions menu.
//!
//! The server offers no stash call, so tern runs the local `git` in the
//! folder, which it reaches only while the server runs on this Mac.

use std::cell::RefCell;
use std::path::PathBuf;

use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::menu::ContextMenuExt as _;
use tern_client::panel::{PanelTab, ToolTab};
use tern_client::sidebar::status::Ago;
use tern_client::stash::{self, Action, Blocked, Done, Failure, Op, Stash};

use super::*;
use crate::git_cli;

/// The stashes of the thread's folder, and the command running on them.
#[derive(Default)]
pub(super) struct ThreadStashes {
    /// The `git` CLI found, with the path setting it was looked up for.
    git: RefCell<Option<(Option<String>, Option<PathBuf>)>>,
    /// The folder the list is of.
    folder: Option<String>,
    /// The list once read, or why it could not be.
    list: Option<Result<Vec<Stash>, String>>,
    running: Option<Op>,
    /// How the last command ended, in the folder it ran in.
    report: Option<(String, Op, Result<Done, Failure>)>,
    _list_task: Option<Task<()>>,
    _run_task: Option<Task<()>>,
    _show_task: Option<Task<()>>,
}

impl Workspace {
    /// The `git` CLI to run, looked up again when its setting changes.
    fn git_cli(&self, cx: &App) -> Option<PathBuf> {
        let chosen = prefs::get(cx).git_cli;
        let mut cached = self.stashes.git.borrow_mut();
        match &*cached {
            Some((setting, found)) if *setting == chosen => found.clone(),
            _ => {
                let found = git_cli::locate(chosen.as_deref());
                *cached = Some((chosen, found.clone()));
                found
            }
        }
    }

    /// Where tern stands to run stash commands on the thread's folder.
    fn stash_context(&self, cx: &App) -> stash::Context<'_> {
        stash::Context {
            local: self.on_this_mac(),
            git_found: self.git_cli(cx).is_some(),
            status: self.git_status(),
            busy: self.stashes.running.is_some(),
        }
    }

    /// Why the working changes cannot be stashed now, if they cannot.
    pub(super) fn stash_push_blocked(&self, cx: &App) -> Option<Blocked> {
        self.stash_context(cx).push_blocked()
    }

    /// Whether the stashes can be shown, which needs the server on this
    /// Mac.
    pub(super) fn offers_stashes(&self) -> bool {
        self.on_this_mac()
    }

    /// Shows the Source Control tab, or hides it when it shows.
    pub(super) fn toggle_source_control(&mut self, cx: &mut Context<Self>) {
        let tab = PanelTab::Tool(ToolTab::SourceControl);
        if self.panel_tabs.is_active(&tab) {
            self.close_panel_tab(&tab, cx);
        } else {
            self.open_source_control(cx);
        }
    }

    /// Shows the Source Control tab and reads the stashes again.
    pub(super) fn open_source_control(&mut self, cx: &mut Context<Self>) {
        self.panel_tabs.open(
            PanelTab::Tool(ToolTab::SourceControl),
            &prefs::get(cx).panel_tools,
        );
        self.load_stashes(cx);
        cx.notify();
    }

    fn source_control_open(&self) -> bool {
        self.panel_tabs
            .tabs()
            .contains(&PanelTab::Tool(ToolTab::SourceControl))
    }

    /// Follows the thread's folder: another folder forgets the stashes of
    /// the last one, and reads its own while the tab is open.
    pub(super) fn sync_stashes(&mut self, cx: &mut Context<Self>) {
        let folder = self.thread_folder().filter(|_| self.draft.is_none());
        if folder == self.stashes.folder {
            return;
        }
        self.stashes.folder = folder;
        self.stashes.list = None;
        self.stashes.report = None;
        self.stashes._list_task = None;
        self.stashes._show_task = None;
        if let Some((panel, _)) = &self.changes {
            panel.update(cx, |panel, cx| panel.leave_stash(cx));
        }
        if self.source_control_open() {
            self.load_stashes(cx);
        }
    }

    /// Reads the stashes of the thread's folder.
    fn load_stashes(&mut self, cx: &mut Context<Self>) {
        let folder = self.thread_folder().filter(|_| self.draft.is_none());
        self.stashes.folder = folder.clone();
        let (Some(folder), Some(git), true) = (folder, self.git_cli(cx), self.on_this_mac()) else {
            self.stashes.list = None;
            return;
        };
        let read = {
            let folder = folder.clone();
            cx.background_spawn(async move { git_cli::list(&git, &folder) })
        };
        self.stashes._list_task = Some(cx.spawn(async move |this, cx| {
            let list = read.await;
            let _ = this.update(cx, |this, cx| {
                if this.stashes.folder.as_deref() != Some(folder.as_str()) {
                    return;
                }
                // The stash whose changes show is gone, as when another app
                // dropped it.
                if let (Ok(list), Some((panel, _))) = (&list, &this.changes) {
                    let shown = panel.read(cx).shown_stash().map(str::to_owned);
                    if shown.is_some_and(|shown| !stash::still_listed(list, &shown)) {
                        panel.update(cx, |panel, cx| panel.leave_stash(cx));
                    }
                }
                this.stashes.list = Some(list);
                cx.notify();
            });
        }));
    }

    /// Runs `op` on the thread's folder, then reads again what it moved.
    fn run_stash(&mut self, op: Op, cx: &mut Context<Self>) {
        let context = self.stash_context(cx);
        let blocked = match &op {
            Op::Push { .. } => context.push_blocked(),
            Op::Entry(..) => context.entries_blocked(),
        };
        let (None, Some(folder), Some(git)) = (blocked, self.thread_folder(), self.git_cli(cx))
        else {
            return;
        };
        self.stashes.running = Some(op.clone());
        self.stashes.report = None;
        let run = {
            let (folder, op) = (folder.clone(), op.clone());
            cx.background_spawn(async move { git_cli::perform(&git, &folder, &op) })
        };
        self.stashes._run_task = Some(cx.spawn(async move |this, cx| {
            let result = run.await;
            let _ = this.update(cx, |this, cx| this.end_stash(folder, op, result, cx));
        }));
        cx.notify();
    }

    fn end_stash(
        &mut self,
        folder: String,
        op: Op,
        result: Result<Done, Failure>,
        cx: &mut Context<Self>,
    ) {
        self.stashes.running = None;
        let shown = self
            .changes
            .as_ref()
            .and_then(|(panel, _)| panel.read(cx).shown_stash().map(str::to_owned));
        let followup = stash::followup(&op, &result, shown.as_deref());
        if let Some((panel, _)) = &self.changes {
            panel.update(cx, |panel, cx| {
                if followup.leave_shown {
                    panel.leave_stash(cx);
                }
                if followup.refresh_status {
                    panel.reload(cx);
                }
            });
        }
        if followup.refresh_status {
            self.refresh_git();
        }
        self.stashes.report = Some((folder, op, result));
        // The line saying how it went shows in the Source Control tab, even
        // when the command ran from the Changes tab.
        self.panel_tabs.open(
            PanelTab::Tool(ToolTab::SourceControl),
            &prefs::get(cx).panel_tools,
        );
        if followup.reload_list {
            self.load_stashes(cx);
        }
        cx.notify();
    }

    /// Shows the changes of `picked` in the Changes tab.
    fn show_stash(&mut self, picked: &Stash, cx: &mut Context<Self>) {
        let (Some(folder), Some(git)) = (self.thread_folder(), self.git_cli(cx)) else {
            return;
        };
        self.open_changes(None, cx);
        let Some(panel) = self.changes.as_ref().map(|(panel, _)| panel.clone()) else {
            return;
        };
        let label = (t(cx).stash_scope)(&stash_title(picked, cx));
        let oid = picked.oid.clone();
        let actions: crate::changes_panel::StashActions = {
            let (workspace, picked) = (cx.weak_entity(), picked.clone());
            std::rc::Rc::new(move |action, window, cx| {
                let _ = workspace.update(cx, |this, cx| {
                    this.stash_action(action, &picked, window, cx)
                });
            })
        };
        panel.update(cx, |panel, cx| {
            panel.show_stash(oid.clone(), label, actions, cx)
        });
        let read = {
            let oid = oid.clone();
            cx.background_spawn(async move { git_cli::show(&git, &folder, &oid) })
        };
        self.stashes._show_task = Some(cx.spawn(async move |_, cx| {
            let patch = read.await;
            panel.update(cx, |panel, cx| panel.receive_stash(&oid, patch, cx));
        }));
        cx.notify();
    }

    /// Asks for a message and whether to take the untracked files, then
    /// stashes the working changes and shows the Source Control tab.
    pub(super) fn ask_stash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.stash_push_blocked(cx).is_some() {
            return;
        }
        let placeholder = t(cx).stash_message_placeholder;
        let field = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        let untracked = std::rc::Rc::new(std::cell::Cell::new(true));
        let focus = std::cell::Cell::new(true);
        let workspace = cx.weak_entity();
        window.open_dialog(cx, move |dialog, window, cx| {
            if focus.replace(false) {
                field.focus_handle(cx).focus(window, cx);
            }
            let t = t(cx);
            let stash = {
                let (workspace, field, untracked) =
                    (workspace.clone(), field.clone(), untracked.clone());
                move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let op = Op::Push {
                        message: field.read(cx).value().to_string(),
                        include_untracked: untracked.get(),
                    };
                    // The workspace outlives its dialogs.
                    let _ = workspace.update(cx, |this, cx| {
                        this.open_source_control(cx);
                        this.run_stash(op, cx);
                    });
                    window.close_dialog(cx);
                }
            };
            let toggle = untracked.clone();
            crate::surfaces::dialog(dialog, cx)
                .title(t.stash_changes_title)
                .child(
                    v_flex()
                        .gap_3()
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(t.stash_changes_body),
                        )
                        .child(Input::new(&field))
                        .child(
                            Checkbox::new("stash-untracked")
                                .label(t.stash_include_untracked)
                                .checked(untracked.get())
                                .on_click(move |checked, window, _| {
                                    toggle.set(*checked);
                                    window.refresh();
                                }),
                        ),
                )
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().trigger(|button| button.label(t.cancel)))
                        .child(
                            Button::new("stash")
                                .primary()
                                .label(t.stash_confirm)
                                .on_click(stash),
                        ),
                )
        });
    }

    /// Asks before dropping `picked`, which cannot be undone.
    fn confirm_drop_stash(&mut self, picked: &Stash, window: &mut Window, cx: &mut Context<Self>) {
        let (oid, title) = (picked.oid.clone(), stash_title(picked, cx));
        let workspace = cx.weak_entity();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let (oid, workspace, t) = (oid.clone(), workspace.clone(), t(cx));
            crate::surfaces::alert(alert, cx)
                .title(t.drop_stash_title)
                .description((t.drop_stash_body)(&title))
                .ok_text(t.stash_drop)
                .cancel_text(t.cancel)
                .ok_variant(ButtonVariant::Danger)
                .show_cancel(true)
                .on_ok(move |_, _, cx| {
                    let op = Op::Entry(Action::Drop, oid.clone());
                    let _ = workspace.update(cx, |this, cx| this.run_stash(op, cx));
                    true
                })
        });
    }

    /// What the Source Control tab shows: its stashes, with the controls
    /// to stash the working changes and to act on each.
    pub(super) fn render_source_control(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = t(cx);
        let context = self.stash_context(cx);
        let blocked = context.entries_blocked();
        let push_blocked = context.push_blocked();
        let running = self.stashes.running.as_ref();
        let list = self
            .stashes
            .list
            .as_ref()
            .and_then(|list| list.as_ref().ok());
        let count = list.map(Vec::len);
        let push_tooltip = match push_blocked {
            Some(reason) if reason != Blocked::Busy => {
                format!("{}: {}", t.stash_changes, blocked_text(reason, cx))
            }
            _ => t.stash_changes.to_owned(),
        };
        let header = look::panel_header(cx)
            .text_xs()
            .text_color(cx.theme().muted_foreground)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .children(count.map(|count| (t.stash_count)(count as u64))),
            )
            .child(
                look::icon_button("stash-changes", Lucide::Archive, push_tooltip)
                    .loading(matches!(running, Some(Op::Push { .. })))
                    .disabled(push_blocked.is_some())
                    .on_click(cx.listener(|this, _, window, cx| this.ask_stash(window, cx))),
            )
            .child(
                look::icon_button("refresh-stashes", Lucide::RefreshCw, t.refresh_stashes)
                    .disabled(blocked.is_some_and(|reason| reason != Blocked::Busy))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.stashes.report = None;
                        this.load_stashes(cx);
                        this.refresh_git();
                        cx.notify();
                    })),
            );
        let body = match blocked {
            _ if self.stashes.folder.is_none() && blocked != Some(Blocked::Remote) => {
                look::empty_state(Lucide::Archive, t.stash_no_thread, None, cx).into_any_element()
            }
            Some(Blocked::Remote) => look::empty_state(
                Lucide::Archive,
                t.stash_remote,
                Some(t.stash_remote_hint.into()),
                cx,
            )
            .into_any_element(),
            Some(Blocked::NoGit) => look::empty_state(Lucide::Archive, t.git_cli_none, None, cx)
                .child(
                    Button::new("choose-git")
                        .outline()
                        .small()
                        .label(t.choose_path_ellipsis)
                        .on_click(|_, _, cx| crate::settings_page::choose_git_cli(cx)),
                )
                .into_any_element(),
            Some(Blocked::NotRepo) if self.git_status().is_some() => {
                look::empty_state(Lucide::Archive, t.stash_not_repo, None, cx).into_any_element()
            }
            _ => match &self.stashes.list {
                None => look::loading_state(t.loading_stashes, cx).into_any_element(),
                Some(Err(error)) => div()
                    .p_3()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child((t.could_not_read_stashes)(error))
                    .into_any_element(),
                Some(Ok(list)) if list.is_empty() => look::empty_state(
                    Lucide::Archive,
                    t.no_stashes,
                    Some(t.no_stashes_hint.into()),
                    cx,
                )
                .into_any_element(),
                Some(Ok(list)) => self.render_stash_list(list, blocked, cx),
            },
        };
        v_flex()
            .size_full()
            .child(header)
            .children(self.render_stash_report(cx))
            .child(div().flex_1().min_h_0().child(body))
            .into_any_element()
    }

    /// The line saying how the last command in this folder ended.
    fn render_stash_report(&self, cx: &App) -> Option<AnyElement> {
        let (folder, op, result) = self.stashes.report.as_ref()?;
        if self.stashes.folder.as_ref() != Some(folder) {
            return None;
        }
        let t = t(cx);
        let theme = cx.theme();
        let (text, color) = match result {
            Ok(done) => (
                match done {
                    Done::Stashed => t.stashed.to_owned(),
                    Done::NothingToStash => t.nothing_to_stash.to_owned(),
                    Done::Applied => t.stash_applied.to_owned(),
                    Done::Popped => t.stash_popped.to_owned(),
                    Done::Dropped => t.stash_dropped.to_owned(),
                },
                theme.muted_foreground,
            ),
            Err(failure) => (
                match failure {
                    Failure::Conflicts => {
                        let kept = matches!(op, Op::Entry(Action::Pop, _));
                        (t.stash_conflicts)(kept)
                    }
                    Failure::WouldOverwrite(files) => (t.stash_would_overwrite)(&files.join(", ")),
                    Failure::Gone => t.stash_gone.to_owned(),
                    Failure::Other(said) => (t.stash_failed)(said),
                },
                if *failure == Failure::Conflicts {
                    theme.warning
                } else {
                    theme.danger
                },
            ),
        };
        Some(
            div()
                .flex_none()
                .px_3()
                .py_2()
                .border_b_1()
                .border_color(theme.border)
                .text_xs()
                .text_color(color)
                .child(text)
                .into_any_element(),
        )
    }

    fn render_stash_list(
        &self,
        list: &[Stash],
        blocked: Option<Blocked>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shown = self
            .changes
            .as_ref()
            .and_then(|(panel, _)| panel.read(cx).shown_stash().map(str::to_owned));
        let running = match &self.stashes.running {
            Some(Op::Entry(action, oid)) => Some((*action, oid.clone())),
            _ => None,
        };
        let now = Timestamp::now();
        let rows = list.iter().enumerate().map(|(index, entry)| {
            let selected = shown.as_deref() == Some(entry.oid.as_str());
            let busy = running
                .as_ref()
                .filter(|(_, oid)| *oid == entry.oid)
                .map(|(action, _)| *action);
            self.render_stash_row(index, entry, selected, busy, blocked.is_some(), now, cx)
        });
        v_flex()
            .id("stashes")
            .size_full()
            .overflow_y_scroll()
            .p_1()
            .gap_0p5()
            .children(rows)
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_stash_row(
        &self,
        index: usize,
        entry: &Stash,
        selected: bool,
        busy: Option<Action>,
        disabled: bool,
        now: Timestamp,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = t(cx);
        let theme = cx.theme();
        let (muted, hover) = (theme.muted_foreground, look::hover_fill(cx));
        let group = SharedString::from(format!("stash-row-{index}"));
        let title = stash_title(entry, cx);
        let mut meta = vec![entry.name()];
        meta.extend(entry.branch.clone());
        meta.extend(entry.created.map(|at| (t.ago)(Ago::between(at, now))));
        let action = |action: Action, icon: Lucide, tooltip: &'static str| {
            let picked = entry.clone();
            look::row_icon_button(
                SharedString::from(format!("stash-{index}-{action:?}")),
                icon,
                tooltip,
            )
            .loading(busy == Some(action))
            .disabled(disabled)
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.stash_action(action, &picked, window, cx);
            }))
        };
        let actions = h_flex()
            .flex_none()
            .gap_0p5()
            // The buttons keep their room and show while the pointer is on
            // the row, or while one of them runs.
            .when(busy.is_none(), |this| {
                this.invisible()
                    .group_hover(group.clone(), |style| style.visible())
            })
            .child(action(
                Action::Apply,
                Lucide::ArrowDownToLine,
                t.stash_apply,
            ))
            .child(action(Action::Pop, Lucide::ArchiveRestore, t.stash_pop))
            .child(action(Action::Drop, Lucide::Trash, t.stash_drop));
        let (click, menu) = (entry.clone(), entry.clone());
        let workspace = cx.weak_entity();
        h_flex()
            .id(SharedString::from(format!("stash-{index}")))
            .group(group)
            .w_full()
            .gap_2()
            .px_2()
            .py_1p5()
            .rounded(cx.theme().radius)
            .cursor_pointer()
            .when(selected, |this| this.bg(hover))
            .hover(move |style| style.bg(hover))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().text_sm().truncate().child(title))
                    .child(
                        h_flex()
                            .gap_2()
                            .min_w_0()
                            .text_xs()
                            .text_color(muted)
                            .children(meta.into_iter().enumerate().map(|(index, part)| {
                                div()
                                    .when(index == 0, |this| {
                                        this.flex_none()
                                            .font_family(cx.theme().mono_font_family.clone())
                                    })
                                    .when(index > 0, |this| this.min_w_0().truncate())
                                    .child(part)
                            })),
                    ),
            )
            .child(actions)
            .on_click(cx.listener(move |this, _, _, cx| this.show_stash(&click, cx)))
            .context_menu(move |popup, _, cx| {
                let t = l10n::t(cx);
                let item = |label: &'static str, run: Option<Action>| {
                    let (workspace, picked) = (workspace.clone(), menu.clone());
                    PopupMenuItem::new(label)
                        .disabled(run.is_some() && disabled)
                        .on_click(move |_, window, cx| {
                            let _ = workspace.update(cx, |this, cx| match run {
                                Some(action) => this.stash_action(action, &picked, window, cx),
                                None => this.show_stash(&picked, cx),
                            });
                        })
                };
                popup
                    .item(item(t.stash_show_changes, None))
                    .separator()
                    .item(item(t.stash_apply, Some(Action::Apply)))
                    .item(item(t.stash_pop, Some(Action::Pop)))
                    .item(item(t.stash_drop_ellipsis, Some(Action::Drop)))
            })
            .into_any_element()
    }

    fn stash_action(
        &mut self,
        action: Action,
        picked: &Stash,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            Action::Drop => self.confirm_drop_stash(picked, window, cx),
            _ => self.run_stash(Op::Entry(action, picked.oid.clone()), cx),
        }
    }
}

/// What a stash's row and the Changes tab call it.
fn stash_title(entry: &Stash, cx: &App) -> String {
    if entry.untitled {
        (t(cx).stash_untitled)(&entry.message)
    } else {
        entry.message.clone()
    }
}

/// Why a stash command cannot run, as a tooltip says it.
pub(super) fn blocked_text(reason: Blocked, cx: &App) -> &'static str {
    let t = t(cx);
    match reason {
        Blocked::Remote => t.stash_remote,
        Blocked::NoGit => t.git_cli_none,
        Blocked::NotRepo => t.stash_not_repo,
        Blocked::Busy => t.stash_busy,
        Blocked::NoChanges => t.nothing_to_stash,
    }
}
