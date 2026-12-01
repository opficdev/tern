//! The terminal drawer under the conversation, as upstream's thread
//! terminal drawer and Orca's terminal pane sit: the thread's terminals as
//! tabs, the one on screen below them, and a top edge dragged to resize it.
//!
//! Terminals belong to their thread and keep running while another thread
//! shows, so switching back shows them as they were.

use std::collections::HashMap;

use gpui_kit::component::tab::{Tab, TabBar};
use tern_client::terminals::{Label, Sessions, Toggled};
use tern_protocol::terminal::{AttachEvent, MetadataEvent};

use super::right_panel::NoDragImage;
use super::*;
use crate::terminal_view::{TerminalEvent, TerminalView};

/// What a drag on the drawer's top edge carries.
pub(super) struct TerminalResize;

/// The drawer's height until the user drags it.
const DEFAULT_HEIGHT: f32 = 300.;
const MIN_HEIGHT: f32 = 120.;
/// The least room the conversation keeps above the drawer.
const MIN_CONVERSATION: f32 = 200.;

/// A server's terminals: which each thread has, and the views of those
/// shown so far.
#[derive(Default)]
pub(super) struct ServerTerminals {
    sessions: Sessions,
    views: HashMap<(ThreadId, String), (Entity<TerminalView>, Subscription)>,
}

/// The drawer's height, kept while tern runs.
pub(super) struct DrawerHeight {
    height: f32,
    dragged: Option<f32>,
    /// Where the drawer's bottom edge was last drawn, which a drag on its
    /// top edge measures from.
    bottom: std::rc::Rc<std::cell::Cell<Pixels>>,
}

impl Default for DrawerHeight {
    fn default() -> Self {
        Self {
            height: DEFAULT_HEIGHT,
            dragged: None,
            bottom: Default::default(),
        }
    }
}

impl Workspace {
    fn terminals_mut(&mut self) -> Option<&mut ServerTerminals> {
        self.servers
            .active_mut()
            .map(|server| &mut server.terminals)
    }

