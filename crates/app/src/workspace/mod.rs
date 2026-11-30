//! The main window: the thread list beside the selected thread.

use gpui_kit::base::actions::{Cancel, Confirm};
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogClose, DialogFooter};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::label::Label;
use gpui_kit::component::menu::DropdownMenu as _;
use gpui_kit::component::menu::{PopupMenu, PopupMenuItem};
use gpui_kit::component::sidebar::{
    Sidebar, SidebarFooter, SidebarGroup, SidebarHeader, SidebarMenu, SidebarMenuItem,
};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use jiff::Timestamp;
use tern_client::file_links::{self, OpenWith};
use tern_client::models::{self, ModelChoice, OptionValue};
use tern_client::modes;
use tern_client::notifications::Notifier;
use tern_client::relocate::{self, Move};
use tern_client::shell::Shelves;
use tern_client::title::{self, Outcome};
use tern_client::undo::{self, Undos};
use tern_client::visits::{Visit, VisitTracker};
use tern_client::{
    Endpoint, Locale, Shell, ThreadActivity, archive, command, is_settled, matches_query,
    new_thread, pairing, pin_order, project,
};
use tern_client::{folders, search, snooze};
use tern_protocol::attachments::Attachment;
use tern_protocol::command::Command;
use tern_protocol::device::DeviceServiceState;
use tern_protocol::ids::{CommandId, ProjectId, RunId, ThreadId};
use tern_protocol::project::ProjectMutation;
use tern_protocol::search::ThreadSearchMatch;
use tern_protocol::server::{OptionDescriptor, OptionKind};
use tern_protocol::server::{ServerSettings, SettingsPatch};
use tern_protocol::shell::ThreadShell;
use tern_protocol::shell::{ArchivedShellSnapshot, ModelSelection};

use crate::backend::{Backend, ConnectionStatus, Event};
use crate::device_panel::{DeviceInput, DevicePanel};
use crate::file_panel::{self, FilePanel};
use crate::l10n::{self, t};
use crate::thread_view::{ThreadView, ThreadViewEvent};
use crate::{
    FindThread, JumpToThread1, JumpToThread2, JumpToThread3, JumpToThread4, JumpToThread5,
    JumpToThread6, JumpToThread7, JumpToThread8, JumpToThread9, NewThread, NextThread,
    PreviousThread, RegenerateTitle, SteerQueued, ToggleModePicker, ToggleModelPicker, TogglePin,
    ToggleSettle, ToggleSidebar, ToggleSuggestions, UndoThreadAction,
};
use crate::{notifications, prefs, saved};

mod connect;
mod dialogs;
mod events;
mod folder_browser;
mod settings;
mod sidebar;
mod threads;
mod title_bar;

use dialogs::*;
use folder_browser::FolderBrowser;

