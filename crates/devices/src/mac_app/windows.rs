//! Which windows of other apps the Mac app tab offers to mirror, grouped by
//! their app, and what happens when the mirrored window goes away.

/// A window as the window server lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct AppWindow {
    pub id: u32,
    pub pid: i32,
    /// The app's name.
    pub app: String,
    /// The window's title. Empty for a window without one.
    pub title: String,
    /// The window server's layer. App windows are on layer 0; menus, the
    /// Dock and the like sit above it.
    pub layer: i32,
    /// Whether it shows on the Space the user is on. A window on another
    /// Space, or of an app launched behind the others, can still be
    /// captured.
    pub on_screen: bool,
    /// Its frame in global points, from the top left of the main display.
    pub frame: Frame,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Frame {
    /// The window's size in points.
    pub fn size(&self) -> (f64, f64) {
        (self.width, self.height)
    }
}

impl AppWindow {
    /// The app's name and the window's title, as a title bar shows them.
    pub fn label(&self) -> String {
        if self.title.is_empty() {
            self.app.clone()
        } else {
            format!("{} — {}", self.app, self.title)
        }
    }
}

/// A window narrower or shorter than this is a strip of chrome, such as a
/// status item's window, and is not offered.
pub const MIN_SIDE: f64 = 40.;

/// Processes whose windows are the system's own chrome. Some of them draw on
/// layer 0, as the wallpaper and Control Center's panels do.
const SYSTEM_APPS: &[&str] = &[
    "Window Server",
    "Dock",
    "Control Center",
    "Notification Center",
    "SystemUIServer",
    "WindowManager",
    "Wallpaper",
    "Spotlight",
    "loginwindow",
    "screencaptureui",
];

/// Whether `window` can be mirrored: an app's window, of another process
/// than tern's (`own`), big enough to use. Off the user's Space only a
/// window with a title counts: AppKit keeps untitled helper windows there
/// that show nothing.
pub fn offered(window: &AppWindow, own: i32) -> bool {
    window.layer == 0
        && (window.on_screen || !window.title.is_empty())
        && window.pid != own
        && window.frame.width >= MIN_SIDE
        && window.frame.height >= MIN_SIDE
        && !SYSTEM_APPS.contains(&window.app.as_str())
}

/// One app's windows, as the picker lists them.
#[derive(Debug, Clone, PartialEq)]
pub struct AppGroup {
    pub pid: i32,
    pub app: String,
    /// Front to back.
    pub windows: Vec<AppWindow>,
}

/// The windows tern offers, by app: the apps in the order of their front
/// window, each app's windows front to back. `windows` comes front to back,
/// as the window server lists them.
pub fn group(windows: impl IntoIterator<Item = AppWindow>, own: i32) -> Vec<AppGroup> {
    let mut groups: Vec<AppGroup> = Vec::new();
    for window in windows.into_iter().filter(|window| offered(window, own)) {
        match groups.iter_mut().find(|group| group.pid == window.pid) {
            Some(group) => group.windows.push(window),
            None => groups.push(AppGroup {
                pid: window.pid,
                app: window.app.clone(),
                windows: vec![window],
            }),
        }
    }
    groups
}

/// What became of a mirrored window the window server no longer lists.
#[derive(Debug, Clone, PartialEq)]
pub enum Lost {
    /// Its app quit, or crashed.
    Quit,
    /// It closed, and its app shows another window, front-most first, which
    /// the mirror moves to, as after a document's sheet or a splash screen.
    Next(AppWindow),
    /// It closed, and its app shows no other window.
    Closed,
}

/// What became of the mirrored window of the app with `pid`, with `running`
/// whether that app still runs and `windows` every window on screen, front
/// to back.
pub fn lost(pid: i32, running: bool, windows: &[AppWindow], own: i32) -> Lost {
    if !running {
        return Lost::Quit;
    }
    windows
        .iter()
        .find(|window| window.pid == pid && offered(window, own))
        .map_or(Lost::Closed, |window| Lost::Next(window.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN: i32 = 1;

    fn window(id: u32, pid: i32, app: &str, title: &str) -> AppWindow {
        AppWindow {
            id,
            pid,
            app: app.into(),
            title: title.into(),
            layer: 0,
            on_screen: true,
            frame: Frame {
                x: 0.,
                y: 0.,
                width: 800.,
                height: 600.,
            },
        }
    }

    #[test]
    fn the_picker_offers_other_apps_windows_only() {
        let menu = AppWindow {
            layer: 25,
            ..window(1, 10, "TextEdit", "")
        };
        let strip = AppWindow {
            frame: Frame {
                width: 300.,
                height: 24.,
                ..Frame::default()
            },
            ..window(2, 10, "TextEdit", "")
        };
        let ours = window(3, OWN, "tern", "tern");
        let wallpaper = window(4, 20, "Wallpaper", "");
        let helper = AppWindow {
            on_screen: false,
            ..window(5, 10, "TextEdit", "")
        };
        for skipped in [&menu, &strip, &ours, &wallpaper, &helper] {
            assert!(!offered(skipped, OWN), "{skipped:?}");
        }
        let document = window(6, 10, "TextEdit", "Untitled");
        let elsewhere = AppWindow {
            on_screen: false,
            ..window(7, 10, "TextEdit", "Notes")
        };
        let untitled = window(8, 20, "Calculator", "");
        for listed in [&document, &elsewhere, &untitled] {
            assert!(offered(listed, OWN), "{listed:?}");
        }
    }

    #[test]
    fn windows_are_grouped_by_app_in_the_order_their_front_window_is() {
        let groups = group(
            [
                window(1, 10, "TextEdit", "Notes"),
                window(2, 20, "Calculator", "Calculator"),
                window(3, 10, "TextEdit", "Todo"),
                window(4, OWN, "tern", ""),
            ],
            OWN,
        );
        let listed: Vec<(&str, Vec<u32>)> = groups
            .iter()
            .map(|group| {
                (
                    group.app.as_str(),
                    group.windows.iter().map(|window| window.id).collect(),
                )
            })
            .collect();
        assert_eq!(listed, [("TextEdit", vec![1, 3]), ("Calculator", vec![2])]);
    }

    #[test]
    fn a_lost_window_follows_its_app_or_says_it_quit() {
        let others = [
            window(7, 20, "Calculator", "Calculator"),
            AppWindow {
                layer: 3,
                ..window(8, 10, "Sample", "")
            },
            window(9, 10, "Sample", "Document"),
        ];
        assert_eq!(lost(10, false, &others, OWN), Lost::Quit);
        assert_eq!(lost(10, true, &others, OWN), Lost::Next(others[2].clone()));
        assert_eq!(lost(30, true, &others, OWN), Lost::Closed);
    }

    #[test]
    fn a_window_without_a_title_is_named_by_its_app() {
        assert_eq!(window(1, 10, "Calculator", "").label(), "Calculator");
        assert_eq!(
            window(1, 10, "TextEdit", "Notes").label(),
            "TextEdit — Notes"
        );
    }
}
