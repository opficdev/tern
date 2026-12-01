//! The settings, as a page in place of the workspace, as Orca shows them: a
//! column of sections with a search on the left, and the chosen section's
//! settings on the right.
//!
//! Every control reads the setting as it is now and writes it through the
//! same calls the menu items use, so the page and the menus stay in step
//! whichever one the user changes.

mod search;
mod shortcuts;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_core::dispatch::FollowUp;
use tern_core::file_links::OpenWith;
use tern_core::sidebar::row_layout::{Item as RowItem, Line};
use tern_core::sidebar::settings::{Grouping, ProjectSort, ThreadSort};
use tern_docker::{self as docker, Version};

use crate::prefs::{self, Appearance, ChatWidth, Language, Prefs, TextSize};
use crate::provider_settings::ProvidersView;
use crate::scheduled_tasks::ScheduledTasksView;
use crate::workspace::{self, ServerSettingsShown};
use search::Searchable;
use tern_devices_view::text::t as devices_text;
use tern_devices_view::xcode::XcodeCheck;
use tern_ui::l10n::{Strings, t};
use tern_ui::look::{self, Lucide};

/// The page's key context, where Esc goes back to the app.
pub const CONTEXT: &str = "Settings";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Section {
    Appearance,
    Sidebar,
    Files,
    Notifications,
    Devices,
    Integrations,
    LocalServer,
    ScheduledTasks,
    Providers,
    Ai,
    Shortcuts,
}

/// One setting, or one row of the shortcuts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Item {
    Theme,
    Language,
    ChatWidth,
    TextSize,
    StatusBar,
    WorkingShelf,
    Grouping,
    ProjectOrder,
    ThreadOrder,
    /// Which line of a thread card shows this item.
    Row(RowItem),
    /// Puts the thread card's items back as they were.
    RowReset,
    OpenFiles,
    Notifications,
    DeviceFrame,
    AutoFloat,
    Xcode,
    Suggestions,
    SkillsInSlashMenu,
    FollowUp,
    GitCli,
    DockerCli,
    LocalAutoConnect,
    LocalAutoStart,
    LocalKeepRunning,
    T3Cli,
    /// The scheduled tasks, which the section draws itself.
    ScheduledTasks,
    /// The provider cards, which the section draws itself.
    Providers,
    /// Claude Code's card draws these too.
    AutoSwitchClaude,
    ClaudeAccounts,
    /// The command at this index of [`crate::keymap::SHORTCUTS`].
    Shortcut(usize),
}

impl Section {
    const ALL: [Section; 11] = [
        Section::Appearance,
        Section::Sidebar,
        Section::Files,
        Section::Notifications,
        Section::Devices,
        Section::Integrations,
        Section::LocalServer,
        Section::ScheduledTasks,
        Section::Providers,
        Section::Ai,
        Section::Shortcuts,
    ];

    fn title(self, cx: &App) -> &'static str {
        let t = t(cx);
        match self {
            Section::Appearance => t.section_appearance,
            Section::Sidebar => t.section_sidebar,
            Section::Files => t.section_files,
            Section::Notifications => t.section_notifications,
            Section::Devices => devices_text(cx).section_devices,
            Section::Integrations => t.section_integrations,
            Section::LocalServer => t.section_local_server,
            Section::ScheduledTasks => t.scheduled.section,
            Section::Providers => t.providers.section,
            Section::Ai => t.section_ai,
            Section::Shortcuts => t.section_shortcuts,
        }
    }

    /// The icon beside the section in the list, as Orca's.
    fn icon(self) -> Lucide {
        match self {
            Section::Appearance => Lucide::Palette,
            Section::Sidebar => Lucide::PanelLeft,
            Section::Files => Lucide::Folder,
            Section::Notifications => Lucide::Bell,
            Section::Devices => Lucide::Smartphone,
            Section::Integrations => Lucide::Container,
            Section::LocalServer => Lucide::Server,
            Section::ScheduledTasks => Lucide::CalendarClock,
            Section::Providers => Lucide::Bot,
            Section::Ai => Lucide::Sparkles,
            Section::Shortcuts => Lucide::Keyboard,
        }
    }

    fn help(self, cx: &App) -> &'static str {
        let t = t(cx);
        match self {
            Section::Appearance => t.section_appearance_help,
            Section::Sidebar => t.section_sidebar_help,
            Section::Files => t.section_files_help,
            Section::Notifications => t.section_notifications_help,
            Section::Devices => devices_text(cx).section_devices_help,
            Section::Integrations => t.section_integrations_help,
            Section::LocalServer => t.section_local_server_help,
            Section::ScheduledTasks => t.scheduled.section_help,
            Section::Providers => t.providers.section_help,
            Section::Ai => t.section_ai_help,
            Section::Shortcuts => t.section_shortcuts_help,
        }
    }

    fn items(self) -> Vec<Item> {
        match self {
            Section::Appearance => {
                vec![
                    Item::Theme,
                    Item::Language,
                    Item::ChatWidth,
                    Item::TextSize,
                    Item::StatusBar,
                ]
            }
            Section::Sidebar => [
                Item::WorkingShelf,
                Item::Grouping,
                Item::ProjectOrder,
                Item::ThreadOrder,
            ]
            .into_iter()
            .chain(RowItem::PLACEABLE.map(Item::Row))
            .chain([Item::RowReset])
            .collect(),
            Section::Files => vec![Item::OpenFiles],
            Section::Notifications => vec![Item::Notifications],
            Section::Devices => vec![Item::DeviceFrame, Item::AutoFloat, Item::Xcode],
            Section::Integrations => vec![Item::GitCli, Item::DockerCli],
            Section::LocalServer => vec![
                Item::LocalAutoConnect,
                Item::LocalAutoStart,
                Item::LocalKeepRunning,
                Item::T3Cli,
            ],
            Section::ScheduledTasks => vec![Item::ScheduledTasks],
            Section::Providers => vec![
                Item::Providers,
                Item::ClaudeAccounts,
                Item::AutoSwitchClaude,
            ],
            Section::Ai => vec![Item::Suggestions, Item::SkillsInSlashMenu, Item::FollowUp],
            Section::Shortcuts => (0..crate::keymap::SHORTCUTS.len())
                .map(Item::Shortcut)
                .collect(),
        }
    }
}

/// The sections under their headings, as the list shows them.
fn groups(t: &Strings) -> [(&'static str, &'static [Section]); 3] {
    [
        (
            t.group_general,
            &[
                Section::Appearance,
                Section::Sidebar,
                Section::Files,
                Section::Notifications,
                Section::Devices,
                Section::Integrations,
            ],
        ),
        (
            t.group_server,
            &[
                Section::LocalServer,
                Section::ScheduledTasks,
                Section::Providers,
                Section::Ai,
            ],
        ),
        (t.group_help, &[Section::Shortcuts]),
    ]
}

