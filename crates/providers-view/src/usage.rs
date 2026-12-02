//! A provider's usage: its mark, a window's meter and share used, and a
//! window's row in its details.

use gpui_kit::component::*;
use gpui_kit::*;
use tern_protocol::usage_limits::UsageWindow;
use tern_providers::usage_limits::{self, Status};

/// A provider's mark: the logo upstream's web app shows for it, else a
/// neutral glyph.
pub fn provider_icon(driver: Option<&str>, size: f32, cx: &App) -> Icon {
    let theme = cx.theme();
    let (svg, color): (&[u8], Hsla) = match driver {
        Some("codex") => (
            include_bytes!("../assets/providers/openai.svg"),
            theme.foreground,
        ),
        Some("claudeAgent") => (
            include_bytes!("../assets/providers/claude.svg"),
            tern_ui::theme::claude_mark(),
        ),
        Some("antigravity") => (
            include_bytes!("../assets/providers/google.svg"),
            tern_ui::theme::google_mark(),
        ),
        Some("cursor") => (
            include_bytes!("../assets/providers/cursor.svg"),
            theme.foreground,
        ),
        _ => {
            return Icon::new(IconName::Bot)
                .size(px(size))
                .text_color(theme.muted_foreground);
        }
    };
    Icon::default().data(svg).size(px(size)).text_color(color)
}

fn status_color(used_percent: f64, cx: &App) -> Hsla {
    let theme = cx.theme();
    match usage_limits::status(used_percent) {
        Status::Ok => theme.success,
        Status::Warning => theme.warning,
        Status::Urgent => theme.danger,
    }
}

/// How full a window is, as a short bar in its status color.
pub fn meter(used_percent: f64, width: Pixels, cx: &App) -> Div {
    let theme = cx.theme();
    let share = f32::from(usage_limits::percent(used_percent)) / 100.;
    div()
        .w(width)
        .h(px(5.))
        .flex_shrink_0()
        .rounded_full()
        .overflow_hidden()
        .bg(theme.muted_foreground.opacity(0.2))
        .child(
            div()
                .h_full()
                .w(relative(share))
                .bg(status_color(used_percent, cx)),
        )
}

/// The share used, in a fixed width so items line up, colored once it
/// warns.
pub fn percent_text(used_percent: f64, cx: &App) -> Div {
    let color = match usage_limits::status(used_percent) {
        Status::Ok => cx.theme().foreground,
        _ => status_color(used_percent, cx),
    };
    div()
        .w(px(36.))
        .flex_shrink_0()
        .whitespace_nowrap()
        .text_right()
        .text_size(px(12.))
        .font_medium()
        .font_features(FontFeatures(std::sync::Arc::new(vec![("tnum".into(), 1)])))
        .text_color(color)
        .child(format!("{}%", usage_limits::percent(used_percent)))
}

/// A window in the details: its name, when it resets, a small bar and the
/// share used.
pub fn window_row(window: &UsageWindow, locale: tern_l10n::Locale, cx: &App) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    h_flex()
        .gap_2()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(11.))
                .text_color(muted)
                .child(usage_limits::label(window, locale)),
        )
        .children(
            window
                .resets_at
                .as_deref()
                .and_then(|at| usage_limits::until_now(at, locale))
                .map(|resets| {
                    div()
                        .flex_shrink_0()
                        .text_size(px(11.))
                        .text_color(muted)
                        .child(resets)
                }),
        )
        .child(meter(window.used_percent, px(30.), cx))
        .child(percent_text(window.used_percent, cx))
        .into_any_element()
}
