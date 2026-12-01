//! The setting notifications read. The app keeps it in step with its own
//! settings.

use gpui_kit::{App, Global};

/// The notification settings as the app last set them.
#[derive(Clone)]
pub struct Prefs {
    /// Whether macOS notifications say when a thread finishes or needs the
    /// user.
    pub notifications: bool,
}

impl Global for Prefs {}

pub fn get(cx: &App) -> Prefs {
    cx.global::<Prefs>().clone()
}
