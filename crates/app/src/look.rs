//! tern's look, as `docs/ui.md` records it from the Orca app: the shared
//! controls and the sizes the screens agree on.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, Theme};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

/// The Lucide icon catalog bundled with gpui-component.
pub use gpui_kit::assets::IconName as Lucide;

/// Orca's colors for one appearance, from its `--background`, `--muted` and
/// the other theme variables.
struct Palette {
    background: u32,
    foreground: u32,
    popover: u32,
    primary: u32,
    primary_foreground: u32,
    muted: u32,
    muted_foreground: u32,
    accent: u32,
    accent_foreground: u32,
    /// With alpha, as `0xRRGGBBAA`.
    border: u32,
    input: u32,
    ring: u32,
    danger: u32,
    success: u32,
    warning: u32,
    info: u32,
}

const LIGHT: Palette = Palette {
    background: 0xffffffff,
    foreground: 0x0a0a0aff,
    popover: 0xffffffff,
    primary: 0x171717ff,
    primary_foreground: 0xfafafaff,
    muted: 0xf5f5f5ff,
    muted_foreground: 0x696969ff,
    accent: 0xf5f5f5ff,
    accent_foreground: 0x171717ff,
    border: 0xe5e5e5ff,
    input: 0xe5e5e5ff,
    ring: 0xa1a1a1ff,
    danger: 0xe40014ff,
    success: 0x147638ff,
    warning: 0xca8a04ff,
    info: 0x0969daff,
};

const DARK: Palette = Palette {
    background: 0x0a0a0aff,
    foreground: 0xf0f0f0ff,
    popover: 0x171717ff,
    primary: 0xe5e5e5ff,
    primary_foreground: 0x171717ff,
    muted: 0x262626ff,
    muted_foreground: 0xacacacff,
    accent: 0x404040ff,
    accent_foreground: 0xf0f0f0ff,
    border: 0xffffff12,
    input: 0xffffff26,
    ring: 0x737373ff,
    danger: 0xff6568ff,
    success: 0x86efacff,
    warning: 0xeab308ff,
    info: 0x4493f8ff,
};

/// Gives gpui-component's theme Orca's colors and corners. Called after each
/// theme change, which loads the stock colors again.
pub fn apply_theme(cx: &mut App) {
    Theme::update(cx, |theme| {
        let palette = if theme.is_dark() { &DARK } else { &LIGHT };
        let color = |value: u32| -> Hsla { rgba(value).into() };
        theme.background = color(palette.background);
        theme.foreground = color(palette.foreground);
        theme.popover = color(palette.popover);
        theme.popover_foreground = color(palette.foreground);
        theme.primary = color(palette.primary);
        theme.primary_foreground = color(palette.primary_foreground);
        theme.secondary = color(palette.muted);
        theme.secondary_foreground = color(palette.accent_foreground);
        theme.muted = color(palette.muted);
        theme.muted_foreground = color(palette.muted_foreground);
        theme.accent = color(palette.accent);
        theme.accent_foreground = color(palette.accent_foreground);
        theme.border = color(palette.border);
        theme.input = color(palette.input);
        theme.ring = color(palette.ring);
        theme.danger = color(palette.danger);
        theme.success = color(palette.success);
        theme.warning = color(palette.warning);
        theme.info = color(palette.info);
        theme.link = color(palette.info);
        theme.title_bar_border = color(palette.border);
        // `rounded-md` and `rounded-lg` with Orca's `--radius` of 10px.
        theme.radius = px(RADIUS_MD);
        theme.radius_lg = px(RADIUS_LG);
    });
}

/// The fill of a hovered or open row: `accent`, at half strength in dark
/// as Orca's `dark:hover:bg-accent/50`.
pub fn hover_fill(cx: &App) -> Hsla {
    let theme = cx.theme();
    if theme.is_dark() {
        theme.accent.opacity(0.5)
    } else {
        theme.accent
    }
}

/// Buttons, inputs and rows, `rounded-md`.
pub const RADIUS_MD: f32 = 8.;
/// Code blocks and popovers, `rounded-lg`.
pub const RADIUS_LG: f32 = 10.;
/// The user's bubble, the composer and cards, `rounded-xl`.
pub const RADIUS_XL: f32 = 14.;

/// A ghost button showing only `icon`, 24px square, with `tooltip` naming
/// what it does, as Orca's `icon-sm` buttons.
pub fn icon_button(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    tooltip: impl Into<SharedString>,
) -> Button {
    Button::new(id).ghost().small().icon(icon).tooltip(tooltip)
}

/// A smaller [`icon_button`], 20px square, for actions inside a row or a
/// message.
pub fn row_icon_button(
    id: impl Into<ElementId>,
    icon: impl Into<Icon>,
    tooltip: impl Into<SharedString>,
) -> Button {
    Button::new(id).ghost().xsmall().icon(icon).tooltip(tooltip)
}

/// What a screen shows when it has nothing yet: an icon, a line saying so,
/// and an optional hint under it, centered.
pub fn empty_state(
    icon: impl Into<Icon>,
    title: impl Into<SharedString>,
    hint: Option<SharedString>,
    cx: &App,
) -> Div {
    let theme = cx.theme();
    div()
        .size_full()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap_2()
        .px_6()
        .child(
            div()
                .flex()
                .items_center()
                .justify_center()
                .size_10()
                .rounded(theme.radius_lg)
                .bg(theme.muted)
                .text_color(theme.muted_foreground)
                .child(icon.into().size_5()),
        )
        .child(
            div()
                .text_sm()
                .font_medium()
                .text_color(theme.foreground)
                .child(title.into()),
        )
        .when_some(hint, |this, hint| {
            this.child(
                div()
                    .max_w(px(320.))
                    .text_xs()
                    .text_center()
                    .text_color(theme.muted_foreground)
                    .child(hint),
            )
        })
}
