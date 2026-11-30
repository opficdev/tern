//! The sidebar's right-click menus beyond a thread's own actions: what a
//! thread row copies and reveals, the menu of several picked threads, and
//! the menu of a project's header.

use std::rc::Rc;

use gpui_kit::component::Collapsible;
use gpui_kit::component::menu::ContextMenuExt as _;
use gpui_kit::component::sidebar::SidebarItem;
use tern_client::menus::{self, LinkItem, ReadMark};

use super::*;

/// What a thread row's menu needs beyond the thread's own actions, read
/// when the row is drawn.
#[derive(Clone)]
pub(super) struct ThreadExtras {
    pub id: ThreadId,
    /// The thread among every server's, which its mute is kept by.
    pub scoped: Option<ServerThread>,
    pub title: SharedString,
    pub read_mark: ReadMark,
    /// The thread's worktree or project folder, on the server's machine.
    pub folder: Option<SharedString>,
    /// The provider's own id of the conversation, known for the open thread.
    pub session: Option<SharedString>,
    /// Whether the server runs on this Mac, so its folders open here.
    pub local: bool,
}

impl Workspace {
    pub(super) fn thread_extras(&self, thread: &ThreadShell, cx: &App) -> ThreadExtras {
        let session = (self.selected.as_ref() == Some(&thread.id))
            .then(|| self.thread_view.read(cx).provider_session_id())
            .flatten();
        ThreadExtras {
            id: thread.id.clone(),
            scoped: self
                .servers
                .active_key()
                .map(|key| ServerThread::new(key.clone(), thread.id.clone())),
            title: thread.title.clone().into(),
            read_mark: menus::read_mark(thread),
            folder: menus::thread_folder(thread, &self.shell().projects)
                .map(|folder| folder.to_owned().into()),
            session: session.map(SharedString::from),
            local: self.on_this_mac(),
        }
    }

    /// Whether the server followed runs on this Mac, so the folders it names
    /// can be opened here.
    pub(super) fn on_this_mac(&self) -> bool {
        self.servers
            .active_key()
            .is_some_and(|key| folders::picker(key.origin()) == folders::Picker::Finder)
    }

    /// A click on a thread row: Command picks it or puts it back, Shift picks
    /// the rows up to it, and a plain click opens it and drops the pick.
    pub(super) fn click_thread(
        &mut self,
        thread: ThreadId,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        if modifiers.platform || modifiers.shift {
            let query = self.search.read(cx).value();
            let order: Vec<ThreadId> = self
                .shell()
                .sidebar_order(&query, self.shelves_shown(&query), Timestamp::now())
                .into_iter()
                .map(|row| row.id.clone())
                .collect();
            // The open thread counts only while the sidebar lists it.
            let open = self.selected.as_ref().filter(|open| order.contains(open));
            if modifiers.platform {
                self.picked.toggle(&thread, open);
            } else {
                self.picked.extend_to(&thread, &order, open);
            }
            cx.notify();
            return;
        }
        if !self.picked.is_empty() {
            self.picked.clear();
            cx.notify();
        }
        self.select(Some(thread), cx);
    }

    /// Runs one action on the picked threads it changes, then drops the pick.
    fn act_on_picked(&mut self, action: PickedAction, cx: &mut Context<Self>) {
        let bulk = menus::bulk(self.picked_rows());
        self.picked.clear();
        self.error = None;
        match action {
            PickedAction::MarkRead => {
                let commands: Vec<Command> = bulk
                    .mark_read
                    .iter()
                    .filter_map(|id| self.shell().threads.iter().find(|row| &row.id == id))
                    .map(menus::mark_read)
                    .collect();
                for command in commands {
                    self.send(command, cx);
                }
            }
            PickedAction::MarkUnread => {
                for id in bulk.mark_unread {
                    self.send(command::mark_unread(id), cx);
                }
            }
            PickedAction::Settle => self.settle_all(bulk.settle, cx),
            PickedAction::Archive => {
                for id in bulk.archive {
                    self.send(command::archive_thread(id), cx);
                }
            }
        }
        cx.notify();
    }

    fn picked_rows(&self) -> impl Iterator<Item = &ThreadShell> {
        self.picked
            .threads()
            .iter()
            .filter_map(|id| self.shell().threads.iter().find(|row| &row.id == id))
    }

