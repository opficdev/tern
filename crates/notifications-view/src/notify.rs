//! Tells the user through macOS notifications when a thread finishes or
//! needs them, while tern is not the window they work in.
//!
//! [`tern_notifications`] decides when. This module shows what it
//! decided, and does nothing off macOS.

use gpui_kit::App;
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

/// Shows `alerts`, unless tern is the active window or the user turned
/// notifications off, leaving out the threads the user muted. `key` names a
/// thread by its server too, since thread ids repeat across servers.
pub fn show(alerts: &[Alert], key: impl Fn(&ThreadId) -> String, window_active: bool, cx: &App) {
    if window_active || alerts.is_empty() || !prefs::get(cx).notifications {
        return;
    }
    let t = text::t(cx);
    for alert in alerts {
        let key = key(&alert.thread);
        if mutes::is_muted(&key, cx) {
            continue;
        }
        deliver(&key, title(alert.kind, t), &alert.body);
    }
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
