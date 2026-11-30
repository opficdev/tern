mod backend;
mod saved;
mod thread_view;
mod workspace;

use gpui_kit::*;
use tern_client::Endpoint;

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
        /// Sends the next queued message into the run under way.
        SteerQueued,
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
                KeyBinding::new("cmd-shift-enter", SteerQueued, None),
            ]);
            cx.set_menus([
                Menu::new("tern").items([MenuItem::action("Quit tern", Quit)]),
                Menu::new("File").items([MenuItem::action("New Thread", NewThread)]),
                Menu::new("Edit").items([MenuItem::action("Find Thread", FindThread)]),
                Menu::new("View").items([MenuItem::action("Toggle Sidebar", ToggleSidebar)]),
                Menu::new("Go").items([
                    MenuItem::action("Previous Thread", PreviousThread),
                    MenuItem::action("Next Thread", NextThread),
                ]),
                Menu::new("Thread").items([
                    MenuItem::action("Pin or Unpin", TogglePin),
                    MenuItem::action("Send Next Queued Message Now", SteerQueued),
                ]),
            ]);
            // Closing the only window ends the app, as on other desktop clients.
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let bounds = Bounds::centered(None, size(px(1200.), px(800.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("tern".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let endpoint = endpoint();
            gpui_kit::open_window(options, cx, |window, cx| {
                cx.new(|cx| Workspace::new(endpoint, window, cx))
            })
            .expect("failed to open the main window");
            cx.activate(true);
        });
}
