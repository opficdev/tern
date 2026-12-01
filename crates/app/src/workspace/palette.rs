//! The command palette and the file picker: quick pickers that open near the
//! top of the window, filter as the user types, and close with Esc.

use std::ops::Range;
use std::path::Path;

use gpui_kit::base::IndexPath;
use gpui_kit::component::command::{Command, CommandGroup, CommandItem, CommandState};
use gpui_kit::component::kbd::Kbd;
use tern_core::file_picker::{self, FileMatch};
use tern_core::palette::{self, Candidate, Listed, Section, Subject, ThreadSubject};
use tern_protocol::project::{ProjectEntry, SearchEntriesResult};

use super::*;
use crate::prefs::{Appearance, Language};
use crate::{
    AppearanceDark, AppearanceLight, AppearanceSystem, LanguageEnglish, LanguageKorean,
    LanguageSystem, NewScheduledTask, OpenFilesInBrowser, OpenFilesInFinder, OpenFilesInTern,
    OpenFilesWithDefaultApp, OpenScheduledTasks, OpenSettings, Quit, RevealPickedFile,
    ToggleCommandPalette, ToggleFilePicker, ToggleNotifications, ToggleStatusBar,
};

/// The file picker's key context, where Command-Return reveals a file.
pub const FILE_PICKER_CONTEXT: &str = "FilePicker";

/// What a row of the command palette does.
#[derive(Debug, Clone, PartialEq)]
enum Key {
    /// The command at this place in [`commands`].
    Command(usize),
    Thread(ThreadId),
    Project(ProjectId),
}

/// A command the palette lists: one of the menu bar's, or a shortcut's.
struct PaletteCommand {
    label: SharedString,
    /// The menu it is in, which finds it too.
    keyword: &'static str,
    action: Box<dyn Action>,
    /// A choice or a setting that is on now.
    checked: bool,
}