/// A label, what the setting does, and words it is also found by.
fn item_texts(item: Item, cx: &App) -> [&'static str; 3] {
    let t = t(cx);
    let d = devices_text(cx);
    match item {
        Item::Theme => [
            t.setting_theme,
            t.setting_theme_help,
            t.setting_theme_keywords,
        ],
        Item::Language => [
            t.setting_language,
            t.setting_language_help,
            t.setting_language_keywords,
        ],
        Item::ChatWidth => [
            t.setting_chat_width,
            t.setting_chat_width_help,
            t.setting_chat_width_keywords,
        ],
        Item::TextSize => [
            t.setting_text_size,
            t.setting_text_size_help,
            t.setting_text_size_keywords,
        ],
        Item::StatusBar => [
            t.setting_status_bar,
            t.setting_status_bar_help,
            t.setting_status_bar_keywords,
        ],
        Item::WorkingShelf => [
            t.setting_working_shelf,
            t.setting_working_shelf_help,
            t.setting_working_shelf_keywords,
        ],
        Item::Grouping => [
            t.setting_grouping,
            t.setting_grouping_help,
            t.setting_grouping_keywords,
        ],
        Item::ProjectOrder => [
            t.setting_project_order,
            t.setting_project_order_help,
            t.setting_project_order_keywords,
        ],
        Item::ThreadOrder => [
            t.setting_thread_order,
            t.setting_thread_order_help,
            t.setting_thread_order_keywords,
        ],
        Item::Row(item) => [
            row_item_label(item, t),
            t.setting_row_item_help,
            t.setting_row_item_keywords,
        ],
        Item::RowReset => [
            t.setting_row_reset,
            t.setting_row_reset_help,
            t.setting_row_item_keywords,
        ],
        Item::OpenFiles => [
            t.setting_open_files,
            t.setting_open_files_help,
            t.setting_open_files_keywords,
        ],
        Item::Notifications => [
            t.setting_notifications,
            t.setting_notifications_help,
            t.setting_notifications_keywords,
        ],
        Item::DeviceFrame => [
            d.setting_device_frame,
            d.setting_device_frame_help,
            d.setting_device_frame_keywords,
        ],
        Item::AutoFloat => [
            d.setting_auto_float,
            d.setting_auto_float_help,
            d.setting_auto_float_keywords,
        ],
        Item::Xcode => [
            d.setting_xcode,
            d.setting_xcode_help,
            d.setting_xcode_keywords,
        ],
        Item::Suggestions => [
            t.setting_suggestions,
            t.setting_suggestions_help,
            t.setting_suggestions_keywords,
        ],
        Item::SkillsInSlashMenu => [
            t.setting_skills_in_slash_menu,
            t.setting_skills_in_slash_menu_help,
            t.setting_skills_in_slash_menu_keywords,
        ],
        Item::FollowUp => [
            t.setting_follow_up,
            t.setting_follow_up_help,
            t.setting_follow_up_keywords,
        ],
        Item::GitCli => [
            t.setting_git_cli,
            t.setting_git_cli_help,
            t.setting_git_cli_keywords,
        ],
        Item::DockerCli => [
            t.setting_docker_cli,
            t.setting_docker_cli_help,
            t.setting_docker_cli_keywords,
        ],
        Item::LocalAutoConnect => [
            t.setting_local_auto_connect,
            t.setting_local_auto_connect_help,
            t.setting_local_keywords,
        ],
        Item::LocalAutoStart => [
            t.setting_local_auto_start,
            t.setting_local_auto_start_help,
            t.setting_local_keywords,
        ],
        Item::LocalKeepRunning => [
            t.setting_local_keep_running,
            t.setting_local_keep_running_help,
            t.setting_local_keywords,
        ],
        Item::T3Cli => [
            t.setting_t3_cli,
            t.setting_t3_cli_help,
            t.setting_t3_cli_keywords,
        ],
        Item::ScheduledTasks => [
            t.scheduled.section,
            t.scheduled.section_help,
            t.scheduled.keywords,
        ],
        Item::Providers => [
            t.providers.section,
            t.providers.section_help,
            t.providers.keywords,
        ],
        Item::AutoSwitchClaude => [
            t.accounts.auto_switch,
            t.accounts.auto_switch_help,
            t.accounts.keywords,
        ],
        Item::ClaudeAccounts => [
            t.accounts.section,
            t.accounts.section_help,
            t.accounts.keywords,
        ],
        Item::Shortcut(_) => ["", "", ""],
    }
}

/// What the page asks of the workspace.
pub enum SettingsEvent {
    /// Back to the app.
    Close,
}

/// What checking the `t3` CLI found.
enum T3Check {
    Checking,
    /// Its version, at its path.
    Found(String, String),
    Failed(String, tern_core::cli::CheckError),
    /// Nothing chosen, and nothing found automatically.
    NotFound,
}

/// Lets the user pick the `t3` CLI, and keeps their choice.
pub fn choose_t3_cli(cx: &mut App) {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(t(cx).t3_choose_prompt.into()),
    });
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = paths.await else {
            return;
        };
        if let Some(path) = paths.first() {
            let path = path.to_string_lossy().into_owned();
            cx.update(|cx| prefs::set_t3_cli(Some(path), cx));
        }
    })
    .detach();
}

/// Asks for the `git` CLI to run, and keeps the one chosen.
pub fn choose_git_cli(cx: &mut App) {
    let paths = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(t(cx).git_choose_prompt.into()),
    });
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = paths.await else {
            return;
        };
        if let Some(path) = paths.first() {
            let path = path.to_string_lossy().into_owned();
            cx.update(|cx| prefs::set_git_cli(Some(path), cx));
        }
    })
    .detach();
}

/// What checking the `git` CLI found.
enum GitCheck {
    Checking,
    /// Its path and version.
    Found(String, String),
    Failed(String, tern_core::cli::CheckError),
    /// Nothing chosen, and nothing found automatically.
    NotFound,
}

/// What checking the Docker CLI found.
enum DockerCheck {
    Checking,
    Found(String, Version),
    Failed(String, tern_core::cli::CheckError),
    /// Nothing chosen, and nothing found automatically.
    NotFound,
}

