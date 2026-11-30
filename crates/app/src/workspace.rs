//! The main window: the thread list beside the selected thread.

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
use tern_client::relocate::{self, Move};
use tern_client::shell::Shelves;
use tern_client::visits::{Visit, VisitTracker};
use tern_client::{
    Endpoint, Shell, ThreadActivity, archive, command, is_settled, matches_query, new_thread,
    pairing, project,
};
use tern_client::{search, snooze};
use tern_protocol::attachments::ImageUpload;
use tern_protocol::command::Command;
use tern_protocol::device::DeviceServiceState;
use tern_protocol::ids::{ProjectId, RunId, ThreadId};
use tern_protocol::project::ProjectMutation;
use tern_protocol::search::ThreadSearchMatch;
use tern_protocol::server::{OptionDescriptor, OptionKind};
use tern_protocol::server::{ServerSettings, SettingsPatch};
use tern_protocol::shell::ThreadShell;
use tern_protocol::shell::{ArchivedShellSnapshot, ModelSelection};

use crate::backend::{Backend, ConnectionStatus, Event};
use crate::device_panel::{DeviceInput, DevicePanel};
use crate::file_panel::{self, FilePanel};
use crate::thread_view::{ThreadView, ThreadViewEvent};
use crate::{
    FindThread, NewThread, NextThread, PreviousThread, SteerQueued, TogglePin, ToggleSidebar,
    ToggleSuggestions,
};
use crate::{prefs, saved};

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
    thread_view: Entity<ThreadView>,
    /// `None` when no server is configured.
    backend: Option<Backend>,
    /// Whether the sidebar is put away, for more room.
    sidebar_hidden: bool,
    /// Which shelves below the projects the user opened.
    shelves: Shelves,
    /// The file open beside the conversation.
    file_panel: Option<FilePanel>,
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
    _follow_backend: Option<Task<()>>,
    /// Redraws now and then, so a snooze that ends puts its thread back.
    _clock: Task<()>,
    /// The connect form, shown while no server is connected.
    pair_server: Entity<InputState>,
    pair_code: Entity<InputState>,
    pairing: bool,
    pair_error: Option<SharedString>,
    _thread_view_events: Subscription,
}