/// The commands that do something for what is on screen, in the menu bar's
/// order.
fn commands(workspace: &Workspace, cx: &App) -> Vec<PaletteCommand> {
    let t = t(cx);
    let prefs = prefs::get(cx);
    let thread = workspace.selected_thread().is_some();
    let draft = workspace.draft.is_some();
    let suggestions = cx
        .try_global::<ServerSettingsShown>()
        .and_then(|shown| shown.0.as_ref())
        .map(|settings| settings.prompt_suggestions_enabled);
    let command = |label: &str, keyword: &'static str, action: Box<dyn Action>| PaletteCommand {
        label: label.to_owned().into(),
        keyword,
        action,
        checked: false,
    };
    let choice = |menu: &str, label: &str, action: Box<dyn Action>, checked: bool| PaletteCommand {
        label: format!("{menu}: {label}").into(),
        keyword: t.menu_view,
        action,
        checked,
    };
    let mut commands = vec![
        command(t.menu_new_thread, t.menu_file, Box::new(NewThread)),
        command(t.menu_add_server, t.menu_file, Box::new(AddServer)),
        command(t.menu_go_to_file, t.menu_go, Box::new(ToggleFilePicker)),
        command(
            sidebar_text(cx).undo_thread_action,
            t.menu_edit,
            Box::new(UndoThreadAction),
        ),
        command(
            sidebar_text(cx).menu_find_thread,
            t.menu_edit,
            Box::new(FindThread),
        ),
        command(
            t.menu_find_in_project,
            t.menu_edit,
            Box::new(ToggleProjectSearch),
        ),
        command(
            sidebar_text(cx).toggle_sidebar,
            t.menu_view,
            Box::new(ToggleSidebar),
        ),
        command(
            git_text(cx).toggle_changes,
            t.menu_view,
            Box::new(ToggleChanges),
        ),
        command(
            git_text(cx).toggle_pull_request,
            t.menu_view,
            Box::new(TogglePullRequest),
        ),
        command(
            git_text(cx).toggle_source_control,
            t.menu_view,
            Box::new(ToggleSourceControl),
        ),
        command(
            tern_docker_view::text::t(cx).toggle_docker,
            t.menu_view,
            Box::new(ToggleDocker),
        ),
        command(
            tern_devices_view::text::t(cx).devices.toggle,
            t.menu_view,
            Box::new(ToggleDevices),
        ),
        command(
            tern_terminal_view::text::t(cx).toggle_terminal,
            t.menu_view,
            Box::new(ToggleTerminal),
        ),
        command(
            tern_terminal_view::text::t(cx).new_terminal,
            tern_terminal_view::text::t(cx).terminal,
            Box::new(NewTerminal),
        ),
        PaletteCommand {
            checked: prefs.status_bar,
            ..command(t.show_status_bar, t.menu_view, Box::new(ToggleStatusBar))
        },
    ];
    if workspace.floatable(cx).is_some() {
        commands.push(command(
            tern_devices_view::text::t(cx).float_screen,
            t.menu_view,
            Box::new(FloatScreen),
        ));
    }
    #[cfg(all(target_os = "macos", debug_assertions))]
    commands.push(command(
        tern_devices_view::text::t(cx).mac_app.toggle,
        t.menu_view,
        Box::new(tern_devices_view::mac_app_panel::ToggleMacApp),
    ));
    let appearance = t.menu_appearance;
    commands.extend([
        choice(
            appearance,
            t.appearance_system,
            Box::new(AppearanceSystem),
            prefs.appearance == Appearance::System,
        ),
        choice(
            appearance,
            t.appearance_light,
            Box::new(AppearanceLight),
            prefs.appearance == Appearance::Light,
        ),
        choice(
            appearance,
            t.appearance_dark,
            Box::new(AppearanceDark),
            prefs.appearance == Appearance::Dark,
        ),
    ]);
    let language = t.menu_language;
    commands.extend([
        choice(
            language,
            t.language_system,
            Box::new(LanguageSystem),
            prefs.language == Language::System,
        ),
        // Each language goes by its own name, as in the menu.
        choice(
            language,
            "English",
            Box::new(LanguageEnglish),
            prefs.language == Language::English,
        ),
        choice(
            language,
            "한국어",
            Box::new(LanguageKorean),
            prefs.language == Language::Korean,
        ),
    ]);
    let open = t.menu_open_files;
    let open_with = prefs.open_files_with;
    commands.extend([
        choice(
            open,
            t.open_in_tern,
            Box::new(OpenFilesInTern),
            open_with == OpenWith::Tern,
        ),
        choice(
            open,
            t.open_with_their_app,
            Box::new(OpenFilesWithDefaultApp),
            open_with == OpenWith::DefaultApp,
        ),
        choice(
            open,
            t.open_in_finder,
            Box::new(OpenFilesInFinder),
            open_with == OpenWith::Finder,
        ),
        choice(
            open,
            t.open_in_browser,
            Box::new(OpenFilesInBrowser),
            open_with == OpenWith::Browser,
        ),
    ]);
    commands.push(PaletteCommand {
        checked: prefs.notifications,
        ..command(t.notify_menu, t.menu_view, Box::new(ToggleNotifications))
    });
    commands.push(command(
        sidebar_text(cx).previous_thread,
        t.menu_go,
        Box::new(PreviousThread),
    ));
    commands.push(command(
        sidebar_text(cx).next_thread,
        t.menu_go,
        Box::new(NextThread),
    ));
    if thread {
        commands.extend([
            command(
                sidebar_text(cx).pin_or_unpin,
                t.menu_thread,
                Box::new(TogglePin),
            ),
            command(
                sidebar_text(cx).settle_or_unsettle,
                t.menu_thread,
                Box::new(ToggleSettle),
            ),
            command(
                sidebar_text(cx).regenerate_title,
                t.menu_thread,
                Box::new(RegenerateTitle),
            ),
            command(
                tern_composer_view::text::t(cx).send_next_queued,
                t.menu_thread,
                Box::new(SteerQueued),
            ),
        ]);
        // Stashing runs the local git, so it is offered only for a server
        // on this Mac.
        if workspace.offers_stashes() {
            commands.push(command(
                git_text(cx).stash_changes_ellipsis,
                t.menu_thread,
                Box::new(StashChanges),
            ));
        }
    }
    if thread || draft {
        commands.extend([
            command(t.choose_model, t.menu_thread, Box::new(ToggleModelPicker)),
            command(
                t.choose_permissions,
                t.menu_thread,
                Box::new(ToggleModePicker),
            ),
        ]);
    }
    if draft {
        commands.extend([
            command(
                git_text(cx).choose_workspace,
                t.menu_thread,
                Box::new(ToggleWorkspacePicker),
            ),
            command(
                git_text(cx).choose_branch,
                t.menu_thread,
                Box::new(ToggleBranchPicker),
            ),
            command(
                git_text(cx).use_previous_worktree,
                t.menu_thread,
                Box::new(UsePreviousWorktree),
            ),
        ]);
    }
    commands.push(command(
        git_text(cx).checkout_pull_request,
        t.menu_thread,
        Box::new(OpenPullRequestInNewThread),
    ));
    if thread {
        commands.push(command(
            git_text(cx).copy_pull_request_number,
            t.menu_thread,
            Box::new(CopyPullRequestNumber),
        ));
    }
    if let Some(on) = suggestions {
        commands.push(PaletteCommand {
            checked: on,
            ..command(
                tern_composer_view::text::t(cx).suggest_next_prompt,
                t.menu_thread,
                Box::new(ToggleSuggestions),
            )
        });
    }
    let scheduled = tern_scheduled_view::text::t(cx);
    commands.extend([
        command(
            scheduled.palette_new,
            scheduled.section,
            Box::new(NewScheduledTask),
        ),
        command(
            scheduled.palette_open,
            scheduled.section,
            Box::new(OpenScheduledTasks),
        ),
    ]);
    commands.push(command(t.menu_settings, "tern", Box::new(OpenSettings)));
    commands.push(command(t.menu_quit, "tern", Box::new(Quit)));
    commands
}

