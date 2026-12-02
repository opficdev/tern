//! The panel beside the conversation: a tab per tool, such as the device,
//! and per item opened there, such as a file.

use tern_core::panel::launcher::{self, Offer, Place, Surface};
use tern_core::panel::{PanelTab, ToolTab};

use super::*;

/// What a drag on the panel's edge carries.
pub(super) struct PanelResize;

/// What shows under the pointer while the panel's edge is dragged: nothing,
/// as the edge itself moves.
pub(super) struct NoDragImage;

impl Render for NoDragImage {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        Empty
    }
}

impl Workspace {
    /// The file in the tab that shows, if a file shows.
    pub(super) fn active_file(&self) -> Option<&FilePanel> {
        match self.panel_tabs.active()? {
            PanelTab::File(path) => self.files.get(path),
            PanelTab::Tool(ToolTab::Explorer) => self.files_preview.as_ref(),
            PanelTab::Tool(_) | PanelTab::MacApp => None,
        }
    }

    /// Shows a file the server read in its tab, adding the tab unless the
    /// file is open already. An open file takes what was read now.
    pub(super) fn open_file(&mut self, path: String, file: FilePanel, cx: &mut Context<Self>) {
        let Some(file) = self.take_files_preview(&path, file, cx) else {
            return;
        };
        self.files.insert(path.clone(), file);
        self.panel_tabs
            .open(PanelTab::File(path), &prefs::get(cx).panel_tools);
    }

    /// Switches the SVG in the tab that shows between its picture and its
    /// code.
    pub(super) fn toggle_file_preview(&mut self, cx: &mut Context<Self>) {
        let file = match self.panel_tabs.active() {
            Some(PanelTab::File(path)) => self.files.get_mut(path),
            Some(PanelTab::Tool(ToolTab::Explorer)) => self.files_preview.as_mut(),
            _ => None,
        };
        if let Some(file) = file {
            file.toggle_preview();
            cx.notify();
        }
    }

    /// Shows the device tab for the device the thread has open now, or the
    /// list while the user keeps it open, or closes it.
    pub(super) fn show_device_tab(&mut self, cx: &App) {
        let tab = PanelTab::Tool(ToolTab::Device);
        // A device the thread floats or shows in a window of its own is
        // there instead.
        let floated = self
            .device
            .as_ref()
            .is_some_and(|(device, _, _)| self.device_elsewhere(device));
        if (self.device.is_some() && !floated) || (self.device.is_none() && self.devices.is_some())
        {
            self.panel_tabs.open(tab, &prefs::get(cx).panel_tools);
        } else {
            self.panel_tabs.close(&tab);
        }
    }

    /// Closes a tab. A live device the agent opened floats over the
    /// conversation instead, with the setting on, as upstream's does. One
    /// the user opened closes.
    pub(super) fn close_panel_tab(&mut self, tab: &PanelTab, cx: &mut Context<Self>) {
        if let (PanelTab::Tool(ToolTab::Device), Some((device, _, _))) = (tab, &self.device)
            && !self.user_opened(device)
            && tern_devices::mini_player::floats_on_close(prefs::get(cx).auto_float, true)
        {
            let source = tern_devices::mini_player::Source::Device(device.clone());
            self.float(source, cx);
            return;
        }
        self.let_go(tab, cx);
    }

    /// Closes a tab and lets go of what it shows. A device closed here
    /// stays closed until the thread opens another.
    pub(super) fn let_go(&mut self, tab: &PanelTab, cx: &mut Context<Self>) {
        match tab {
            PanelTab::File(path) => {
                self.files.remove(path);
            }
            PanelTab::Tool(ToolTab::Device) => self.let_go_of_devices(),
            #[cfg(target_os = "macos")]
            PanelTab::MacApp => self.mac_app = None,
            #[cfg(not(target_os = "macos"))]
            PanelTab::MacApp => {}
            PanelTab::Tool(ToolTab::Changes) => self.changes = None,
            PanelTab::Tool(ToolTab::PullRequest) => self.pull_request = None,
            // Dropping the tab stops the CLI it runs.
            PanelTab::Tool(ToolTab::Docker) => self.docker = None,
            PanelTab::Tool(ToolTab::Search) => self.drop_project_search(),
            PanelTab::Tool(ToolTab::Explorer) => {
                self.files_tab = None;
                self.files_preview = None;
                self.files_pending = None;
            }
            // Source Control draws from the workspace's Git state.
            PanelTab::Tool(ToolTab::SourceControl) => {}
        }
        self.panel_tabs.close(tab);
        cx.notify();
    }

