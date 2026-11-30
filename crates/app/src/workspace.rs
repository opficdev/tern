//! The main window: the thread list beside the selected thread.

use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogClose, DialogFooter};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::PopupMenuItem;
use gpui_kit::component::sidebar::{
    Sidebar, SidebarFooter, SidebarGroup, SidebarHeader, SidebarMenu, SidebarMenuItem,
};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_client::{Endpoint, Shell, ThreadActivity, command, new_thread};
use tern_protocol::command::Command;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_protocol::shell::ThreadShell;

use crate::backend::{Backend, ConnectionStatus, Event};
use crate::thread_view::{ThreadView, ThreadViewEvent};

pub struct Workspace {
    shell: Shell,
    /// `None` when no server is configured.
    status: Option<ConnectionStatus>,
    selected: Option<ThreadId>,
    /// With no thread selected, the project a new thread would start in.
    draft: Option<ProjectId>,
    /// A thread the server started for us that the shell has not listed yet.
    /// It opens once it is listed.
    launched: Option<ThreadId>,
    thread_view: Entity<ThreadView>,
    /// `None` when no server is configured.
    backend: Option<Backend>,
    _follow_backend: Option<Task<()>>,
    _thread_view_events: Subscription,
}

impl Workspace {
    pub fn new(endpoint: Option<Endpoint>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let status = endpoint.as_ref().map(|_| ConnectionStatus::Connecting);
        let (backend, follow_backend) = endpoint
            .map(|endpoint| {
                let (backend, mut events) = Backend::start(endpoint);
                let follow = cx.spawn(async move |this, cx| {
                    while let Some(event) = events.recv().await {
                        let updated = this.update(cx, |this, cx| this.receive(event, cx));
                        if updated.is_err() {
                            // The window is gone. Dropping `events` stops the backend.
                            break;
                        }
                    }
                });
                (backend, follow)
            })
            .unzip();
        let thread_view = cx.new(|cx| ThreadView::new(window, cx));
        let thread_view_events = cx.subscribe(&thread_view, |this, _, event, cx| match event {
            ThreadViewEvent::Dispatch(command) => {
                if let Some(backend) = &this.backend {
                    backend.dispatch(command.clone());
                }
            }
            ThreadViewEvent::StartThread(text) => this.start_thread(text, cx),
        });
        Self {
            shell: Shell::default(),
            status,
            selected: None,
            draft: None,
            launched: None,
            thread_view,
            backend,
            _follow_backend: follow_backend,
            _thread_view_events: thread_view_events,
        }
    }

