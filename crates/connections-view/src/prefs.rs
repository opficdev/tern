//! The settings the servers views read and change. The app keeps them in
//! step with its own settings and saves what the views change.

use std::collections::BTreeSet;

use gpui_kit::{App, Global};

/// The server settings as the app last set them, and how to save a change.
#[derive(Clone)]
pub struct Prefs {
    /// The `t3` CLI the user chose; `None` finds it.
    pub t3_cli: Option<String>,
    /// Whether tern pairs with this Mac's server on its own.
    pub local_auto_connect: bool,
    /// Whether tern starts a server when none runs; `None` asks first.
    pub local_auto_start: Option<bool>,
    /// Whether the server tern started keeps running after tern quits.
    pub local_keep_running: bool,
    /// The port the server tern started took last.
    pub local_port: Option<u16>,
    /// Whether tern connects to this Mac's server through `tern-server`.
    pub via_tern_server: bool,
    /// Whether tern runs its own server on a copy of this Mac's server's data
    /// in place of that server.
    pub own_server: bool,
    /// The Node the user chose to run tern's own server; `None` finds it.
    pub node_path: Option<String>,
    /// The origins of this Mac's servers the user removed.
    pub dismissed_local: BTreeSet<String>,
    /// Saves a change to `t3_cli`.
    pub save_t3_cli: fn(Option<String>, &mut App),
    /// Saves a change to `local_auto_start`.
    pub save_local_auto_start: fn(bool, &mut App),
    /// Saves a change to `local_port`.
    pub save_local_port: fn(u16, &mut App),
    /// Saves whether the server at an origin is in `dismissed_local`.
    pub save_local_dismissed: fn(&str, bool, &mut App),
}

impl Global for Prefs {}

pub fn get(cx: &App) -> Prefs {
    cx.global::<Prefs>().clone()
}

pub fn set_t3_cli(path: Option<String>, cx: &mut App) {
    let save = cx.global::<Prefs>().save_t3_cli;
    save(path, cx);
}

pub fn set_local_auto_start(on: bool, cx: &mut App) {
    let save = cx.global::<Prefs>().save_local_auto_start;
    save(on, cx);
}

pub fn set_local_port(port: u16, cx: &mut App) {
    let save = cx.global::<Prefs>().save_local_port;
    save(port, cx);
}

pub fn set_local_dismissed(origin: &str, dismissed: bool, cx: &mut App) {
    let save = cx.global::<Prefs>().save_local_dismissed;
    save(origin, dismissed, cx);
}