/// The shortcuts that open the first nine threads of the sidebar.
fn jump_action(index: usize) -> Option<Box<dyn Action>> {
    Some(match index {
        0 => Box::new(JumpToThread1),
        1 => Box::new(JumpToThread2),
        2 => Box::new(JumpToThread3),
        3 => Box::new(JumpToThread4),
        4 => Box::new(JumpToThread5),
        5 => Box::new(JumpToThread6),
        6 => Box::new(JumpToThread7),
        7 => Box::new(JumpToThread8),
        8 => Box::new(JumpToThread9),
        _ => return None,
    })
}

fn candidate(key: Key, subject: Subject<'_>, secondary: bool) -> Candidate<'_, Key> {
    Candidate {
        key,
        subject,
        secondary,
    }
}

/// A row as drawn: owned, since its element is built after the workspace is
/// read.
#[derive(Clone)]
struct Row {
    icon: IconName,
    title: SharedString,
    /// Byte ranges of `title` that matched.
    matched: Vec<Range<usize>>,
    /// Muted words after the title, such as the project and the branch.
    details: Vec<SharedString>,
    shortcut: Option<Kbd>,
    checked: bool,
}

impl Row {
    fn new(icon: IconName, title: impl Into<SharedString>) -> Self {
        Self {
            icon,
            title: title.into(),
            matched: Vec::new(),
            details: Vec::new(),
            shortcut: None,
            checked: false,
        }
    }

    fn item(self) -> CommandItem {
        let label = self.title.clone();
        CommandItem::new()
            .label(label)
            .child(move |_, cx| self.render(cx))
    }

    fn render(&self, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let highlight = HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            ..Default::default()
        };
        let title = StyledText::new(self.title.clone())
            .with_highlights(self.matched.iter().map(|range| (range.clone(), highlight)));
        h_flex()
            .w_full()
            .min_w_0()
            .gap_2()
            .items_center()
            .child(
                div()
                    .flex_none()
                    .text_color(theme.muted_foreground)
                    .child(self.icon.clone()),
            )
            .child(div().min_w_0().truncate().child(title))
            .children(self.details.iter().map(|detail| {
                div()
                    .min_w_0()
                    .truncate()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(detail.clone())
            }))
            .child(div().flex_1())
            .when(self.checked, |this| {
                this.child(
                    div()
                        .flex_none()
                        .text_color(theme.muted_foreground)
                        .child(IconName::Check),
                )
            })
            .children(
                self.shortcut
                    .clone()
                    .map(|kbd| div().flex_none().child(kbd)),
            )
            .into_any_element()
    }
}

/// Esc closes a picker at once, even with text typed, as `docs/ui.md` says;
/// the field alone would clear the text first.
fn close_on_escape(element: Div) -> Div {
    element.capture_action(|_: &Cancel, window, cx| {
        window.close_dialog(cx);
        cx.stop_propagation();
    })
}

/// The command palette: commands, threads and projects.
pub(super) struct CommandPalette {
    workspace: WeakEntity<Workspace>,
    state: Entity<CommandState>,
    query: SharedString,
    /// What each listed row does, by section and row, as drawn last.
    shown: Vec<Vec<Key>>,
}

