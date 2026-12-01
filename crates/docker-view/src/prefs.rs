//! The settings the Docker tab reads and changes. The app keeps them in step
//! with its own settings and saves what the tab changes.

use gpui_kit::{App, Global};

/// The Docker settings as the app last set them, and how to save a change.
#[derive(Clone)]
pub struct Prefs {
    /// The `docker` CLI the user pointed tern at, tried before tern looks
    /// for one itself.
    pub docker_cli: Option<String>,
    /// Saves a change to `docker_cli`.
    pub save_docker_cli: fn(Option<String>, &mut App),
}

impl Global for Prefs {}

pub fn get(cx: &App) -> Prefs {
    cx.global::<Prefs>().clone()
}

pub fn set_docker_cli(path: Option<String>, cx: &mut App) {
    let save = cx.global::<Prefs>().save_docker_cli;
    save(path, cx);
}
