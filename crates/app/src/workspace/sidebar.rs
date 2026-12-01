//! The sidebar: a search, the threads as cards under their project groups
//! and shelves, and a footer with the settled threads and the app's pages.
//!
//! The list draws only the rows on screen. Its rows are plain data, worked
//! out again only when what they depend on changes, and a change splices in
//! only the rows that differ, so the rows around keep their place.

use std::collections::BTreeSet;
use std::rc::Rc;

use gpui_kit::component::menu::ContextMenuExt as _;
use tern_core::timestamps::Ago;
use tern_sidebar::row_layout::Item;
use tern_sidebar::status::{self, Elapsed, Status};
use tern_sidebar::{Entry, Group, Heading, SidebarSettings, View, badge, width};

use super::*;

/// One row of the sidebar's list, apart from how it draws, so a list that
/// did not change keeps its rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Row {
    /// A server's name, while more than one is followed.
    Server(ServerKey),
    /// Why a server lists nothing yet.
    ServerNote(ServerKey),
    /// What the server's list holds. `lines` is how many lines a thread's
    /// card shows, which sets its height.
    Entry {
        server: ServerKey,
        entry: Entry,
        lines: usize,
    },
    /// The heading over the threads the server found by their messages.
    FoundHeading,
    Found {
        id: ThreadId,
        lines: usize,
    },
}

/// What the rows depend on beyond the servers' news, which bumps
/// [`Workspace::sidebar_epoch`].
#[derive(Debug, Clone, PartialEq)]
pub(super) struct RowsKey {
    epoch: u64,
    active: Option<ServerKey>,
    query: String,
    shelves: Shelves,
    settings: SidebarSettings,
    collapsed: BTreeSet<String>,
    found: Vec<ThreadId>,
    /// The minute, for snoozes that end.
    minute: i64,
}

/// The sidebar's list and what it shows.
pub(super) struct SidebarList {
    pub state: ListState,
    pub rows: Rc<Vec<Row>>,
    key: Option<RowsKey>,
    /// The settled threads the footer counts.
    pub settled: usize,
    /// Whether the list scrolls to the settled threads once they show.
    pub reveal_settled: bool,
}

impl Default for SidebarList {
    fn default() -> Self {
        Self {
            state: ListState::new(0, ListAlignment::Top, px(200.)),
            rows: Rc::default(),
            key: None,
            settled: 0,
            reveal_settled: false,
        }
    }
}

/// Dragged to resize the sidebar.
#[derive(Clone)]
pub(super) struct SidebarResize;

/// The badge colors upstream picks from, in its order, as Tailwind's 600
/// shade for light and 400 for dark.
const BADGE_COLORS: [(u32, u32); badge::COLORS] = [
    (0x4b5563, 0x9ca3af),
    (0xdc2626, 0xf87171),
    (0xea580c, 0xfb923c),
    (0xd97706, 0xfbbf24),
    (0xca8a04, 0xfacc15),
    (0x65a30d, 0xa3e635),
    (0x16a34a, 0x4ade80),
    (0x059669, 0x34d399),
    (0x0d9488, 0x2dd4bf),
    (0x0891b2, 0x22d3ee),
    (0x0284c7, 0x38bdf8),
    (0x2563eb, 0x60a5fa),
    (0x4f46e5, 0x818cf8),
    (0x7c3aed, 0xa78bfa),
    (0x9333ea, 0xc084fc),
    (0xc026d3, 0xe879f9),
    (0xdb2777, 0xf472b6),
    (0xe11d48, 0xfb7185),
];

/// A line of a card, the room between lines, and the space around them, as
/// upstream's thread rows: 8px above and below, lines 2px apart.
const LINE_HEIGHT: f32 = 20.;
const LINE_GAP: f32 = 2.;
const CARD_PADDING: f32 = 8.;

/// A project's badge: its monogram on its color.
pub(super) fn project_badge(name: &str, cx: &App) -> Div {
    let (light, dark) = BADGE_COLORS[badge::color(name)];
    let color: Hsla = rgb(if cx.theme().mode.is_dark() {
        dark
    } else {
        light
    })
    .into();
    div()
        .flex_none()
        .size(px(16.))
        .rounded(px(4.))
        .bg(color.opacity(0.14))
        .text_color(color)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(8.25))
        .font_weight(FontWeight::BOLD)
        .font_family(cx.theme().mono_font_family.clone())
        .child(badge::monogram(name))
}

/// The pull requests a row counts: those the user did not dismiss.
fn shown_pull_requests(thread: &ThreadShell) -> usize {
    thread
        .pull_requests
        .iter()
        .filter(|link| link.source != "stack-dismissed")
        .count()
}

/// Whether `thread` has something to show for `item`.
fn shows(thread: &ThreadShell, item: Item) -> bool {
    match item {
        Item::Branch => thread.branch.is_some(),
        Item::PullRequest => shown_pull_requests(thread) > 0,
        Item::Spacer => false,
        _ => true,
    }
}

/// How many lines `thread`'s card shows.
fn card_lines(settings: &SidebarSettings, thread: &ThreadShell, grouped: bool) -> usize {
    settings
        .row_layout
        .row_lines(grouped, |item| shows(thread, item))
        .count()
}

/// Where a row's content starts, upstream's `--sidebar-row-content-inset`.
const ROW_INSET: f32 = 10.;
/// The room between a group header's icon and the project's name,
/// upstream's `gap-2.5`.
const GROUP_GAP: f32 = 10.;
/// Where the content of a row in a group starts: under the project's name,
/// past the header's inset, its 16px icon and the gap (`ps-9`).
const GROUPED_INSET: f32 = ROW_INSET + 16. + GROUP_GAP;

