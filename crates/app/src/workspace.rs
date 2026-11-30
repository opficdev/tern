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

use crate::backend::{self, ConnectionStatus, ShellEvent};

pub struct Workspace {
    shell: Shell,
    /// `None` when no server is configured.
    status: Option<ConnectionStatus>,
    selected: Option<ThreadId>,
    _follow_shell: Option<Task<()>>,
}

impl Workspace {
    pub fn new(endpoint: Option<Endpoint>, cx: &mut Context<Self>) -> Self {
        let status = endpoint.as_ref().map(|_| ConnectionStatus::Connecting);
        let follow_shell = endpoint.map(|endpoint| {
            let mut events = backend::follow_shell(endpoint);
            cx.spawn(async move |this, cx| {
                while let Some(event) = events.recv().await {
                    let updated = this.update(cx, |this, cx| this.receive(event, cx));
                    if updated.is_err() {
                        // The window is gone. Dropping `events` stops the backend.
                        break;
                    }
                }
            })
        });
        Self {
            shell: Shell::default(),
            status,
            selected: None,
            _follow_shell: follow_shell,
        }
    }

    fn receive(&mut self, event: ShellEvent, cx: &mut Context<Self>) {
        match event {
            ShellEvent::Status(status) => self.status = Some(status),
            ShellEvent::Item(item) => {
                self.shell.apply(item);
                if let Some(selected) = &self.selected
                    && !self
                        .shell
                        .threads
                        .iter()
                        .any(|thread| &thread.id == selected)
                {
                    self.selected = None;
                }
            }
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
            .on_click(cx.listener(move |this, _, _, cx| {
                this.selected = Some(id.clone());
                cx.notify();
            }));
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
        let message: SharedString = match (self.selected_thread(), &self.status) {
            (Some(thread), _) => thread.title.clone().into(),
            (None, None) => "Set TERN_SERVER and TERN_TOKEN to connect to a server.".into(),
            // Until the first snapshot lands there are no rows to choose from, and
            // the sidebar footer already says why.
            (None, Some(_)) if !self.shell.synchronized => "".into(),
            (None, Some(_)) if self.shell.threads.is_empty() => {
                "This server has no threads yet.".into()
            }
            (None, Some(_)) => "Select a thread.".into(),
        };
        let color = if self.selected_thread().is_some() {
            cx.theme().foreground
        } else {
            cx.theme().muted_foreground
        };
        v_flex()
            .flex_1()
            .h_full()
            .items_center()
            .justify_center()
            .child(Label::new(message).text_color(color))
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