impl CommandPalette {
    fn new(workspace: WeakEntity<Workspace>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self {
            workspace,
            state: cx.new(|cx| CommandState::new(window, cx)),
            query: SharedString::default(),
            shown: Vec::new(),
        }
    }

    /// Does what the row at `index` says, once the palette has closed.
    fn confirm(&mut self, index: IndexPath, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self
            .shown
            .get(index.section)
            .and_then(|rows| rows.get(index.row))
            .cloned()
        else {
            return;
        };
        window.close_dialog(cx);
        let query = self.query.to_string();
        let _ = self.workspace.update(cx, |workspace, cx| match key {
            Key::Command(index) => {
                let Some(command) = commands(workspace, cx).into_iter().nth(index) else {
                    return;
                };
                // Focus is back where it was, so the workspace hears it.
                window.dispatch_action(command.action, cx);
            }
            Key::Thread(thread) => workspace.open_picked_thread(thread, &query, cx),
            Key::Project(project) => {
                workspace.settings = None;
                workspace.new_thread(project, cx);
            }
        });
    }

    /// The rows for the query, by section, and what each does.
    fn rows(&self, window: &Window, cx: &App) -> Vec<(Section, Vec<(Key, Row)>)> {
        let Some(workspace) = self.workspace.upgrade() else {
            return Vec::new();
        };
        let workspace = workspace.read(cx);
        let t = t(cx);
        let now = Timestamp::now();
        let shell = workspace.shell();
        let commands = commands(workspace, cx);
        let focus = &workspace.focus_handle;
        let shortcut = |action: &dyn Action| {
            Kbd::binding_for_action_in(action, focus, window)
                .or_else(|| Kbd::binding_for_action(action, None, window))
        };
        let project_title = |id: &ProjectId| {
            shell
                .projects
                .iter()
                .find(|project| &project.id == id)
                .map(|project| project.title.as_str())
        };
        // Every thread, in the sidebar's order with every shelf and group open.
        let prefs = prefs::get(cx);
        let everything = shell.sidebar(&tern_sidebar::View {
            settings: &prefs.sidebar,
            query: "",
            shelves: Shelves {
                snoozed: true,
                settled: true,
            },
            collapsed: &Default::default(),
            now,
        });
        let threads: Vec<&ThreadShell> = everything
            .threads()
            .filter_map(|id| shell.threads.iter().find(|thread| &thread.id == id))
            .collect();
        let listing = workspace.listing(cx);
        let jumps: Vec<&ThreadId> = listing.threads().take(9).collect();
        let sections = palette::search(
            &self.query,
            commands
                .iter()
                .enumerate()
                .map(|(index, command)| {
                    let terms = vec![command.label.as_ref(), command.keyword];
                    candidate(Key::Command(index), Subject::Terms(terms), false)
                })
                .collect(),
            threads
                .iter()
                .map(|thread| {
                    let subject = ThreadSubject::new(thread, project_title(&thread.project_id));
                    let open = workspace.selected.as_ref() == Some(&thread.id);
                    candidate(
                        Key::Thread(thread.id.clone()),
                        Subject::Thread(subject),
                        open,
                    )
                })
                .collect(),
            shell
                .projects
                .iter()
                .map(|project| {
                    let terms = vec![project.title.as_str(), project.workspace_root.as_str()];
                    candidate(
                        Key::Project(project.id.clone()),
                        Subject::Terms(terms),
                        false,
                    )
                })
                .collect(),
            now.as_millisecond() as f64,
        );
        sections
            .into_iter()
            .map(|(section, listed)| {
                let rows = listed
                    .into_iter()
                    .filter_map(|Listed { key, ranges }| {
                        let row = match &key {
                            Key::Command(index) => {
                                let command = commands.get(*index)?;
                                Row {
                                    matched: palette::byte_ranges(&command.label, &ranges),
                                    shortcut: shortcut(command.action.as_ref()),
                                    checked: command.checked,
                                    ..Row::new(IconName::ChevronRight, command.label.clone())
                                }
                            }
                            Key::Thread(id) => {
                                let thread = threads.iter().find(|thread| &thread.id == id)?;
                                let mut details: Vec<SharedString> =
                                    project_title(&thread.project_id)
                                        .map(|title| title.to_owned().into())
                                        .into_iter()
                                        .chain(thread.branch.clone().map(Into::into))
                                        .collect();
                                if workspace.selected.as_ref() == Some(id) {
                                    details.push(t.current_thread.into());
                                }
                                let jump = jumps.iter().position(|jump| *jump == id);
                                Row {
                                    matched: palette::byte_ranges(&thread.title, &ranges),
                                    details,
                                    shortcut: jump
                                        .and_then(jump_action)
                                        .and_then(|action| shortcut(action.as_ref())),
                                    ..Row::new(IconName::Bot, thread.title.clone())
                                }
                            }
                            Key::Project(id) => {
                                let project =
                                    shell.projects.iter().find(|project| &project.id == id)?;
                                let root = file_picker::shorten_folder(
                                    &project.workspace_root,
                                    file_picker::FOLDER_MAX_CHARS,
                                );
                                Row {
                                    matched: palette::byte_ranges(&project.title, &ranges),
                                    details: vec![root.into()],
                                    ..Row::new(IconName::Folder, project.title.clone())
                                }
                            }
                        };
                        Some((key, row))
                    })
                    .collect();
                (section, rows)
            })
            .collect()
    }
}