    /// Shows the Mac app tab, or hides it when it shows.
    #[cfg(target_os = "macos")]
    pub(super) fn toggle_mac_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = PanelTab::MacApp;
        if self.panel_tabs.is_active(&tab) {
            self.close_panel_tab(&tab, cx);
            return;
        }
        self.open_mac_app(window, cx);
    }

    /// Shows the Mac app tab, with what it mirrors kept from before.
    #[cfg(target_os = "macos")]
    pub(super) fn open_mac_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use tern_devices_view::mac_app_panel::{CloseMacApp, MacAppPanel};
        use tern_devices_view::place::{Float, OpenWindow};
        let panel = match &self.mac_app {
            Some(panel) => panel.clone(),
            None => {
                let panel = cx.new(MacAppPanel::new);
                let source = || tern_devices::mini_player::Source::MacApp;
                cx.subscribe(&panel, move |this, _, _: &Float, cx| {
                    this.float(source(), cx)
                })
                .detach();
                cx.subscribe(&panel, move |this, _, _: &OpenWindow, cx| {
                    this.toggle_window(source(), cx)
                })
                .detach();
                cx.subscribe(&panel, |this, _, _: &CloseMacApp, cx| {
                    this.close_panel_tab(&PanelTab::MacApp, cx)
                })
                .detach();
                self.mac_app = Some(panel.clone());
                panel
            }
        };
        self.sync_mac_app_folder(cx);
        self.panel_tabs
            .open(PanelTab::MacApp, &prefs::get(cx).panel_tools);
        window.focus(&panel.focus_handle(cx), cx);
        cx.notify();
    }

    /// Tells the Mac app tab the thread's folder, where it looks for an
    /// Xcode project to build.
    #[cfg(target_os = "macos")]
    pub(super) fn sync_mac_app_folder(&mut self, cx: &mut Context<Self>) {
        let Some(panel) = self.mac_app.clone() else {
            return;
        };
        let folder = self.thread_folder().map(std::path::PathBuf::from);
        panel.update(cx, |panel, cx| panel.set_folder(folder, cx));
    }

    /// Shows the Changes tab, or hides it when it shows, as Cmd-D does in
    /// upstream's diff panel.
    pub(super) fn toggle_changes(&mut self, cx: &mut Context<Self>) {
        let tab = PanelTab::Tool(ToolTab::Changes);
        if self.panel_tabs.is_active(&tab) {
            self.close_panel_tab(&tab, cx);
        } else {
            self.open_changes(None, cx);
        }
    }

    /// Shows the Changes tab, at `scope` when one is given.
    pub(super) fn open_changes(&mut self, scope: Option<Scope>, cx: &mut Context<Self>) {
        if self.changes.is_none() {
            let panel = cx.new(|_| ChangesPanel::new());
            let events = cx.subscribe(&panel, |this, _, event, cx| this.changes_event(event, cx));
            self.changes = Some((panel, events));
        }
        self.panel_tabs.open(
            PanelTab::Tool(ToolTab::Changes),
            &prefs::get(cx).panel_tools,
        );
        self.sync_changes(cx);
        if let (Some(scope), Some((panel, _))) = (scope, &self.changes) {
            panel.update(cx, |panel, cx| panel.show(scope, cx));
        }
        cx.notify();
    }

    /// Tells the Changes tab, if open, which thread shows and its turns.
    pub(super) fn sync_changes(&mut self, cx: &mut Context<Self>) {
        let Some((panel, _)) = &self.changes else {
            return;
        };
        let turns = self.thread_view.read(cx).turn_changes();
        let thread = self.selected.clone();
        panel.update(cx, |panel, cx| panel.set_turns(thread, turns, cx));
    }

    fn changes_event(&mut self, event: &ChangesEvent, cx: &mut Context<Self>) {
        let folder = self.thread_folder();
        match event {
            ChangesEvent::Load(thread, range) => {
                if let Some(backend) = self.backend() {
                    backend.turn_diff(thread.clone(), *range);
                }
            }
            ChangesEvent::OpenFile(path) => {
                if let (Some(backend), Some(folder)) = (self.backend(), folder) {
                    backend.read_file(folder, path.clone(), None);
                }
            }
            // The Source Control tab marks the stash that shows.
            ChangesEvent::StashLeft => cx.notify(),
            ChangesEvent::CopyPath(path) => {
                let path = match folder {
                    Some(folder) => std::path::Path::new(&folder)
                        .join(path)
                        .to_string_lossy()
                        .into_owned(),
                    None => path.clone(),
                };
                menus::copy_text(&path, cx);
            }
        }
    }

    /// Lets go of the files open in the panel.
    pub(super) fn close_files(&mut self) {
        self.files.clear();
        self.panel_tabs
            .close_where(|tab| matches!(tab, PanelTab::File(_)));
    }

    /// How wide the panel is drawn: as it is being dragged, else as saved.
    pub(super) fn panel_width(&self, cx: &App) -> Pixels {
        px(self
            .dragged_panel_width
            .unwrap_or_else(|| prefs::get(cx).panel_width)
            .pixels())
    }

    /// Follows a drag on the panel's edge, keeping room for the
    /// conversation.
    pub(super) fn drag_panel_edge(&mut self, x: Pixels, window: &Window, cx: &mut Context<Self>) {
        let right = window.bounds().size.width;
        let width = f32::from(right - x).min(f32::from(right) - MIN_MAIN_WIDTH);
        self.dragged_panel_width = Some(prefs::PanelWidth::clamped(width));
        cx.notify();
    }

    /// Keeps the width a drag on the panel's edge left, where it was let go.
    pub(super) fn end_panel_drag(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.drag_panel_edge(window.mouse_position().x, window, cx);
        if let Some(width) = self.dragged_panel_width.take() {
            prefs::set_panel_width(width, cx);
        }
    }

    pub(super) fn render_right_panel(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.panel_tabs.is_shown() {
            return None;
        }
        let Some(active) = self.panel_tabs.active().cloned() else {
            // No tab open: pick what to open.
            let offers = self.launcher_offers(cx);
            self.panel_launcher
                .update(cx, |launcher, _| launcher.set_offers(offers));
            return Some(self.panel_column(self.panel_launcher.clone().into_any_element(), cx));
        };
        let content = match &active {
            PanelTab::File(path) => {
                let menu = self.file_menu();
                let file = self.files.get_mut(path)?;
                file.render(menu, window, cx)
            }
            // The device draws itself, so its frames redraw it alone.
            PanelTab::Tool(ToolTab::Device) => match &self.device {
                Some((_, panel, _)) => panel.clone().into_any_element(),
                None => self.devices.as_ref()?.0.clone().into_any_element(),
            },
            PanelTab::Tool(ToolTab::Changes) => self.changes.as_ref()?.0.clone().into_any_element(),
            PanelTab::Tool(ToolTab::PullRequest) => {
                self.pull_request.as_ref()?.0.clone().into_any_element()
            }
            #[cfg(target_os = "macos")]
            PanelTab::MacApp => {
                self.sync_mac_app_folder(cx);
                self.mac_app.as_ref()?.clone().into_any_element()
            }
            PanelTab::Tool(ToolTab::Docker) => self.docker.clone()?.into_any_element(),
            PanelTab::Tool(ToolTab::Search) => {
                self.project_search.as_ref()?.0.clone().into_any_element()
            }
            PanelTab::Tool(ToolTab::SourceControl) => self.render_source_control(cx),
            PanelTab::Tool(ToolTab::Explorer) => self.render_files_tab(window, cx)?,
            #[cfg(not(target_os = "macos"))]
            PanelTab::MacApp => return None,
        };
        Some(self.panel_column(content, cx))
    }

    /// The panel around what it shows, with its edge to resize it. Its tabs
    /// are in the top bar, over it.
    fn panel_column(&self, content: AnyElement, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        v_flex()
            .relative()
            .w(self.panel_width(cx))
            .flex_none()
            .h_full()
            .border_l_1()
            .border_color(theme.border)
            .child(div().flex_1().min_h_0().child(content))
            .child(
                // The panel's left edge, dragged to resize it.
                resize_edge("panel-edge", self.dragged_panel_width.is_some(), cx)
                    .left(px(-3.))
                    .on_drag(PanelResize, |_, _, _, cx| cx.new(|_| NoDragImage))
                    .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                        if event.click_count() == 2 {
                            this.dragged_panel_width = None;
                            prefs::set_panel_width(prefs::PanelWidth::DEFAULT, cx);
                            cx.notify();
                        }
                    })),
            )
            .into_any_element()
    }

    /// Puts the panel away with its tabs, or brings it back. With no tab
    /// open it comes back to pick what to open, with the keys on its list.
    pub(super) fn toggle_right_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let launcher = self.panel_launcher.focus_handle(cx);
        let had_focus = launcher.contains_focused(window, cx);
        self.panel_tabs.toggle_collapsed();
        // Putting the panel away keeps a live device in view.
        if self.panel_tabs.is_collapsed() {
            self.float_on_put_away(cx);
        }
        if self.panel_tabs.is_shown() && self.panel_tabs.is_empty() {
            self.panel_launcher
                .update(cx, |launcher, _| launcher.reset());
            window.focus(&launcher, cx);
        } else if had_focus {
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    /// What the screen on view has, which decides what the launcher opens.
    fn launcher_place(&self) -> Place {
        Place {
            thread: self.draft.is_none() && self.selected_thread().is_some(),
            folder: self.thread_folder().is_some(),
            git_repo: self.git_status().map(|status| status.is_repo),
            pull_request: self.thread_pull_request().is_some(),
            this_mac: self.on_this_mac(),
            mac_apps: cfg!(target_os = "macos"),
        }
    }

    /// What the launcher lists here.
    fn launcher_offers(&self, cx: &App) -> Vec<Offer> {
        launcher::offers(&self.launcher_place(), &prefs::get(cx).panel_tools)
    }

    /// The panel's tabs, then upstream's "+" with the tools the panel can
    /// add, for the top bar over the panel, as upstream's right panel tab
    /// bar sits in the top bar's row.
    pub(super) fn render_panel_tabs(&self, cx: &mut Context<Self>) -> AnyElement {
        let active = self.panel_tabs.active().cloned();
        let tabs: Vec<AnyElement> = self
            .panel_tabs
            .tabs()
            .iter()
            .enumerate()
            .map(|(index, tab)| self.render_panel_tab(index, tab, Some(tab) == active.as_ref(), cx))
            .collect();
        h_flex()
            .id("panel-tabs")
            .flex_1()
            .min_w_0()
            .h_full()
            .gap_1()
            .overflow_x_scroll()
            .children(tabs)
            .children(self.render_add_tool(cx))
            .into_any_element()
    }

    /// Upstream's "+" after the panel's tabs: the launcher as a menu, shown
    /// while anything in it can open.
    fn render_add_tool(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let offers = self.launcher_offers(cx);
        if !launcher::any_available(&offers) {
            return None;
        }
        self.add_menu.update(cx, |menu, _| menu.set_offers(offers));
        let (menu, workspace) = (self.add_menu.clone(), cx.weak_entity());
        Some(
            Popover::new("add-panel-surface")
                .anchor(Anchor::TopLeft)
                .p_1()
                .open(self.add_menu_open)
                .track_focus(&self.add_menu.focus_handle(cx))
                .on_open_change(move |open, _, cx| {
                    // The view outlives its menus.
                    let _ = workspace.update(cx, |this, cx| {
                        this.add_menu_open = *open;
                        if *open {
                            this.add_menu.update(cx, |menu, _| menu.reset());
                        }
                        cx.notify();
                    });
                })
                .trigger(
                    Button::new("add-panel-tool")
                        .ghost()
                        .xsmall()
                        .flex_none()
                        .icon(Icon::new(IconName::Plus).size_3p5())
                        .tooltip(t(cx).add_panel_tool),
                )
                .content(move |_, _, _| menu.clone())
                .into_any_element(),
        )
    }

    /// Shows `surface` in the panel: opens it, or brings its tab forward.
    pub(super) fn open_surface(
        &mut self,
        surface: Surface,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.add_menu_open = false;
        // The launcher goes away, so its focus comes back to the workspace,
        // unless what opens takes it.
        let launchers = [&self.panel_launcher, &self.add_menu];
        if launchers
            .iter()
            .any(|launcher| launcher.focus_handle(cx).contains_focused(window, cx))
        {
            window.focus(&self.focus_handle, cx);
        }
        let tool = match surface {
            Surface::Tool(tool) => tool,
            Surface::MacApp => {
                #[cfg(target_os = "macos")]
                self.open_mac_app(window, cx);
                return;
            }
        };
        let tab = PanelTab::Tool(tool);
        if self.panel_tabs.contains(&tab) {
            self.panel_tabs.activate(&tab);
            cx.notify();
            return;
        }
        match tool {
            ToolTab::Changes => self.open_changes(None, cx),
            ToolTab::Search => self.toggle_project_search(window, cx),
            ToolTab::SourceControl => self.open_source_control(cx),
            ToolTab::PullRequest => self.open_pull_request(window, cx),
            ToolTab::Device => self.open_devices(window, cx),
            ToolTab::Docker => self.toggle_docker(cx),
            ToolTab::Explorer => self.open_files_tab(window, cx),
        }
        cx.notify();
    }

    fn render_panel_tab(
        &self,
        index: usize,
        tab: &PanelTab,
        active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (icon, label): (Icon, SharedString) = match tab {
            PanelTab::File(path) => (
                IconName::File.into(),
                self.files
                    .get(path)
                    .map_or_else(|| path.clone().into(), FilePanel::name),
            ),
            #[cfg(target_os = "macos")]
            PanelTab::MacApp => (
                Icon::new(tern_ui::look::Lucide::AppWindowMac),
                self.mac_app.as_ref().map_or_else(
                    || tern_devices_view::text::t(cx).mac_app.tab.into(),
                    |panel| panel.read(cx).name(cx),
                ),
            ),
            #[cfg(not(target_os = "macos"))]
            PanelTab::MacApp => (
                Icon::new(tern_ui::look::Lucide::AppWindowMac),
                tern_devices_view::text::t(cx).mac_app.tab.into(),
            ),
            PanelTab::Tool(ToolTab::Changes) => {
                (IconName::FileText.into(), git_text(cx).changes.into())
            }
            PanelTab::Tool(ToolTab::PullRequest) => (
                Icon::empty().path("icons/git-pull-request.svg"),
                git_text(cx).pull_request.into(),
            ),
            PanelTab::Tool(ToolTab::Docker) => (
                Icon::new(gpui_kit::assets::IconName::Container),
                tern_docker_view::text::t(cx).docker.into(),
            ),
            PanelTab::Tool(ToolTab::Search) => (
                IconName::Search.into(),
                tern_search_view::text::t(cx).search.into(),
            ),
            PanelTab::Tool(ToolTab::SourceControl) => (
                Icon::empty().path("icons/git-branch.svg"),
                git_text(cx).source_control.into(),
            ),
            PanelTab::Tool(ToolTab::Explorer) => (
                Icon::new(tern_ui::look::Lucide::Files),
                tern_explorer_view::text::t(cx).files.into(),
            ),
            PanelTab::Tool(ToolTab::Device) => (
                gpui_kit::assets::IconName::Smartphone.into(),
                self.device.as_ref().map_or_else(
                    || tern_devices_view::text::t(cx).devices.menu.into(),
                    |(_, panel, _)| panel.read(cx).name(),
                ),
            ),
        };
        let (closing, shown) = (tab.clone(), tab.clone());
        let close = Button::new(("close-panel-tab", index))
            .ghost()
            .icon(Icon::new(IconName::Close).size_3())
            .tooltip(t(cx).close)
            .on_click(cx.listener(move |this, _, _, cx| {
                cx.stop_propagation();
                this.close_panel_tab(&closing, cx);
            }));
        look::pill_tab(("panel-tab", index), icon, label, active, close, cx)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.panel_tabs.activate(&shown);
                cx.notify();
            }))
            .into_any_element()
    }
}

/// The narrowest the conversation gets as the panel widens.
const MIN_MAIN_WIDTH: f32 = 360.;

/// An edge to drag to resize what it borders: a few pixels wide, showing
/// the resize cursor, with a thin line while the pointer is on it or it is
/// dragged. A double-click on it goes back to the default width.
pub(super) fn resize_edge(id: &'static str, dragging: bool, cx: &App) -> Stateful<Div> {
    let line = cx.theme().primary.opacity(0.6);
    div()
        .id(id)
        .group(id)
        .absolute()
        .top_0()
        .w(px(6.))
        .h_full()
        .flex()
        .justify_center()
        .cursor_col_resize()
        .child(
            div()
                .w(px(2.))
                .h_full()
                .when(dragging, |this| this.bg(line))
                .group_hover(id, |this| this.bg(line)),
        )
}