    /// Forgets the picked threads the shell no longer lists.
    pub(super) fn prune_picked(&mut self) {
        let shell = active_shell(&self.servers);
        self.picked
            .retain(|id| shell.threads.iter().any(|row| &row.id == id));
    }
}

#[derive(Debug, Clone, Copy)]
enum PickedAction {
    MarkRead,
    MarkUnread,
    Settle,
    Archive,
}

/// Whether `thread` is one of the picked threads, whose menu then acts on
/// all of them.
pub(super) fn is_picked(workspace: &WeakEntity<Workspace>, thread: &ThreadId, cx: &App) -> bool {
    workspace
        .upgrade()
        .is_some_and(|this| this.read(cx).picked.contains(thread))
}

/// The menu of the picked threads.
pub(super) fn picked_menu(
    menu: PopupMenu,
    workspace: &WeakEntity<Workspace>,
    cx: &mut App,
) -> PopupMenu {
    let Some(this) = workspace.upgrade() else {
        return menu;
    };
    let this = this.read(cx);
    let t = t(cx);
    let bulk = menus::bulk(this.picked_rows());
    let count = this.picked.len();
    let item = |label: String, action: PickedAction| {
        let workspace = workspace.clone();
        PopupMenuItem::new(label).on_click(move |_, _, cx| {
            // The workspace outlives its menus.
            let _ = workspace.update(cx, |this, cx| this.act_on_picked(action, cx));
        })
    };
    let clear = workspace.clone();
    menu.label((t.threads_selected)(count))
        .when(!bulk.mark_read.is_empty(), |menu| {
            menu.item(item(
                (t.mark_read_count)(bulk.mark_read.len()),
                PickedAction::MarkRead,
            ))
        })
        .when(!bulk.mark_unread.is_empty(), |menu| {
            menu.item(item(
                (t.mark_unread_count)(bulk.mark_unread.len()),
                PickedAction::MarkUnread,
            ))
        })
        .when(!bulk.settle.is_empty(), |menu| {
            menu.item(item(
                (t.settle_count)(bulk.settle.len()),
                PickedAction::Settle,
            ))
        })
        .item(item(
            (t.archive_count)(bulk.archive.len()),
            PickedAction::Archive,
        ))
        .separator()
        .item(
            PopupMenuItem::new(t.clear_selection).on_click(move |_, _, cx| {
                // The workspace outlives its menus.
                let _ = clear.update(cx, |this, cx| {
                    this.picked.clear();
                    cx.notify();
                });
            }),
        )
}

/// Adds a thread row's read mark, mute, Copy submenu and Finder items.
pub(super) fn thread_extra_items(
    menu: PopupMenu,
    extras: &ThreadExtras,
    workspace: &WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) -> PopupMenu {
    let t = t(cx);
    let read = {
        let (workspace, id) = (workspace.clone(), extras.id.clone());
        match extras.read_mark {
            ReadMark::MarkRead => PopupMenuItem::new(t.mark_read).on_click(move |_, _, cx| {
                let command = workspace.upgrade().and_then(|this| {
                    let this = this.read(cx);
                    let row = this.shell().threads.iter().find(|row| row.id == id)?;
                    Some(menus::mark_read(row))
                });
                if let Some(command) = command {
                    dispatch(&workspace, command, cx);
                }
            }),
            ReadMark::MarkUnread => PopupMenuItem::new(t.mark_unread).on_click(move |_, _, cx| {
                dispatch(&workspace, command::mark_unread(id.clone()), cx)
            }),
        }
    };
    let mute = extras.scoped.clone().map(|thread| {
        PopupMenuItem::new(t.mute_notifications)
            .checked(crate::mutes::is_muted(&thread, cx))
            .on_click(move |_, _, cx| crate::mutes::toggle(&thread, cx))
    });
    let copies = {
        let extras = extras.clone();
        PopupMenu::build(window, cx, move |menu, _, cx| {
            let t = super::t(cx);
            let copy = |label: &'static str, text: SharedString| {
                PopupMenuItem::new(label).on_click(move |_, _, cx| copy_text(&text, cx))
            };
            menu.item(copy(t.copy_title, extras.title.clone()))
                .item(copy(t.copy_thread_id, extras.id.0.clone().into()))
                .when_some(extras.session.clone(), |menu, session| {
                    menu.item(copy(t.copy_session_id, session))
                })
                .when_some(extras.folder.clone(), |menu, folder| {
                    menu.item(copy(t.copy_folder_path, folder))
                })
        })
    };
    let reveal = extras
        .folder
        .clone()
        .filter(|_| extras.local)
        .map(|folder| {
            PopupMenuItem::new(t.reveal_in_finder)
                .on_click(move |_, _, cx| cx.reveal_path(std::path::Path::new(folder.as_ref())))
        });
    menu.item(read)
        .when_some(mute, |menu, mute| menu.item(mute))
        .separator()
        .item(PopupMenuItem::submenu(t.copy, copies))
        .when_some(reveal, |menu, reveal| menu.item(reveal))
        .separator()
}

