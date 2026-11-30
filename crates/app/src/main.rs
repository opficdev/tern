mod backend;
mod device_panel;
#[cfg(target_os = "macos")]
mod device_stream;
#[cfg(target_os = "macos")]
mod device_video;
mod file_panel;
mod prefs;
mod saved;
mod thread_view;
mod workspace;

use gpui_kit::*;
use tern_client::Endpoint;
use tern_client::file_links::OpenWith;

use crate::prefs::{Appearance, Prefs};
use crate::workspace::Workspace;

gpui_kit::actions!(
    tern,
    [
        /// Ends the app.
        Quit,
        /// Opens a new thread in the project on screen.
        NewThread,
        /// Moves focus to the thread search.
        FindThread,
        /// Opens the thread listed above the one on screen.
        PreviousThread,
        /// Opens the thread listed below the one on screen.
        NextThread,
        /// Hides or shows the sidebar.
        ToggleSidebar,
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
        /// Turns the server's guesses at the next prompt on or off.
        ToggleSuggestions,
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
    ]
);

/// The server to connect to: one named in the environment, for development,
/// else the one tern paired with last.
fn endpoint() -> Option<Endpoint> {
    let from_env = || {
        Some(Endpoint {
            origin: std::env::var("TERN_SERVER").ok()?,
            bearer_token: std::env::var("TERN_TOKEN").ok()?,
        })
    };
    from_env().or_else(saved::load)
}

/// The menu bar, with the settings it shows checked as they are now.
pub(crate) fn set_menus(cx: &mut App) {
    let Prefs {
        open_files_with: open_with,
        appearance,
    } = prefs::get(cx);
    let look =
        |label: &'static str, action: Box<dyn Action>, choice: Appearance| MenuItem::Action {
            name: label.into(),
            action,
            os_action: None,
            checked: appearance == choice,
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
        Menu::new("tern").items([MenuItem::action("Quit tern", Quit)]),
        Menu::new("File").items([MenuItem::action("New Thread", NewThread)]),
        Menu::new("Edit").items([MenuItem::action("Find Thread", FindThread)]),
        Menu::new("View").items([
            MenuItem::action("Toggle Sidebar", ToggleSidebar),
            MenuItem::separator(),
            MenuItem::submenu(Menu::new("Appearance").items([
                look("System", Box::new(AppearanceSystem), Appearance::System),
                look("Light", Box::new(AppearanceLight), Appearance::Light),
                look("Dark", Box::new(AppearanceDark), Appearance::Dark),
            ])),
            MenuItem::submenu(Menu::new("Open Files").items([
                choice("In tern", Box::new(OpenFilesInTern), OpenWith::Tern),
                choice(
                    "With Their App",
                    Box::new(OpenFilesWithDefaultApp),
                    OpenWith::DefaultApp,
                ),
                choice("In Finder", Box::new(OpenFilesInFinder), OpenWith::Finder),
                choice(
                    "In Browser",
                    Box::new(OpenFilesInBrowser),
                    OpenWith::Browser,
                ),
            ])),
        ]),
        Menu::new("Go").items([
            MenuItem::action("Previous Thread", PreviousThread),
            MenuItem::action("Next Thread", NextThread),
        ]),
        Menu::new("Thread").items([
            MenuItem::action("Pin or Unpin", TogglePin),
            MenuItem::action("Settle or Unsettle", ToggleSettle),
            MenuItem::action("Regenerate Title", RegenerateTitle),
            MenuItem::action("Send Next Queued Message Now", SteerQueued),
            MenuItem::separator(),
            MenuItem::Action {
                name: "Suggest Next Prompt".into(),
                action: Box::new(ToggleSuggestions),
                os_action: None,
                checked: suggestions == Some(true),
                disabled: suggestions.is_none(),
            },
        ]),
    ]);
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.bind_keys([
                KeyBinding::new("cmd-q", Quit, None),
                KeyBinding::new("cmd-n", NewThread, None),
                KeyBinding::new("cmd-f", FindThread, None),
                KeyBinding::new("cmd-shift-[", PreviousThread, None),
                KeyBinding::new("cmd-shift-]", NextThread, None),
                KeyBinding::new("cmd-b", ToggleSidebar, None),
                KeyBinding::new("cmd-shift-p", TogglePin, None),
                KeyBinding::new("cmd-shift-s", ToggleSettle, None),
                KeyBinding::new("cmd-1", JumpToThread1, None),
                KeyBinding::new("cmd-2", JumpToThread2, None),
                KeyBinding::new("cmd-3", JumpToThread3, None),
                KeyBinding::new("cmd-4", JumpToThread4, None),
                KeyBinding::new("cmd-5", JumpToThread5, None),
                KeyBinding::new("cmd-6", JumpToThread6, None),
                KeyBinding::new("cmd-7", JumpToThread7, None),
                KeyBinding::new("cmd-8", JumpToThread8, None),
                KeyBinding::new("cmd-9", JumpToThread9, None),
                KeyBinding::new("cmd-shift-enter", SteerQueued, None),
            ]);
            cx.set_global(prefs::load());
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
            set_menus(cx);
            // Closing the only window ends the app, as on other desktop clients.
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let bounds = Bounds::centered(None, size(px(1200.), px(800.)), cx);
            // The app draws its own top bar beside the traffic lights.
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..gpui_kit::component::TitleBar::window_options()
            };
            let endpoint = endpoint();
            gpui_kit::open_window(options, cx, |window, cx| {
                prefs::apply_appearance(Some(window), cx);
                // Follows macOS when it turns light or dark, if set to.
                window
                    .observe_window_appearance(|window, cx| {
                        if prefs::get(cx).appearance == Appearance::System {
                            prefs::apply_appearance(Some(window), cx);
                        }
                    })
                    .detach();
                let workspace = cx.new(|cx| Workspace::new(endpoint, window, cx));
                cx.set_global(workspace::Links(workspace.downgrade()));
                workspace
            })
            .expect("failed to open the main window");
            cx.activate(true);
        });
}
