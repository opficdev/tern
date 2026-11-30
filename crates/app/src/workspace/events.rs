//! What the backend reports, applied to the workspace.

use super::*;

impl Workspace {
    pub(super) fn receive(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Status(ConnectionStatus::Unauthorized) => {
                // The token will not work again: show the form to pair anew.
                if let Some(token) = self.token.take() {
                    saved::forget_token(&token);
                }
                self.disconnect(cx);
                self.pair_error = Some(t(cx).session_rejected.into());
            }
            Event::Status(status) => {
                // The next connection sends the open thread again from a snapshot.
                if status == ConnectionStatus::Connecting {
                    self.thread_view.update(cx, ThreadView::reset);
                }
                self.status = Some(status);
            }
            Event::Shell(item) => {
                // An unarchive or a delete shows here first. The archive has
                // no stream of its own, so read it again.
                if self.shell.apply(item)
                    && self.archive.is_some()
                    && let Some(backend) = &self.backend
                {
                    backend.get_archived();
                }
                let alerts = self.notifier.observe(&self.shell, Timestamp::now());
                notifications::show(&alerts, self.window_active, cx);
                self.open_launched(cx);
                self.settle_regenerations();
                self.track_visit(cx);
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
            Event::Config(config) => {
                self.models = models::choices(&config);
                self.no_rewind = config
                    .providers
                    .iter()
                    .filter(|provider| provider.supports_conversation_rollback == Some(false))
                    .map(|provider| provider.instance_id.clone())
                    .collect();
                self.sync_rewind(cx);
                self.environment = config
                    .environment
                    .as_ref()
                    .map(|environment| environment.environment_id.clone());
                self.show_settings(config.settings, cx);
            }
            Event::Settings(settings) => self.show_settings(settings, cx),
            Event::PromptSuggestion(thread, suggestion) => {
                self.thread_view
                    .update(cx, |view, cx| view.set_suggestion(&thread, suggestion, cx));
            }
            Event::FileRead { path, line, result } => match result {
                Ok(file) => {
                    self.file_panel =
                        Some(FilePanel::new(path, line, file.contents, file.truncated));
                }
                Err(error) => self.error = Some((t(cx).could_not_open)(&path, &error).into()),
            },
            Event::DeviceState(state) => {
                self.device_state = state;
                self.follow_device(cx);
            }
            Event::DeviceScreen(device, screen) => {
                if let Some(panel) = self.device_panel(&device) {
                    panel.update(cx, |panel, cx| panel.set_screen(screen, cx));
                }
                return;
            }
            Event::DeviceStatus(device, status) => {
                if let Some(panel) = self.device_panel(&device) {
                    panel.update(cx, |panel, cx| panel.set_status(status, cx));
                }
                return;
            }
            #[cfg(target_os = "macos")]
            Event::DeviceFrame(device, frame) => {
                // Only the panel draws again, not the rest of the window.
                if let Some(panel) = self.device_panel(&device) {
                    panel.update(cx, |panel, cx| panel.set_frame(frame, cx));
                }
                return;
            }
            Event::SearchResults(query, matches) => {
                // A slower answer for an older query is out of date.
                let current = search::server_query(&self.search.read(cx).value());
                if current.as_ref() == Some(&query) {
                    self.message_search = Some((query, matches));
                }
            }
            Event::Folders(folder, result) => {
                if let Some(browser) = self.folder_browser.upgrade() {
                    browser.update(cx, |browser, cx| browser.receive(folder, result, cx));
                }
            }
            Event::Archived(snapshot) => {
                if self.archive.is_some() {
                    self.archive = Some(snapshot);
                    self.archive_loaded = true;
                }
            }
            Event::CommandOutput(thread, item, frame) => {
                self.thread_view.update(cx, |view, cx| {
                    view.command_output(&thread, item, &frame, cx)
                });
                return;
            }
            Event::OlderPage {
                thread,
                cursor,
                result,
            } => {
                self.thread_view
                    .update(cx, |view, cx| view.older_page(&thread, &cursor, result, cx));
                return;
            }
            Event::TurnItem(thread, item) => {
                self.thread_view
                    .update(cx, |view, cx| view.fetched(&thread, *item, cx));
                return;
            }
            Event::Launched(thread) if self.moving_from.is_some() => {
                // The work goes on in the new thread, so the old one is done.
                if let (Some(source), Some(backend)) = (self.moving_from.take(), &self.backend) {
                    backend.dispatch(command::settle_thread(source));
                }
                self.launched = Some(thread);
                self.open_launched(cx);
            }
            Event::Launched(thread) => {
                self.launched = Some(thread);
                self.open_launched(cx);
            }
            Event::CommandFailed(reason) => {
                // A move whose new thread failed to start leaves the old one as it was.
                self.moving_from = None;
                self.error = Some(reason.clone().into());
                cx.notify();
                self.thread_view
                    .update(cx, |view, cx| view.command_failed(reason, cx));
                return;
            }
        }
        cx.notify();
    }
}