impl Render for CommandPalette {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let list_height = tern_ui::surfaces::palette_list_height(window, false);
        let t = t(cx);
        let sections = self.rows(window, cx);
        self.shown = sections
            .iter()
            .map(|(_, rows)| rows.iter().map(|(key, _)| key.clone()).collect())
            .collect();
        let groups = sections.into_iter().map(|(section, rows)| {
            let label = match section {
                Section::Actions => t.palette_actions,
                Section::RecentThreads => t.palette_recent_threads,
                Section::Threads => t.palette_threads,
                Section::Projects => t.palette_projects,
            };
            CommandGroup::new()
                .label(label)
                .items(rows.into_iter().map(|(_, row)| row.item()))
        });
        let this = cx.weak_entity();
        let on_confirm = this.clone();
        let mut command = Command::new(&self.state)
            .filterable(false)
            .bordered(false)
            .max_h(list_height)
            .placeholder(t.palette_placeholder)
            .on_query(move |query, _, cx| {
                let query = SharedString::from(query.to_owned());
                let _ = this.update(cx, |this, cx| {
                    this.query = query;
                    cx.notify();
                });
            })
            .on_confirm(move |index, window, cx| {
                let _ = on_confirm.update(cx, |this, cx| this.confirm(index, window, cx));
            })
            .empty(|_, _, cx| empty_note(tern_ui::l10n::t(cx).palette_no_results, cx));
        for group in groups {
            command = command.group(group);
        }
        let workspace = self.workspace.clone();
        close_on_escape(div())
            .on_action(|_: &ToggleCommandPalette, window, cx| window.close_dialog(cx))
            .on_action(move |_: &ToggleFilePicker, window, cx| {
                window.close_dialog(cx);
                let _ =
                    workspace.update(cx, |workspace, cx| workspace.open_file_picker(window, cx));
            })
            .child(command)
    }
}

/// A line that says why a picker lists nothing.
fn empty_note(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .p_4()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(text.into())
}

/// The folder whose files the picker searches.
#[derive(Debug, Clone)]
struct PickerTarget {
    cwd: String,
    /// The project's name, over the list.
    name: String,
}

/// The file picker: the files of the thread on screen, searched on the server.
pub(super) struct FilePicker {
    workspace: WeakEntity<Workspace>,
    backend: Backend,
    target: Option<PickerTarget>,
    /// Whether the server is on this Mac, so a file can show in Finder.
    local: bool,
    state: Entity<CommandState>,
    query: String,
    /// The query last sent to the server.
    asked: Option<String>,
    /// The server's latest answer, with the query it answers.
    answer: Option<(String, Result<Vec<ProjectEntry>, String>)>,
    /// The paths listed, as drawn last.
    shown: Vec<String>,
    /// Waits for typing to pause before searching.
    _wait: Option<Task<()>>,
}

impl FilePicker {
    fn new(
        workspace: WeakEntity<Workspace>,
        backend: Backend,
        target: Option<PickerTarget>,
        local: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut this = Self {
            workspace,
            backend,
            target,
            local,
            state: cx.new(|cx| CommandState::new(window, cx)),
            query: String::new(),
            asked: None,
            answer: None,
            shown: Vec::new(),
            _wait: None,
        };
        // The first files come at once, without waiting for typing.
        this.ask();
        this
    }