    /// Shows the selected thread's terminals, starting one if it has none,
    /// or puts them away still running.
    pub(super) fn toggle_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.selected.clone() else {
            return;
        };
        if self.draft.is_some() || self.thread_folder().is_none() {
            return;
        }
        let Some(terminals) = self.terminals_mut() else {
            return;
        };
        match terminals.sessions.toggle(&thread) {
            Toggled::Opened { .. } => self.show_terminal(window, cx),
            Toggled::Closed => self.thread_view.update(cx, |view, cx| {
                view.focus_composer(window, cx);
            }),
        }
        cx.notify();
    }

    /// Starts another terminal in the selected thread and shows it.
    pub(super) fn new_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.selected.clone() else {
            return;
        };
        if self.draft.is_some() || self.thread_folder().is_none() {
            return;
        }
        let Some(terminals) = self.terminals_mut() else {
            return;
        };
        terminals.sessions.open_new(&thread);
        self.show_terminal(window, cx);
        cx.notify();
    }

    /// Ends the terminal on screen.
    pub(super) fn close_active_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(thread), Some(key)) = (self.selected.clone(), self.servers.active_key().cloned())
        else {
            return;
        };
        let Some(id) = self
            .servers
            .active()
            .and_then(|server| server.terminals.sessions.active(&thread))
            .map(str::to_owned)
        else {
            return;
        };
        self.close_terminal(&key, &thread, &id, cx);
        self.show_terminal(window, cx);
    }

    /// Shows the terminal `delta` tabs away from the one on screen.
    pub(super) fn step_terminal(
        &mut self,
        delta: isize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.selected.clone() else {
            return;
        };
        let Some(terminals) = self.terminals_mut() else {
            return;
        };
        terminals.sessions.step(&thread, delta);
        self.show_terminal(window, cx);
        cx.notify();
    }

    fn select_terminal(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.selected.clone() else {
            return;
        };
        let Some(terminals) = self.terminals_mut() else {
            return;
        };
        if terminals.sessions.select(&thread, id) {
            self.show_terminal(window, cx);
            cx.notify();
        }
    }

    /// Ends a terminal of a thread on `server` and takes its tab away. The
    /// conversation takes focus back when the drawer closes with it.
    fn close_terminal(
        &mut self,
        server: &ServerKey,
        thread: &ThreadId,
        id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(entry) = self.servers.get_mut(server) else {
            return;
        };
        entry.terminals.sessions.close(thread, id);
        entry
            .terminals
            .views
            .remove(&(thread.clone(), id.to_owned()));
        entry.backend.close_terminal(thread.clone(), id.to_owned());
        cx.notify();
    }

    /// Makes the view of the selected thread's terminal on screen, if it
    /// has none yet, and gives it focus.
    fn show_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.ensure_terminal_view(cx) {
            Some(view) => view.update(cx, |view, cx| view.focus(window, cx)),
            None => self
                .thread_view
                .update(cx, |view, cx| view.focus_composer(window, cx)),
        }
    }

    /// The view of the terminal the selected thread shows, made the first
    /// time it shows.
    pub(super) fn ensure_terminal_view(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<Entity<TerminalView>> {
        let thread = self.selected.clone()?;
        let folder = self.thread_folder()?;
        let worktree = self
            .selected_thread()
            .and_then(|thread| thread.worktree_path.clone());
        let key = self.servers.active_key()?.clone();
        let server = self.servers.active_mut()?;
        if !server.terminals.sessions.is_open(&thread) {
            return None;
        }
        let id = server.terminals.sessions.active(&thread)?.to_owned();
        if let Some((view, _)) = server.terminals.views.get(&(thread.clone(), id.clone())) {
            return Some(view.clone());
        }
        let backend = server.backend.clone();
        let view = cx
            .new(|cx| TerminalView::new(thread.clone(), id.clone(), folder, worktree, backend, cx));
        let (closing_thread, closing_id) = (thread.clone(), id.clone());
        let events = cx.subscribe(&view, move |this, _, event, cx| match event {
            TerminalEvent::Exited => {
                let on_screen = this.servers.is_active(&key)
                    && this.selected.as_ref() == Some(&closing_thread)
                    && this
                        .servers
                        .active()
                        .and_then(|server| server.terminals.sessions.active(&closing_thread))
                        == Some(closing_id.as_str());
                this.close_terminal(&key, &closing_thread, &closing_id, cx);
                // The next frame moves focus on, to the next tab or the composer.
                this.refocus_after_terminal |= on_screen;
            }
        });
        server
            .terminals
            .views
            .insert((thread, id), (view.clone(), events));
        Some(view)
    }

    /// Takes an item of a terminal's stream from `from`, whichever server is
    /// on screen, as its shell keeps running.
    pub(super) fn receive_terminal(
        &mut self,
        from: &ServerKey,
        thread: ThreadId,
        terminal: String,
        event: AttachEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = self.servers.get(from) else {
            return;
        };
        if let Some((view, _)) = server.terminals.views.get(&(thread, terminal)) {
            view.update(cx, |view, cx| view.receive(event, cx));
        }
    }

    /// Follows the server's list of terminals, so those started before
    /// tern launched get tabs.
    pub(super) fn receive_terminal_metadata(
        &mut self,
        from: &ServerKey,
        event: MetadataEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = self.servers.get_mut(from) else {
            return;
        };
        server.terminals.sessions.apply(&event);
        // A terminal the server ended elsewhere goes with its tab, and is
        // not followed again after a reconnect.
        let sessions = &server.terminals.sessions;
        let gone: Vec<(ThreadId, String)> = server
            .terminals
            .views
            .keys()
            .filter(|(thread, id)| !sessions.tabs(thread).iter().any(|tab| &tab.id == id))
            .cloned()
            .collect();
        for (thread, id) in gone {
            server.terminals.views.remove(&(thread.clone(), id.clone()));
            server.backend.close_terminal(thread, id);
        }
        if self.servers.is_active(from) {
            self.ensure_terminal_view(cx);
            cx.notify();
        }
    }

    pub(super) fn drag_terminal_edge(
        &mut self,
        y: Pixels,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let bottom = self.terminal_height.bottom.get();
        let max = (f32::from(window.bounds().size.height) - MIN_CONVERSATION).max(MIN_HEIGHT);
        let height = f32::from(bottom - y);
        self.terminal_height.dragged = Some(height.clamp(MIN_HEIGHT, max));
        cx.notify();
    }

    pub(super) fn end_terminal_drag(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.drag_terminal_edge(window.mouse_position().y, window, cx);
        if let Some(height) = self.terminal_height.dragged.take() {
            self.terminal_height.height = height;
        }
    }

    /// The drawer of the selected thread, while it is open.
    pub(super) fn render_terminal_drawer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if std::mem::take(&mut self.refocus_after_terminal) {
            self.show_terminal(window, cx);
        }
        let thread = self.selected.clone()?;
        if self.draft.is_some() {
            return None;
        }
        let view = self.ensure_terminal_view(cx)?;
        let sessions = &self.servers.active()?.terminals.sessions;
        let tabs = sessions.tabs(&thread).to_vec();
        let active = sessions.active(&thread).map(str::to_owned);
        let t = t(cx);
        let selected = tabs
            .iter()
            .position(|tab| Some(&tab.id) == active.as_ref())
            .unwrap_or_default();
        let strip_tabs: Vec<Tab> = tabs
            .iter()
            .enumerate()
            .map(|(index, tab)| {
                let label: SharedString = match &tab.label {
                    Label::Numbered(number) => (t.terminal_n)(*number).into(),
                    Label::Named(name) => name.clone().into(),
                };
                let closing = tab.id.clone();
                Tab::new()
                    .aria_label(label.clone())
                    .child(
                        h_flex()
                            .gap(px(6.))
                            .items_center()
                            .min_w_0()
                            .child(Icon::new(Lucide::SquareTerminal).small())
                            .child(
                                div()
                                    .min_w_0()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(label),
                            ),
                    )
                    .suffix(
                        Button::new(("close-terminal", index))
                            .ghost()
                            .xsmall()
                            .icon(IconName::Close)
                            .tooltip(t.close_terminal)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                if let (Some(key), Some(thread)) =
                                    (this.servers.active_key().cloned(), this.selected.clone())
                                {
                                    this.close_terminal(&key, &thread, &closing, cx);
                                    this.show_terminal(window, cx);
                                }
                            })),
                    )
            })
            .collect();
        let ids: Vec<String> = tabs.iter().map(|tab| tab.id.clone()).collect();
        let strip = TabBar::new("terminal-tabs")
            .selected_index(selected)
            .on_click(cx.listener(move |this, index: &usize, window, cx| {
                if let Some(id) = ids.get(*index) {
                    this.select_terminal(id, window, cx);
                }
            }))
            .children(strip_tabs)
            .suffix(
                h_flex()
                    .gap_1()
                    .px_1()
                    .child(
                        Button::new("new-terminal")
                            .ghost()
                            .small()
                            .icon(IconName::Plus)
                            .tooltip_with_action(t.new_terminal, &NewTerminal, None)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.new_terminal(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("hide-terminal")
                            .ghost()
                            .small()
                            .icon(IconName::ChevronDown)
                            .tooltip_with_action(t.hide_terminal, &ToggleTerminal, None)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.toggle_terminal(window, cx)),
                            ),
                    ),
            );
        let height = self
            .terminal_height
            .dragged
            .unwrap_or(self.terminal_height.height);
        let theme = cx.theme();
        Some(
            v_flex()
                .relative()
                .flex_none()
                .h(px(height))
                .border_t_1()
                .border_color(theme.border)
                .bg(theme.background)
                .child({
                    let bottom = self.terminal_height.bottom.clone();
                    canvas(move |area, _, _| bottom.set(area.bottom()), |_, _, _, _| {})
                        .absolute()
                        .size_full()
                })
                .child(strip)
                .child(div().flex_1().min_h_0().child(view))
                .child(
                    // The drawer's top edge, dragged to resize it.
                    resize_edge(self.terminal_height.dragged.is_some(), cx)
                        .on_drag(TerminalResize, |_, _, _, cx| cx.new(|_| NoDragImage))
                        .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                            if event.click_count() == 2 {
                                this.terminal_height.height = DEFAULT_HEIGHT;
                                this.terminal_height.dragged = None;
                                cx.notify();
                            }
                        })),
                )
                .into_any_element(),
        )
    }
}

/// The drawer's top edge: a thin line that shows while it is hovered or
/// dragged.
fn resize_edge(dragging: bool, cx: &App) -> Stateful<Div> {
    let id = "terminal-edge";
    let line = cx.theme().primary.opacity(0.6);
    div()
        .id(id)
        .group(id)
        .absolute()
        .left_0()
        .top(px(-3.))
        .h(px(6.))
        .w_full()
        .flex()
        .flex_col()
        .justify_center()
        .cursor_row_resize()
        .child(
            div()
                .h(px(2.))
                .w_full()
                .when(dragging, |this| this.bg(line))
                .group_hover(id, |this| this.bg(line)),
        )
}

impl ServerTerminals {
    /// Whether `thread` shows its drawer.
    pub(super) fn is_open(&self, thread: &ThreadId) -> bool {
        self.sessions.is_open(thread)
    }
}