    fn receive(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Status(status) => {
                // The next connection sends the open thread again from a snapshot.
                if status == ConnectionStatus::Connecting {
                    self.thread_view.update(cx, ThreadView::reset);
                }
                self.status = Some(status);
            }
            Event::Shell(item) => {
                self.shell.apply(item);
                self.open_launched(cx);
                if let Some(selected) = &self.selected
                    && !self
                        .shell
                        .threads
                        .iter()
                        .any(|thread| &thread.id == selected)
                {
                    self.select(None, cx);
                }
            }
            // The conversation redraws itself. The sidebar has nothing new to show.
            Event::Thread(thread, item) => {
                self.thread_view
                    .update(cx, |view, cx| view.apply(&thread, item, cx));
                return;
            }
            Event::ThreadClosed(thread, reason) => {
                self.thread_view
                    .update(cx, |view, cx| view.close(&thread, reason, cx));
                return;
            }
            Event::Launched(thread) => {
                self.launched = Some(thread);
                self.open_launched(cx);
            }
            Event::CommandFailed(reason) => {
                self.thread_view
                    .update(cx, |view, cx| view.command_failed(reason, cx));
                return;
            }
        }
        cx.notify();
    }

    fn select(&mut self, thread: Option<ThreadId>, cx: &mut Context<Self>) {
        if self.selected == thread && self.draft.is_none() {
            return;
        }
        self.draft = None;
        self.selected = thread.clone();
        self.thread_view
            .update(cx, |view, cx| view.open(thread.clone(), cx));
        if let Some(backend) = &self.backend {
            backend.open_thread(thread);
        }
        cx.notify();
    }

    /// Shows an empty thread in `project` that its first message starts.
    fn new_thread(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        let Some(title) = self
            .shell
            .projects
            .iter()
            .find(|candidate| candidate.id == project)
            .map(|project| project.title.clone())
        else {
            return;
        };
        self.select(None, cx);
        self.draft = Some(project);
        self.thread_view
            .update(cx, |view, cx| view.start_draft(title.into(), cx));
        cx.notify();
    }

    fn start_thread(&mut self, text: &str, cx: &mut Context<Self>) {
        let (Some(project), Some(backend)) = (self.draft.clone(), &self.backend) else {
            return;
        };
        match new_thread::launch(&self.shell, project, text) {
            Some(launch) => backend.launch(launch),
            None => self.thread_view.update(cx, |view, cx| {
                view.command_failed(
                    "no thread on this server names a model to start with yet".into(),
                    cx,
                )
            }),
        }
    }

    /// Opens the thread the server started, once the shell lists it.
    fn open_launched(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = &self.launched else {
            return;
        };
        if self.shell.threads.iter().any(|row| &row.id == thread) {
            let thread = self.launched.take();
            self.select(thread, cx);
        }
    }

    fn selected_thread(&self) -> Option<&ThreadShell> {
        let selected = self.selected.as_ref()?;
        self.shell
            .threads
            .iter()
            .find(|thread| &thread.id == selected)
    }

    fn status_text(&self) -> SharedString {
        match &self.status {
            None => "No server configured".into(),
            Some(ConnectionStatus::Connecting) => "Connecting…".into(),
            Some(ConnectionStatus::Connected) if self.shell.synchronized => "Connected".into(),
            Some(ConnectionStatus::Connected) => "Loading threads…".into(),
            Some(ConnectionStatus::Disconnected(reason)) => {
                format!("Disconnected, retrying. {reason}").into()
            }
        }
    }

    fn thread_item(&self, thread: &ThreadShell, cx: &mut Context<Self>) -> SidebarMenuItem {
        let id = thread.id.clone();
        let (menu_id, title, workspace) = (
            thread.id.clone(),
            SharedString::from(thread.title.clone()),
            cx.weak_entity(),
        );
        let item = SidebarMenuItem::new(thread.title.clone())
            .active(self.selected.as_ref() == Some(&thread.id))
            .on_click(cx.listener(move |this, _, _, cx| this.select(Some(id.clone()), cx)))
            .context_menu(move |menu, _, _| {
                let action = |label: &'static str,
                              act: fn(
                    ThreadId,
                    SharedString,
                    WeakEntity<Workspace>,
                    &mut Window,
                    &mut App,
                )| {
                    let (id, title, workspace) =
                        (menu_id.clone(), title.clone(), workspace.clone());
                    PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        act(id.clone(), title.clone(), workspace.clone(), window, cx)
                    })
                };
                menu.item(action("Rename…", rename_dialog))
                    .item(action("Archive", |id, _, workspace, _, cx| {
                        dispatch(&workspace, command::archive_thread(id), cx)
                    }))
                    .separator()
                    .item(action("Delete…", delete_dialog))
            });
        match ThreadActivity::from(thread) {
            ThreadActivity::Working => item.suffix(|_, _| Spinner::new()),
            ThreadActivity::NeedsUser => item.suffix(|_, cx| dot(cx.theme().warning)),
            ThreadActivity::Failed => item.suffix(|_, cx| dot(cx.theme().danger)),
            ThreadActivity::Quiet => item,
        }
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let groups: Vec<_> = self
            .shell
            .projects
            .iter()
            .map(|project| {
                let threads = self.shell.listed_threads(&project.id);
                let id = project.id.clone();
                let workspace = cx.weak_entity();
                SidebarGroup::new(project.title.clone())
                    .suffix(move |_, _| {
                        let (id, workspace) = (id.clone(), workspace.clone());
                        Button::new(SharedString::from(format!("new-thread-{id}")))
                            .ghost()
                            .xsmall()
                            .label("+")
                            .tooltip("New thread")
                            .on_click(move |_, _, cx| {
                                let id = id.clone();
                                // The workspace outlives its sidebar.
                                let _ = workspace.update(cx, |this, cx| this.new_thread(id, cx));
                            })
                    })
                    .child(
                        SidebarMenu::new().children(
                            threads
                                .into_iter()
                                .map(|thread| self.thread_item(thread, cx)),
                        ),
                    )
            })
            .collect();

        Sidebar::new("threads")
            .collapsible(false)
            .header(SidebarHeader::new().child(Label::new("tern")))
            .children(groups)
            .footer(
                // A plain div wraps its text, so a long reason stays readable.
                SidebarFooter::new().child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(self.status_text()),
                ),
            )
    }

    fn render_main(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let main = v_flex().flex_1().min_w_0().h_full();
        if let Some(project) = self.draft.as_ref().and_then(|draft| {
            self.shell
                .projects
                .iter()
                .find(|project| &project.id == draft)
        }) {
            return main
                .child(
                    h_flex()
                        .flex_none()
                        .h_12()
                        .px_4()
                        .border_b_1()
                        .border_color(cx.theme().border)
                        .child(Label::new(format!("New thread in {}", project.title)).truncate()),
                )
                .child(div().flex_1().min_h_0().child(self.thread_view.clone()));
        }
        if let Some(thread) = self.selected_thread() {
            return main
                .child(
                    h_flex()
                        .flex_none()
                        .h_12()
                        .px_4()
                        .border_b_1()
                        .border_color(cx.theme().border)
                        .child(Label::new(thread.title.clone()).truncate()),
                )
                .child(div().flex_1().min_h_0().child(self.thread_view.clone()));
        }
        let message = match &self.status {
            None => "Set TERN_SERVER and TERN_TOKEN to connect to a server.",
            // Until the first snapshot lands there are no rows to choose from, and
            // the sidebar footer already says why.
            Some(_) if !self.shell.synchronized => "",
            Some(_) if self.shell.threads.is_empty() => "This server has no threads yet.",
            Some(_) => "Select a thread.",
        };
        main.items_center()
            .justify_center()
            .child(Label::new(message).text_color(cx.theme().muted_foreground))
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .size_full()
            .bg(cx.theme().background)
            .child(self.render_sidebar(cx))
            .child(self.render_main(cx))
    }
}

