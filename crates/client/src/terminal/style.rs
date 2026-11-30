//! Colors for a pen, ported from `spanStyle` and `TERMINAL_PALETTES` in
//! `upstream/packages/shared/src/terminalOutput.ts`.

use super::pen::{Color, Pen};

pub type Rgb = [u8; 3];

const fn hex(value: u32) -> Rgb {
    [(value >> 16) as u8, (value >> 8) as u8, value as u8]
}

/// The 16 standard colors on a dark background.
const DARK: [Rgb; 16] = [
    hex(0x3b4048),
    hex(0xf47067),
    hex(0x57ab5a),
    hex(0xc69026),
    hex(0x539bf5),
    hex(0xb083f0),
    hex(0x39c5cf),
    hex(0xadbac7),
    hex(0x768390),
    hex(0xff938a),
    hex(0x6bc46d),
    hex(0xdaaa3f),
    hex(0x6cb6ff),
    hex(0xdcbdfb),
    hex(0x56d4dd),
    hex(0xcdd9e5),
];

/// The 16 standard colors on a light background.
const LIGHT: [Rgb; 16] = [
    hex(0x24292f),
    hex(0xcf222e),
    hex(0x116329),
    hex(0x7d4e00),
    hex(0x0550ae),
    hex(0x8250df),
    hex(0x1b7c83),
    hex(0x6e7781),
    hex(0x57606a),
    hex(0xa40e26),
    hex(0x1a7f37),
    hex(0x633c01),
    hex(0x0969da),
    hex(0x6639ba),
    hex(0x3192aa),
    hex(0x8c959f),
];

/// Text on a background lighter than this luminance is drawn dark.
const LIGHT_BACKGROUND: f32 = 0.3;
/// The least contrast a color keeps against the background it is drawn on.
const MIN_CONTRAST_ON_COLOR: f32 = 3.0;
/// The least contrast text keeps against the output's own background. Below
/// it, as with black on a dark theme, the text takes the default color.
const MIN_CONTRAST: f32 = 2.0;

/// How a pen's text is drawn. A color left out is the default one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SpanStyle {
    pub fg: Option<Rgb>,
    pub bg: Option<Rgb>,
    pub bold: bool,
    /// Drawn at reduced opacity.
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
}

fn xterm(index: u8, palette: &[Rgb; 16]) -> Rgb {
    match index {
        0..=15 => palette[usize::from(index)],
        232..=255 => {
            let level = 8 + (index - 232) * 10;
            [level; 3]
        }
        _ => {
            let cube = index - 16;
            let channel = |value: u8| if value == 0 { 0 } else { 55 + value * 40 };
            [channel(cube / 36), channel(cube / 6 % 6), channel(cube % 6)]
        }
    }
}

fn resolve(color: Color, palette: &[Rgb; 16]) -> Rgb {
    match color {
        Color::Indexed(index) => xterm(index, palette),
        Color::Rgb(r, g, b) => [r, g, b],
    }
}