impl Workspace {
    pub fn new(endpoint: Option<Endpoint>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let pair_server =
            cx.new(|cx| InputState::new(window, cx).placeholder("Server, such as 127.0.0.1:3773"));
        let pair_code =
            cx.new(|cx| InputState::new(window, cx).placeholder("Pairing link or code"));
        let thread_view = cx.new(|cx| ThreadView::new(window, cx));
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window, cx);
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search threads"));
        let search_changes = cx.subscribe(&search, |this, _, event, cx| {
            if let InputEvent::Change = event {
                this.search_messages(cx);
                cx.notify();
            }
        });
        let thread_view_events = cx.subscribe(&thread_view, |this, _, event, cx| match event {
            ThreadViewEvent::Dispatch(command) => {
                if let Some(backend) = &this.backend {
                    backend.dispatch(command.clone());
                }
            }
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
            ThreadViewEvent::FetchItem(thread, item) => {
                if let Some(backend) = &this.backend {
                    backend.get_turn_item(thread.clone(), item.clone());
                }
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
            device_state: DeviceServiceState::default(),
            device: None,
            environment: None,
            moving_from: None,
            _search_wait: None,
            token: None,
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
        };
        if let Some(endpoint) = endpoint {
            this.connect(endpoint, cx);
        }
        this
    }

    /// Starts following `endpoint`'s server, in place of any other.
    fn connect(&mut self, endpoint: Endpoint, cx: &mut Context<Self>) {
        self.disconnect(cx);
        self.token = Some(endpoint.bearer_token.clone());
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
        self.models.clear();
        self.archive = None;
        self.error = None;
        self.select(None, cx);
        self.draft = None;
        cx.notify();
    }

    /// Pairs with the server the connect form names, saves it, and connects.
    fn pair(&mut self, cx: &mut Context<Self>) {
        if self.pairing {
            return;
        }
        let server = self.pair_server.read(cx).value();
        let code = self.pair_code.read(cx).value();
        let target = match pairing::parse(&server, &code) {
            Ok(target) => target,
            Err(error) => {
                self.pair_error = Some(error.to_string().into());
                cx.notify();
                return;
            }
        };
        self.pairing = true;
        self.pair_error = None;
        cx.notify();
        let paired = cx
            .background_executor()
            .spawn(async move { pairing::pair(&target, "tern") });
        cx.spawn(async move |this, cx| {
            let result = paired.await;
            let _ = this.update(cx, |this, cx| {
                this.pairing = false;
                match result {
                    Ok(endpoint) => {
                        if let Err(error) = saved::save(&endpoint) {
                            this.pair_error =
                                Some(format!("Connected, but could not save it: {error}").into());
                        }
                        this.connect(endpoint, cx);
                    }
                    Err(error) => this.pair_error = Some(error.to_string().into()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Forgets the saved server and shows the connect form.
    fn forget_server(&mut self, cx: &mut Context<Self>) {
        saved::forget();
        self.disconnect(cx);
    }

    fn render_connect(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .w(px(420.))
            .gap_3()
            .child(div().text_lg().child("Connect to a server"))
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child("Run `t3 pair` on the machine the server runs on, then paste the pairing link it prints. A server address and a code work too."),
            )
            .child(Input::new(&self.pair_code))
            .child(Input::new(&self.pair_server))
            .when_some(self.pair_error.clone(), |this, error| {
                this.child(div().text_sm().text_color(theme.danger).child(error))
            })
            .child(
                h_flex().justify_end().child(
                    Button::new("pair")
                        .primary()
                        .label(if self.pairing { "Connecting…" } else { "Connect" })
                        .disabled(self.pairing)
                        .on_click(cx.listener(|this, _, _, cx| this.pair(cx))),
                ),
            )
    }

    fn receive(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Status(ConnectionStatus::Unauthorized) => {
                // The token will not work again: show the form to pair anew.
                if let Some(token) = self.token.take() {
                    saved::forget_token(&token);
                }
                self.disconnect(cx);
                self.pair_error =
                    Some("The server no longer accepts this session. Pair again.".into());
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
                self.open_launched(cx);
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
                Err(error) => self.error = Some(format!("Could not open {path}: {error}").into()),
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
        cx.notify();
    }

    /// The model and modes of what the main view shows: the selected thread,
    /// or the new thread in a project.
    fn current_settings(&self, target: &Target) -> Option<(ModelSelection, String, String)> {
        match target {
            Target::Thread(id) => self
                .shell
                .threads
                .iter()
                .find(|thread| &thread.id == id)
                .map(|thread| {
                    (
                        thread.model_selection.clone(),
                        thread.runtime_mode.clone(),
                        thread.interaction_mode.clone(),
                    )
                }),
            Target::Draft(project) => {
                new_thread::resolve(&self.shell, project, &self.draft_overrides)
            }
        }
    }

    fn set_model(&mut self, target: Target, model: ModelSelection, cx: &mut Context<Self>) {
        self.error = None;
        match target {
            Target::Draft(_) => self.draft_overrides.model = Some(model),
            Target::Thread(id) => {
                if let Some((current, _, _)) = self.current_settings(&Target::Thread(id.clone()))
                    && let Some(command) = command::set_model(id, &current, model)
                    && let Some(backend) = &self.backend
                {
                    backend.dispatch(command);
                }
            }
        }
        cx.notify();
    }

    fn set_runtime_mode(&mut self, target: Target, mode: &str, cx: &mut Context<Self>) {
        self.error = None;
        match target {
            Target::Draft(_) => self.draft_overrides.runtime_mode = Some(mode.to_owned()),
            Target::Thread(id) => {
                if let Some((_, current, _)) = self.current_settings(&Target::Thread(id.clone()))
                    && let Some(command) = command::set_runtime_mode(id, &current, mode)
                    && let Some(backend) = &self.backend
                {
                    backend.dispatch(command);
                }
            }
        }
        cx.notify();
    }

    fn set_interaction_mode(&mut self, target: Target, mode: &str, cx: &mut Context<Self>) {
        self.error = None;
        match target {
            Target::Draft(_) => self.draft_overrides.interaction_mode = Some(mode.to_owned()),
            Target::Thread(id) => {
                if let Some((_, _, current)) = self.current_settings(&Target::Thread(id.clone()))
                    && let Some(command) = command::set_interaction_mode(id, &current, mode)
                    && let Some(backend) = &self.backend
                {
                    backend.dispatch(command);
                }
            }
        }
        cx.notify();
    }

    /// The model, runtime mode and plan pickers of the thread or new thread on
    /// screen. A change to a thread goes to the server and shows once the
    /// shell reports it.
    fn render_settings(&self, target: Target, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.current_settings(&target);
        let current = settings
            .as_ref()
            .and_then(|(model, _, _)| self.models.iter().find(|choice| choice.is(model)))
            .cloned();
        let model_label = match (&current, &settings) {
            (Some(choice), _) => format!("{} · {}", choice.provider, choice.name),
            // A model the server no longer lists, from an older thread.
            (None, Some((model, _, _))) => model
                .0
                .get("model")
                .and_then(|model| model.as_str())
                .unwrap_or("Model")
                .to_owned(),
            (None, None) => "Choose a model".to_owned(),
        };
        let runtime = settings
            .as_ref()
            .map(|(_, runtime, _)| runtime.clone())
            .unwrap_or_default();
        let plan = settings
            .as_ref()
            .is_some_and(|(_, _, interaction)| interaction == modes::PLAN_INTERACTION_MODE);
        let runtime_modes = modes::runtime_modes(
            current
                .as_ref()
                .and_then(|choice| choice.runtime_modes.as_deref()),
        );
        let plan_mode = current.as_ref().is_some_and(|choice| choice.plan_mode);
        let workspace = cx.weak_entity();
        let option_controls: Vec<AnyElement> = match (&current, &settings) {
            (Some(choice), Some((selection, _, _))) => choice
                .options
                .iter()
                .map(|option| self.render_option(&target, selection, option, cx))
                .collect(),
            _ => Vec::new(),
        };

        let model_picker = {
            let (models, workspace, target) =
                (self.models.clone(), workspace.clone(), target.clone());
            Button::new("model-picker")
                .ghost()
                .small()
                .label(format!("{model_label} ▾"))
                .disabled(models.is_empty())
                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                    models.iter().fold(menu, |menu, choice| {
                        let (selection, workspace, target) =
                            (choice.selection(), workspace.clone(), target.clone());
                        menu.item(
                            PopupMenuItem::new(format!("{} · {}", choice.provider, choice.name))
                                .checked(current.as_ref() == Some(choice))
                                .on_click(move |_, _, cx| {
                                    let (selection, target) = (selection.clone(), target.clone());
                                    let _ = workspace.update(cx, |this, cx| {
                                        this.set_model(target, selection, cx)
                                    });
                                }),
                        )
                    })
                })
        };
        let mode_picker = {
            let (workspace, target, runtime) = (workspace.clone(), target.clone(), runtime.clone());
            Button::new("mode-picker")
                .ghost()
                .small()
                .label(format!("{} ▾", modes::runtime_mode_label(&runtime)))
                .disabled(settings.is_none())
                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                    runtime_modes.iter().fold(menu, |menu, mode| {
                        let (workspace, target, id) = (workspace.clone(), target.clone(), mode.id);
                        menu.item(
                            PopupMenuItem::new(mode.label)
                                .checked(mode.id == runtime)
                                .on_click(move |_, _, cx| {
                                    let target = target.clone();
                                    let _ = workspace.update(cx, |this, cx| {
                                        this.set_runtime_mode(target, id, cx)
                                    });
                                }),
                        )
                    })
                })
        };
        let plan_toggle = plan_mode.then(|| {
            let (workspace, target) = (workspace.clone(), target.clone());
            let button = Button::new("plan-toggle")
                .small()
                .label("Plan")
                .tooltip("Plan before acting")
                .on_click(move |_, _, cx| {
                    let target = target.clone();
                    let next = if plan {
                        modes::DEFAULT_INTERACTION_MODE
                    } else {
                        modes::PLAN_INTERACTION_MODE
                    };
                    let _ = workspace
                        .update(cx, |this, cx| this.set_interaction_mode(target, next, cx));
                });
            if plan {
                button.primary()
            } else {
                button.ghost()
            }
        });
        h_flex()
            .flex_none()
            .gap_1()
            .children(plan_toggle)
            .child(mode_picker)
            .child(model_picker)
            .children(option_controls)
    }

    /// A control for one option of the current model: a dropdown for a
    /// choice, a toggle for a flag.
    fn render_option(
        &self,
        target: &Target,
        selection: &ModelSelection,
        option: &OptionDescriptor,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let value = models::option_value(selection, option);
        let workspace = cx.weak_entity();
        let id = SharedString::from(format!("option-{}", option.id));
        match (&option.kind, value) {
            (OptionKind::Select { options }, OptionValue::Choice(current)) => {
                let label = options
                    .iter()
                    .find(|choice| choice.id == current)
                    .map_or(current.as_str(), |choice| choice.label.as_str());
                let (options, option_id, selection, target) = (
                    options.clone(),
                    option.id.clone(),
                    selection.clone(),
                    target.clone(),
                );
                Button::new(id)
                    .ghost()
                    .small()
                    .label(format!("{}: {label} ▾", option.label))
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                        options.iter().fold(menu, |menu, choice| {
                            let next = models::with_option(
                                &selection,
                                &option_id,
                                OptionValue::Choice(choice.id.clone()),
                            );
                            let (workspace, target) = (workspace.clone(), target.clone());
                            menu.item(
                                PopupMenuItem::new(choice.label.clone())
                                    .checked(choice.id == current)
                                    .on_click(move |_, _, cx| {
                                        let (next, target) = (next.clone(), target.clone());
                                        let _ = workspace.update(cx, |this, cx| {
                                            this.set_model(target, next, cx)
                                        });
                                    }),
                            )
                        })
                    })
                    .into_any_element()
            }
            (_, value) => {
                let on = value == OptionValue::Flag(true);
                let next = models::with_option(selection, &option.id, OptionValue::Flag(!on));
                let target = target.clone();
                let button = Button::new(id)
                    .small()
                    .label(option.label.clone())
                    .on_click(move |_, _, cx| {
                        let (next, target) = (next.clone(), target.clone());
                        let _ = workspace.update(cx, |this, cx| this.set_model(target, next, cx));
                    });
                if on { button.primary() } else { button.ghost() }.into_any_element()
            }
        }
    }

    /// A line under the search when the list below it would be empty.
    fn sidebar_note(&self, cx: &App) -> Option<&'static str> {
        if let Some(archive) = &self.archive {
            return (self.archive_loaded && archive.threads.is_empty())
                .then_some("No archived threads.");
        }
        let query = self.search.read(cx).value();
        let searching = !query.trim().is_empty();
        let every = Shelves {
            snoozed: true,
            settled: true,
        };
        (searching
            && self
                .shell
                .sidebar_order(&query, every, Timestamp::now())
                .is_empty()
            && self.found_in_messages(&query).is_empty())
        .then_some("No thread matches.")
    }

    /// Switches the sidebar between the thread list and the archive.
    fn toggle_archive(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.archive = match self.archive {
            Some(_) => None,
            None => {
                if let Some(backend) = &self.backend {
                    backend.get_archived();
                }
                self.archive_loaded = false;
                Some(ArchivedShellSnapshot::default())
            }
        };
        cx.notify();
    }

    fn archived_item(&self, thread: &ThreadShell, cx: &mut Context<Self>) -> SidebarMenuItem {
        let (restore_id, menu_id, title, workspace) = (
            thread.id.clone(),
            thread.id.clone(),
            SharedString::from(thread.title.clone()),
            cx.weak_entity(),
        );
        let restore_workspace = workspace.clone();
        SidebarMenuItem::new(thread.title.clone())
            .suffix(move |_, _| {
                let (id, workspace) = (restore_id.clone(), restore_workspace.clone());
                Button::new(SharedString::from(format!("restore-{id}")))
                    .ghost()
                    .xsmall()
                    .label("Restore")
                    .on_click(move |_, _, cx| {
                        dispatch(&workspace, command::unarchive_thread(id.clone()), cx)
                    })
            })
            .context_menu(move |menu, _, _| {
                let (restore, delete) = (
                    (menu_id.clone(), workspace.clone()),
                    (menu_id.clone(), title.clone(), workspace.clone()),
                );
                menu.item(PopupMenuItem::new("Restore").on_click(move |_, _, cx| {
                    dispatch(&restore.1, command::unarchive_thread(restore.0.clone()), cx)
                }))
                .separator()
                .item(
                    PopupMenuItem::new("Delete…").on_click(move |_, window, cx| {
                        delete_dialog(
                            delete.0.clone(),
                            delete.1.clone(),
                            delete.2.clone(),
                            window,
                            cx,
                        )
                    }),
                )
            })
    }

    /// Asks for a folder on this Mac and adds it as a project.
    ///
    /// The server works in the folder, so this fits a server on this Mac.
    /// Picking a folder on a remote server needs its file browser, which tern
    /// does not have yet.
    fn pick_project(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Add".into()),
        });
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            let _ = this.update(cx, |this, cx| {
                let added = paths
                    .first()
                    .and_then(|folder| project::add(folder))
                    .zip(this.backend.as_ref());
                if let Some((mutation, backend)) = added {
                    backend.mutate_project(mutation);
                }
                cx.notify();
            });
        })
        .detach();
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

    /// Opens the thread `step` places from the selected one in the sidebar.
    fn step_thread(&mut self, step: isize, cx: &mut Context<Self>) {
        let query = self.search.read(cx).value();
        let shown = self.shelves_shown(&query);
        if let Some(thread) = self.shell.step_thread(
            self.selected.as_ref(),
            step,
            &query,
            shown,
            Timestamp::now(),
        ) {
            self.select(Some(thread), cx);
        }
    }

    /// Opens a new thread in the project on screen: the new thread's, the
    /// selected thread's, or else the first.
    fn new_thread_here(&mut self, cx: &mut Context<Self>) {
        let project = self
            .draft
            .clone()
            .or_else(|| {
                self.selected_thread()
                    .map(|thread| thread.project_id.clone())
            })
            .or_else(|| {
                self.shell
                    .projects
                    .first()
                    .map(|project| project.id.clone())
            });
        if let Some(project) = project {
            self.new_thread(project, cx);
        }
    }

    /// Shows an empty thread in `project` that its first message starts.
    fn new_thread(&mut self, project: ProjectId, cx: &mut Context<Self>) {
        let Some(title) = self
            .shell
            .projects
            .iter()
            .find(|candidate| candidate.id == project)
            .map(|project| project.title.clone())
        else {
            return;
        };
        self.select(None, cx);
        self.draft = Some(project);
        self.draft_overrides = new_thread::Overrides::default();
        self.thread_view
            .update(cx, |view, cx| view.start_draft(title.into(), cx));
        cx.notify();
    }

    fn start_thread(&mut self, text: &str, images: Vec<ImageUpload>, cx: &mut Context<Self>) {
        let (Some(project), Some(backend)) = (self.draft.clone(), &self.backend) else {
            return;
        };
        let has_images = !images.is_empty();
        match new_thread::launch(
            &self.shell,
            project,
            &self.draft_overrides,
            text,
            has_images,
        ) {
            Some(launch) => backend.launch(launch, images),
            None => self.thread_view.update(cx, |view, cx| {
                view.command_failed(
                    "no thread on this server names a model to start with yet".into(),
                    cx,
                )
            }),
        }
    }

    /// Forks `thread` at the end of `run` and opens the new thread once the
    /// shell lists it.
    fn fork(&mut self, thread: ThreadId, run: RunId, cx: &mut Context<Self>) {
        let Some(backend) = &self.backend else {
            return;
        };
        let title = self
            .shell
            .threads
            .iter()
            .find(|row| row.id == thread)
            .map_or("", |row| row.title.as_str());
        let (target, fork) = command::fork_thread(thread, run, title);
        backend.dispatch(fork);
        self.launched = Some(target);
        self.open_launched(cx);
    }

    /// Opens the thread the server started, once the shell lists it.
    fn open_launched(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = &self.launched else {
            return;
        };
        if self.shell.threads.iter().any(|row| &row.id == thread) {
            let thread = self.launched.take();
            self.select(thread, cx);
        }
    }

    /// Pins the thread on screen, or unpins it.
    fn toggle_pin(&self) {
        let (Some(thread), Some(backend)) = (self.selected_thread(), &self.backend) else {
            return;
        };
        let id = thread.id.clone();
        backend.dispatch(if thread.pinned_at.is_some() {
            command::unpin_thread(id)
        } else {
            command::pin_thread(id)
        });
    }

    /// Moves `thread` to `project`: as it is when it already works in the
    /// project's folder, else by a new thread there that reads it.
    fn move_thread(&mut self, thread: ThreadId, project: ProjectId, cx: &mut Context<Self>) {
        let Some(backend) = &self.backend else {
            return;
        };
        self.error = None;
        match relocate::move_thread(&self.shell, &thread, &project, self.environment.as_deref()) {
            Some(Move::Adopt(adopt)) => backend.dispatch(adopt),
            Some(Move::ContinueIn(launch)) => {
                self.moving_from = Some(thread);
                backend.launch(*launch, Vec::new());
            }
            None => {
                self.error = Some("This server did not say which machine it is, so the thread cannot be referenced from another project.".into());
            }
        }
        cx.notify();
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

    /// The device panel, when it shows `device`.
    fn device_panel(&self, device: &str) -> Option<Entity<DevicePanel>> {
        self.device
            .as_ref()
            .filter(|(shown, _, _)| shown == device)
            .map(|(_, panel, _)| panel.clone())
    }

    /// Shows the iOS device the selected thread has open, following it as the
    /// agent opens, closes or turns it, or hides the panel when there is none.
    fn follow_device(&mut self, cx: &mut Context<Self>) {
        let session = self.selected.as_ref().and_then(|thread| {
            self.device_state
                .sessions
                .iter()
                .find(|session| &session.thread_id == thread && session.platform == "ios")
        });
        let wanted = session.map(|session| session.device_id.clone());
        let shown = self.device.as_ref().map(|(device, _, _)| device.clone());
        if wanted == shown {
            return;
        }
        if let Some(backend) = &self.backend {
            backend.watch_device(wanted.clone());
        }
        self.device = wanted.map(|device| {
            let name = self
                .device_state
                .devices
                .iter()
                .find(|row| row.id == device)
                .map(|row| row.name.clone())
                .unwrap_or_else(|| "Device".into());
            let panel = cx.new(|_| DevicePanel::new(name));
            let input = cx.subscribe(&panel, |this, _, DeviceInput(message), _| {
                if let Some(backend) = &this.backend {
                    backend.device_input(message.clone());
                }
            });
            (device, panel, input)
        });
        cx.notify();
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

    fn status_text(&self) -> SharedString {
        match &self.status {
            None => "Not connected".into(),
            Some(ConnectionStatus::Connecting) => "Connecting…".into(),
            Some(ConnectionStatus::Connected) if self.shell.synchronized => "Connected".into(),
            Some(ConnectionStatus::Connected) => "Loading threads…".into(),
            Some(ConnectionStatus::Disconnected(reason)) => {
                format!("Disconnected, retrying. {reason}").into()
            }
            Some(ConnectionStatus::Unauthorized) => "Not connected".into(),
        }
    }

    /// Which shelves below the projects the sidebar lists: those the user
    /// opened, or every one while searching, since their threads stay
    /// searchable.
    /// Asks the server for the threads whose messages match the search, once
    /// typing pauses.
    fn search_messages(&mut self, cx: &mut Context<Self>) {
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
                if let Some(backend) = &this.backend {
                    backend.search_threads(query);
                }
            });
        }));
    }

    /// The threads to list for their messages under the current search.
    fn found_in_messages(&self, query: &str) -> Vec<&ThreadShell> {
        match (&self.message_search, search::server_query(query)) {
            (Some((searched, matches)), Some(current)) if *searched == current => {
                search::message_matches(&self.shell, query, matches)
                    .into_iter()
                    .map(|(thread, _)| thread)
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    fn shelves_shown(&self, query: &str) -> Shelves {
        if query.trim().is_empty() {
            self.shelves
        } else {
            Shelves {
                snoozed: true,
                settled: true,
            }
        }
    }

    fn thread_item(&self, thread: &ThreadShell, cx: &mut Context<Self>) -> SidebarMenuItem {
        let id = thread.id.clone();
        let (menu_id, title, workspace) = (
            thread.id.clone(),
            SharedString::from(thread.title.clone()),
            cx.weak_entity(),
        );
        let now = Timestamp::now();
        let pinned = thread.pinned_at.is_some();
        let settled = is_settled(thread);
        let snoozed = snooze::is_snoozed(thread, now);
        let snoozable = !snoozed && snooze::can_snooze(thread);
        let snooze_id = thread.id.clone();
        let snooze_workspace = cx.weak_entity();
        // The projects the thread can move to.
        let destinations: Vec<(ProjectId, SharedString)> = self
            .shell
            .projects
            .iter()
            .filter(|project| project.id != thread.project_id)
            .map(|project| (project.id.clone(), project.title.clone().into()))
            .collect();
        let move_id = thread.id.clone();
        let move_workspace = cx.weak_entity();
        let item = SidebarMenuItem::new(thread.title.clone())
            .active(self.selected.as_ref() == Some(&thread.id))
            .on_click(cx.listener(move |this, _, _, cx| this.select(Some(id.clone()), cx)))
            .context_menu(move |menu, window, cx| {
                let action = |label: &'static str,
                              act: fn(
                    ThreadId,
                    SharedString,
                    WeakEntity<Workspace>,
                    &mut Window,
                    &mut App,
                )| {
                    let (id, title, workspace) =
                        (menu_id.clone(), title.clone(), workspace.clone());
                    PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        act(id.clone(), title.clone(), workspace.clone(), window, cx)
                    })
                };
                let pin = if pinned {
                    action("Unpin", |id, _, workspace, _, cx| {
                        dispatch(&workspace, command::unpin_thread(id), cx)
                    })
                } else {
                    action("Pin", |id, _, workspace, _, cx| {
                        dispatch(&workspace, command::pin_thread(id), cx)
                    })
                };
                let settle = if settled {
                    action("Unsettle", |id, _, workspace, _, cx| {
                        dispatch(&workspace, command::unsettle_thread(id), cx)
                    })
                } else {
                    action("Settle", |id, _, workspace, _, cx| {
                        dispatch(&workspace, command::settle_thread(id), cx)
                    })
                };
                let wake = action("Wake", |id, _, workspace, _, cx| {
                    dispatch(&workspace, command::wake_thread(id), cx)
                });
                let (snooze_id, snooze_workspace) = (snooze_id.clone(), snooze_workspace.clone());
                menu.when(!settled, |menu| menu.item(pin))
                    .item(settle)
                    .when(snoozed, |menu| menu.item(wake))
                    .when(snoozable, |menu| {
                        let presets = PopupMenu::build(window, cx, move |menu, _, _| {
                            let now = jiff::ZonedDateTime::now();
                            snooze::presets(&now)
                                .into_iter()
                                .fold(menu, |menu, preset| {
                                    let (id, workspace) =
                                        (snooze_id.clone(), snooze_workspace.clone());
                                    let label = if preset.when.is_empty() {
                                        preset.label
                                    } else {
                                        format!("{}  {}", preset.label, preset.when)
                                    };
                                    menu.item(PopupMenuItem::new(label).on_click(
                                        move |_, _, cx| {
                                            let until = preset.until.clone();
                                            dispatch(
                                                &workspace,
                                                command::snooze_thread(id.clone(), until),
                                                cx,
                                            )
                                        },
                                    ))
                                })
                        });
                        menu.item(PopupMenuItem::submenu("Snooze", presets))
                    })
                    .when(!destinations.is_empty(), |menu| {
                        let (id, workspace, destinations) = (
                            move_id.clone(),
                            move_workspace.clone(),
                            destinations.clone(),
                        );
                        let projects = PopupMenu::build(window, cx, move |menu, _, _| {
                            destinations.iter().fold(menu, |menu, (project, title)| {
                                let (id, project, workspace) =
                                    (id.clone(), project.clone(), workspace.clone());
                                menu.item(PopupMenuItem::new(title.clone()).on_click(
                                    move |_, _, cx| {
                                        let (id, project) = (id.clone(), project.clone());
                                        // The workspace outlives its menus.
                                        let _ = workspace.update(cx, |this, cx| {
                                            this.move_thread(id, project, cx)
                                        });
                                    },
                                ))
                            })
                        });
                        menu.item(PopupMenuItem::submenu("Move to Project", projects))
                    })
                    .item(action("Mark as unread", |id, _, workspace, _, cx| {
                        dispatch(&workspace, command::mark_unread(id), cx)
                    }))
                    .item(action("Rename…", rename_thread_dialog))
                    .item(action("Archive", |id, _, workspace, _, cx| {
                        dispatch(&workspace, command::archive_thread(id), cx)
                    }))
                    .separator()
                    .item(action("Delete…", delete_dialog))
            });
        match ThreadActivity::from(thread) {
            ThreadActivity::Working => item.suffix(|_, _| Spinner::new()),
            ThreadActivity::NeedsUser => item.suffix(|_, cx| dot(cx.theme().warning)),
            ThreadActivity::Failed => item.suffix(|_, cx| dot(cx.theme().danger)),
            ThreadActivity::Unread => item.suffix(|_, cx| dot(cx.theme().info)),
            ThreadActivity::Quiet => item,
        }
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let groups = match &self.archive {
            Some(archive) => self.archived_groups(archive, cx),
            None => self.thread_groups(cx),
        };
        let archive_label = if self.archive.is_some() {
            "Back to threads"
        } else {
            "Archived threads"
        };

        Sidebar::new("threads")
            .collapsible(false)
            .header(
                SidebarHeader::new().child(
                    v_flex()
                        .w_full()
                        .gap_2()
                        .when(self.archive.is_some(), |this| {
                            this.child(Label::new("Archived"))
                        })
                        // The archive is short and has no search.
                        .when(self.archive.is_none(), |this| {
                            this.child(Input::new(&self.search).small().cleanable(true))
                        })
                        .when_some(self.sidebar_note(cx), |this, note| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(note),
                            )
                        }),
                ),
            )
            .children(groups)
            .footer(
                // A plain div wraps its text, so a long reason stays readable.
                SidebarFooter::new().child(
                    v_flex()
                        .w_full()
                        .min_w_0()
                        .gap_1()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(
                            Button::new("archive-toggle")
                                .ghost()
                                .xsmall()
                                .label(archive_label)
                                .disabled(self.backend.is_none())
                                .on_click(cx.listener(|this, _, _, cx| this.toggle_archive(cx))),
                        )
                        .child(self.status_text())
                        .when(self.backend.is_some(), |this| {
                            this.child(
                                Button::new("forget-server")
                                    .ghost()
                                    .xsmall()
                                    .label("Disconnect")
                                    .on_click(cx.listener(|this, _, _, cx| this.forget_server(cx))),
                            )
                        })
                        .when_some(self.error.clone(), |this, error| {
                            this.child(
                                div()
                                    .text_color(cx.theme().danger)
                                    .child(format!("Could not do that: {error}")),
                            )
                            .child(
                                Button::new("dismiss-error")
                                    .ghost()
                                    .xsmall()
                                    .label("Dismiss")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.error = None;
                                        cx.notify();
                                    })),
                            )
                        }),
                ),
            )
    }

    /// The archived threads under their projects. A project with none is left out.
    fn archived_groups(
        &self,
        archive: &ArchivedShellSnapshot,
        cx: &mut Context<Self>,
    ) -> Vec<SidebarGroup<SidebarMenu>> {
        self.shell
            .projects
            .iter()
            .filter_map(|project| {
                let threads = archive::threads(archive, &project.id);
                (!threads.is_empty()).then(|| {
                    SidebarGroup::new(project.title.clone()).child(
                        SidebarMenu::new().children(
                            threads
                                .into_iter()
                                .map(|thread| self.archived_item(thread, cx)),
                        ),
                    )
                })
            })
            .collect()
    }

    fn thread_groups(&self, cx: &mut Context<Self>) -> Vec<SidebarGroup<SidebarMenu>> {
        let query = self.search.read(cx).value();
        let pinned: Vec<_> = self
            .shell
            .pinned_threads(Timestamp::now())
            .into_iter()
            .filter(|thread| matches_query(&thread.title, &query))
            .collect();
        let pinned = (!pinned.is_empty()).then(|| {
            SidebarGroup::new("Pinned").child(
                SidebarMenu::new().children(
                    pinned
                        .into_iter()
                        .map(|thread| self.thread_item(thread, cx)),
                ),
            )
        });
        let now = Timestamp::now();
        let snoozed = self.shelf_group(
            "Snoozed",
            self.shell.snoozed_threads(now),
            &query,
            |shelves| &mut shelves.snoozed,
            cx,
        );
        let settled = self.shelf_group(
            "Settled",
            self.shell.settled_threads(now),
            &query,
            |shelves| &mut shelves.settled,
            cx,
        );
        let found = self.found_in_messages(&query);
        let found = (!found.is_empty()).then(|| {
            SidebarGroup::new("In messages").child(
                SidebarMenu::new()
                    .children(found.into_iter().map(|thread| self.thread_item(thread, cx))),
            )
        });
        pinned
            .into_iter()
            .chain(self.project_groups(cx))
            .chain(snoozed)
            .chain(settled)
            .chain(found)
            .collect()
    }

    /// A shelf below the projects, such as the settled threads. Its threads
    /// stay out of the way until the user opens it, or a search matches them.
    fn shelf_group(
        &self,
        name: &str,
        threads: Vec<&ThreadShell>,
        query: &str,
        open: fn(&mut Shelves) -> &mut bool,
        cx: &mut Context<Self>,
    ) -> Option<SidebarGroup<SidebarMenu>> {
        let threads: Vec<_> = threads
            .into_iter()
            .filter(|thread| matches_query(&thread.title, query))
            .collect();
        if threads.is_empty() {
            return None;
        }
        let searching = !query.trim().is_empty();
        let shown = *open(&mut self.shelves_shown(query));
        let count = threads.len();
        let workspace = cx.weak_entity();
        let toggle = SharedString::from(format!("toggle-{name}"));
        let mut group = SidebarGroup::new(format!("{name} ({count})"));
        // While searching, matches always show, so there is nothing to toggle.
        if !searching {
            group = group.suffix(move |_, _| {
                let workspace = workspace.clone();
                Button::new(toggle.clone())
                    .ghost()
                    .xsmall()
                    .label(if shown { "Hide" } else { "Show" })
                    .on_click(move |_, _, cx| {
                        // The workspace outlives its sidebar.
                        let _ = workspace.update(cx, |this, cx| {
                            let open = open(&mut this.shelves);
                            *open = !*open;
                            cx.notify();
                        });
                    })
            });
        }
        let items: Vec<_> = if shown {
            threads
                .into_iter()
                .map(|thread| self.thread_item(thread, cx))
                .collect()
        } else {
            Vec::new()
        };
        Some(group.child(SidebarMenu::new().children(items)))
    }

    fn project_groups(&self, cx: &mut Context<Self>) -> Vec<SidebarGroup<SidebarMenu>> {
        let query = self.search.read(cx).value();
        self.shell
            .projects
            .iter()
            .filter_map(|project| {
                let threads: Vec<_> = self
                    .shell
                    .listed_threads(&project.id, Timestamp::now())
                    .into_iter()
                    .filter(|thread| matches_query(&thread.title, &query))
                    .collect();
                // While searching, a project with no match is noise.
                if threads.is_empty() && !query.trim().is_empty() {
                    return None;
                }
                let id = project.id.clone();
                let title = SharedString::from(project.title.clone());
                let workspace = cx.weak_entity();
                let group = SidebarGroup::new(project.title.clone())
                    .suffix(move |_, _| {
                        let (new_id, new_workspace) = (id.clone(), workspace.clone());
                        let (menu_id, menu_title, menu_workspace) =
                            (id.clone(), title.clone(), workspace.clone());
                        h_flex()
                            .child(
                                Button::new(SharedString::from(format!("project-menu-{id}")))
                                    .ghost()
                                    .xsmall()
                                    .label("⋯")
                                    .dropdown_menu(move |menu, _, _| {
                                        let action = |label: &'static str,
                                                      act: fn(
                                            ProjectId,
                                            SharedString,
                                            WeakEntity<Workspace>,
                                            &mut Window,
                                            &mut App,
                                        )| {
                                            let (id, title, workspace) = (
                                                menu_id.clone(),
                                                menu_title.clone(),
                                                menu_workspace.clone(),
                                            );
                                            PopupMenuItem::new(label).on_click(
                                                move |_, window, cx| {
                                                    act(
                                                        id.clone(),
                                                        title.clone(),
                                                        workspace.clone(),
                                                        window,
                                                        cx,
                                                    )
                                                },
                                            )
                                        };
                                        menu.item(action("Rename…", rename_project_dialog))
                                            .separator()
                                            .item(action("Remove…", remove_project_dialog))
                                    }),
                            )
                            .child(
                                Button::new(SharedString::from(format!("new-thread-{id}")))
                                    .ghost()
                                    .xsmall()
                                    .label("+")
                                    .tooltip("New thread")
                                    .on_click(move |_, _, cx| {
                                        let id = new_id.clone();
                                        // The workspace outlives its sidebar.
                                        let _ = new_workspace
                                            .update(cx, |this, cx| this.new_thread(id, cx));
                                    }),
                            )
                    })
                    .child(
                        SidebarMenu::new().children(
                            threads
                                .into_iter()
                                .map(|thread| self.thread_item(thread, cx)),
                        ),
                    );
                Some(group)
            })
            .collect()
    }

    /// The window's top bar, in place of the system title bar: the app and
    /// its sidebar controls beside the traffic lights, then what the main
    /// view shows, with its settings.
    fn render_title_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let (title, settings) = match (self.draft.as_ref(), self.selected_thread()) {
            (Some(draft), _) => {
                let project = self
                    .shell
                    .projects
                    .iter()
                    .find(|project| &project.id == draft);
                (
                    project.map(|project| {
                        SharedString::from(format!("New thread in {}", project.title))
                    }),
                    project.map(|project| {
                        self.render_settings(Target::Draft(project.id.clone()), cx)
                            .into_any_element()
                    }),
                )
            }
            (None, Some(thread)) => (
                Some(SharedString::from(thread.title.clone())),
                Some(
                    self.render_settings(Target::Thread(thread.id.clone()), cx)
                        .into_any_element(),
                ),
            ),
            (None, None) => (None, None),
        };
        let theme = cx.theme();
        // The left part lines up with the sidebar below it, past the traffic
        // lights the title bar leaves room for.
        let left = h_flex()
            .flex_none()
            .when(!self.sidebar_hidden, |this| this.w(px(255. - 80.)))
            .gap_1()
            .pr_2()
            .child(
                Button::new("toggle-sidebar")
                    .ghost()
                    .xsmall()
                    .icon(if self.sidebar_hidden {
                        IconName::PanelLeftOpen
                    } else {
                        IconName::PanelLeftClose
                    })
                    .tooltip("Toggle Sidebar")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_hidden = !this.sidebar_hidden;
                        cx.notify();
                    })),
            )
            .child(div().text_sm().font_semibold().child("tern"))
            .child(div().flex_1())
            .when(!self.sidebar_hidden, |this| {
                this.child(
                    Button::new("add-project")
                        .ghost()
                        .xsmall()
                        .label("Add project")
                        .disabled(self.backend.is_none())
                        .on_click(cx.listener(|this, _, _, cx| this.pick_project(cx))),
                )
            });
        TitleBar::new()
            .child(
                h_flex().size_full().child(left).child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .px_3()
                        .gap_2()
                        .justify_between()
                        .when(!self.sidebar_hidden, |this| {
                            this.border_l_1().border_color(theme.border)
                        })
                        .child(div().min_w_0().truncate().text_sm().children(title))
                        .children(settings),
                ),
            )
            .into_any_element()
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
        let message = match &self.status {
            None => "",
            // Until the first snapshot lands there are no rows to choose from, and
            // the sidebar footer already says why.
            Some(_) if !self.shell.synchronized => "",
            Some(_) if self.shell.projects.is_empty() => "Add a project to start a thread in it.",
            Some(_) if self.shell.threads.is_empty() => {
                "This server has no threads yet. Press + beside a project to start one."
            }
            Some(_) => "Select a thread.",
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
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &NewThread, _, cx| this.new_thread_here(cx)))
            .on_action(cx.listener(|this, _: &PreviousThread, _, cx| this.step_thread(-1, cx)))
            .on_action(cx.listener(|this, _: &NextThread, _, cx| this.step_thread(1, cx)))
            .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
                this.sidebar_hidden = !this.sidebar_hidden;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &TogglePin, _, _| this.toggle_pin()))
            .on_action(
                cx.listener(|this, _: &ToggleSuggestions, _, cx| this.toggle_suggestions(cx)),
            )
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
        if let Some(backend) = &workspace.backend {
            // The error shown is about an earlier command.
            workspace.error = None;
            backend.dispatch(command);
            cx.notify();
        }
    });
}