    /// Asks the server for the files that match the query, unless it was the
    /// one asked last.
    fn ask(&mut self) {
        let Some(target) = &self.target else {
            return;
        };
        let query = file_picker::server_query(&self.query);
        if self.asked.as_ref() != Some(&query) {
            self.asked = Some(query.clone());
            self.backend.search_entries(target.cwd.clone(), query);
        }
    }

    fn set_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.query = query;
        self._wait = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(file_picker::DEBOUNCE_MS))
                .await;
            let _ = this.update(cx, |this, _| this.ask());
        }));
        cx.notify();
    }

    /// Takes the server's answer. One for another folder, or for a query
    /// since replaced, is out of date.
    pub(super) fn receive(
        &mut self,
        cwd: String,
        query: String,
        result: Result<SearchEntriesResult, String>,
        cx: &mut Context<Self>,
    ) {
        let current = self.target.as_ref().is_some_and(|target| target.cwd == cwd);
        if current && self.asked.as_ref() == Some(&query) {
            self.answer = Some((query, result.map(|result| result.entries)));
            cx.notify();
        }
    }

    /// The path of the file at `index`, under the project's folder.
    fn path_at(&self, index: IndexPath) -> Option<(String, String)> {
        let target = self.target.as_ref()?;
        let path = self.shown.get(index.row)?;
        let absolute = format!("{}/{path}", target.cwd.trim_end_matches('/'));
        Some((target.cwd.clone(), absolute))
    }

    /// Opens the file at `index` in the panel beside the conversation.
    fn confirm(&mut self, index: IndexPath, window: &mut Window, cx: &mut Context<Self>) {
        let Some((cwd, path)) = self.path_at(index) else {
            return;
        };
        window.close_dialog(cx);
        let _ = self.workspace.update(cx, |workspace, _| {
            if let Some(backend) = workspace.backend() {
                backend.read_file(cwd, path, None);
            }
        });
    }

    /// Shows the highlighted file in Finder, when the server is on this Mac,
    /// and opens it in tern otherwise.
    fn reveal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.state.read(cx).selected_index() else {
            return;
        };
        if !self.local {
            self.confirm(index, window, cx);
            return;
        }
        let Some((_, path)) = self.path_at(index) else {
            return;
        };
        window.close_dialog(cx);
        cx.reveal_path(Path::new(&path));
    }

    /// What the list shows now: the latest answer, narrowed to the query
    /// typed since.
    fn matches(&self) -> Vec<FileMatch> {
        let Some((query, Ok(entries))) = &self.answer else {
            return Vec::new();
        };
        let fresh = *query == file_picker::server_query(&self.query);
        file_picker::matches(entries, &self.query, fresh)
    }

    /// Why the list is empty.
    fn empty_text(&self, cx: &App) -> SharedString {
        let t = t(cx);
        let waiting = self.answer.as_ref().map(|(query, _)| query) != self.asked.as_ref()
            || self.query.trim() != self.asked.as_deref().unwrap_or("").trim();
        match &self.answer {
            Some((_, Err(error))) if !waiting => error.clone().into(),
            _ if waiting || self.answer.is_none() => t.searching_files.into(),
            _ if self.query.trim().is_empty() => t.no_files.into(),
            _ => t.no_matching_files.into(),
        }
    }
}