fn luminance(rgb: Rgb) -> f32 {
    let channel = |value: u8| {
        let scaled = f32::from(value) / 255.0;
        if scaled <= 0.03928 {
            scaled / 12.92
        } else {
            ((scaled + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * channel(rgb[0]) + 0.7152 * channel(rgb[1]) + 0.0722 * channel(rgb[2])
}

fn contrast(a: Rgb, b: Rgb) -> f32 {
    let (a, b) = (luminance(a), luminance(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

/// How to draw `pen` in a `dark` or light theme, on output whose background is
/// `background`.
pub fn span_style(pen: Pen, dark: bool, background: Rgb) -> SpanStyle {
    let palette = if dark { &DARK } else { &LIGHT };
    let mut fg = pen.fg.map(|color| resolve(color, palette));
    let mut bg = pen.bg.map(|color| resolve(color, palette));
    if pen.inverse {
        (fg, bg) = (bg, Some(fg.unwrap_or(palette[7])));
    }
    match bg {
        // Badges like PASS on green assume a terminal's own palette: keep their text readable.
        Some(bg) => {
            if fg.is_none_or(|fg| contrast(fg, bg) < MIN_CONTRAST_ON_COLOR) {
                fg = Some(if luminance(bg) > LIGHT_BACKGROUND {
                    hex(0x1f2328)
                } else {
                    hex(0xffffff)
                });
            }
        }
        None => fg = fg.filter(|fg| contrast(*fg, background) >= MIN_CONTRAST),
    }
    SpanStyle {
        fg,
        bg,
        bold: pen.bold,
        dim: pen.dim,
        italic: pen.italic,
        underline: pen.underline,
        strike: pen.strike,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DARK_BACKGROUND: Rgb = hex(0x27272a);
    const WHITE: Rgb = hex(0xffffff);

    fn pen(fg: Option<Color>, bg: Option<Color>) -> Pen {
        Pen {
            fg,
            bg,
            ..Pen::default()
        }
    }

    #[test]
    fn standard_colors_follow_the_theme() {
        let red = pen(Some(Color::Indexed(1)), None);
        assert_eq!(span_style(red, true, DARK_BACKGROUND).fg, Some(DARK[1]));
        assert_eq!(span_style(red, false, WHITE).fg, Some(LIGHT[1]));
        // Bright colors are the second eight.
        let bright = pen(Some(Color::Indexed(12)), None);
        assert_eq!(span_style(bright, true, DARK_BACKGROUND).fg, Some(DARK[12]));
    }

    #[test]
    fn extended_colors() {
        let cube = pen(Some(Color::Indexed(196)), None);
        assert_eq!(
            span_style(cube, true, DARK_BACKGROUND).fg,
            Some([255, 0, 0])
        );
        let gray = pen(Some(Color::Indexed(250)), None);
        assert_eq!(span_style(gray, true, DARK_BACKGROUND).fg, Some([188; 3]));
        let rgb = pen(Some(Color::Rgb(1, 200, 3)), None);
        assert_eq!(span_style(rgb, true, DARK_BACKGROUND).fg, Some([1, 200, 3]));
    }

    #[test]
    fn text_that_would_vanish_takes_the_default_color() {
        let black = pen(Some(Color::Indexed(0)), None);
        assert_eq!(span_style(black, true, DARK_BACKGROUND).fg, None);
        assert_eq!(span_style(black, false, WHITE).fg, Some(LIGHT[0]));
        let white = pen(Some(Color::Rgb(255, 255, 255)), None);
        assert_eq!(span_style(white, false, WHITE).fg, None);
    }

    #[test]
    fn text_on_a_color_stays_readable() {
        // Default text on blue, or blue on blue, turns white.
        let badge = pen(None, Some(Color::Indexed(4)));
        let style = span_style(badge, false, WHITE);
        assert_eq!(style.bg, Some(LIGHT[4]));
        assert_eq!(style.fg, Some(WHITE));
        let same = pen(Some(Color::Indexed(4)), Some(Color::Indexed(4)));
        assert_eq!(span_style(same, false, WHITE).fg, Some(WHITE));
        // On a light color, text turns dark.
        let light = pen(Some(Color::Indexed(15)), Some(Color::Indexed(15)));
        assert_eq!(
            span_style(light, true, DARK_BACKGROUND).fg,
            Some(hex(0x1f2328))
        );
        // A readable pair is kept.
        let pair = pen(Some(Color::Indexed(0)), Some(Color::Indexed(11)));
        assert_eq!(span_style(pair, true, DARK_BACKGROUND).fg, Some(DARK[0]));
    }

    #[test]
    fn inverse_swaps_the_colors() {
        let inverse = Pen {
            inverse: true,
            ..pen(Some(Color::Indexed(4)), None)
        };
        let style = span_style(inverse, true, DARK_BACKGROUND);
        assert_eq!(style.bg, Some(DARK[4]));
        // With no background to take, the text is drawn in a readable default.
        assert!(style.fg.is_some());
        let plain = Pen {
            inverse: true,
            ..Pen::default()
        };
        assert_eq!(span_style(plain, true, DARK_BACKGROUND).bg, Some(DARK[7]));
    }
}
