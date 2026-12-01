//! tern's light and dark themes, taken from the Orca app's palette, and the
//! few colors that are not theme colors. `docs/ui.md` says which color is for
//! what. This is the only place in the app that writes a color literal.

use gpui_kit::component::{Theme, ThemeRegistry};
use gpui_kit::*;

/// The themes, as gpui-component theme JSON.
const THEMES: &str = include_str!("../themes/tern.json");
const LIGHT: &str = "tern Light";
const DARK: &str = "tern Dark";

/// Makes tern's themes the ones gpui-component applies for light and dark.
/// Call before changing the theme mode, which loads them.
pub fn install(cx: &mut App) {
    let registry = ThemeRegistry::global_mut(cx);
    if !registry.themes().contains_key(LIGHT)
        && let Err(error) = registry.load_themes_from_str(THEMES)
    {
        // The JSON is part of the binary, so this only fails while it is edited.
        debug_assert!(false, "tern's themes do not parse: {error}");
        return;
    }
    let themes = ThemeRegistry::global(cx).themes();
    let (Some(light), Some(dark)) = (themes.get(LIGHT).cloned(), themes.get(DARK).cloned()) else {
        return;
    };
    let theme = Theme::global_mut(cx);
    theme.light_theme = light;
    theme.dark_theme = dark;
}

/// The mark of Claude, in Anthropic's orange, which no theme color stands
/// for.
pub fn claude_mark() -> Hsla {
    rgb(0xd97757).into()
}

/// A device's screen before its first frame arrives: black, as a screen that
/// is off, in either theme.
pub fn device_screen_off() -> Hsla {
    black()
}
