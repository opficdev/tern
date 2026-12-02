//! Tells the user when a thread finishes or needs them: with a sound, as
//! the mode says, and with a macOS notification while tern is not the window
//! they work in.
//!
//! [`tern_notifications`] decides when. This module shows what it
//! decided, and does nothing off macOS.

use gpui_kit::App;
use tern_notifications::mode::Sound;
use tern_notifications::{Alert, AlertKind};
use tern_protocol::ids::ThreadId;

use crate::text::{self, Text};
use crate::{mutes, prefs};

fn title(kind: AlertKind, t: &Text) -> &'static str {
    match kind {
        AlertKind::Completed => t.thread_completed,
        AlertKind::Approval => t.approval_needed,
        AlertKind::Input => t.input_needed,
        AlertKind::Limited => t.usage_limit_reached,
        AlertKind::Failed => t.thread_failed,
    }
}

/// Tells of `alerts` as the notification mode says, leaving out the
/// threads the user muted: a sound for each, even while tern is the active
/// window as upstream's, and a notification unless tern is the active
/// window. `key` names a thread by its server too, since thread ids repeat
/// across servers.
pub fn show(alerts: &[Alert], key: impl Fn(&ThreadId) -> String, window_active: bool, cx: &App) {
    let mode = prefs::get(cx).mode;
    let t = text::t(cx);
    for alert in alerts {
        let key = key(&alert.thread);
        if mutes::is_muted(&key, cx) {
            continue;
        }
        if mode.has_sound() {
            play(Sound::of(alert.kind));
        }
        if mode.has_notifications() && !window_active {
            deliver(&key, title(alert.kind, t), &alert.body);
        }
    }
}

#[cfg(target_os = "macos")]
fn play(sound: Sound) {
    crate::sound::play(sound);
}

#[cfg(not(target_os = "macos"))]
fn play(_sound: Sound) {}

/// Asks whether tern may show notifications, as picking a mode that shows
/// them does. The answer is `false` when the user declined, then or since.
/// `None` where tern cannot show notifications at all: off macOS, or outside
/// an app bundle.
pub fn request_permission() -> Option<tokio::sync::oneshot::Receiver<bool>> {
    #[cfg(target_os = "macos")]
    return crate::user_notifications::request();
    #[cfg(not(target_os = "macos"))]
    None
}

#[cfg(target_os = "macos")]
fn deliver(identifier: &str, title: &str, body: &str) {
    crate::user_notifications::show(identifier, title, body);
}

#[cfg(not(target_os = "macos"))]
fn deliver(_identifier: &str, _title: &str, _body: &str) {}

/// Takes the notifications shown out of Notification Center.
pub fn clear() {
    #[cfg(target_os = "macos")]
    crate::user_notifications::clear();
}

/// Starts hearing of clicks on notifications, and returns the identifiers of
/// those clicked, the keys [`show`] named them by. `None` where
/// notifications cannot show.
pub fn start() -> Option<tokio::sync::mpsc::UnboundedReceiver<String>> {
    #[cfg(target_os = "macos")]
    return crate::user_notifications::start();
    #[cfg(not(target_os = "macos"))]
    None
}