fn card_height(lines: usize) -> Pixels {
    let gaps = lines.saturating_sub(1) as f32;
    px(CARD_PADDING * 2. + LINE_HEIGHT * lines as f32 + LINE_GAP * gaps)
}

impl Workspace {
    /// The width the sidebar has now, as dragged or as set.
    pub(super) fn sidebar_width(&self, window: &Window, cx: &App) -> f32 {
        let window = f32::from(window.viewport_size().width);
        let set = self
            .dragged_sidebar_width
            .unwrap_or_else(|| f32::from(prefs::get(cx).sidebar_width));
        width::clamp(set, window)
    }

    /// Follows the sidebar's edge as it is dragged.
    pub(super) fn drag_sidebar_edge(&mut self, x: Pixels, window: &Window, cx: &mut Context<Self>) {
        let window = f32::from(window.viewport_size().width);
        self.dragged_sidebar_width = Some(width::clamp(f32::from(x), window));
        cx.notify();
    }

    /// Keeps the width a drag on the sidebar's edge left.
    pub(super) fn end_sidebar_drag(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.drag_sidebar_edge(window.mouse_position().x, window, cx);
        if let Some(width) = self.dragged_sidebar_width.take() {
            prefs::set_sidebar_width(width, cx);
        }
    }

    /// A line under the search when the list below it would be empty.
    pub(super) fn sidebar_note(&self, cx: &App) -> Option<&'static str> {
        let query = self.search.read(cx).value();
        let searching = !query.trim().is_empty();
        let none_match = !self.sidebar.rows.iter().any(|row| {
            matches!(
                row,
                Row::Found { .. }
                    | Row::Entry {
                        entry: Entry::Working(_) | Entry::Thread { .. },
                        ..
                    }
            )
        });
        (searching && none_match).then_some(sidebar_text(cx).no_thread_matches)
    }

    /// Asks the server for the threads whose messages match the search, once
    /// typing pauses.
    pub(super) fn search_messages(&mut self, cx: &mut Context<Self>) {
        let Some(query) = search::server_query(&self.search.read(cx).value()) else {
            self.message_search = None;
            self._search_wait = None;
            return;
        };
        if self
            .message_search
            .as_ref()
            .is_some_and(|(searched, _)| *searched == query)
        {
            return;
        }
        self._search_wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(search::DEBOUNCE_MS))
                .await;
            let _ = this.update(cx, |this, _| {
                if let Some(backend) = this.backend() {
                    backend.search_threads(query);
                }
            });
        }));
    }

    /// The threads to list for their messages under the current search.
    pub(super) fn found_in_messages(&self, query: &str) -> Vec<&ThreadShell> {
        match (&self.message_search, search::server_query(query)) {
            (Some((searched, matches)), Some(current)) if *searched == current => {
                search::message_matches(self.shell(), query, matches)
                    .into_iter()
                    .map(|(thread, _)| thread)
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// The shelves the list opens: those the user opened, or every one while
    /// searching, since their threads stay searchable.
    pub(super) fn shelves_shown(&self, query: &str) -> Shelves {
        if query.trim().is_empty() {
            self.shelves
        } else {
            Shelves {
                snoozed: true,
                settled: true,
            }
        }
    }

    /// The active server's list as the sidebar shows it now, for the
    /// shortcuts that step through it.
    pub(super) fn listing(&self, cx: &App) -> tern_sidebar::Listing {
        let prefs = prefs::get(cx);
        let query = self.search.read(cx).value();
        self.shell().sidebar(&View {
            settings: &prefs.sidebar,
            query: &query,
            shelves: self.shelves_shown(&query),
            collapsed: &prefs.collapsed_groups,
            now: Timestamp::now(),
        })
    }

    /// Works the rows out again when what they depend on changed, and
    /// splices into the list only those that differ.
    pub(super) fn sync_sidebar(&mut self, cx: &App) {
        let prefs = prefs::get(cx);
        let query = self.search.read(cx).value().to_string();
        let now = Timestamp::now();
        let found: Vec<ThreadId> = self
            .found_in_messages(&query)
            .into_iter()
            .map(|thread| thread.id.clone())
            .collect();
        let key = RowsKey {
            epoch: self.sidebar_epoch,
            active: self.servers.active_key().cloned(),
            query,
            shelves: self.shelves,
            settings: prefs.sidebar.clone(),
            collapsed: prefs.collapsed_groups.clone(),
            found,
            minute: now.as_second() / 60,
        };
        if self.sidebar.key.as_ref() == Some(&key) {
            return;
        }
        let shelves = self.shelves_shown(&key.query);
        let several = self.servers.len() > 1;
        let mut rows = Vec::new();
        let mut settled = 0;
        for (server_key, server) in self.servers.iter() {
            if several {
                rows.push(Row::Server(server_key.clone()));
            }
            // With one server, the footer already says how its connection is.
            let waiting =
                !matches!(server.status, ConnectionStatus::Connected) || !server.shell.synchronized;
            if several && waiting {
                rows.push(Row::ServerNote(server_key.clone()));
            }
            let listing = server.shell.sidebar(&View {
                settings: &key.settings,
                query: &key.query,
                shelves,
                collapsed: &key.collapsed,
                now,
            });
            settled += listing.settled;
            let find = |id: &ThreadId| server.shell.threads.iter().find(|thread| &thread.id == id);
            for entry in listing.entries {
                let lines = match &entry {
                    Entry::Working(id) => {
                        find(id).map(|thread| card_lines(&key.settings, thread, false))
                    }
                    Entry::Thread { id, grouped } => {
                        find(id).map(|thread| card_lines(&key.settings, thread, *grouped))
                    }
                    _ => Some(0),
                };
                rows.push(Row::Entry {
                    server: server_key.clone(),
                    entry,
                    lines: lines.unwrap_or(0),
                });
            }
        }
        if !key.found.is_empty() {
            rows.push(Row::FoundHeading);
            for id in &key.found {
                let lines = self
                    .shell()
                    .threads
                    .iter()
                    .find(|thread| &thread.id == id)
                    .map_or(0, |thread| card_lines(&key.settings, thread, false));
                rows.push(Row::Found {
                    id: id.clone(),
                    lines,
                });
            }
        }
        let old = &self.sidebar.rows;
        let prefix = old.iter().zip(&rows).take_while(|(a, b)| a == b).count();
        let rest = old.len().min(rows.len()) - prefix;
        let suffix = old
            .iter()
            .rev()
            .zip(rows.iter().rev())
            .take(rest)
            .take_while(|(a, b)| a == b)
            .count();
        if prefix != old.len() || old.len() != rows.len() {
            // The list keeps the row at its top in view, so rows put in
            // above it would scroll the list down. A list at its top stays
            // there instead, as does one that was empty.
            let top = ListOffset {
                item_ix: 0,
                offset_in_item: px(0.),
            };
            let at_top = old.is_empty() || self.sidebar.state.logical_scroll_top() == top;
            self.sidebar
                .state
                .splice(prefix..old.len() - suffix, rows.len() - prefix - suffix);
            if at_top {
                self.sidebar.state.scroll_to(top);
            }
        }
        if std::mem::take(&mut self.sidebar.reveal_settled)
            && let Some(index) = rows.iter().position(|row| {
                matches!(
                    row,
                    Row::Entry {
                        entry: Entry::Heading(Heading::Settled { .. }),
                        ..
                    }
                )
            })
        {
            self.sidebar.state.scroll_to(ListOffset {
                item_ix: index,
                offset_in_item: px(0.),
            });
        }
        self.sidebar.rows = Rc::new(rows);
        self.sidebar.settled = settled;
        self.sidebar.key = Some(key);
    }

    pub(super) fn render_sidebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        self.sync_sidebar(cx);
        let t = t(cx);
        let theme = cx.theme();
        let width = self.sidebar_width(window, cx);
        let dragging = self.dragged_sidebar_width.is_some();
        let list = list(
            self.sidebar.state.clone(),
            cx.processor(|this, index: usize, window, cx| this.render_row(index, window, cx)),
        )
        .size_full();
        let header = v_flex()
            .w_full()
            .gap_2()
            .px_2()
            .pt_2()
            .pb_1()
            .child(
                h_flex()
                    .gap_1()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&self.search)
                                .appearance(false)
                                .prefix(
                                    Icon::new(IconName::Search)
                                        .small()
                                        .text_color(cx.theme().muted_foreground)
                                        .mr_1(),
                                )
                                .cleanable(true),
                        ),
                    )
                    .child(
                        Button::new("sidebar-add-project")
                            .ghost()
                            .small()
                            .size(px(28.))
                            .icon(Icon::empty().path("icons/folder-plus.svg"))
                            .tooltip(t.add_project)
                            .disabled(self.backend().is_none())
                            .on_click(
                                cx.listener(|this, _, window, cx| this.pick_project(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("sidebar-new-thread")
                            .ghost()
                            .small()
                            .size(px(28.))
                            .icon(Icon::empty().path("icons/square-pen.svg"))
                            .tooltip(t.new_thread)
                            .disabled(self.backend().is_none())
                            .on_click(cx.listener(|this, _, _, cx| this.new_thread_here(cx))),
                    ),
            )
            .when_some(self.sidebar_note(cx), |this, note| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(note),
                )
            });
        v_flex()
            .relative()
            .w(px(width))
            .flex_none()
            .h_full()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(header)
            .child(div().flex_1().min_h_0().px_2().child(list))
            .child(self.render_sidebar_footer(cx))
            .child(
                right_panel::resize_edge("sidebar-edge", dragging, cx)
                    .right(px(-3.))
                    .on_drag(SidebarResize, |_, _, _, cx| {
                        cx.new(|_| right_panel::NoDragImage)
                    })
                    .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                        if event.click_count() == 2 {
                            this.dragged_sidebar_width = None;
                            prefs::set_sidebar_width(width::DEFAULT, cx);
                        }
                    })),
            )
    }

    /// The footer: news and errors, the servers, the settled threads, and a
    /// row of the app's pages.
    fn render_sidebar_footer(&self, cx: &mut Context<Self>) -> Div {
        let t = t(cx);
        let st = sidebar_text(cx);
        let theme = cx.theme();
        let connected = self.backend().is_some();
        let settled = self.sidebar.settled;
        let settled_open = self.shelves.settled;
        let has_pull_request = self.thread_pull_request().is_some();
        let icon = |id: &'static str, icon: Icon, tooltip: &'static str| {
            look::icon_button(id, icon, tooltip).size(px(32.))
        };
        let notes = v_flex()
            .w_full()
            .min_w_0()
            .gap_1()
            .px_2()
            .text_xs()
            .text_color(theme.muted_foreground)
            // The connection, with a dot in its color, and the server
            // buttons on one line. With more servers, each server's row says
            // how it is, so the line keeps only the buttons.
            .child({
                let workspace = cx.weak_entity();
                let active = self
                    .server_names()
                    .into_iter()
                    .find(|(key, _)| self.servers.is_active(key));
                let lone = self.servers.len() < 2;
                h_flex()
                    .w_full()
                    .min_h(px(24.))
                    .gap_1p5()
                    .when(lone, |this| {
                        this.children(
                            self.servers
                                .active()
                                .map(|server| dot(status_color(server, cx)).into_any_element()),
                        )
                        .child(div().min_w_0().truncate().child(self.status_text(cx)))
                    })
                    .child(div().flex_1())
                    .when(!self.servers.is_empty(), |this| {
                        this.child(
                            look::icon_button("add-server", IconName::Plus, t.add_server).on_click(
                                cx.listener(|this, _, window, cx| {
                                    tern_servers_view::connect::add_server(this, window, cx)
                                }),
                            ),
                        )
                        .children(active.map(|(key, name)| {
                            look::icon_button(
                                "remove-server",
                                Icon::empty().path("icons/server-off.svg"),
                                t.remove_server,
                            )
                            .on_click(move |_, window, cx| {
                                remove_server_dialog(
                                    key.clone(),
                                    name.clone().into(),
                                    workspace.clone(),
                                    window,
                                    cx,
                                )
                            })
                        }))
                    })
            })
            .when_some(self.undos.notice(), |this, (action, count)| {
                this.child(
                    h_flex()
                        .w_full()
                        .gap_1()
                        .justify_between()
                        .child(div().min_w_0().child((st.undo_notice)(action, count)))
                        .child(
                            Button::new("undo-thread-action")
                                .ghost()
                                .xsmall()
                                .label(st.undo_with_shortcut)
                                .on_click(
                                    cx.listener(|this, _, _, cx| this.undo_thread_action(cx)),
                                ),
                        ),
                )
            })
            .when_some(self.notice.clone(), |this, notice| {
                this.child(div().child(notice)).child(
                    Button::new("dismiss-notice")
                        .ghost()
                        .xsmall()
                        .label(t.dismiss)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.notice = None;
                            cx.notify();
                        })),
                )
            })
            .when_some(self.error.clone(), |this, error| {
                this.child(
                    div()
                        .text_color(theme.danger)
                        .child((t.could_not_do_that)(&error)),
                )
                .child(
                    Button::new("dismiss-error")
                        .ghost()
                        .xsmall()
                        .label(t.dismiss)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.error = None;
                            cx.notify();
                        })),
                )
            });
        // Upstream's "Settled" row: always there, with how many.
        let settled_row = connected.then(|| {
            h_flex()
                .id("settled-row")
                .mx(px(10.))
                .px_2()
                .h_8()
                .gap_2()
                .rounded(px(look::RADIUS_MD))
                .cursor_pointer()
                .text_xs()
                .font_medium()
                .text_color(theme.muted_foreground)
                .hover(|this| this.bg(theme.sidebar_accent.opacity(0.5)))
                .child(div().child(st.settled))
                .child(div().flex_1())
                .child(div().child(settled.to_string()))
                .child(
                    Icon::new(if settled_open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .size_3p5(),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.shelves.settled = !this.shelves.settled;
                    this.sidebar.reveal_settled = this.shelves.settled;
                    cx.notify();
                }))
        });
        let archive_tooltip = if self.archive.is_some() {
            st.back_to_threads
        } else {
            st.archived_threads
        };
        // Upstream's footer: 32px buttons, 4px apart.
        let icons = h_flex()
            .px_2()
            .gap_1()
            .child(
                icon(
                    "sidebar-settings",
                    IconName::Settings.into(),
                    t.settings_title,
                )
                .on_click(cx.listener(|this, _, window, cx| this.open_settings(window, cx))),
            )
            .child(
                icon(
                    "sidebar-pull-request",
                    Icon::empty().path("icons/git-pull-request.svg"),
                    git_text(cx).pull_request,
                )
                .disabled(!has_pull_request)
                .on_click(cx.listener(|this, _, window, cx| this.toggle_pull_request(window, cx))),
            )
            .child(
                icon("sidebar-archive", IconName::Inbox.into(), archive_tooltip)
                    .disabled(!connected)
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_archive(window, cx))),
            )
            .child(
                icon(
                    "sidebar-usage",
                    Icon::empty().path("icons/gauge.svg"),
                    t.usage_limits,
                )
                .selected(prefs::get(cx).status_bar)
                .on_click(|_, _, cx| {
                    let on = prefs::get(cx).status_bar;
                    prefs::set_status_bar(!on, cx);
                    crate::set_menus(cx);
                }),
            )
            .child(div().flex_1())
            .child(
                icon(
                    "sidebar-refresh",
                    IconName::RefreshCw.into(),
                    t.refresh_usage,
                )
                .disabled(!connected || self.limits_refreshing())
                .on_click(cx.listener(|this, _, _, cx| this.refresh_limits(cx))),
            );
        v_flex()
            .w_full()
            .flex_none()
            .gap_1()
            .pt_1()
            .pb_1()
            .border_t_1()
            .border_color(theme.sidebar_border)
            .child(notes)
            .children(settled_row)
            .child(icons)
    }

    /// Draws the list's row at `index`.
    fn render_row(&mut self, index: usize, _: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(row) = self.sidebar.rows.get(index).cloned() else {
            return div().into_any_element();
        };
        match row {
            Row::Server(key) => self.render_server_row(&key, cx),
            Row::ServerNote(key) => {
                let note = self
                    .servers
                    .get(&key)
                    .map(|server| server_status(server, cx))
                    .unwrap_or_default();
                div()
                    .w_full()
                    .h(px(22.))
                    .px_2()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .truncate()
                    .child(note)
                    .into_any_element()
            }
            Row::FoundHeading => heading_row(
                "heading-found".into(),
                sidebar_text(cx).in_messages.into(),
                None,
                cx,
            )
            .into_any_element(),
            Row::Found { id, lines } => {
                let Some(key) = self.servers.active_key().cloned() else {
                    return div().into_any_element();
                };
                self.render_card(&key, &id, false, false, lines, cx)
            }
            Row::Entry {
                server,
                entry,
                lines,
            } => match entry {
                Entry::Working(id) => self.render_card(&server, &id, false, true, lines, cx),
                Entry::Thread { id, grouped } => {
                    self.render_card(&server, &id, grouped, false, lines, cx)
                }
                Entry::Group(group) => self.render_group(&server, &group, cx),
                Entry::Heading(heading) => self.render_heading(&server, heading, cx),
            },
        }
    }

    /// A server's name over its threads, with how its connection is.
    fn render_server_row(&self, key: &ServerKey, cx: &mut Context<Self>) -> AnyElement {
        let Some(server) = self.servers.get(key) else {
            return div().into_any_element();
        };
        let name = self
            .server_names()
            .into_iter()
            .find(|(named, _)| named == key)
            .map(|(_, name)| name)
            .unwrap_or_default();
        let color = status_color(server, cx);
        let (menu_key, menu_name, workspace) = (
            key.clone(),
            SharedString::from(name.clone()),
            cx.weak_entity(),
        );
        let switch = key.clone();
        h_flex()
            .id(SharedString::from(format!("server-{}", key.origin())))
            .w_full()
            .h(px(28.))
            .px_2()
            .gap_2()
            .text_xs()
            .font_medium()
            .text_color(cx.theme().sidebar_foreground.opacity(0.7))
            .child(dot(color))
            .child(div().flex_1().min_w_0().truncate().child(name))
            .child(
                Button::new(SharedString::from(format!("server-menu-{}", key.origin())))
                    .ghost()
                    .xsmall()
                    .icon(IconName::Ellipsis)
                    .dropdown_menu(move |menu, _, cx| {
                        let (key, name, workspace) =
                            (menu_key.clone(), menu_name.clone(), workspace.clone());
                        menu.item(PopupMenuItem::new(t(cx).remove_server).on_click(
                            move |_, window, cx| {
                                remove_server_dialog(
                                    key.clone(),
                                    name.clone(),
                                    workspace.clone(),
                                    window,
                                    cx,
                                )
                            },
                        ))
                    }),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                if !this.servers.is_active(&switch) {
                    this.switch_to(&switch, cx);
                }
            }))
            .into_any_element()
    }

    /// The header over a shelf, which opens or folds it.
    fn render_heading(
        &self,
        server: &ServerKey,
        heading: Heading,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = sidebar_text(cx);
        // A shelf's count, whether it is open, and where that is kept.
        type Shelf = (usize, bool, fn(&mut Shelves) -> &mut bool);
        let (label, shelf): (&str, Option<Shelf>) = match heading {
            Heading::Pinned => (t.pinned, None),
            Heading::Snoozed { count, open } => (
                t.snoozed,
                Some((count, open, |shelves| &mut shelves.snoozed)),
            ),
            Heading::Settled { count, open } => (
                t.settled,
                Some((count, open, |shelves| &mut shelves.settled)),
            ),
        };
        let searching = !self.search.read(cx).value().trim().is_empty();
        let id = SharedString::from(format!("heading-{}-{label}", server.origin()));
        let row = heading_row(id, label.into(), shelf.map(|(count, _, _)| count), cx);
        // While searching, matches always show, so there is nothing to fold.
        match shelf.filter(|_| !searching) {
            Some((_, open, kept)) => row
                .child(
                    Icon::new(if open {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .size_3()
                    .text_color(cx.theme().muted_foreground),
                )
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let open = kept(&mut this.shelves);
                    *open = !*open;
                    cx.notify();
                }))
                .into_any_element(),
            None => row.into_any_element(),
        }
    }

    /// A project group's header: its badge, name and thread count, folding
    /// its threads on a click, with the project's menu.
    fn render_group(
        &self,
        server: &ServerKey,
        group: &Group,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let t = t(cx);
        let active = self.servers.is_active(server);
        let project = self.servers.get(server).and_then(|server| {
            server
                .shell
                .projects
                .iter()
                .find(|project| project.id == group.project)
        });
        let target = project.map(|project| menus::ProjectTarget {
            id: project.id.clone(),
            title: project.title.clone().into(),
            folder: project.workspace_root.clone().into(),
            local: self.on_this_mac(),
            workspace: cx.weak_entity(),
        });
        let hover = SharedString::from(format!("group-{}-{}", server.origin(), group.key));
        let key = group.key.clone();
        let new_on = ServerProject::new(server.clone(), group.project.clone());
        let new_id = SharedString::from(format!("new-thread-{}-{}", server.origin(), group.key));
        let menu_id = SharedString::from(format!("project-menu-{}-{}", server.origin(), group.key));
        let header = h_flex()
            .id(SharedString::from(format!(
                "group-header-{}-{}",
                server.origin(),
                group.key
            )))
            .group(hover.clone())
            .w_full()
            // Upstream's folder header (`SidebarProjectFolderHeader`): 32px,
            // 10px in, the 16px icon and the name 10px apart, so the name
            // starts 36px in, where the rows under it start too.
            .h_8()
            .mt_1()
            .px(px(ROW_INSET))
            .gap(px(GROUP_GAP))
            .rounded(px(look::RADIUS_MD))
            .cursor_pointer()
            .text_sm()
            .hover(|this| this.bg(theme.sidebar_accent.opacity(0.5)))
            .child(project_badge(&group.title, cx))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_medium()
                    .text_color(theme.sidebar_foreground.opacity(0.9))
                    .child(group.title.clone()),
            )
            .child(
                h_flex()
                    .flex_none()
                    .invisible()
                    .group_hover(hover, |this| this.visible())
                    .when_some(target.clone().filter(|_| active), |this, target| {
                        this.child(
                            Button::new(menu_id)
                                .ghost()
                                .xsmall()
                                .icon(IconName::Ellipsis)
                                .dropdown_menu(move |menu, window, cx| {
                                    menus::project_menu(menu, &target, window, cx)
                                }),
                        )
                    })
                    .child(
                        Button::new(new_id)
                            .ghost()
                            .xsmall()
                            .icon(IconName::Plus)
                            .tooltip(t.new_thread)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.new_thread_on(new_on.clone(), cx)
                            })),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(group.count.to_string()),
            )
            .child(
                Icon::new(if group.collapsed {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .size_3()
                .text_color(theme.muted_foreground),
            )
            .on_click(move |_, _, cx| prefs::toggle_group(&key, cx));
        match target.filter(|_| active) {
            Some(target) => header
                .context_menu(move |menu, window, cx| {
                    menus::project_menu(menu, &target, window, cx)
                })
                .into_any_element(),
            None => header.into_any_element(),
        }
    }

    /// A thread's card: the lines its row layout gives, as a shelf card when
    /// `working`.
    fn render_card(
        &self,
        server: &ServerKey,
        id: &ThreadId,
        grouped: bool,
        working: bool,
        lines: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(owner) = self.servers.get(server) else {
            return div().into_any_element();
        };
        let Some(thread) = owner.shell.threads.iter().find(|thread| &thread.id == id) else {
            return div().h(card_height(lines)).into_any_element();
        };
        let prefs = prefs::get(cx);
        let active_server = self.servers.is_active(server);
        let theme = cx.theme();
        let project = owner
            .shell
            .projects
            .iter()
            .find(|project| project.id == thread.project_id);
        let machine = self
            .server_names()
            .into_iter()
            .find(|(key, _)| key == server)
            .map(|(_, name)| name)
            .unwrap_or_default();
        let driver = {
            let instance = thread.provider_instance_id.as_deref().or_else(|| {
                thread
                    .model_selection
                    .0
                    .get("instanceId")
                    .and_then(|id| id.as_str())
            });
            owner.config.as_ref().and_then(|config| {
                config
                    .providers
                    .iter()
                    .find(|provider| Some(provider.instance_id.as_str()) == instance)
                    .and_then(|provider| provider.driver.clone())
            })
        };
        let locale = text::locale(cx);
        let now = Timestamp::now();
        let row_lines = prefs
            .sidebar
            .row_layout
            .row_lines(grouped, |item| shows(thread, item));
        let pinned = thread.pinned_at.is_some();
        let selected = active_server
            && if self.picked.is_empty() {
                self.selected.as_ref() == Some(&thread.id)
            } else {
                self.picked.contains(&thread.id)
            };
        let item = |item: Item, cx: &App| -> Option<AnyElement> {
            let theme = cx.theme();
            let muted = theme.muted_foreground;
            Some(match item {
                Item::Title => div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .when(working, |this| this.font_semibold())
                    .when(!working, |this| this.font_medium())
                    .child(thread.title.clone())
                    .into_any_element(),
                Item::ProjectIcon => h_flex()
                    .flex_none()
                    .gap_1()
                    .child(project_badge(
                        project.map_or("", |project| &project.title),
                        cx,
                    ))
                    .when(pinned, |this| {
                        this.child(
                            Icon::empty()
                                .path("icons/pin.svg")
                                .size_3()
                                .text_color(muted),
                        )
                    })
                    .into_any_element(),
                Item::ProjectName => div()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(muted)
                    .child(project.map_or_else(String::new, |project| project.title.clone()))
                    .into_any_element(),
                Item::Environment => h_flex()
                    .min_w_0()
                    .gap_1()
                    .text_xs()
                    .text_color(muted)
                    .child(Icon::empty().path("icons/laptop.svg").size_3().flex_none())
                    .child(div().min_w_0().truncate().child(machine.clone()))
                    .into_any_element(),
                Item::Branch => h_flex()
                    .min_w_0()
                    .gap_1()
                    .text_xs()
                    .text_color(muted)
                    .child(
                        Icon::empty()
                            .path("icons/git-branch.svg")
                            .size_3()
                            .flex_none(),
                    )
                    .child(div().min_w_0().truncate().child(thread.branch.clone()?))
                    .into_any_element(),
                Item::PullRequest => {
                    let count = shown_pull_requests(thread);
                    let label = match count {
                        0 => return None,
                        1 => thread
                            .pull_requests
                            .iter()
                            .find(|link| link.source != "stack-dismissed")
                            .map_or_else(String::new, |link| format!("#{}", link.number)),
                        _ => format!("+{count}"),
                    };
                    h_flex()
                        .flex_none()
                        .gap_0p5()
                        .text_xs()
                        .text_color(muted)
                        .child(Icon::empty().path("icons/git-pull-request.svg").size_3())
                        .child(label)
                        .into_any_element()
                }
                Item::Agents => div()
                    .flex_none()
                    .child(tern_providers_view::usage::provider_icon(
                        driver.as_deref(),
                        12.,
                        cx,
                    ))
                    .into_any_element(),
                Item::Time => time_chip(thread, now, locale, cx),
                Item::Spacer => div().flex_1().into_any_element(),
            })
        };
        let line_elements: Vec<AnyElement> = row_lines
            .shown()
            .map(|items| {
                // A pin shows after the project's badge, or else first on
                // the title's line.
                let pin_first = pinned
                    && !items.contains(&Item::ProjectIcon)
                    && items.contains(&Item::Title)
                    && !row_lines
                        .shown()
                        .any(|line| line.contains(&Item::ProjectIcon));
                h_flex()
                    .h(px(LINE_HEIGHT))
                    .w_full()
                    .min_w_0()
                    .gap_1p5()
                    .items_center()
                    .when(pin_first, |this| {
                        this.child(
                            Icon::empty()
                                .path("icons/pin.svg")
                                .size_3()
                                .text_color(theme.muted_foreground),
                        )
                    })
                    .children(items.iter().filter_map(|&it| item(it, cx)))
                    .into_any_element()
            })
            .collect();
        let card_id = SharedString::from(format!("card-{}-{}", server.origin(), thread.id));
        let card = v_flex()
            .id(card_id)
            .w_full()
            .h(card_height(lines))
            .justify_center()
            .gap(px(LINE_GAP))
            // Upstream's row: its content 10px in, 6px corners, and the
            // selected row ringed in light (`light:ring-sidebar-border/70`).
            // The border always keeps its room, so selecting does not move
            // the text.
            // In a group, the lines start under the project's name, as
            // upstream's `ps-9`; the ring's 1px border is part of the inset.
            .pl(px(if grouped { GROUPED_INSET } else { ROW_INSET } - 1.))
            .pr(px(ROW_INSET - 1.))
            .rounded(px(look::RADIUS_MD))
            .border_1()
            .border_color(transparent_black())
            .cursor_pointer()
            .when(selected, |this| {
                this.bg(theme.sidebar_accent)
                    .text_color(theme.sidebar_accent_foreground)
                    .when(!theme.is_dark(), |this| {
                        this.border_color(theme.sidebar_border.opacity(0.7))
                    })
            })
            .when(!selected, |this| {
                this.hover(|this| this.bg(theme.sidebar_accent.opacity(0.5)))
            })
            .children(line_elements);
        if !active_server {
            let target = ServerThread::new(server.clone(), thread.id.clone());
            return card
                .on_click(cx.listener(move |this, _, _, cx| this.select_on(target.clone(), cx)))
                .into_any_element();
        }
        let id = thread.id.clone();
        let menu = self.thread_menu(thread, cx);
        let workspace = cx.weak_entity();
        card.on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
            this.click_thread(id.clone(), event.modifiers(), cx)
        }))
        .context_menu(move |popup, window, cx| {
            if menus::is_picked(&workspace, &menu.id, cx) {
                return menus::picked_menu(popup, &workspace, cx);
            }
            thread_menu(popup, &menu, &workspace, window, cx)
        })
        .into_any_element()
    }

    /// What a thread's menu offers, read when its row is drawn.
    fn thread_menu(&self, thread: &ThreadShell, cx: &App) -> ThreadMenu {
        let now = Timestamp::now();
        let pinned = thread.pinned_at.is_some();
        // Where the thread sits in the pinned list, and how long the list is.
        let (pin_index, pin_count) = if pinned {
            let list = self.shell().pinned_threads(now);
            let index = list.iter().position(|row| row.id == thread.id);
            (index, list.len())
        } else {
            (None, 0)
        };
        let snoozed = tern_core::shell::is_snoozed(thread, now);
        ThreadMenu {
            id: thread.id.clone(),
            title: thread.title.clone().into(),
            pinned,
            can_move_up: pin_index.is_some_and(|index| index > 0),
            can_move_down: pin_index.is_some_and(|index| index + 1 < pin_count),
            settled: is_settled(thread),
            regenerating: thread.title_regeneration.is_some()
                || self.regenerating.iter().any(|(id, _)| id == &thread.id),
            snoozed,
            snoozable: !snoozed && snooze::can_snooze(thread),
            destinations: self
                .shell()
                .projects
                .iter()
                .filter(|project| project.id != thread.project_id)
                .map(|project| (project.id.clone(), project.title.clone().into()))
                .collect(),
            extras: self.thread_extras(thread, cx),
        }
    }
}

