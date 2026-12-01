//! Tells the user through macOS notifications when a thread finishes or
//! needs them, while tern is not the window they work in.
//!
//! [`tern_client::notifications`] decides when. This module shows what it
//! decided, and does nothing off macOS.

use gpui_kit::App;
use tern_client::notifications::{Alert, AlertKind};
use tern_client::servers::{ServerKey, ServerThread};

use crate::prefs;
use tern_ui::l10n::{self, Strings};

fn title(kind: AlertKind, t: &Strings) -> &'static str {
    match kind {
        AlertKind::Completed => t.thread_completed,
        AlertKind::Approval => t.approval_needed,
        AlertKind::Input => t.input_needed,
        AlertKind::Failed => t.thread_failed,
    }
}

/// Shows `alerts` about threads of `server`, unless tern is the active
/// window or the user turned notifications off, leaving out the threads the
/// user muted.
pub fn show(server: &ServerKey, alerts: &[Alert], window_active: bool, cx: &App) {
    if window_active || alerts.is_empty() || !prefs::get(cx).notifications {
        return;
    }
    let t = l10n::t(cx);
    for alert in alerts {
        // Named by server too, since thread ids repeat across servers.
        let thread = ServerThread::new(server.clone(), alert.thread.clone());
        if crate::mutes::is_muted(&thread, cx) {
            continue;
        }
        deliver(&thread.key(), title(alert.kind, t), &alert.body);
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
/// those clicked, which [`ServerThread::from_key`] reads. `None` where
/// notifications cannot show.
pub fn start() -> Option<tokio::sync::mpsc::UnboundedReceiver<String>> {
    #[cfg(target_os = "macos")]
    return crate::user_notifications::start();
    #[cfg(not(target_os = "macos"))]
    None
}
