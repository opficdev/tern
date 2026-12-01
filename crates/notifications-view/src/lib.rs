//! Notifications' views: the macOS notifications that tell the user a thread
//! finished or needs them (`notify`), the threads the user muted (`mutes`),
//! and the setting the app keeps in step (`prefs`).

pub mod mutes;
pub mod notify;
pub mod prefs;
#[cfg(target_os = "macos")]
mod user_notifications;