/// A shelf's or a search's heading: its name and, for a shelf, its count.
fn heading_row(
    id: SharedString,
    label: SharedString,
    count: Option<usize>,
    cx: &App,
) -> Stateful<Div> {
    let theme = cx.theme();
    h_flex()
        .id(id)
        .w_full()
        .h(px(26.))
        .mt_1()
        .px_2()
        .gap_2()
        .text_xs()
        .font_medium()
        .text_color(theme.sidebar_foreground.opacity(0.7))
        .child(label)
        .children(count.map(|count| {
            div()
                .text_color(theme.muted_foreground)
                .child(count.to_string())
        }))
}

/// The time's place on a card: a status chip, or how long ago the thread
/// was active.
fn time_chip(thread: &ThreadShell, now: Timestamp, locale: Locale, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let t = tern_sidebar_view::text::text(locale);
    let chip = |icon: Option<AnyElement>, label: String, color: Hsla| {
        h_flex()
            .flex_none()
            .gap_1()
            .text_xs()
            .text_color(color)
            .children(icon)
            .child(label)
            .into_any_element()
    };
    match Status::of(thread) {
        Some(Status::Working(since)) => {
            let label = match since {
                Some(since) => format!(
                    "{} {}",
                    t.status_working,
                    (t.elapsed)(Elapsed::between(since, now))
                ),
                None => t.status_working.to_owned(),
            };
            chip(
                Some(Spinner::new().xsmall().color(theme.info).into_any_element()),
                label,
                theme.info,
            )
        }
        Some(Status::SettingUp) => chip(
            Some(Spinner::new().xsmall().color(theme.info).into_any_element()),
            t.status_setting_up.into(),
            theme.info,
        ),
        Some(Status::Waiting) => chip(None, t.status_waiting.into(), theme.muted_foreground),
        Some(Status::Approval) => chip(
            Some(dot(theme.warning).into_any_element()),
            t.status_approval.into(),
            theme.warning,
        ),
        Some(Status::Input) => chip(
            Some(dot(theme.info).into_any_element()),
            t.status_input.into(),
            theme.info,
        ),
        Some(Status::Failed) => chip(
            Some(dot(theme.danger).into_any_element()),
            t.status_failed.into(),
            theme.danger,
        ),
        Some(Status::Done) => chip(
            Some(Icon::new(IconName::Check).size_3().into_any_element()),
            t.status_done.into(),
            theme.success,
        ),
        None => {
            let ago = status::active_at(thread).map_or(Ago::Now, |at| Ago::between(at, now));
            div()
                .flex_none()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child((t.ago)(ago))
                .into_any_element()
        }
    }
}