pub struct SettingsPage {
    focus_handle: FocusHandle,
    search: Entity<InputState>,
    /// The Xcode path the user types, empty for automatic.
    xcode: Entity<InputState>,
    /// The section the user chose, shown while the search finds it.
    chosen: Section,
    /// The Docker CLI path, as typed.
    docker_path: Entity<InputState>,
    /// The setting the Docker CLI was last checked for.
    docker_checked: Option<Option<String>>,
    docker_check: DockerCheck,
    _docker_check_task: Option<Task<()>>,
    /// The `t3` CLI path, as typed.
    t3_path: Entity<InputState>,
    /// The setting the `t3` CLI was last checked for.
    t3_checked: Option<Option<String>>,
    t3_check: T3Check,
    _t3_check_task: Option<Task<()>>,
    /// The search over the keyboard shortcuts.
    shortcut_search: Entity<InputState>,
    /// The shortcut the user is changing.
    recording: Option<shortcuts::Recording>,
    /// Hears the keys pressed while a shortcut is recorded.
    _recorder: Option<Subscription>,
    /// The `git` CLI path, as typed.
    git_path: Entity<InputState>,
    /// The setting the `git` CLI was last checked for.
    git_checked: Option<Option<String>>,
    git_check: GitCheck,
    _git_check_task: Option<Task<()>>,
    /// The scheduled tasks section.
    scheduled: Entity<ScheduledTasksView>,
    /// The providers section.
    providers: Entity<ProvidersView>,
    /// Scrolls the shown section.
    scroll: ScrollHandle,
    /// Where the Claude accounts are in the providers section.
    accounts_at: ScrollAnchor,
    _changes: [Subscription; 9],
}

impl EventEmitter<SettingsEvent> for SettingsPage {}

