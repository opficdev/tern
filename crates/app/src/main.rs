mod assets;
mod backend;
mod changes_panel;
mod claude_accounts;
mod command_output;
#[cfg(target_os = "macos")]
mod device_art;
mod device_list;
mod device_panel;
mod device_setup;
#[cfg(target_os = "macos")]
mod device_stream;
#[cfg(target_os = "macos")]
mod device_video;
mod docker;
mod docker_panel;
mod file_panel;
mod git_cli;
mod keymap;
mod l10n;
mod local_server;
mod look;
#[cfg(all(target_os = "macos", debug_assertions))]
mod mac_app;
#[cfg(all(target_os = "macos", debug_assertions))]
mod mac_app_panel;
mod mutes;
mod notifications;
mod perf;
mod place;
#[cfg(target_os = "macos")]
mod pop_out;
mod prefs;
mod provider_settings;
mod pull_request_panel;
mod saved;
mod scheduled_tasks;
mod search_panel;
mod settings_page;
mod surfaces;
mod terminal_view;
mod theme;
mod thread_view;
#[cfg(target_os = "macos")]
mod user_notifications;
mod window_state;
mod workspace;
mod xcode;

use gpui_kit::*;
use tern_client::Endpoint;
use tern_client::file_links::OpenWith;

use crate::prefs::{Appearance, Language, Prefs};
use crate::workspace::Workspace;

gpui_kit::actions!(
    tern,
    [
        /// Ends the app.
        Quit,
        /// Shows the settings in place of the workspace.
        OpenSettings,
        /// Leaves the settings for the workspace.
        CloseSettings,
        /// Shows the scheduled tasks in the settings.
        OpenScheduledTasks,
        /// Opens the form for a new scheduled task.
        NewScheduledTask,
        /// Leaves the archive for the view it replaced.
        CloseArchive,
        /// Opens a new thread in the project on screen.
        NewThread,
        /// Opens the connect form to pair with one more server.
        AddServer,
        /// Moves focus to the thread search.
        FindThread,
        /// Opens the thread listed above the one on screen.
        PreviousThread,
        /// Opens the thread listed below the one on screen.
        NextThread,
        /// Hides or shows the sidebar.
        ToggleSidebar,
        /// Shows what the thread's runs changed beside it, or hides it.
        ToggleChanges,
        /// Floats the screen the thread shows, such as its device, over the
        /// conversation.
        FloatScreen,
        /// Searches the text of the files in the thread's folder beside it,
        /// or hides the search.
        ToggleProjectSearch,
        /// Shows the thread's pull request beside it, or hides it.
        TogglePullRequest,
        /// Shows the containers of the Docker engine on this Mac beside the
        /// thread, or hides them.
        ToggleDocker,
        /// Shows the server's devices beside the thread, or hides them. A
        /// server whose devices are not set up opens the setup first.
        ToggleDevices,
        /// Opens the setup of the server's devices.
        SetUpDevices,
        /// Shows the stashes of the thread's folder beside it, or hides them.
        ToggleSourceControl,
        /// Shows the terminals of the thread on screen under the
        /// conversation, starting one if it has none, or puts them away.
        ToggleTerminal,
        /// Starts another terminal in the thread on screen.
        NewTerminal,
        /// Ends the terminal on screen.
        CloseTerminal,
        /// Shows the thread's next terminal.
        NextTerminal,
        /// Shows the thread's previous terminal.
        PreviousTerminal,
        /// Asks for a message, then stashes the thread's working changes.
        StashChanges,
        /// Copies the number of the thread's pull request.
        CopyPullRequestNumber,
        /// Checks a pull request out and opens a new thread on it.
        OpenPullRequestInNewThread,
        /// Pins the thread on screen, or unpins it.
        TogglePin,
        /// Asks the server for a title that fits the thread on screen.
        RegenerateTitle,
        /// Settles the thread on screen and opens the next, or unsettles it.
        ToggleSettle,
        /// Opens the thread listed first in the sidebar.
        JumpToThread1,
        /// Opens the thread listed second in the sidebar.
        JumpToThread2,
        /// Opens the thread listed third in the sidebar.
        JumpToThread3,
        /// Opens the thread listed fourth in the sidebar.
        JumpToThread4,
        /// Opens the thread listed fifth in the sidebar.
        JumpToThread5,
        /// Opens the thread listed sixth in the sidebar.
        JumpToThread6,
        /// Opens the thread listed seventh in the sidebar.
        JumpToThread7,
        /// Opens the thread listed eighth in the sidebar.
        JumpToThread8,
        /// Opens the thread listed ninth in the sidebar.
        JumpToThread9,
        /// Sends the next queued message into the run under way.
        SteerQueued,
        /// Undoes the latest settle, snooze, unpin or archive.
        UndoThreadAction,
        /// Opens the model picker of the thread on screen, or closes it.
        ToggleModelPicker,
        /// Opens the permissions picker of the thread on screen, or closes it.
        ToggleModePicker,
        /// Opens the workspace picker of the new thread on screen, or closes it.
        ToggleWorkspacePicker,
        /// Opens the branch picker of the new thread on screen, or closes it.
        ToggleBranchPicker,
        /// Starts the new thread on screen in the worktree of the project's latest thread.
        UsePreviousWorktree,
        /// Turns the server's guesses at the next prompt on or off.
        ToggleSuggestions,
        /// Sends what the composer holds the other way during a run: queued
        /// when the setting steers, a steer when it queues.
        SendAlternate,
        /// Opens files named in the conversation in tern's viewer.
        OpenFilesInTern,
        /// Opens files named in the conversation in the app macOS picks.
        OpenFilesWithDefaultApp,
        /// Shows files named in the conversation in Finder.
        OpenFilesInFinder,
        /// Opens files named in the conversation in the default browser.
        OpenFilesInBrowser,
        /// Draws tern light or dark as macOS is set.
        AppearanceSystem,
        /// Draws tern light.
        AppearanceLight,
        /// Draws tern dark.
        AppearanceDark,
        /// Shows tern in the language macOS prefers.
        LanguageSystem,
        /// Shows tern in English.
        LanguageEnglish,
        /// Shows tern in Korean.
        LanguageKorean,
        /// Turns notifications of threads that finish or need the user on or off.
        ToggleNotifications,
        /// Shows or hides the status bar with the providers' usage limits.
        ToggleStatusBar,
        /// Opens the command palette, or closes it.
        ToggleCommandPalette,
        /// Opens the picker of the files of the thread on screen, or closes it.
        ToggleFilePicker,
        /// Shows the file highlighted in the file picker in Finder.
        RevealPickedFile,
    ]
);

