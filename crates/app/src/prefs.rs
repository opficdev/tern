//! The user's settings for this Mac, kept between launches.
//!
//! They live in `~/Library/Application Support/tern/settings.json`, beside
//! the saved server.

use std::fs;
use std::path::PathBuf;

use gpui_kit::component::{Theme, ThemeMode};
use gpui_kit::{App, Global, Window};
use serde_json::json;
use tern_client::file_links::OpenWith;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Prefs {
    /// Where files named in the conversation open.
    pub open_files_with: OpenWith,
    /// Light or dark.
    pub appearance: Appearance,
    /// The language tern's own text is in.
    pub language: Language,
    /// Whether macOS notifications say when a thread finishes or needs the user.
    pub notifications: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Self {
            open_files_with: OpenWith::default(),
            appearance: Appearance::default(),
            language: Language::default(),
            // macOS still asks the user before the first one shows.
            notifications: true,
        }
    }
}

/// The language tern's own text is in.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Language {
    /// The first language macOS prefers that tern speaks, else English.
    #[default]
    System,
    English,
    Korean,
}

impl Language {
    fn key(self) -> &'static str {
        match self {
            Language::System => "system",
            Language::English => "en",
            Language::Korean => "ko",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        [Language::System, Language::English, Language::Korean]
            .into_iter()
            .find(|language| language.key() == key)
    }
}

/// Whether tern is drawn light or dark.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Appearance {
    /// As macOS is set, following it when it changes.
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    fn key(self) -> &'static str {
        match self {
            Appearance::System => "system",
            Appearance::Light => "light",
            Appearance::Dark => "dark",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        [Appearance::System, Appearance::Light, Appearance::Dark]
            .into_iter()
            .find(|appearance| appearance.key() == key)
    }
}

impl Global for Prefs {}

fn path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/tern/settings.json"))
}

pub fn load() -> Prefs {
    let read = || -> Option<Prefs> {
        let text = fs::read_to_string(path()?).ok()?;
        let value: serde_json::Value = serde_json::from_str(&text).ok()?;
        Some(Prefs {
            open_files_with: value
                .get("openFilesWith")
                .and_then(|key| OpenWith::from_key(key.as_str()?))
                .unwrap_or_default(),
            appearance: value
                .get("appearance")
                .and_then(|key| Appearance::from_key(key.as_str()?))
                .unwrap_or_default(),
            language: value
                .get("language")
                .and_then(|key| Language::from_key(key.as_str()?))
                .unwrap_or_default(),
            notifications: value
                .get("notifications")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(true),
        })
    };
    read().unwrap_or_default()
}

fn save(prefs: Prefs) -> std::io::Result<()> {
    let path = path().ok_or_else(|| std::io::Error::other("HOME is not set"))?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let text = json!({
        "openFilesWith": prefs.open_files_with.key(),
        "appearance": prefs.appearance.key(),
        "language": prefs.language.key(),
        "notifications": prefs.notifications,
    })
    .to_string();
    fs::write(path, text)
}

pub fn get(cx: &App) -> Prefs {
    cx.try_global::<Prefs>().copied().unwrap_or_default()
}

/// Sets where files open, and keeps it for the next launch.
pub fn set_open_files_with(choice: OpenWith, cx: &mut App) {
    update(cx, |prefs| prefs.open_files_with = choice);
}

/// Sets the language, and keeps it for the next launch.
pub fn set_language(choice: Language, cx: &mut App) {
    update(cx, |prefs| prefs.language = choice);
}

/// Turns notifications on or off, and keeps it for the next launch.
pub fn set_notifications(on: bool, cx: &mut App) {
    update(cx, |prefs| prefs.notifications = on);
}

/// Sets light or dark, keeps it for the next launch, and redraws.
pub fn set_appearance(choice: Appearance, cx: &mut App) {
    update(cx, |prefs| prefs.appearance = choice);
    apply_appearance(None, cx);
}

/// Draws tern as the appearance setting says, reading macOS's appearance
/// from `window` when one is at hand.
pub fn apply_appearance(window: Option<&mut Window>, cx: &mut App) {
    match get(cx).appearance {
        Appearance::System => Theme::sync_system_appearance(window, cx),
        Appearance::Light => Theme::change(ThemeMode::Light, window, cx),
        Appearance::Dark => Theme::change(ThemeMode::Dark, window, cx),
    }
}

fn update(cx: &mut App, change: impl FnOnce(&mut Prefs)) {
    let mut prefs = get(cx);
    change(&mut prefs);
    cx.set_global(prefs);
    // A setting that cannot be saved still holds until the app quits.
    let _ = save(prefs);
}
