//! Command output in its colors and styles, as GPUI text highlights. The
//! conversation's command steps and the Docker tab's logs draw through it.

use std::ops::Range;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::*;
use tern_client::terminal::{Pen, span_style};

/// The highlights of text made of consecutive spans, each `len` bytes long in
/// `pen`'s style, drawn on `background`. Plain spans need none.
pub fn highlights(
    spans: impl IntoIterator<Item = (usize, Pen)>,
    background: Hsla,
    cx: &App,
) -> Vec<(Range<usize>, HighlightStyle)> {
    let rgb = |color: Hsla| {
        let color = color.to_rgb();
        [color.r, color.g, color.b].map(|channel| (channel * 255.0).round() as u8)
    };
    let hsla = |[r, g, b]: [u8; 3]| -> Hsla {
        Rgba {
            r: f32::from(r) / 255.0,
            g: f32::from(g) / 255.0,
            b: f32::from(b) / 255.0,
            a: 1.0,
        }
        .into()
    };
    let (dark, background) = (cx.theme().is_dark(), rgb(background));
    let mut start = 0;
    let mut highlights = Vec::new();
    for (len, pen) in spans {
        let range = start..start + len;
        start += len;
        if pen.is_plain() {
            continue;
        }
        let style = span_style(pen, dark, background);
        highlights.push((
            range,
            HighlightStyle {
                color: style.fg.map(hsla),
                background_color: style.bg.map(hsla),
                font_weight: style.bold.then_some(FontWeight::SEMIBOLD),
                font_style: style.italic.then_some(FontStyle::Italic),
                underline: style.underline.then(|| UnderlineStyle {
                    thickness: px(1.),
                    ..UnderlineStyle::default()
                }),
                strikethrough: style.strike.then(|| StrikethroughStyle {
                    thickness: px(1.),
                    ..StrikethroughStyle::default()
                }),
                // Dim text is drawn at 65% opacity, as upstream does.
                fade_out: style.dim.then_some(0.35),
            },
        ));
    }
    highlights
}