/// The servers to connect to: those tern paired with, and for development
/// one named in the environment, which goes first, shows first and is not
/// saved.
fn servers() -> saved::Saved {
    let from_env = || {
        Some(Endpoint {
            origin: std::env::var("TERN_SERVER").ok()?,
            bearer_token: std::env::var("TERN_TOKEN").ok()?,
        })
    };
    let mut saved = saved::load();
    if let Some(endpoint) = from_env() {
        saved
            .endpoints
            .retain(|saved| saved.origin != endpoint.origin);
        saved.active = Some(endpoint.origin.clone());
        saved.endpoints.insert(0, endpoint);
    }
    saved
}

/// The menu bar, with the settings it shows checked as they are now.
pub(crate) fn set_menus(cx: &mut App) {
    let Prefs {
        open_files_with: open_with,
        appearance,
        language,
        notifications,
        status_bar,
        ..
    } = prefs::get(cx);
    let t = l10n::t(cx);
    let look =
        |label: &'static str, action: Box<dyn Action>, choice: Appearance| MenuItem::Action {
            name: label.into(),
            action,
            os_action: None,
            checked: appearance == choice,
            disabled: false,
        };
    let speak = |label: &'static str, action: Box<dyn Action>, choice: Language| MenuItem::Action {
        name: label.into(),
        action,
        os_action: None,
        checked: language == choice,
        disabled: false,
    };
    // Unknown until the server sends its settings.
    let suggestions = cx
        .try_global::<workspace::ServerSettingsShown>()
        .and_then(|shown| shown.0.as_ref())
        .map(|settings| settings.prompt_suggestions_enabled);
    let choice =
        |label: &'static str, action: Box<dyn Action>, choice: OpenWith| MenuItem::Action {
            name: label.into(),
            action,
            os_action: None,
            checked: open_with == choice,
            disabled: false,
        };
    cx.set_menus([
        Menu::new("tern").items([
            MenuItem::action(t.menu_settings, OpenSettings),
            MenuItem::separator(),
            MenuItem::action(t.menu_quit, Quit),
        ]),
        Menu::new(t.menu_file).items([
            MenuItem::action(t.menu_new_thread, NewThread),
            MenuItem::separator(),
            MenuItem::action(t.menu_add_server, AddServer),
        ]),
        Menu::new(t.menu_edit).items([
            MenuItem::action(t.undo_thread_action, UndoThreadAction),
            MenuItem::separator(),
            MenuItem::action(t.menu_find_thread, FindThread),
            MenuItem::action(t.menu_find_in_project, ToggleProjectSearch),
        ]),
        Menu::new(t.menu_view).items([
            MenuItem::action(t.menu_command_palette, ToggleCommandPalette),
            MenuItem::separator(),
            MenuItem::action(t.toggle_sidebar, ToggleSidebar),
            MenuItem::action(t.changes, ToggleChanges),
            MenuItem::action(t.pull_request, TogglePullRequest),
            MenuItem::action(t.source_control, ToggleSourceControl),
            MenuItem::action(t.docker, ToggleDocker),
            MenuItem::action(t.devices.menu, ToggleDevices),
            MenuItem::action(t.terminal, ToggleTerminal),
            MenuItem::Action {
                name: t.show_status_bar.into(),
                action: Box::new(ToggleStatusBar),
                os_action: None,
                checked: status_bar,
                disabled: false,
            },
            MenuItem::separator(),
            MenuItem::submenu(Menu::new(t.menu_appearance).items([
                look(
                    t.appearance_system,
                    Box::new(AppearanceSystem),
                    Appearance::System,
                ),
                look(
                    t.appearance_light,
                    Box::new(AppearanceLight),
                    Appearance::Light,
                ),
                look(
                    t.appearance_dark,
                    Box::new(AppearanceDark),
                    Appearance::Dark,
                ),
            ])),
            // Each language goes by its own name, so it reads in any language.
            MenuItem::submenu(Menu::new(t.menu_language).items([
                speak(
                    t.language_system,
                    Box::new(LanguageSystem),
                    Language::System,
                ),
                speak("English", Box::new(LanguageEnglish), Language::English),
                speak("한국어", Box::new(LanguageKorean), Language::Korean),
            ])),
            MenuItem::submenu(Menu::new(t.menu_open_files).items([
                choice(t.open_in_tern, Box::new(OpenFilesInTern), OpenWith::Tern),
                choice(
                    t.open_with_their_app,
                    Box::new(OpenFilesWithDefaultApp),
                    OpenWith::DefaultApp,
                ),
                choice(
                    t.open_in_finder,
                    Box::new(OpenFilesInFinder),
                    OpenWith::Finder,
                ),
                choice(
                    t.open_in_browser,
                    Box::new(OpenFilesInBrowser),
                    OpenWith::Browser,
                ),
            ])),
            MenuItem::separator(),
            MenuItem::Action {
                name: t.notify_menu.into(),
                action: Box::new(ToggleNotifications),
                os_action: None,
                checked: notifications,
                disabled: false,
            },
        ]),
        Menu::new(t.menu_go).items([
            MenuItem::action(t.previous_thread, PreviousThread),
            MenuItem::action(t.next_thread, NextThread),
            MenuItem::separator(),
            MenuItem::action(t.menu_go_to_file, ToggleFilePicker),
        ]),
        Menu::new(t.menu_thread).items([
            MenuItem::action(t.pin_or_unpin, TogglePin),
            MenuItem::action(t.settle_or_unsettle, ToggleSettle),
            MenuItem::action(t.regenerate_title, RegenerateTitle),
            MenuItem::action(t.send_next_queued, SteerQueued),
            MenuItem::separator(),
            MenuItem::action(t.choose_model, ToggleModelPicker),
            MenuItem::action(t.choose_permissions, ToggleModePicker),
            MenuItem::action(t.choose_workspace, ToggleWorkspacePicker),
            MenuItem::action(t.choose_branch, ToggleBranchPicker),
            MenuItem::action(t.use_previous_worktree, UsePreviousWorktree),
            MenuItem::separator(),
            MenuItem::action(t.checkout_pull_request, OpenPullRequestInNewThread),
            MenuItem::action(t.copy_pull_request_number, CopyPullRequestNumber),
            MenuItem::separator(),
            MenuItem::Action {
                name: t.suggest_next_prompt.into(),
                action: Box::new(ToggleSuggestions),
                os_action: None,
                checked: suggestions == Some(true),
                disabled: suggestions.is_none(),
            },
        ]),
    ]);
}

