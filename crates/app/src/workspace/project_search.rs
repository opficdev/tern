//! The Search tab: the text of the files in the folder of the thread on
//! screen, searched by its server, so a server on another machine searches
//! its own files.

use tern_core::panel::{PanelTab, ToolTab};

use super::*;
use tern_search_view::search_panel::{SearchEvent, SearchPanel};

impl Workspace {
    /// Shows the Search tab with the cursor in its query, as Cmd-Shift-F
    /// does in upstream. Pressed again while the query has the cursor, it
    /// hides the tab.
    pub(super) fn toggle_project_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tab = PanelTab::Tool(ToolTab::Search);
        if let Some((panel, _)) = &self.project_search
            && self.panel_tabs.is_active(&tab)
            && !self.panel_tabs.is_collapsed()
            && panel.read(cx).is_focused(window, cx)
        {
            self.close_panel_tab(&tab, cx);
            window.focus(&self.focus_handle, cx);
            return;
        }
        if self.project_search.is_none() {
            let panel = cx.new(|cx| SearchPanel::new(window, cx));
            let events = cx.subscribe(&panel, |this, _, event, cx| this.search_event(event, cx));
            self.project_search = Some((panel, events));
        }
        self.panel_tabs
            .open(tab.clone(), &prefs::get(cx).panel_tools);
        if !self.panel_tabs.contains(&tab) {
            // The user hid the tool.
            self.drop_project_search();
            return;
        }
        self.sync_project_search(cx);
        if let Some((panel, _)) = &self.project_search {
            panel.update(cx, |panel, cx| panel.focus(window, cx));
        }
        cx.notify();
    }

    /// Tells the Search tab, if open, which folder to search: the thread's
    /// worktree or project folder, or the project a new thread starts in.
    pub(super) fn sync_project_search(&mut self, cx: &mut Context<Self>) {
        let Some((panel, _)) = &self.project_search else {
            return;
        };
        let folder = self.thread_folder().or_else(|| self.draft_root());
        panel.update(cx, |panel, cx| panel.set_folder(folder, cx));
    }

    /// Lets go of the Search tab, stopping any search still out.
    pub(super) fn drop_project_search(&mut self) {
        if self.project_search.take().is_some()
            && let Some(backend) = self.backend()
        {
            backend.cancel_content_search();
        }
    }

    fn search_event(&mut self, event: &SearchEvent, cx: &mut Context<Self>) {
        match event {
            SearchEvent::Search(ticket, input) => {
                if let Some(backend) = self.backend() {
                    backend.search_contents(ticket.0, input.clone());
                }
            }
            SearchEvent::Cancel => {
                if let Some(backend) = self.backend() {
                    backend.cancel_content_search();
                }
            }
            SearchEvent::Open(path, line) => {
                let folder = self
                    .project_search
                    .as_ref()
                    .and_then(|(panel, _)| panel.read(cx).folder().map(str::to_owned));
                if let (Some(backend), Some(folder)) = (self.backend(), folder) {
                    let absolute = tern_search::project_search::absolute_path(&folder, path);
                    backend.read_file(folder, absolute, Some(*line));
                }
            }
            SearchEvent::Copy(text) => menus::copy_text(text, cx),
        }
    }
}