/// The workspace's key context, for shortcuts a focused field should win.
pub const CONTEXT: &str = "Workspace";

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
    /// The models the server can start a thread with.
    models: Vec<ModelChoice>,
    /// What the user chose for the new thread.
    draft_overrides: new_thread::Overrides,
    /// The archived threads while the sidebar shows them instead of the
    /// thread list. Empty until they arrive.
    archive: Option<ArchivedShellSnapshot>,
    /// Whether the archive has arrived since the sidebar switched to it.
    archive_loaded: bool,
    /// Tells the server the user sees the selected thread.
    visits: VisitTracker,
    /// A visit held back by the throttle.
    _pending_visit: Option<Task<()>>,
    /// Holds focus when no field does, so shortcuts still reach the workspace.
    focus_handle: FocusHandle,
    /// Filters the thread list by title.
    search: Entity<InputState>,
    _search_changes: Subscription,
    /// Why the last change the server refused failed.
    error: Option<SharedString>,
    /// News of a change that went through, such as a title kept.
    notice: Option<SharedString>,
    /// The title generations asked for and not yet ended.
    regenerating: Vec<(ThreadId, CommandId)>,
    /// The thread actions that can still be undone.
    undos: Undos,
    /// Ends the undo notice a while after the latest action.
    _undo_expiry: Option<Task<()>>,
    /// The top bar's model and permissions pickers, which shortcuts open.
    model_picker_focus: FocusHandle,
    mode_picker_focus: FocusHandle,
    /// The picker open now, if any.
    open_picker: Option<Picker>,
    /// Where focus was before a shortcut opened a picker, to go back to
    /// once it closes.
    focus_before_picker: Option<FocusHandle>,
    thread_view: Entity<ThreadView>,
    /// `None` when no server is configured.
    backend: Option<Backend>,
    /// Whether the sidebar is put away, for more room.
    sidebar_hidden: bool,
    /// Which shelves below the projects the user opened.
    shelves: Shelves,
    /// The file open beside the conversation.
    file_panel: Option<FilePanel>,
    /// The provider instances that cannot rewind a conversation.
    no_rewind: std::collections::HashSet<String>,
    /// The server's devices and which thread has which open.
    device_state: DeviceServiceState,
    /// The device the selected thread has open, beside the conversation.
    device: Option<(String, Entity<DevicePanel>, Subscription)>,
    /// The id of the server's machine, which a thread reference names.
    environment: Option<String>,
    /// The thread whose work a new thread is starting to carry on.
    moving_from: Option<ThreadId>,
    /// What the server found in messages, and the query it ran.
    message_search: Option<(String, Vec<ThreadSearchMatch>)>,
    /// Waits for typing to pause before searching messages.
    _search_wait: Option<Task<()>>,
    /// The session token of the server followed, if any.
    token: Option<String>,
    /// How "Add project" picks a folder on the server followed.
    folder_picker: folders::Picker,
    /// The open folder browser, which the server's listings go to.
    folder_browser: WeakEntity<FolderBrowser>,
    _follow_backend: Option<Task<()>>,
    /// Redraws now and then, so a snooze that ends puts its thread back.
    _clock: Task<()>,
    /// The connect form, shown while no server is connected.
    pair_server: Entity<InputState>,
    pair_code: Entity<InputState>,
    pairing: bool,
    pair_error: Option<SharedString>,
    _thread_view_events: Subscription,
    /// The language drawn last, to see when the setting changes it.
    locale: Locale,
    _language_changes: Subscription,
    /// Tells which thread changes to notify the user of.
    notifier: Notifier,
    /// Whether the window is the one the user works in, where they see
    /// for themselves what notifications would say.
    window_active: bool,
    _window_activation: Subscription,
}