pub(super) fn copy_text(text: &str, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
}

/// What a project's menu acts on.
#[derive(Clone)]
pub(super) struct ProjectTarget {
    pub id: ProjectId,
    pub title: SharedString,
    pub folder: SharedString,
    pub local: bool,
    pub workspace: WeakEntity<Workspace>,
}

/// The menu of a project's header, on right-click and behind its ⋯ button.
pub(super) fn project_menu(menu: PopupMenu, project: &ProjectTarget, cx: &App) -> PopupMenu {
    let t = t(cx);
    let action =
        |label: &'static str,
         act: fn(ProjectId, SharedString, WeakEntity<Workspace>, &mut Window, &mut App)| {
            let project = project.clone();
            PopupMenuItem::new(label).on_click(move |_, window, cx| {
                act(
                    project.id.clone(),
                    project.title.clone(),
                    project.workspace.clone(),
                    window,
                    cx,
                )
            })
        };
    let folder = project.folder.clone();
    let reveal = project.local.then(|| {
        let folder = folder.clone();
        PopupMenuItem::new(t.reveal_in_finder)
            .on_click(move |_, _, cx| cx.reveal_path(std::path::Path::new(folder.as_ref())))
    });
    menu.item(action(t.new_thread, |id, _, workspace, _, cx| {
        // The workspace outlives its menus.
        let _ = workspace.update(cx, |this, cx| this.new_thread(id, cx));
    }))
    .item(action(t.rename, rename_project_dialog))
    .separator()
    .item(PopupMenuItem::new(t.copy_path).on_click(move |_, _, cx| copy_text(&folder, cx)))
    .when_some(reveal, |menu, reveal| menu.item(reveal))
    .separator()
    .item(action(t.remove_ellipsis, remove_project_dialog))
}

type Suffix = Rc<dyn Fn(&mut Window, &mut App) -> AnyElement>;

/// A group of the sidebar. A project's group draws its own header, which
/// opens the project's menu on right-click: `SidebarGroup` takes only a
/// label there.
#[derive(Clone)]
pub(super) enum Section {
    Group(SidebarGroup<SidebarMenu>),
    Project(Box<ProjectSection>),
}

#[derive(Clone)]
pub(super) struct ProjectSection {
    project: ProjectTarget,
    suffix: Suffix,
    threads: SidebarMenu,
    collapsed: bool,
}

impl Section {
    pub(super) fn project(
        project: ProjectTarget,
        suffix: impl Fn(&mut Window, &mut App) -> AnyElement + 'static,
        threads: SidebarMenu,
    ) -> Self {
        Self::Project(Box::new(ProjectSection {
            project,
            suffix: Rc::new(suffix),
            threads,
            collapsed: false,
        }))
    }
}

impl Collapsible for Section {
    fn is_collapsed(&self) -> bool {
        match self {
            Self::Group(group) => group.is_collapsed(),
            Self::Project(section) => section.collapsed,
        }
    }

    fn collapsed(self, collapsed: bool) -> Self {
        match self {
            Self::Group(group) => Self::Group(group.collapsed(collapsed)),
            Self::Project(mut section) => {
                section.collapsed = collapsed;
                Self::Project(section)
            }
        }
    }
}