impl SettingsPage {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t(cx).settings_search));
        let typing = cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                cx.notify();
            }
        });
        // A setting changed from a menu shows here at once, in its language.
        let prefs = cx.observe_global_in::<Prefs>(window, |this, window, cx| {
            let t = t(cx);
            this.search.update(cx, |search, cx| {
                search.set_placeholder(t.settings_search, window, cx)
            });
            // An Xcode chosen in the picker or the device panel shows here,
            // unless the user is typing one.
            let path = prefs::get(cx).xcode_path.unwrap_or_default();
            this.xcode.update(cx, |xcode, cx| {
                xcode.set_placeholder(devices_text(cx).xcode_automatic, window, cx);
                if !xcode.focus_handle(cx).is_focused(window) && xcode.value() != path {
                    xcode.set_value(path, window, cx);
                }
            });
            let automatic = t.docker_cli_automatic;
            this.docker_path
                .update(cx, |input, cx| input.set_placeholder(automatic, window, cx));
            this.check_docker(window, cx);
            this.t3_path.update(cx, |input, cx| {
                input.set_placeholder(t.docker_cli_automatic, window, cx)
            });
            this.check_t3(window, cx);
            this.shortcut_search.update(cx, |search, cx| {
                search.set_placeholder(t.shortcuts_search, window, cx)
            });
            this.git_path.update(cx, |input, cx| {
                input.set_placeholder(t.docker_cli_automatic, window, cx)
            });
            this.check_git(window, cx);
            cx.notify();
        });
        let server = cx.observe_global::<ServerSettingsShown>(|_, cx| cx.notify());
        let xcode = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(devices_text(cx).xcode_automatic)
                .default_value(prefs::get(cx).xcode_path.unwrap_or_default())
        });
        let editing = cx.subscribe(&xcode, |_, input, event: &InputEvent, cx| {
            if let InputEvent::PressEnter { .. } | InputEvent::Blur = event {
                let typed = input.read(cx).value().trim().to_owned();
                let path = (!typed.is_empty()).then_some(typed);
                if path != prefs::get(cx).xcode_path {
                    tern_devices_view::xcode::apply(path, cx);
                }
            }
        });
        let checked =
            cx.observe_global::<tern_devices_view::xcode::XcodeStatus>(|_, cx| cx.notify());
        tern_devices_view::xcode::refresh(cx);
        let docker_path = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(cx).docker_cli_automatic)
                .default_value(prefs::get(cx).docker_cli.unwrap_or_default())
        });
        // The typed path is kept once the user is done with it.
        let docker_typing = cx.subscribe(&docker_path, |_, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let value = input.read(cx).value().to_string();
                prefs::set_docker_cli(Some(value), cx);
            }
        });
        let t3_path = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(cx).docker_cli_automatic)
                .default_value(prefs::get(cx).t3_cli.unwrap_or_default())
        });
        let t3_typing = cx.subscribe(&t3_path, |_, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let value = input.read(cx).value().to_string();
                prefs::set_t3_cli(Some(value), cx);
            }
        });
        let shortcut_search =
            cx.new(|cx| InputState::new(window, cx).placeholder(t(cx).shortcuts_search));
        let shortcut_typing = cx.subscribe(&shortcut_search, |_, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                cx.notify();
            }
        });
        let git_path = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t(cx).docker_cli_automatic)
                .default_value(prefs::get(cx).git_cli.unwrap_or_default())
        });
        let git_typing = cx.subscribe(&git_path, |_, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                let value = input.read(cx).value().to_string();
                prefs::set_git_cli(Some(value), cx);
            }
        });
        let scroll = ScrollHandle::new();
        let accounts_at = ScrollAnchor::for_handle(scroll.clone());
        let mut page = Self {
            focus_handle: cx.focus_handle(),
            search,
            xcode,
            chosen: Section::Appearance,
            docker_path,
            docker_checked: None,
            docker_check: DockerCheck::Checking,
            _docker_check_task: None,
            t3_path,
            t3_checked: None,
            t3_check: T3Check::Checking,
            _t3_check_task: None,
            shortcut_search,
            recording: None,
            _recorder: None,
            git_path,
            git_checked: None,
            git_check: GitCheck::Checking,
            _git_check_task: None,
            scheduled: cx.new(ScheduledTasksView::new),
            providers: cx.new(|cx| ProvidersView::new(accounts_at.clone(), window, cx)),
            scroll,
            accounts_at,
            _changes: [
                typing,
                prefs,
                server,
                editing,
                checked,
                docker_typing,
                t3_typing,
                shortcut_typing,
                git_typing,
            ],
        };
        page.check_docker(window, cx);
        page.check_t3(window, cx);
        page.check_git(window, cx);
        page
    }

    /// Checks the `t3` CLI the setting names, or the one found
    /// automatically, unless it was checked already. A path chosen from the
    /// connect form shows in the field.
    fn check_t3(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = prefs::get(cx).t3_cli;
        if self.t3_checked.as_ref() == Some(&chosen) {
            return;
        }
        self.t3_checked = Some(chosen.clone());
        let typed = self.t3_path.read(cx).value().to_string();
        if typed.trim() != chosen.as_deref().unwrap_or_default() {
            let value = chosen.clone().unwrap_or_default();
            self.t3_path
                .update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.t3_check = T3Check::Checking;
        let check = cx.background_spawn(async move {
            let path = match chosen {
                Some(chosen) => crate::local_server::chosen_path(&chosen),
                None => crate::local_server::locate_cli(None),
            };
            let Some(path) = path else {
                return T3Check::NotFound;
            };
            let shown = path.to_string_lossy().into_owned();
            match crate::local_server::check(&path) {
                Ok(version) => T3Check::Found(shown, version),
                Err(error) => T3Check::Failed(shown, error),
            }
        });
        self._t3_check_task = Some(cx.spawn(async move |this, cx| {
            let result = check.await;
            let _ = this.update(cx, |this, cx| {
                this.t3_check = result;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn render_t3_cli(&self, cx: &App) -> AnyElement {
        let t = t(cx);
        let theme = cx.theme();
        let status: (SharedString, Hsla) = match &self.t3_check {
            T3Check::Checking => (t.docker_cli_checking.into(), theme.muted_foreground),
            T3Check::Found(path, version) => (
                (t.t3_cli_found)(version, path).into(),
                theme.muted_foreground,
            ),
            T3Check::Failed(path, error) => {
                let error = match error {
                    tern_core::cli::CheckError::Missing => t.docker_cli_missing,
                    tern_core::cli::CheckError::NotExecutable => t.docker_cli_not_executable,
                    tern_core::cli::CheckError::Failed(error) => error.as_str(),
                };
                ((t.docker_cli_failed)(path, error).into(), theme.danger)
            }
            T3Check::NotFound => (t.t3_cli_none.into(), theme.warning),
        };
        cli_path_setting(
            CliPath {
                id: "t3-cli",
                label: t.setting_t3_cli,
                help: t.setting_t3_cli_help,
                input: &self.t3_path,
                chosen: prefs::get(cx).t3_cli.is_some(),
                choose: choose_t3_cli,
                reset: |cx| prefs::set_t3_cli(None, cx),
                status,
            },
            cx,
        )
    }

    /// Checks the `git` CLI the setting names, or the one found
    /// automatically, unless it was checked already. A path chosen from the
    /// Source Control tab shows in the field.
    fn check_git(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = prefs::get(cx).git_cli;
        if self.git_checked.as_ref() == Some(&chosen) {
            return;
        }
        self.git_checked = Some(chosen.clone());
        let typed = self.git_path.read(cx).value().to_string();
        if typed.trim() != chosen.as_deref().unwrap_or_default() {
            let value = chosen.clone().unwrap_or_default();
            self.git_path
                .update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.git_check = GitCheck::Checking;
        let check = cx.background_spawn(async move {
            let path = match chosen {
                Some(chosen) => crate::git_cli::chosen_path(&chosen),
                None => crate::git_cli::locate(None),
            };
            let Some(path) = path else {
                return GitCheck::NotFound;
            };
            let shown = path.to_string_lossy().into_owned();
            match crate::git_cli::check(&path) {
                Ok(version) => GitCheck::Found(shown, version),
                Err(error) => GitCheck::Failed(shown, error),
            }
        });
        self._git_check_task = Some(cx.spawn(async move |this, cx| {
            let result = check.await;
            let _ = this.update(cx, |this, cx| {
                this.git_check = result;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn render_git_cli(&self, cx: &App) -> AnyElement {
        let t = t(cx);
        let theme = cx.theme();
        let status: (SharedString, Hsla) = match &self.git_check {
            GitCheck::Checking => (t.docker_cli_checking.into(), theme.muted_foreground),
            GitCheck::Found(path, version) => (
                (t.git_cli_found)(version, path).into(),
                theme.muted_foreground,
            ),
            GitCheck::Failed(path, error) => {
                let error = match error {
                    tern_core::cli::CheckError::Missing => t.docker_cli_missing,
                    tern_core::cli::CheckError::NotExecutable => t.docker_cli_not_executable,
                    tern_core::cli::CheckError::Failed(error) => error.as_str(),
                };
                ((t.docker_cli_failed)(path, error).into(), theme.danger)
            }
            GitCheck::NotFound => (t.git_cli_none.into(), theme.warning),
        };
        cli_path_setting(
            CliPath {
                id: "git-cli",
                label: t.setting_git_cli,
                help: t.setting_git_cli_help,
                input: &self.git_path,
                chosen: prefs::get(cx).git_cli.is_some(),
                choose: choose_git_cli,
                reset: |cx| prefs::set_git_cli(None, cx),
                status,
            },
            cx,
        )
    }

    /// Checks the Docker CLI the setting names, or the one found
    /// automatically, unless it was checked already. A path set elsewhere,
    /// such as from the Docker tab, shows in the field.
    fn check_docker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = prefs::get(cx).docker_cli;
        if self.docker_checked.as_ref() == Some(&chosen) {
            return;
        }
        self.docker_checked = Some(chosen.clone());
        let typed = self.docker_path.read(cx).value().to_string();
        if typed.trim() != chosen.as_deref().unwrap_or_default() {
            let value = chosen.clone().unwrap_or_default();
            self.docker_path
                .update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.docker_check = DockerCheck::Checking;
        let check = cx.background_spawn(async move {
            let path = match chosen {
                Some(chosen) => {
                    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
                    docker::binary_candidates(Some(&chosen), None, home.as_deref())
                        .into_iter()
                        .next()
                }
                None => crate::docker::locate(None),
            };
            let Some(path) = path else {
                return DockerCheck::NotFound;
            };
            let shown = path.to_string_lossy().into_owned();
            match crate::docker::check(&path) {
                Ok(version) => DockerCheck::Found(shown, version),
                Err(error) => DockerCheck::Failed(shown, error),
            }
        });
        self._docker_check_task = Some(cx.spawn(async move |this, cx| {
            let result = check.await;
            let _ = this.update(cx, |this, cx| {
                this.docker_check = result;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn render_docker_cli(&self, cx: &App) -> AnyElement {
        let t = t(cx);
        let theme = cx.theme();
        let chosen = prefs::get(cx).docker_cli.is_some();
        let (status, color): (SharedString, Hsla) = match &self.docker_check {
            DockerCheck::Checking => (t.docker_cli_checking.into(), theme.muted_foreground),
            DockerCheck::Found(path, version) => (
                (t.docker_cli_found)(&version.client, path, version.server.is_some()).into(),
                theme.muted_foreground,
            ),
            DockerCheck::Failed(path, error) => {
                let error = match error {
                    tern_core::cli::CheckError::Missing => t.docker_cli_missing,
                    tern_core::cli::CheckError::NotExecutable => t.docker_cli_not_executable,
                    tern_core::cli::CheckError::Failed(error) => error.as_str(),
                };
                ((t.docker_cli_failed)(path, error).into(), theme.danger)
            }
            DockerCheck::NotFound => (t.docker_cli_none.into(), theme.warning),
        };
        cli_path_setting(
            CliPath {
                id: "docker-cli",
                label: t.setting_docker_cli,
                help: t.setting_docker_cli_help,
                input: &self.docker_path,
                chosen,
                choose: crate::docker_panel::choose_cli,
                reset: |cx| prefs::set_docker_cli(None, cx),
                status: (status, color),
            },
            cx,
        )
    }

    /// Shows the Claude accounts, in Claude Code's card among the providers.
    pub fn show_claude_accounts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.chosen = Section::Providers;
        self.cancel_recording(cx);
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        cx.notify();
        // The anchor learns where the accounts are in the frame that draws
        // the section, and the scroll waits for it.
        let accounts_at = self.accounts_at.clone();
        window.on_next_frame(move |window, cx| {
            accounts_at.scroll_to(window, cx);
            window.on_next_frame(|window, _| window.refresh());
        });
    }

    /// Shows the scheduled tasks, and the form for a new one when `new`
    /// says so.
    pub fn show_scheduled_tasks(&mut self, new: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.chosen = Section::ScheduledTasks;
        self.cancel_recording(cx);
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        if new {
            // The workspace that asks is still being updated, and the form
            // reads it.
            let view = self.scheduled.clone();
            window.defer(cx, move |window, cx| {
                view.update(cx, |view, cx| view.open_form(None, window, cx))
            });
        }
        cx.notify();
    }

    /// Takes focus, so Esc reaches the page.
    pub fn focus(&self, window: &mut Window, cx: &mut App) {
        self.focus_handle.focus(window, cx);
    }

    /// Esc puts away a shortcut being changed first, then leaves the search
    /// field, then the page.
    fn escape(&mut self, _: &crate::CloseSettings, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_recording() {
            self.cancel_recording(cx);
            return;
        }
        let searching = [&self.search, &self.shortcut_search]
            .iter()
            .any(|search| search.focus_handle(cx).is_focused(window));
        if searching {
            self.focus_handle.focus(window, cx);
            return;
        }
        cx.emit(SettingsEvent::Close);
    }

    fn render_sections(
        &self,
        found: &[(Section, Vec<Item>)],
        shown: Option<Section>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = t(cx);
        let theme = cx.theme();
        // As Orca's settings list: a muted heading over each group, and a
        // row per section with its icon, filled while it shows.
        let headings = groups(t).into_iter().filter_map(|(heading, sections)| {
            let listed: Vec<Section> = sections
                .iter()
                .copied()
                .filter(|section| found.iter().any(|(found, _)| found == section))
                .collect();
            (!listed.is_empty()).then(|| {
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .px_3()
                            .text_size(px(11.))
                            .font_medium()
                            .text_color(theme.muted_foreground)
                            .child(heading),
                    )
                    .child(v_flex().gap_1().children(listed.into_iter().map(|section| {
                        let current = shown == Some(section);
                        h_flex()
                            .id(section.title(cx))
                            .w_full()
                            .gap_2()
                            .px_3()
                            .py_1p5()
                            .rounded(px(look::RADIUS_LG))
                            .border_1()
                            .text_sm()
                            .cursor_pointer()
                            .map(|this| {
                                if current {
                                    this.bg(theme.sidebar_accent)
                                        .border_color(theme.ring.opacity(0.25))
                                        .font_medium()
                                        .text_color(theme.sidebar_accent_foreground)
                                } else {
                                    this.border_color(transparent_black())
                                        .text_color(theme.sidebar_foreground.opacity(0.6))
                                        .hover(|this| {
                                            this.bg(theme.sidebar_accent.opacity(0.6))
                                                .text_color(theme.sidebar_foreground)
                                        })
                                }
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.chosen = section;
                                this.cancel_recording(cx);
                                cx.notify();
                            }))
                            .child(Icon::new(section.icon()).size_4().flex_none())
                            .child(div().min_w_0().truncate().child(section.title(cx)))
                    })))
            })
        });
        v_flex()
            .w(px(280.))
            .flex_none()
            .h_full()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .border_r_1()
            .border_color(theme.sidebar_border)
            .child(
                // As tall as the page's title row, so their borders meet.
                h_flex()
                    .flex_none()
                    .h(px(HEADER_HEIGHT))
                    .px_3()
                    .border_b_1()
                    .border_color(theme.sidebar_border)
                    .child(
                        // A ghost button across the row, its label at the
                        // start as Orca's.
                        h_flex()
                            .id("back-to-app")
                            .w_full()
                            .h(px(32.))
                            .px_2()
                            .gap_2()
                            .rounded(theme.radius)
                            .text_sm()
                            .text_color(theme.muted_foreground)
                            .cursor_pointer()
                            .hover(|this| {
                                this.bg(look::hover_fill(cx)).text_color(theme.foreground)
                            })
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(SettingsEvent::Close)))
                            .child(Icon::new(IconName::ArrowLeft).size_4())
                            .child(t.back_to_app),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .p_3()
                    .border_b_1()
                    .border_color(theme.sidebar_border)
                    .child(Input::new(&self.search).small().cleanable(true)),
            )
            .child(
                v_flex()
                    .id("settings-sections")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_3()
                    .py_4()
                    .gap_5()
                    .children(headings),
            )
            .into_any_element()
    }

    fn render_item(&self, item: Item, cx: &App) -> AnyElement {
        let t = t(cx);
        let prefs = prefs::get(cx);
        let [label, help, _] = item_texts(item, cx);
        let control = match item {
            Item::Theme => choices(
                "theme",
                [
                    (Appearance::System, t.appearance_system),
                    (Appearance::Light, t.appearance_light),
                    (Appearance::Dark, t.appearance_dark),
                ],
                prefs.appearance,
                |choice, cx| {
                    prefs::set_appearance(choice, cx);
                    crate::set_menus(cx);
                },
                cx,
            ),
            Item::Language => picker(
                "language",
                // Each language goes by its own name, so it reads in any language.
                vec![
                    (Language::System, t.language_system.into()),
                    (Language::English, "English".into()),
                    (Language::Korean, "한국어".into()),
                ],
                prefs.language,
                |choice, cx| {
                    prefs::set_language(choice, cx);
                    crate::set_menus(cx);
                },
            ),
            Item::ChatWidth => choices(
                "chat-width",
                ChatWidth::ALL.map(|width| {
                    let label = match width {
                        ChatWidth::Comfortable => t.chat_width_comfortable,
                        ChatWidth::Wide => t.chat_width_wide,
                        ChatWidth::Full => t.chat_width_full,
                    };
                    (width, label)
                }),
                prefs.chat_width,
                prefs::set_chat_width,
                cx,
            ),
            Item::TextSize => picker(
                "text-size",
                TextSize::all()
                    .map(|size| {
                        let label = (t.text_size_choice)(size.get(), size == TextSize::DEFAULT);
                        (size, label.into())
                    })
                    .collect(),
                prefs.text_size,
                prefs::set_text_size,
            ),
            Item::WorkingShelf => Switch::new("working-shelf")
                .checked(prefs.sidebar.working_shelf)
                .on_change(|on, _, cx| {
                    let on = *on;
                    prefs::update_sidebar(cx, |sidebar| sidebar.working_shelf = on)
                })
                .into_any_element(),
            Item::Grouping => picker(
                "grouping",
                Grouping::ALL
                    .map(|mode| (mode, grouping_label(mode, t).into()))
                    .to_vec(),
                prefs.sidebar.grouping,
                |mode, cx| prefs::update_sidebar(cx, |sidebar| sidebar.grouping = mode),
            ),
            Item::ProjectOrder => picker(
                "project-order",
                ProjectSort::ALL
                    .map(|sort| {
                        let label = match sort {
                            ProjectSort::UpdatedAt => t.order_last_message,
                            ProjectSort::CreatedAt => t.order_created,
                        };
                        (sort, label.into())
                    })
                    .to_vec(),
                prefs.sidebar.project_sort,
                |sort, cx| prefs::update_sidebar(cx, |sidebar| sidebar.project_sort = sort),
            ),
            Item::ThreadOrder => picker(
                "thread-order",
                ThreadSort::ALL
                    .map(|sort| {
                        let label = match sort {
                            ThreadSort::UpdatedAt => t.order_last_message,
                            ThreadSort::CreatedAt => t.order_created,
                        };
                        (sort, label.into())
                    })
                    .to_vec(),
                prefs.sidebar.thread_sort,
                |sort, cx| prefs::update_sidebar(cx, |sidebar| sidebar.thread_sort = sort),
            ),
            Item::Row(item) => {
                let lines = Line::ALL
                    .into_iter()
                    // Every card needs its title.
                    .filter(|line| !(item == RowItem::Title && *line == Line::Hidden))
                    .map(|line| (line, line_label(line, t).into()))
                    .collect();
                let current = prefs.sidebar.row_layout.line_of(item);
                let id = SharedString::from(format!("row-item-{item:?}"));
                line_picker(id, lines, current, item)
            }
            Item::RowReset => Button::new("row-reset")
                .outline()
                .small()
                .label(t.row_reset)
                .disabled(prefs.sidebar.row_layout == Default::default())
                .on_click(|_, _, cx| {
                    prefs::update_sidebar(cx, |sidebar| sidebar.row_layout.reset())
                })
                .into_any_element(),
            Item::OpenFiles => picker(
                "open-files",
                vec![
                    (OpenWith::Tern, t.open_in_tern.into()),
                    (OpenWith::DefaultApp, t.open_with_their_app.into()),
                    (OpenWith::Finder, t.open_in_finder.into()),
                    (OpenWith::Browser, t.open_in_browser.into()),
                ],
                prefs.open_files_with,
                |choice, cx| {
                    prefs::set_open_files_with(choice, cx);
                    crate::set_menus(cx);
                },
            ),
            Item::StatusBar => Switch::new("status-bar")
                .checked(prefs.status_bar)
                .on_change(|on, _, cx| {
                    prefs::set_status_bar(*on, cx);
                    crate::set_menus(cx);
                })
                .into_any_element(),
            // The frame comes from Xcode, so it waits for one with frames.
            Item::DeviceFrame => Switch::new("device-frame")
                .checked(prefs.device_frame)
                .disabled(!matches!(
                    cx.try_global::<tern_devices_view::xcode::XcodeStatus>(),
                    Some(tern_devices_view::xcode::XcodeStatus(Some(
                        XcodeCheck::Found { .. }
                    )))
                ))
                .on_change(|on, _, cx| prefs::set_device_frame(*on, cx))
                .into_any_element(),
            Item::AutoFloat => Switch::new("auto-float")
                .checked(prefs.auto_float)
                .on_change(|on, _, cx| prefs::set_auto_float(*on, cx))
                .into_any_element(),
            Item::Xcode => return self.render_xcode(label, help, cx),
            Item::Notifications => Switch::new("notifications")
                .checked(prefs.notifications)
                .on_change(|on, _, cx| {
                    prefs::set_notifications(*on, cx);
                    crate::set_menus(cx);
                })
                .into_any_element(),
            Item::Suggestions => {
                // Unknown until the server sends its settings.
                let on = cx
                    .try_global::<ServerSettingsShown>()
                    .and_then(|shown| shown.0.as_ref())
                    .map(|settings| settings.prompt_suggestions_enabled);
                let help = if on.is_some() {
                    help
                } else {
                    t.setting_suggestions_unknown
                };
                return row(
                    label,
                    Some(help),
                    Switch::new("suggestions")
                        .checked(on == Some(true))
                        .disabled(on.is_none())
                        // The switch shows the change once the server confirms it.
                        .on_change(|on, _, cx| workspace::set_suggestions(*on, cx))
                        .into_any_element(),
                    cx,
                );
            }
            Item::SkillsInSlashMenu => Switch::new("skills-in-slash-menu")
                .checked(prefs.skills_in_slash_menu)
                .on_change(|on, _, cx| prefs::set_skills_in_slash_menu(*on, cx))
                .into_any_element(),
            Item::FollowUp => choices(
                "follow-up",
                FollowUp::ALL.map(|choice| {
                    let label = match choice {
                        FollowUp::Queue => t.follow_up_queue,
                        FollowUp::Steer => t.follow_up_steer,
                    };
                    (choice, label)
                }),
                prefs.follow_up,
                prefs::set_follow_up,
                cx,
            ),
            Item::GitCli => return self.render_git_cli(cx),
            Item::DockerCli => return self.render_docker_cli(cx),
            Item::LocalAutoConnect => Switch::new("local-auto-connect")
                .checked(prefs.local_auto_connect)
                .on_change(|on, _, cx| prefs::set_local_auto_connect(*on, cx))
                .into_any_element(),
            // Starting a server only leads somewhere when tern connects to it.
            Item::LocalAutoStart => Switch::new("local-auto-start")
                .checked(prefs.local_auto_start == Some(true))
                .disabled(!prefs.local_auto_connect)
                .on_change(|on, _, cx| prefs::set_local_auto_start(*on, cx))
                .into_any_element(),
            Item::LocalKeepRunning => Switch::new("local-keep-running")
                .checked(prefs.local_keep_running)
                .on_change(|on, _, cx| prefs::set_local_keep_running(*on, cx))
                .into_any_element(),
            Item::T3Cli => return self.render_t3_cli(cx),
            // The sections draw these themselves.
            Item::Shortcut(_)
            | Item::ScheduledTasks
            | Item::Providers
            | Item::AutoSwitchClaude
            | Item::ClaudeAccounts => {
                return div().into_any_element();
            }
        };
        row(label, Some(help), control, cx)
    }

    /// The Xcode path: a field to type it in, a picker, a way back to
    /// automatic, and what tern found there.
    fn render_xcode(&self, label: &'static str, help: &'static str, cx: &App) -> AnyElement {
        let t = t(cx);
        let theme = cx.theme();
        let automatic = prefs::get(cx).xcode_path.is_none();
        let status = cx
            .try_global::<tern_devices_view::xcode::XcodeStatus>()
            .and_then(|status| status.0.clone());
        let shown = |path: &std::path::Path| path.display().to_string();
        let (status, failed) = match &status {
            None => (devices_text(cx).xcode_checking.to_owned(), false),
            Some(XcodeCheck::Found {
                app,
                version,
                frames,
            }) => (
                (devices_text(cx).xcode_found)(version, &shown(app), *frames),
                false,
            ),
            Some(XcodeCheck::NoFrames { app }) => {
                ((devices_text(cx).xcode_no_frames)(&shown(app)), true)
            }
            Some(XcodeCheck::NotXcode(path)) => {
                ((devices_text(cx).xcode_not_xcode)(&shown(path)), true)
            }
            Some(XcodeCheck::Missing) => (devices_text(cx).xcode_missing.to_owned(), true),
        };
        v_flex()
            .w_full()
            .gap_2()
            .py_3()
            .border_b_1()
            .border_color(theme.border)
            .child(
                v_flex()
                    .gap_0p5()
                    .child(div().text_sm().font_medium().child(label))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(tern_ui::look::with_code(help, cx)),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.xcode).small()),
                    )
                    .child(
                        Button::new("choose-xcode")
                            .small()
                            .outline()
                            .label(t.choose_ellipsis)
                            .on_click(|_, _, cx| tern_devices_view::xcode::choose(cx)),
                    )
                    .child(
                        Button::new("automatic-xcode")
                            .small()
                            .ghost()
                            .label(t.reset_to_automatic)
                            .disabled(automatic)
                            .on_click(|_, _, cx| tern_devices_view::xcode::apply(None, cx)),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(if failed {
                        theme.danger
                    } else {
                        theme.muted_foreground
                    })
                    .child(status),
            )
            .into_any_element()
    }
}

impl Render for SettingsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = t(cx);
        let query = self.search.read(cx).value().to_string();
        let shortcuts = shortcuts::rows(cx);
        let searchable: Vec<Searchable<Section, Item>> = Section::ALL
            .into_iter()
            .map(|section| Searchable {
                section,
                texts: vec![section.title(cx), section.help(cx)],
                items: section
                    .items()
                    .into_iter()
                    .map(|item| {
                        let texts = match item {
                            Item::Shortcut(index) => {
                                let row = &shortcuts[index];
                                vec![
                                    row.label.as_str(),
                                    row.binding.command.id,
                                    row.written.as_str(),
                                    row.shown.as_str(),
                                ]
                            }
                            _ => item_texts(item, cx).to_vec(),
                        };
                        (item, texts)
                    })
                    .collect(),
            })
            .collect();
        let found = search::find(&query, &searchable);
        let shown = search::shown(self.chosen, &found);
        let sections = self.render_sections(&found, shown, cx);

        let (title, content) = match shown {
            Some(section) => {
                let items = found
                    .iter()
                    .find(|(found, _)| *found == section)
                    .map(|(_, items)| items.clone())
                    .unwrap_or_default();
                let body: Vec<AnyElement> = if section == Section::ScheduledTasks {
                    vec![self.scheduled.clone().into_any_element()]
                } else if section == Section::Providers {
                    vec![self.providers.clone().into_any_element()]
                } else if section == Section::Shortcuts {
                    let found: Vec<usize> = items
                        .iter()
                        .filter_map(|item| match item {
                            Item::Shortcut(index) => Some(*index),
                            _ => None,
                        })
                        .collect();
                    vec![self.render_shortcuts(&found, &shortcuts, cx)]
                } else {
                    items
                        .into_iter()
                        .map(|item| self.render_item(item, cx))
                        .collect()
                };
                let theme = cx.theme();
                (
                    Some(section.title(cx)),
                    v_flex()
                        .w_full()
                        .max_w(px(CONTENT_WIDTH))
                        .px_8()
                        .pt_6()
                        .pb_24()
                        // The section's title and what it holds, as Orca
                        // heads a group of settings.
                        .child(
                            v_flex()
                                .gap_1()
                                .pb_2()
                                .child(div().text_sm().font_semibold().child(section.title(cx)))
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(section.help(cx)),
                                ),
                        )
                        .children(body)
                        .into_any_element(),
                )
            }
            None => (
                None,
                div()
                    .text_color(cx.theme().muted_foreground)
                    .w_full()
                    .max_w(px(CONTENT_WIDTH))
                    .px_8()
                    .pt_6()
                    .text_sm()
                    .child((t.no_settings_found)(query.trim()))
                    .into_any_element(),
            ),
        };
        let theme = cx.theme();

        h_flex()
            .key_context(CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(Self::escape))
            .size_full()
            .min_h_0()
            .bg(theme.background)
            .child(sections)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(
                        // The title lines up with the centered column below.
                        h_flex()
                            .flex_none()
                            .h(px(HEADER_HEIGHT))
                            .justify_center()
                            .border_b_1()
                            .border_color(theme.border)
                            .child(
                                // Orca's breadcrumb: the page, then the
                                // section, on one line.
                                h_flex()
                                    .w_full()
                                    .max_w(px(CONTENT_WIDTH))
                                    .px_8()
                                    .gap_2()
                                    .text_sm()
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_color(theme.muted_foreground)
                                            .child(t.settings_title),
                                    )
                                    .children(title.map(|title| {
                                        h_flex()
                                            .min_w_0()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .flex_none()
                                                    .text_color(theme.muted_foreground)
                                                    .child("/"),
                                            )
                                            .child(div().min_w_0().truncate().child(title))
                                    })),
                            ),
                    )
                    .child(
                        // A wide window centers the column instead of
                        // leaving it against the section list.
                        div()
                            .id("settings-content")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .flex()
                            .flex_col()
                            .items_center()
                            .child(content),
                    ),
            )
    }
}

/// The widest the settings column gets, as Orca's `max-w-[784px]`.
const CONTENT_WIDTH: f32 = 784.;

/// A setting that points tern at a tool: its path as typed, how to choose
/// it or go back to finding it, and what checking it found.
struct CliPath<'a> {
    id: &'static str,
    label: &'static str,
    help: &'static str,
    input: &'a Entity<InputState>,
    /// Whether the user chose a path, which they can reset.
    chosen: bool,
    choose: fn(&mut App),
    reset: fn(&mut App),
    status: (SharedString, Hsla),
}

/// A tool's path setting: the label and help over a field, a picker and a
/// reset, with what checking it found under them.
fn cli_path_setting(setting: CliPath, cx: &App) -> AnyElement {
    let t = t(cx);
    let theme = cx.theme();
    let CliPath {
        id,
        label,
        help,
        input,
        chosen,
        choose,
        reset,
        status: (status, color),
    } = setting;
    v_flex()
        .w_full()
        .gap_2()
        .py_3()
        .border_b_1()
        .border_color(theme.border)
        .child(
            v_flex()
                .gap_0p5()
                .child(div().text_sm().font_medium().child(label))
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(tern_ui::look::with_code(help, cx)),
                ),
        )
        .child(
            h_flex()
                .gap_2()
                .child(div().flex_1().min_w_0().child(Input::new(input).small()))
                .child(
                    Button::new(SharedString::from(format!("choose-{id}")))
                        .outline()
                        .small()
                        .label(t.choose_ellipsis)
                        .on_click(move |_, _, cx| choose(cx)),
                )
                .child(
                    Button::new(SharedString::from(format!("reset-{id}")))
                        .ghost()
                        .small()
                        .label(t.reset_to_automatic)
                        .disabled(!chosen)
                        .on_click(move |_, _, cx| reset(cx)),
                ),
        )
        .child(div().text_xs().text_color(color).child(status))
        .into_any_element()
}

/// The height of the page's title row and of the Back row beside it, as
/// Orca's `h-12`.
const HEADER_HEIGHT: f32 = 48.;

/// The least height of a setting with what it does under its label, so
/// rows keep one height whichever control they hold.
const ROW_HEIGHT: f32 = 64.;

/// The least height of a setting with a label alone, as a shortcut.
const SHORT_ROW_HEIGHT: f32 = 44.;

/// One setting: its label and what it does, with its control on the right.
fn row(
    label: &'static str,
    help: Option<&'static str>,
    control: AnyElement,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    // As Orca's settings rows: the label and help on the left, the control
    // against the right edge, a line under each.
    h_flex()
        .w_full()
        .min_h(px(if help.is_some() {
            ROW_HEIGHT
        } else {
            SHORT_ROW_HEIGHT
        }))
        .gap_6()
        .py_2()
        .border_b_1()
        .border_color(theme.border)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap_0p5()
                .child(div().text_sm().font_medium().child(label))
                .children(help.map(|help| {
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(tern_ui::look::with_code(help, cx))
                })),
        )
        .child(div().flex_none().child(control))
        .into_any_element()
}

/// What settings call a row layout's item.
fn row_item_label(item: RowItem, t: &Strings) -> &'static str {
    match item {
        RowItem::Title => t.row_item_title,
        RowItem::ProjectIcon => t.row_item_project_icon,
        RowItem::ProjectName => t.row_item_project_name,
        RowItem::Environment => t.row_item_environment,
        RowItem::Branch => t.row_item_branch,
        RowItem::PullRequest => t.row_item_pull_request,
        RowItem::Agents => t.row_item_provider,
        RowItem::Time => t.row_item_time,
        RowItem::Spacer => "",
    }
}

fn line_label(line: Line, t: &Strings) -> &'static str {
    match line {
        Line::Top => t.row_line_top,
        Line::Middle => t.row_line_middle,
        Line::Bottom => t.row_line_bottom,
        Line::Hidden => t.row_line_hidden,
    }
}

pub fn grouping_label(mode: Grouping, t: &Strings) -> &'static str {
    match mode {
        Grouping::Repository => t.grouping_repository,
        Grouping::RepositoryPath => t.grouping_repository_path,
        Grouping::Separate => t.grouping_separate,
    }
}

/// A dropdown of the lines a row layout's `item` can go on.
fn line_picker(
    id: SharedString,
    options: Vec<(Line, SharedString)>,
    current: Line,
    item: RowItem,
) -> AnyElement {
    let label = options
        .iter()
        .find(|(value, _)| *value == current)
        .map(|(_, label)| label.clone())
        .unwrap_or_default();
    Button::new(id)
        .outline()
        .small()
        .label(label)
        .dropdown_caret(true)
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            options.iter().fold(menu, |menu, (line, label)| {
                let line = *line;
                menu.item(
                    PopupMenuItem::new(label.clone())
                        .checked(line == current)
                        .on_click(move |_, _, cx| {
                            prefs::update_sidebar(cx, |sidebar| {
                                sidebar.row_layout.move_item(item, line)
                            })
                        }),
                )
            })
        })
        .into_any_element()
}