impl Workspace {
    pub fn new(
        endpoint: Result<Option<Endpoint>, saved::StoreError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let locale = l10n::locale(cx);
        let strings = l10n::strings(locale);
        let pair_server =
            cx.new(|cx| InputState::new(window, cx).placeholder(strings.server_placeholder));
        let pair_code =
            cx.new(|cx| InputState::new(window, cx).placeholder(strings.code_placeholder));
        let thread_view = cx.new(|cx| ThreadView::new(window, cx));
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let search =
            cx.new(|cx| InputState::new(window, cx).placeholder(strings.search_placeholder));
        let language_changes = cx.observe_global_in::<prefs::Prefs>(window, |this, window, cx| {
            this.relocalize(window, cx)
        });
        let search_changes = cx.subscribe(&search, |this, _, event, cx| {
            if let InputEvent::Change = event {
                this.search_messages(cx);
                cx.notify();
            }
        });
        let thread_view_events = cx.subscribe(&thread_view, |this, _, event, cx| match event {
            ThreadViewEvent::Dispatch(command) => this.send(command.clone(), cx),
            ThreadViewEvent::Send(command, images) => {
                if let Some(backend) = &this.backend {
                    backend.dispatch_with(command.clone(), images.clone());
                }
            }
            ThreadViewEvent::StartThread(text, images) => {
                this.start_thread(text, images.clone(), cx)
            }
            ThreadViewEvent::FollowOutput(thread, item) => {
                if let Some(backend) = &this.backend {
                    backend.follow_output(thread.clone(), item.clone());
                }
            }
            ThreadViewEvent::Fork(thread, run) => this.fork(thread.clone(), run.clone(), cx),
            ThreadViewEvent::LoadOlder(thread, cursor) => {
                if let Some(backend) = &this.backend {
                    backend.load_older(thread.clone(), cursor.clone());
                }
            }
            ThreadViewEvent::FetchItem(thread, item) => {
                if let Some(backend) = &this.backend {
                    backend.get_turn_item(thread.clone(), item.clone());
                }
            }
        });
        let window_activation = cx.observe_window_activation(window, |this, window, _| {
            this.window_active = window.is_window_active();
            if this.window_active {
                notifications::clear();
            }
        });
        let mut this = Self {
            pair_server,
            pair_code,
            pairing: false,
            pair_error: None,
            shell: Shell::default(),
            status: None,
            selected: None,
            draft: None,
            launched: None,
            error: None,
            notice: None,
            regenerating: Vec::new(),
            undos: Undos::default(),
            _undo_expiry: None,
            model_picker_focus: cx.focus_handle(),
            mode_picker_focus: cx.focus_handle(),
            open_picker: None,
            focus_before_picker: None,
            focus_handle,
            search,
            _search_changes: search_changes,
            visits: VisitTracker::default(),
            _pending_visit: None,
            archive: None,
            archive_loaded: false,
            models: Vec::new(),
            draft_overrides: new_thread::Overrides::default(),
            thread_view,
            backend: None,
            sidebar_hidden: false,
            shelves: Shelves::default(),
            message_search: None,
            file_panel: None,
            no_rewind: Default::default(),
            device_state: DeviceServiceState::default(),
            device: None,
            environment: None,
            moving_from: None,
            _search_wait: None,
            token: None,
            folder_picker: folders::Picker::Finder,
            folder_browser: WeakEntity::new_invalid(),
            _follow_backend: None,
            _clock: cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(30))
                        .await;
                    if this.update(cx, |_, cx| cx.notify()).is_err() {
                        break;
                    }
                }
            }),
            _thread_view_events: thread_view_events,
            locale,
            _language_changes: language_changes,
            notifier: Notifier::default(),
            window_active: window.is_window_active(),
            _window_activation: window_activation,
        };
        match endpoint {
            Ok(Some(endpoint)) => this.connect(endpoint, cx),
            Ok(None) => {}
            Err(error) => this.pair_error = Some((strings.session_unreadable)(&error.0).into()),
        }
        this
    }

    /// Redraws in the language the setting names, when it changed.
    fn relocalize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let locale = l10n::locale(cx);
        if locale == self.locale {
            return;
        }
        self.locale = locale;
        let strings = l10n::strings(locale);
        for (input, placeholder) in [
            (&self.pair_server, strings.server_placeholder),
            (&self.pair_code, strings.code_placeholder),
            (&self.search, strings.search_placeholder),
        ] {
            input.update(cx, |input, cx| {
                input.set_placeholder(placeholder, window, cx)
            });
        }
        self.thread_view
            .update(cx, |view, cx| view.relocalize(locale, window, cx));
        cx.notify();
    }

    /// Starts following `endpoint`'s server, in place of any other.
    fn connect(&mut self, endpoint: Endpoint, cx: &mut Context<Self>) {
        self.disconnect(cx);
        self.token = Some(endpoint.bearer_token.clone());
        self.folder_picker = folders::picker(&endpoint.origin);
        // A debug build can list a local server's folders as a remote one's.
        #[cfg(debug_assertions)]
        if std::env::var_os("TERN_FOLDER_BROWSER").is_some() {
            self.folder_picker = folders::Picker::Server;
        }
        let (backend, mut events) = Backend::start(endpoint);
        self._follow_backend = Some(cx.spawn(async move |this, cx| {
            while let Some(event) = events.recv().await {
                let updated = this.update(cx, |this, cx| this.receive(event, cx));
                if updated.is_err() {
                    // The window is gone. Dropping `events` stops the backend.
                    break;
                }
            }
        }));
        self.backend = Some(backend);
        self.status = Some(ConnectionStatus::Connecting);
        cx.notify();
    }

    /// Stops following the server and forgets what it sent.
    fn disconnect(&mut self, cx: &mut Context<Self>) {
        // Dropping the backend and its events stops its thread.
        self.backend = None;
        self.token = None;
        self._follow_backend = None;
        self.status = None;
        self.shell = Shell::default();
        self.notifier.clear();
        self.undos.clear();
        self.models.clear();
        self.archive = None;
        self.error = None;
        self.select(None, cx);
        self.draft = None;
        cx.notify();
    }

    fn select(&mut self, thread: Option<ThreadId>, cx: &mut Context<Self>) {
        if self.selected == thread && self.draft.is_none() {
            return;
        }
        self.draft = None;
        self.selected = thread.clone();
        self.visits = VisitTracker::default();
        self._pending_visit = None;
        self.thread_view
            .update(cx, |view, cx| view.open(thread.clone(), cx));
        if let Some(backend) = &self.backend {
            backend.open_thread(thread);
        }
        self.track_visit(cx);
        self.follow_device(cx);
        self.sync_rewind(cx);
        cx.notify();
    }

    /// Opens `thread`, as a click on its notification asks, if it is still
    /// listed.
    pub fn open_thread(&mut self, thread: ThreadId, cx: &mut Context<Self>) {
        if self.shell.threads.iter().any(|row| row.id == thread) {
            self.select(Some(thread), cx);
        }
    }

    /// Records on the server that the user sees the selected thread, as its
    /// row changes.
    fn track_visit(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.selected_thread().cloned() else {
            return;
        };
        match self.visits.on_row(&thread, std::time::Instant::now()) {
            Visit::Send { visited_at, opened } => {
                self._pending_visit = None;
                if let Some(backend) = &self.backend {
                    backend.dispatch(command::visit(thread.id, visited_at, opened));
                }
            }
            Visit::Wait(delay) => {
                self._pending_visit = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(delay).await;
                    let _ = this.update(cx, |this, cx| this.track_visit(cx));
                }));
            }
            Visit::Nothing => {}
        }
    }

    /// Tells the thread view whether the selected thread's provider can
    /// rewind.
    fn sync_rewind(&mut self, cx: &mut Context<Self>) {
        let instance = self
            .selected_thread()
            .and_then(|thread| thread.model_selection.0.get("instanceId"))
            .and_then(|id| id.as_str());
        let supported = instance.is_none_or(|instance| !self.no_rewind.contains(instance));
        self.thread_view
            .update(cx, |view, cx| view.set_rewind_supported(supported, cx));
    }

    /// Keeps the server's settings where the menu bar reads them.
    fn show_settings(&mut self, settings: ServerSettings, cx: &mut Context<Self>) {
        cx.set_global(ServerSettingsShown(Some(settings)));
        crate::set_menus(cx);
    }

    /// Turns the server's next-prompt suggestions on or off.
    fn toggle_suggestions(&mut self, cx: &mut Context<Self>) {
        let Some(backend) = &self.backend else {
            return;
        };
        let Some(ServerSettingsShown(Some(settings))) = cx.try_global::<ServerSettingsShown>()
        else {
            return;
        };
        backend.update_settings(SettingsPatch {
            prompt_suggestions_enabled: Some(!settings.prompt_suggestions_enabled),
        });
    }

    /// The folder the selected thread works in: its worktree, else its
    /// project's folder.
    fn thread_folder(&self) -> Option<String> {
        let thread = self.selected_thread()?;
        thread.worktree_path.clone().or_else(|| {
            self.shell
                .projects
                .iter()
                .find(|project| project.id == thread.project_id)
                .map(|project| project.workspace_root.clone())
        })
    }

    /// Opens a link from the conversation: a web page in the browser, a file
    /// where the user chose to open files.
    pub fn open_link(&mut self, href: &str, cx: &mut Context<Self>) {
        let folder = self.thread_folder();
        let Some(link) = file_links::parse(href, folder.as_deref()) else {
            cx.open_url(href);
            return;
        };
        let path = std::path::Path::new(&link.path);
        match prefs::get(cx).open_files_with.for_file(path.exists()) {
            OpenWith::Tern => {
                if let Some(backend) = &self.backend {
                    // A path that is already absolute needs no folder.
                    let cwd = folder.unwrap_or_else(|| "/".into());
                    backend.read_file(cwd, link.path, link.line);
                }
            }
            OpenWith::DefaultApp => cx.open_with_system(path),
            OpenWith::Finder => cx.reveal_path(path),
            OpenWith::Browser => file_panel::open_in_browser(path),
        }
    }

    fn selected_thread(&self) -> Option<&ThreadShell> {
        let selected = self.selected.as_ref()?;
        self.shell
            .threads
            .iter()
            .find(|thread| &thread.id == selected)
    }

    fn status_text(&self, cx: &App) -> SharedString {
        let t = t(cx);
        match &self.status {
            None => t.not_connected.into(),
            Some(ConnectionStatus::Connecting) => t.connecting.into(),
            Some(ConnectionStatus::Connected) if self.shell.synchronized => t.connected.into(),
            Some(ConnectionStatus::Connected) => t.loading_threads.into(),
            Some(ConnectionStatus::Disconnected(reason)) => {
                (t.disconnected_retrying)(reason).into()
            }
            Some(ConnectionStatus::Unauthorized) => t.not_connected.into(),
        }
    }

    fn render_main(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let main = v_flex().flex_1().min_w_0().h_full();
        if let Some(project) = self.draft.as_ref().and_then(|draft| {
            self.shell
                .projects
                .iter()
                .find(|project| &project.id == draft)
        }) {
            let _ = project;
            return main.child(div().flex_1().min_h_0().child(self.thread_view.clone()));
        }
        if self.selected_thread().is_some() {
            return main.child(div().flex_1().min_h_0().child(self.thread_view.clone()));
        }
        if self.backend.is_none() {
            return main
                .items_center()
                .justify_center()
                .child(self.render_connect(cx));
        }
        let t = t(cx);
        let message = match &self.status {
            None => "",
            // Until the first snapshot lands there are no rows to choose from, and
            // the sidebar footer already says why.
            Some(_) if !self.shell.synchronized => "",
            Some(_) if self.shell.projects.is_empty() => t.add_a_project,
            Some(_) if self.shell.threads.is_empty() => t.no_threads_yet,
            Some(_) => t.select_a_thread,
        };
        main.items_center()
            .justify_center()
            .child(Label::new(message).text_color(cx.theme().muted_foreground))
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let workspace = cx.weak_entity();
        let file_panel = self.file_panel.as_mut().map(|panel| {
            panel.render(
                move |_, cx| {
                    // The workspace outlives its panels.
                    let _ = workspace.update(cx, |this, cx| {
                        this.file_panel = None;
                        cx.notify();
                    });
                },
                window,
                cx,
            )
        });
        let title_bar = self.render_title_bar(cx);
        v_flex()
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &NewThread, _, cx| this.new_thread_here(cx)))
            .on_action(cx.listener(|this, _: &PreviousThread, _, cx| this.step_thread(-1, cx)))
            .on_action(cx.listener(|this, _: &NextThread, _, cx| this.step_thread(1, cx)))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.sidebar_hidden = !this.sidebar_hidden;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TogglePin, _, cx| this.toggle_pin(cx)))
            .on_action(cx.listener(|this, _: &RegenerateTitle, _, cx| {
                if let Some(thread) = this.selected.clone() {
                    this.regenerate_title(thread, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &ToggleSettle, _, cx| this.toggle_settle(cx)))
            .on_action(cx.listener(|this, _: &JumpToThread1, _, cx| this.jump_to_thread(0, cx)))
            .on_action(cx.listener(|this, _: &JumpToThread2, _, cx| this.jump_to_thread(1, cx)))
            .on_action(cx.listener(|this, _: &JumpToThread3, _, cx| this.jump_to_thread(2, cx)))
            .on_action(cx.listener(|this, _: &JumpToThread4, _, cx| this.jump_to_thread(3, cx)))
            .on_action(cx.listener(|this, _: &JumpToThread5, _, cx| this.jump_to_thread(4, cx)))
            .on_action(cx.listener(|this, _: &JumpToThread6, _, cx| this.jump_to_thread(5, cx)))
            .on_action(cx.listener(|this, _: &JumpToThread7, _, cx| this.jump_to_thread(6, cx)))
            .on_action(cx.listener(|this, _: &JumpToThread8, _, cx| this.jump_to_thread(7, cx)))
            .on_action(cx.listener(|this, _: &JumpToThread9, _, cx| this.jump_to_thread(8, cx)))
            .on_action(
                cx.listener(|this, _: &ToggleSuggestions, _, cx| this.toggle_suggestions(cx)),
            )
            .on_action(cx.listener(|this, _: &UndoThreadAction, _, cx| this.undo_thread_action(cx)))
            .on_action(cx.listener(|this, _: &ToggleModelPicker, window, cx| {
                this.toggle_picker(Picker::Model, window, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleModePicker, window, cx| {
                this.toggle_picker(Picker::Mode, window, cx)
            }))
            .on_action(cx.listener(|this, _: &SteerQueued, _, cx| {
                this.thread_view.update(cx, |view, cx| view.steer_next(cx))
            }))
            .on_action(cx.listener(|this, _: &FindThread, window, cx| {
                this.sidebar_hidden = false;
                this.archive = None;
                this.search.focus_handle(cx).focus(window, cx);
                cx.notify();
            }))
            .size_full()
            .bg(cx.theme().background)
            .child(title_bar)
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .when(!self.sidebar_hidden, |this| {
                        this.child(self.render_sidebar(cx))
                    })
                    .child(self.render_main(cx))
                    .children(self.device.as_ref().map(|(_, panel, _)| panel.clone()))
                    .children(file_panel),
            )
    }
}

/// The settings of the server tern follows, once it sent them.
#[derive(Default)]
pub struct ServerSettingsShown(pub Option<ServerSettings>);

impl Global for ServerSettingsShown {}

/// Lets a link clicked in the conversation reach the workspace, which knows
/// the thread's folder and where files open.
pub struct Links(pub WeakEntity<Workspace>);

impl Global for Links {}

/// Opens a link clicked in the conversation.
pub fn open_link(href: &str, cx: &mut App) {
    let Some(Links(workspace)) = cx.try_global::<Links>() else {
        cx.open_url(href);
        return;
    };
    let workspace = workspace.clone();
    let _ = workspace.update(cx, |workspace, cx| workspace.open_link(href, cx));
}

/// Sends `command` through the workspace's backend.
fn dispatch(workspace: &WeakEntity<Workspace>, command: Command, cx: &mut App) {
    // The workspace outlives its sidebar and dialogs.
    let _ = workspace.update(cx, |workspace, cx| {
        if workspace.backend.is_some() {
            // The error shown is about an earlier command.
            workspace.error = None;
            workspace.send(command, cx);
            cx.notify();
        }
    });
}

/// A picker in the top bar that a shortcut opens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Picker {
    Model,
    /// The runtime mode, which upstream calls permissions.
    Mode,
}

/// What the main view's pickers change.
#[derive(Debug, Clone)]
enum Target {
    Thread(ThreadId),
    /// The new thread about to start in this project.
    Draft(ProjectId),
}

fn dot(color: Hsla) -> impl IntoElement {
    div().size_2().rounded_full().bg(color)
}