/// What a thread's menu needs, read when its row is drawn.
#[derive(Clone)]
pub(super) struct ThreadMenu {
    pub id: ThreadId,
    title: SharedString,
    pinned: bool,
    can_move_up: bool,
    can_move_down: bool,
    settled: bool,
    regenerating: bool,
    snoozed: bool,
    snoozable: bool,
    /// The projects the thread can move to.
    destinations: Vec<(ProjectId, SharedString)>,
    extras: menus::ThreadExtras,
}

/// The menu of one thread's row.
fn thread_menu(
    menu: PopupMenu,
    data: &ThreadMenu,
    workspace: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) -> PopupMenu {
    let t = t(cx);
    let st = sidebar_text(cx);
    let action =
        |label: &'static str,
         act: fn(ThreadId, SharedString, WeakEntity<Workspace>, &mut Window, &mut App)| {
            let (id, title, workspace) = (data.id.clone(), data.title.clone(), workspace.clone());
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                act(id.clone(), title.clone(), workspace.clone(), window, cx)
            })
        };
    let pin = if data.pinned {
        action(st.unpin, |id, _, workspace, _, cx| {
            dispatch(&workspace, sidebar_command::unpin_thread(id), cx)
        })
    } else {
        action(st.pin, |id, _, workspace, _, cx| {
            let key = workspace
                .upgrade()
                .and_then(|this| pin_order::top_key(this.read(cx).shell()));
            dispatch(&workspace, sidebar_command::pin_thread(id, key), cx)
        })
    };
    let settle = if data.settled {
        action(st.unsettle, |id, _, workspace, _, cx| {
            dispatch(&workspace, sidebar_command::unsettle_thread(id), cx)
        })
    } else {
        action(st.settle, |id, _, workspace, _, cx| {
            // The workspace outlives its menus.
            let _ = workspace.update(cx, |workspace, cx| workspace.settle(id, cx));
        })
    };
    let wake = action(st.wake, |id, _, workspace, _, cx| {
        dispatch(&workspace, sidebar_command::wake_thread(id), cx)
    });
    let move_up = action(st.move_up, |id, _, workspace, _, cx| {
        move_pin(&workspace, id, true, cx)
    });
    let move_down = action(st.move_down, |id, _, workspace, _, cx| {
        move_pin(&workspace, id, false, cx)
    });
    let (snooze_id, snooze_workspace) = (data.id.clone(), workspace.clone());
    let (move_id, move_workspace, destinations) = (
        data.id.clone(),
        workspace.clone(),
        data.destinations.clone(),
    );
    menu.when(!data.settled, |menu| menu.item(pin))
        .when(data.can_move_up, |menu| menu.item(move_up))
        .when(data.can_move_down, |menu| menu.item(move_down))
        .item(settle)
        .when(data.snoozed, |menu| menu.item(wake))
        .when(data.snoozable, |menu| {
            let presets = PopupMenu::build(window, cx, move |menu, _, cx| {
                let now = jiff::ZonedDateTime::now();
                snooze::presets(&now, text::locale(cx))
                    .into_iter()
                    .fold(menu, |menu, preset| {
                        let (id, workspace) = (snooze_id.clone(), snooze_workspace.clone());
                        let label = if preset.when.is_empty() {
                            preset.label
                        } else {
                            format!("{}  {}", preset.label, preset.when)
                        };
                        menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                            let until = preset.until.clone();
                            dispatch(
                                &workspace,
                                sidebar_command::snooze_thread(id.clone(), until),
                                cx,
                            )
                        }))
                    })
            });
            menu.item(PopupMenuItem::submenu(st.snooze, presets))
        })
        .when(!destinations.is_empty(), |menu| {
            let projects = PopupMenu::build(window, cx, move |menu, _, _| {
                destinations.iter().fold(menu, |menu, (project, title)| {
                    let (id, project, workspace) =
                        (move_id.clone(), project.clone(), move_workspace.clone());
                    menu.item(PopupMenuItem::new(title.clone()).on_click(move |_, _, cx| {
                        let (id, project) = (id.clone(), project.clone());
                        // The workspace outlives its menus.
                        let _ = workspace.update(cx, |this, cx| this.move_thread(id, project, cx));
                    }))
                })
            });
            menu.item(PopupMenuItem::submenu(st.move_to_project, projects))
        })
        .map(|menu| menus::thread_extra_items(menu, &data.extras, workspace, window, cx))
        .item(action(t.rename, rename_thread_dialog))
        .item(
            action(st.regenerate_title, |id, _, workspace, _, cx| {
                // The workspace outlives its menus.
                let _ = workspace.update(cx, |workspace, cx| workspace.regenerate_title(id, cx));
            })
            .disabled(data.regenerating),
        )
        .item(action(st.archive, |id, _, workspace, _, cx| {
            dispatch(&workspace, sidebar_command::archive_thread(id), cx)
        }))
        .separator()
        .item(action(t.delete_ellipsis, delete_dialog))
}

fn move_pin(workspace: &WeakEntity<Workspace>, thread: ThreadId, up: bool, cx: &mut App) {
    // The workspace outlives its menus.
    let _ = workspace.update(cx, |workspace, cx| workspace.move_pin(&thread, up, cx));
}