impl Render for FilePicker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = t(cx);
        let toggles = |element: Div| {
            let workspace = self.workspace.clone();
            element
                .on_action(|_: &ToggleFilePicker, window, cx| window.close_dialog(cx))
                .on_action(move |_: &ToggleCommandPalette, window, cx| {
                    window.close_dialog(cx);
                    let _ =
                        workspace.update(cx, |workspace, cx| workspace.open_palette(window, cx));
                })
        };
        let Some(target) = self.target.clone() else {
            return toggles(close_on_escape(div()))
                .child(empty_note(t.open_a_thread_for_files, cx));
        };
        let matches = self.matches();
        self.shown = matches.iter().map(|found| found.path.clone()).collect();
        let rows = matches.into_iter().map(|found| {
            let name_ranges: Vec<palette::Range> = found
                .name_matches
                .iter()
                .map(|&index| palette::Range {
                    start: index,
                    end: index + 1,
                })
                .collect();
            Row {
                matched: palette::byte_ranges(&found.name, &name_ranges),
                details: (!found.folder.is_empty())
                    .then(|| found.folder.into())
                    .into_iter()
                    .collect(),
                ..Row::new(IconName::File, found.name)
            }
            .item()
        });
        let empty = self.empty_text(cx);
        let this = cx.weak_entity();
        let on_confirm = this.clone();
        let command = Command::new(&self.state)
            .filterable(false)
            .bordered(false)
            .max_h(tern_ui::surfaces::palette_list_height(window, self.local))
            .placeholder(t.file_picker_placeholder)
            .on_query(move |query, _, cx| {
                let query = query.to_owned();
                let _ = this.update(cx, |this, cx| this.set_query(query, cx));
            })
            .on_confirm(move |index, window, cx| {
                let _ = on_confirm.update(cx, |this, cx| this.confirm(index, window, cx));
            })
            .empty(move |_, _, cx| empty_note(empty.clone(), cx))
            .group(CommandGroup::new().label(target.name).items(rows))
            .when(self.local, |command| {
                command.footer(|_, _, cx| {
                    let t = tern_ui::l10n::t(cx);
                    let hint = |keys: &'static str, label: &'static str| {
                        h_flex()
                            .gap_1()
                            .child(Kbd::new(Keystroke::parse(keys).unwrap_or_default()))
                            .child(label)
                    };
                    h_flex()
                        .w_full()
                        .h(px(tern_ui::surfaces::PALETTE_FOOTER_HEIGHT))
                        .gap_4()
                        .px_3()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(hint("enter", t.open_file))
                        .child(hint("cmd-enter", t.reveal_in_finder))
                })
            });
        toggles(close_on_escape(div()))
            .key_context(FILE_PICKER_CONTEXT)
            .on_action(
                cx.listener(|this, _: &RevealPickedFile, window, cx| this.reveal(window, cx)),
            )
            .child(command)
    }
}

/// Opens `content` as a palette: a quarter of the way down the window,
/// centered on it, over a dimmed window.
fn open_picker<V: Render>(
    content: Entity<V>,
    state: Option<Entity<CommandState>>,
    window: &mut Window,
    cx: &mut App,
) {
    let focus = std::cell::Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus.replace(false)
            && let Some(state) = &state
        {
            state.update(cx, |state, cx| state.focus(window, cx));
        }
        tern_ui::surfaces::palette(dialog, window, cx).child(content.clone())
    });
}

impl Workspace {
    /// Opens the command palette, unless there is no server to work on.
    pub(super) fn open_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.servers.is_empty() {
            return;
        }
        let workspace = cx.weak_entity();
        let palette = cx.new(|cx| CommandPalette::new(workspace, window, cx));
        let state = palette.read(cx).state.clone();
        open_picker(palette, Some(state), window, cx);
    }

    /// The project of the thread or new thread on screen.
    fn screen_project(&self) -> Option<&tern_protocol::shell::ProjectShell> {
        let id = self
            .selected_thread()
            .map(|thread| &thread.project_id)
            .or(self.draft.as_ref())?;
        self.shell()
            .projects
            .iter()
            .find(|project| &project.id == id)
    }

    /// The folder the thread on screen works in, or the project's folder of
    /// the new thread, where the composer finds files to mention.
    pub(super) fn composer_folder(&self) -> Option<String> {
        self.thread_folder().or_else(|| {
            self.screen_project()
                .map(|project| project.workspace_root.clone())
        })
    }

    /// Opens the file picker on the folder the thread on screen works in, or
    /// the project of the new thread.
    pub(super) fn open_file_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(backend) = self.backend().cloned() else {
            return;
        };
        let project = self.screen_project();
        let cwd = self.composer_folder();
        let target = cwd.map(|cwd| PickerTarget {
            name: project.map_or_else(|| cwd.clone(), |project| project.title.clone()),
            cwd,
        });
        let local = self.on_this_mac();
        let workspace = cx.weak_entity();
        let picker =
            cx.new(|cx| FilePicker::new(workspace, backend, target.clone(), local, window, cx));
        self.file_picker = picker.downgrade();
        let state = target.map(|_| picker.read(cx).state.clone());
        open_picker(picker, state, window, cx);
    }

    /// Opens a thread chosen in the palette, telling the server the query
    /// that picked it, so the thread ranks first for it next time.
    fn open_picked_thread(&mut self, thread: ThreadId, query: &str, cx: &mut Context<Self>) {
        self.settings = None;
        let picked = palette::picked_query(query);
        self.visit_query = (!picked.is_empty()).then_some(picked);
        self.select(Some(thread), cx);
        // A thread already open sends no new visit.
        self.visit_query = None;
    }
}