/// The window with the workspace in it, where the settings open.
struct MainWindow(AnyWindowHandle);

impl Global for MainWindow {}

/// Shows the settings in the main window, unless they are already shown.
fn open_settings(cx: &mut App) {
    let (Some(MainWindow(window)), Some(workspace::Links(workspace))) = (
        cx.try_global::<MainWindow>(),
        cx.try_global::<workspace::Links>(),
    ) else {
        return;
    };
    let (window, workspace) = (*window, workspace.clone());
    let _ = window.update(cx, |_, window, cx| {
        workspace.update(cx, |workspace, cx| workspace.open_settings(window, cx))
    });
}

/// Shows the scheduled tasks in the settings, with the form for a new one
/// when `new` says so.
fn open_scheduled_tasks(new: bool, cx: &mut App) {
    let (Some(MainWindow(window)), Some(workspace::Links(workspace))) = (
        cx.try_global::<MainWindow>(),
        cx.try_global::<workspace::Links>(),
    ) else {
        return;
    };
    let (window, workspace) = (*window, workspace.clone());
    let _ = window.update(cx, |_, window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.open_scheduled_tasks(new, window, cx)
        })
    });
}

/// Brings tern forward on the thread a clicked notification is about.
fn open_clicked(identifier: String, cx: &mut App) {
    cx.activate(true);
    if let Some(window) = cx.windows().first() {
        let _ = window.update(cx, |_, window, _| window.activate_window());
    }
    if let Some(workspace::Links(workspace)) = cx.try_global::<workspace::Links>() {
        let workspace = workspace.clone();
        let _ = workspace.update(cx, |workspace, cx| workspace.open_notified(&identifier, cx));
    }
}

