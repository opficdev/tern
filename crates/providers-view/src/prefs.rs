//! The settings the providers views read and change. The app keeps them in
//! step with its own settings and saves what the views change.

use gpui_kit::{App, Global};
use tern_providers::claude_switch::{Strategy, When};

/// The Claude account settings as the app last set them, and how to save a
/// change.
#[derive(Clone)]
pub struct Prefs {
    /// Whether tern switches to another Claude account on its own when the
    /// one signed in hits a usage limit.
    pub auto_switch_claude: bool,
    /// How tern chooses the Claude account to switch to.
    pub claude_strategy: Strategy,
    /// When tern switches Claude accounts on its own.
    pub claude_switch_when: When,
    /// Whether tern goes back to the first Claude account in the user's
    /// order once its limit resets.
    pub claude_return_to_higher: bool,
    /// Saves a change to `auto_switch_claude`.
    pub save_auto_switch_claude: fn(bool, &mut App),
    /// Saves a change to `claude_strategy`.
    pub save_claude_strategy: fn(Strategy, &mut App),
    /// Saves a change to `claude_switch_when`.
    pub save_claude_switch_when: fn(When, &mut App),
    /// Saves a change to `claude_return_to_higher`.
    pub save_claude_return_to_higher: fn(bool, &mut App),
}

impl Global for Prefs {}

pub fn get(cx: &App) -> Prefs {
    cx.global::<Prefs>().clone()
}

pub fn set_auto_switch_claude(on: bool, cx: &mut App) {
    let save = cx.global::<Prefs>().save_auto_switch_claude;
    save(on, cx);
}

pub fn set_claude_strategy(strategy: Strategy, cx: &mut App) {
    let save = cx.global::<Prefs>().save_claude_strategy;
    save(strategy, cx);
}

pub fn set_claude_switch_when(when: When, cx: &mut App) {
    let save = cx.global::<Prefs>().save_claude_switch_when;
    save(when, cx);
}

pub fn set_claude_return_to_higher(on: bool, cx: &mut App) {
    let save = cx.global::<Prefs>().save_claude_return_to_higher;
    save(on, cx);
}