/// A segmented control for `options`, as Orca's settings draw a choice of
/// a few: the chosen one filled, the rest muted, calling `choose` with the
/// one the user picks.
fn choices<T: Copy + PartialEq + 'static, const N: usize>(
    id: &'static str,
    options: [(T, &'static str); N],
    current: T,
    choose: fn(T, &mut App),
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    h_flex()
        .p_0p5()
        .gap_0p5()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .bg(theme.background.opacity(0.5))
        .children(
            options
                .into_iter()
                .enumerate()
                .map(|(index, (value, label))| {
                    let chosen = value == current;
                    div()
                        .id((id, index))
                        .px_2p5()
                        .py_0p5()
                        .rounded_sm()
                        .text_xs()
                        .cursor_pointer()
                        .map(|this| {
                            if chosen {
                                this.bg(theme.accent)
                                    .font_medium()
                                    .text_color(theme.accent_foreground)
                            } else {
                                this.text_color(theme.muted_foreground)
                                    .hover(|this| this.text_color(theme.foreground))
                            }
                        })
                        .on_click(move |_, _, cx| {
                            if !chosen {
                                choose(value, cx);
                            }
                        })
                        .child(label)
                }),
        )
        .into_any_element()
}

/// A dropdown of `options`, showing `current`, that calls `choose` with the
/// one the user picks.
fn picker<T: Copy + PartialEq + 'static>(
    id: &'static str,
    options: Vec<(T, SharedString)>,
    current: T,
    choose: fn(T, &mut App),
) -> AnyElement {
    let label = options
        .iter()
        .find(|(value, _)| *value == current)
        .map(|(_, label)| label.clone())
        .unwrap_or_default();
    Button::new(id)
        .outline()
        .small()
        .label(label)
        .dropdown_caret(true)
        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
            options.iter().fold(menu, |menu, (value, label)| {
                let value = *value;
                menu.item(
                    PopupMenuItem::new(label.clone())
                        .checked(value == current)
                        .on_click(move |_, _, cx| choose(value, cx)),
                )
            })
        })
        .into_any_element()
}
