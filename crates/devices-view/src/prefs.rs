//! The settings the device views read and change. The app keeps them in step
//! with its own settings and saves what the views change.

use gpui_kit::{App, Global};

/// The device settings as the app last set them, and how to save a change.
#[derive(Clone)]
pub struct Prefs {
    /// Whether the device panel draws the device's frame around its screen.
    pub device_frame: bool,
    /// The Xcode app the user chose to read simulator art from; `None`
    /// finds it.
    pub xcode_path: Option<String>,
    /// Saves a change to `device_frame`.
    pub save_device_frame: fn(bool, &mut App),
    /// Saves a change to `xcode_path`.
    pub save_xcode_path: fn(Option<String>, &mut App),
}

impl Global for Prefs {}

pub fn get(cx: &App) -> Prefs {
    cx.global::<Prefs>().clone()
}

pub fn set_device_frame(on: bool, cx: &mut App) {
    let save = cx.global::<Prefs>().save_device_frame;
    save(on, cx);
}

pub fn set_xcode_path(path: Option<String>, cx: &mut App) {
    let save = cx.global::<Prefs>().save_xcode_path;
    save(path, cx);
}