fn main() {
    perf::init();
    gpui_kit::application()
        .with_assets(crate::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.on_action(|_: &Quit, cx| cx.quit());
            // Heard wherever focus is. Deferred, because a shortcut runs while
            // its window is borrowed, and the settings open in that window.
            cx.on_action(|_: &OpenSettings, cx| cx.defer(open_settings));
            cx.on_action(|_: &OpenScheduledTasks, cx| {
                cx.defer(|cx| open_scheduled_tasks(false, cx))
            });
            cx.on_action(|_: &NewScheduledTask, cx| cx.defer(|cx| open_scheduled_tasks(true, cx)));
            cx.set_global(prefs::load());
            terminal_view::init(cx);
            thread_view::init(cx);
            workspace::model_picker::init(cx);
            keymap::apply(cx);
            cx.set_global(mutes::load());
            cx.set_global(l10n::SystemLocale(l10n::system_locale()));
            let choose = |choice: OpenWith| {
                move |cx: &mut App| {
                    prefs::set_open_files_with(choice, cx);
                    set_menus(cx);
                }
            };
            let tern = choose(OpenWith::Tern);
            cx.on_action(move |_: &OpenFilesInTern, cx| tern(cx));
            let default_app = choose(OpenWith::DefaultApp);
            cx.on_action(move |_: &OpenFilesWithDefaultApp, cx| default_app(cx));
            let finder = choose(OpenWith::Finder);
            cx.on_action(move |_: &OpenFilesInFinder, cx| finder(cx));
            let browser = choose(OpenWith::Browser);
            cx.on_action(move |_: &OpenFilesInBrowser, cx| browser(cx));
            let look = |choice: Appearance| {
                move |cx: &mut App| {
                    prefs::set_appearance(choice, cx);
                    set_menus(cx);
                }
            };
            let system = look(Appearance::System);
            cx.on_action(move |_: &AppearanceSystem, cx| system(cx));
            let light = look(Appearance::Light);
            cx.on_action(move |_: &AppearanceLight, cx| light(cx));
            let dark = look(Appearance::Dark);
            cx.on_action(move |_: &AppearanceDark, cx| dark(cx));
            // The windows redraw in the new language as they see the setting change.
            let speak = |choice: Language| {
                move |cx: &mut App| {
                    prefs::set_language(choice, cx);
                    set_menus(cx);
                }
            };
            let system_language = speak(Language::System);
            cx.on_action(move |_: &LanguageSystem, cx| system_language(cx));
            let english = speak(Language::English);
            cx.on_action(move |_: &LanguageEnglish, cx| english(cx));
            let korean = speak(Language::Korean);
            cx.on_action(move |_: &LanguageKorean, cx| korean(cx));
            cx.on_action(|_: &ToggleNotifications, cx| {
                prefs::set_notifications(!prefs::get(cx).notifications, cx);
                set_menus(cx);
            });
            cx.on_action(|_: &ToggleStatusBar, cx| {
                prefs::set_status_bar(!prefs::get(cx).status_bar, cx);
                set_menus(cx);
            });
            // Set while the app launches, so the click that launched it is heard.
            if let Some(mut clicks) = notifications::start() {
                cx.spawn(async move |cx| {
                    while let Some(identifier) = clicks.recv().await {
                        cx.update(|cx| open_clicked(identifier, cx));
                    }
                })
                .detach();
            }
            set_menus(cx);
            // The server tern started stops with it, unless the user keeps it.
            cx.on_app_quit(|cx| {
                workspace::finish_local_server(cx);
                async {}
            })
            .detach();
            // Closing the main window ends the app, as on other desktop
            // clients, along with a screen opened in a window of its own.
            cx.on_window_closed(|cx, _| {
                let main_open = cx
                    .try_global::<MainWindow>()
                    .is_none_or(|MainWindow(main)| {
                        cx.windows()
                            .iter()
                            .any(|window| window.window_id() == main.window_id())
                    });
                if cx.windows().is_empty() || !main_open {
                    cx.quit();
                }
            })
            .detach();

            let fallback = Bounds::centered(None, size(px(1200.), px(800.)), cx);
            // Opens as it was left, full screen, maximized or windowed.
            let (window_bounds, display_id) = window_state::restore(fallback, cx);
            // The app draws its own top bar beside the traffic lights.
            let (x, y) = workspace::TRAFFIC_LIGHT_POSITION;
            let options = WindowOptions {
                window_bounds: Some(window_bounds),
                display_id,
                // The traffic lights sit centered in the taller top bar.
                titlebar: Some(TitlebarOptions {
                    traffic_light_position: Some(point(px(x), px(y))),
                    ..gpui_kit::component::TitleBar::title_bar_options()
                }),
                ..gpui_kit::component::TitleBar::window_options()
            };
            let servers = servers();
            let (main_window, _) = gpui_kit::open_window(options, cx, |window, cx| {
                prefs::apply_appearance(Some(window), cx);
                // Follows macOS when it turns light or dark, if set to.
                window
                    .observe_window_appearance(|window, cx| {
                        if prefs::get(cx).appearance == Appearance::System {
                            prefs::apply_appearance(Some(window), cx);
                        }
                    })
                    .detach();
                let workspace = cx.new(|cx| Workspace::new(servers, window, cx));
                workspace.update(cx, |_, cx| window_state::track(window, cx));
                cx.set_global(workspace::Links(workspace.downgrade()));
                workspace
            })
            .expect("failed to open the main window");
            cx.set_global(MainWindow(main_window));
            cx.activate(true);
        });
}