/// Asks for a new title in a dialog, with `title` selected, and passes what
/// the user saves to `save`.
fn rename_dialog(
    heading: &'static str,
    title: SharedString,
    window: &mut Window,
    cx: &mut App,
    save: impl Fn(&str, &mut App) + 'static,
) {
    let input = cx.new(|cx| InputState::new(window, cx).default_value(title));
    let focus = std::cell::Cell::new(true);
    let save = std::rc::Rc::new(save);
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus.replace(false) {
            input.focus_handle(cx).focus(window, cx);
            // Typing replaces the old title, as in other rename fields.
            input.update(cx, |input, cx| input.select_all(window, cx));
        }
        let field = Input::new(&input);
        let (input, save) = (input.clone(), save.clone());
        let confirm = move |window: &mut Window, cx: &mut App| {
            let value = input.read(cx).value();
            save(&value, cx);
            window.close_dialog(cx);
        };
        let on_button = confirm.clone();
        dialog
            .title(heading)
            .child(field)
            // A plain dialog draws no buttons of its own, but Enter confirms it.
            .on_ok(move |_, window, cx| {
                confirm(window, cx);
                false
            })
            .footer(
                DialogFooter::new()
                    .child(DialogClose::new().trigger(|button| button.label("Cancel")))
                    .child(
                        Button::new("rename")
                            .primary()
                            .label("Save")
                            .on_click(move |_, window, cx| on_button(window, cx)),
                    ),
            )
    });
}

