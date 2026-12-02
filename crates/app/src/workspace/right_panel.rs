//! The panel beside the conversation: a tab per tool, such as the device,
//! and per item opened there, such as a file.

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
            PanelTab::Tool(_) | PanelTab::MacApp => None,
        }
    }

    /// Shows a file the server read in its tab, adding the tab unless the
    /// file is open already. An open file takes what was read now.
    pub(super) fn open_file(&mut self, path: String, file: FilePanel, cx: &App) {
        self.files.insert(path.clone(), file);
        self.panel_tabs
            .open(PanelTab::File(path), &prefs::get(cx).panel_tools);
    }

    /// Switches the SVG in the tab that shows between its picture and its
    /// code.
    pub(super) fn toggle_file_preview(&mut self, cx: &mut Context<Self>) {
        if let Some(PanelTab::File(path)) = self.panel_tabs.active()
            && let Some(file) = self.files.get_mut(path)
        {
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
            #[cfg(all(target_os = "macos", debug_assertions))]
            PanelTab::MacApp => self.mac_app = None,
            #[cfg(not(all(target_os = "macos", debug_assertions)))]
            PanelTab::MacApp => {}
            PanelTab::Tool(ToolTab::Changes) => self.changes = None,
            PanelTab::Tool(ToolTab::PullRequest) => self.pull_request = None,
            // Dropping the tab stops the CLI it runs.
            PanelTab::Tool(ToolTab::Docker) => self.docker = None,
            PanelTab::Tool(ToolTab::Search) => self.drop_project_search(),
            // Later PRs fill the other tools.
            PanelTab::Tool(_) => {}
        }
        self.panel_tabs.close(tab);
        cx.notify();
    }

    /// Shows the debug mirror of another Mac app's window, or hides it when
    /// it shows.
    #[cfg(all(target_os = "macos", debug_assertions))]
    pub(super) fn toggle_mac_app(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = PanelTab::MacApp;
        if self.panel_tabs.is_active(&tab) {
            self.close_panel_tab(&tab, cx);
            return;
        }
        let panel = match &self.mac_app {
            Some(panel) => panel.clone(),
            None => {
                let panel = cx.new(tern_devices_view::mac_app_panel::MacAppPanel::new);
                cx.subscribe(
                    &panel,
                    |this, _, _: &tern_devices_view::place::Float, cx| {
                        this.float(tern_devices::mini_player::Source::MacApp, cx)
                    },
                )
                .detach();
                self.mac_app = Some(panel.clone());
                panel
            }
        };
        self.panel_tabs.open(tab, &prefs::get(cx).panel_tools);
        window.focus(&panel.focus_handle(cx), cx);
        cx.notify();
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
        let active = self.panel_tabs.active()?.clone();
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
            #[cfg(all(target_os = "macos", debug_assertions))]
            PanelTab::MacApp => self.mac_app.as_ref()?.clone().into_any_element(),
            PanelTab::Tool(ToolTab::Docker) => self.docker.clone()?.into_any_element(),
            PanelTab::Tool(ToolTab::Search) => {
                self.project_search.as_ref()?.0.clone().into_any_element()
            }
            PanelTab::Tool(ToolTab::SourceControl) => self.render_source_control(cx),
            // Later PRs fill the other tools.
            _ => return None,
        };
        // The panel's tabs are in the top bar, over it.
        let theme = cx.theme();
        Some(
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
                .into_any_element(),
        )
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
            .child(self.render_add_tool(cx))
            .into_any_element()
    }

    /// Upstream's "+" after the panel's tabs: a menu of the tools the panel
    /// can show here, each opened, or brought forward when it is open.
    fn render_add_tool(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let t = t(cx);
        let tools: Vec<(ToolTab, Icon, &'static str)> = [
            (
                ToolTab::Changes,
                IconName::FileText.into(),
                git_text(cx).changes,
            ),
            (
                ToolTab::Search,
                IconName::Search.into(),
                tern_search_view::text::t(cx).search,
            ),
            (
                ToolTab::SourceControl,
                Icon::empty().path("icons/git-branch.svg"),
                git_text(cx).source_control,
            ),
            (
                ToolTab::PullRequest,
                Icon::empty().path("icons/git-pull-request.svg"),
                git_text(cx).pull_request,
            ),
            (
                ToolTab::Docker,
                gpui_kit::assets::IconName::Container.into(),
                tern_docker_view::text::t(cx).docker,
            ),
        ]
        .into_iter()
        .filter(|(tool, _, _)| match tool {
            ToolTab::PullRequest => self.thread_pull_request().is_some(),
            ToolTab::Docker => self.on_this_mac(),
            _ => true,
        })
        .collect();
        let view = cx.entity().downgrade();
        Button::new("add-panel-tool")
            .ghost()
            .xsmall()
            .flex_none()
            .icon(Icon::new(IconName::Plus).size_3p5())
            .tooltip(t.add_panel_tool)
            .dropdown_menu(move |menu, _, _| {
                tools.iter().fold(menu, |menu, (tool, icon, label)| {
                    let (view, tool) = (view.clone(), *tool);
                    menu.item(PopupMenuItem::new(*label).icon(icon.clone()).on_click(
                        move |_, window, cx| {
                            // The view outlives its menus.
                            let _ = view.update(cx, |this, cx| this.add_tool(tool, window, cx));
                        },
                    ))
                })
            })
    }

    /// Shows `tool` in the panel: opens it, or brings its tab forward.
    fn add_tool(&mut self, tool: ToolTab, window: &mut Window, cx: &mut Context<Self>) {
        let tab = PanelTab::Tool(tool);
        if self.panel_tabs.contains(&tab) {
            self.panel_tabs.activate(&tab);
            if self.panel_tabs.is_collapsed() {
                self.panel_tabs.toggle_collapsed();
            }
            cx.notify();
            return;
        }
        match tool {
            ToolTab::Changes => self.open_changes(None, cx),
            ToolTab::Search => self.toggle_project_search(window, cx),
            ToolTab::SourceControl => self.open_source_control(cx),
            ToolTab::PullRequest => self.open_pull_request(window, cx),
            ToolTab::Docker => self.toggle_docker(cx),
            ToolTab::Explorer | ToolTab::Device => {}
        }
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
            #[cfg(all(target_os = "macos", debug_assertions))]
            PanelTab::MacApp => (
                IconName::Frame.into(),
                tern_devices_view::text::t(cx).mac_app.tab.into(),
            ),
            #[cfg(not(all(target_os = "macos", debug_assertions)))]
            PanelTab::MacApp => (IconName::Frame.into(), SharedString::default()),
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
            // Later PRs fill the other tools, with their own icons and names.
            PanelTab::Tool(tool) if *tool != ToolTab::Device => {
                (IconName::LayoutDashboard.into(), SharedString::default())
            }
            PanelTab::Tool(_) => (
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
