//! The main window: the thread list beside the selected thread.

use gpui_kit::component::label::Label;
use gpui_kit::component::sidebar::{
    Sidebar, SidebarFooter, SidebarGroup, SidebarHeader, SidebarMenu, SidebarMenuItem,
};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::*;
use gpui_kit::*;
use tern_client::{Endpoint, Shell, ThreadActivity};
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::ThreadShell;

use crate::backend::{Backend, ConnectionStatus, Event};
use crate::thread_view::{Dispatch, ThreadView};

pub struct Workspace {
    shell: Shell,
    /// `None` when no server is configured.
    status: Option<ConnectionStatus>,
    selected: Option<ThreadId>,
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
        let thread_view_events = cx.subscribe(&thread_view, |this, _, Dispatch(command), _| {
            if let Some(backend) = &this.backend {
                backend.dispatch(command.clone());
            }
        });
        Self {
            shell: Shell::default(),
            status,
            selected: None,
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
            Event::CommandFailed(reason) => {
                self.thread_view
                    .update(cx, |view, cx| view.command_failed(reason, cx));
                return;
            }
        }
        cx.notify();
    }

    fn select(&mut self, thread: Option<ThreadId>, cx: &mut Context<Self>) {
        if self.selected == thread {
            return;
        }
        self.selected = thread.clone();
        self.thread_view
            .update(cx, |view, cx| view.open(thread.clone(), cx));
        if let Some(backend) = &self.backend {
            backend.open_thread(thread);
        }
        cx.notify();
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
        let item = SidebarMenuItem::new(thread.title.clone())
            .active(self.selected.as_ref() == Some(&thread.id))
            .on_click(cx.listener(move |this, _, _, cx| this.select(Some(id.clone()), cx)));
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
                SidebarGroup::new(project.title.clone()).child(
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

fn dot(color: Hsla) -> impl IntoElement {
    div().size_2().rounded_full().bg(color)
}