fn rename_thread_dialog(
    thread: ThreadId,
    title: SharedString,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let current = title.clone();
    rename_dialog("Rename thread", title, window, cx, move |value, cx| {
        if let Some(command) = command::rename_thread(thread.clone(), &current, value) {
            dispatch(&workspace, command, cx);
        }
    });
}

fn rename_project_dialog(
    id: ProjectId,
    title: SharedString,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    let current = title.clone();
    rename_dialog("Rename project", title, window, cx, move |value, cx| {
        if let Some(mutation) = project::rename(id.clone(), &current, value) {
            mutate(&workspace, mutation, cx);
        }
    });
}

fn remove_project_dialog(
    id: ProjectId,
    title: SharedString,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (id, workspace) = (id.clone(), workspace.clone());
        alert
            .title("Remove project?")
            .description(format!(
                "“{title}” and its threads will be removed from the server. Its folder stays on disk."
            ))
            .ok_text("Remove")
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                mutate(&workspace, project::remove(id.clone()), cx);
                true
            })
    });
}

/// Sends a project change through the workspace's backend.
fn mutate(workspace: &WeakEntity<Workspace>, mutation: ProjectMutation, cx: &mut App) {
    let _ = workspace.update(cx, |workspace, _| {
        if let Some(backend) = &workspace.backend {
            backend.mutate_project(mutation);
        }
    });
}

fn delete_dialog(
    thread: ThreadId,
    title: SharedString,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_alert_dialog(cx, move |alert, _, _| {
        let (thread, workspace) = (thread.clone(), workspace.clone());
        alert
            .title("Delete thread?")
            .description(format!(
                "“{title}” and its history will be deleted. This cannot be undone."
            ))
            .ok_text("Delete")
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                dispatch(&workspace, command::delete_thread(thread.clone()), cx);
                true
            })
    });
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