/// Sends `command` through the workspace's backend.
fn dispatch(workspace: &WeakEntity<Workspace>, command: Command, cx: &mut App) {
    // The workspace outlives its sidebar and dialogs.
    let _ = workspace.update(cx, |workspace, _| {
        if let Some(backend) = &workspace.backend {
            backend.dispatch(command);
        }
    });
}

fn rename_dialog(
    thread: ThreadId,
    title: SharedString,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let input = cx.new(|cx| InputState::new(window, cx).default_value(title.clone()));
    let focus = std::cell::Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus.replace(false) {
            input.focus_handle(cx).focus(window, cx);
            // Typing replaces the old title, as in other rename fields.
            input.update(cx, |input, cx| input.select_all(window, cx));
        }
        let (input, thread, title, workspace) = (
            input.clone(),
            thread.clone(),
            title.clone(),
            workspace.clone(),
        );
        let field = Input::new(&input);
        let rename = move |window: &mut Window, cx: &mut App| {
            let value = input.read(cx).value();
            if let Some(command) = command::rename_thread(thread.clone(), &title, &value) {
                dispatch(&workspace, command, cx);
            }
            window.close_dialog(cx);
        };
        let save = rename.clone();
        dialog
            .title("Rename thread")
            .child(field)
            // A plain dialog draws no buttons of its own, but Enter confirms it.
            .on_ok(move |_, window, cx| {
                rename(window, cx);
                false
            })
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().trigger(|button| button.label("Cancel")))
                    .child(
                        Button::new("rename")
                            .primary()
                            .label("Save")
                            .on_click(move |_, window, cx| save(window, cx)),
                    ),
            )
    });
}

fn delete_dialog(
    thread: ThreadId,
    title: SharedString,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (thread, workspace) = (thread.clone(), workspace.clone());
        alert
            .title("Delete thread?")
            .description(format!(
                "“{title}” and its history will be deleted. This cannot be undone."
            ))
            .ok_text("Delete")
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                dispatch(&workspace, command::delete_thread(thread.clone()), cx);
                true
            })
    });
}

fn dot(color: Hsla) -> impl IntoElement {
    div().size_2().rounded_full().bg(color)
}