impl SidebarItem for Section {
    fn render(
        self,
        id: impl Into<ElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let id = id.into();
        match self {
            Self::Group(group) => group.render(id, window, cx).into_any_element(),
            Self::Project(section) => {
                let ProjectSection {
                    project,
                    suffix,
                    threads,
                    collapsed,
                } = *section;
                // Drawn as `SidebarGroup` draws its header.
                let header = h_flex()
                    .id(SharedString::from(format!("project-header-{}", project.id)))
                    .flex_shrink_0()
                    .px_2()
                    .rounded(cx.theme().radius)
                    .text_xs()
                    .text_color(cx.theme().sidebar_foreground.opacity(0.7))
                    .h_8()
                    .gap_2()
                    .justify_between()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(project.title.clone()),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .child(suffix(window, cx)),
                    )
                    .context_menu(move |menu, _, cx| project_menu(menu, &project, cx));
                v_flex()
                    .relative()
                    .when(!collapsed, |this| this.child(header))
                    .child(
                        div()
                            .gap_2()
                            .flex_col()
                            .child(threads.collapsed(collapsed).render(
                                format!("{id}-0"),
                                window,
                                cx,
                            )),
                    )
                    .into_any_element()
            }
        }
    }
}

/// What an item of the file panel's menu does.
#[derive(Debug, Clone, Copy)]
pub(super) enum FileAction {
    CopyPath,
    CopyRelativePath,
    CopyPathWithLine,
    Reveal,
    OpenWithDefaultApp,
}

impl Workspace {
    /// What the file panel's menu offers for the file open in it.
    pub(super) fn file_menu(&self) -> file_panel::FileMenu {
        let Some(panel) = self.active_file() else {
            return file_panel::FileMenu::default();
        };
        let folder = self.thread_folder();
        file_panel::FileMenu {
            relative: folder
                .is_some_and(|folder| menus::relative_path(&panel.path, &folder).is_some()),
            on_this_mac: self.on_this_mac() && std::path::Path::new(panel.path.as_ref()).exists(),
        }
    }

    pub(super) fn file_action(&mut self, action: FileAction, cx: &mut Context<Self>) {
        let Some(panel) = self.active_file() else {
            return;
        };
        let path = panel.path.to_string();
        match action {
            FileAction::CopyPath => copy_text(&path, cx),
            FileAction::CopyRelativePath => {
                if let Some(relative) = self
                    .thread_folder()
                    .and_then(|folder| menus::relative_path(&path, &folder))
                {
                    copy_text(&relative, cx);
                }
            }
            FileAction::CopyPathWithLine => {
                let line = panel.cursor_line(cx).or(panel.line).unwrap_or(1);
                copy_text(&menus::path_at_line(&path, line), cx);
            }
            FileAction::Reveal => cx.reveal_path(std::path::Path::new(&path)),
            FileAction::OpenWithDefaultApp => cx.open_with_system(std::path::Path::new(&path)),
        }
    }

    /// What a link's menu offers: the file it names, opened here or on the
    /// server, or the web page.
    pub fn link_menu(&self, href: &str) -> Vec<LinkItem> {
        let folder = self.thread_folder();
        let file = file_links::parse(href, folder.as_deref());
        let here = file
            .as_ref()
            .is_some_and(|file| self.on_this_mac() && std::path::Path::new(&file.path).exists());
        menus::link_items(file.as_ref(), folder.as_deref(), here)
    }

    pub fn act_on_link(&mut self, href: &str, item: LinkItem, cx: &mut Context<Self>) {
        let folder = self.thread_folder();
        let file = file_links::parse(href, folder.as_deref());
        match (item, file) {
            (LinkItem::OpenInTern, Some(file)) => {
                if let Some(backend) = self.backend() {
                    // A path that is already absolute needs no folder.
                    let cwd = folder.unwrap_or_else(|| "/".into());
                    backend.read_file(cwd, file.path, file.line);
                }
            }
            (LinkItem::OpenInFinder, Some(file)) => {
                cx.reveal_path(std::path::Path::new(&file.path))
            }
            (LinkItem::OpenInBrowser, Some(file)) => {
                file_panel::open_in_browser(std::path::Path::new(&file.path))
            }
            (LinkItem::OpenInBrowser, None) => cx.open_url(href),
            (LinkItem::CopyPath, Some(file)) => copy_text(&file.path, cx),
            (LinkItem::CopyRelativePath, Some(file)) => {
                if let Some(relative) = folder
                    .as_deref()
                    .and_then(|folder| menus::relative_path(&file.path, folder))
                {
                    copy_text(&relative, cx);
                }
            }
            (LinkItem::CopyLink, _) => copy_text(href, cx),
            // An item for a file, offered only for a link that names one.
            _ => {}
        }
    }
}
