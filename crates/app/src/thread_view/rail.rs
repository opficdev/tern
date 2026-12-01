//! The message rail beside the conversation, in place of its scrollbar: a
//! tick per prompt, lit while its turn is on screen, that takes the reader
//! to it. Ported from upstream's timeline minimap.

use std::cell::RefCell;
use std::ops::Range;

use tern_client::message_rail;

use super::*;

/// What the list measured as it drew, for the rail to read on the next
/// frame: each drawn row's height, and the conversation area.
#[derive(Default)]
pub(super) struct Measured {
    heights: HashMap<usize, Pixels>,
    area: Bounds<Pixels>,
}

pub(super) type Measures = Rc<RefCell<Measured>>;

/// The room between the column's edge and the rail, and the rail's width.
const GAP: f32 = 10.;
const WIDTH: f32 = 20.;

/// `row` with what it measures to, which the rail reads.
pub(super) fn measured(row: Div, index: usize, measures: &Measures) -> Div {
    let measures = measures.clone();
    row.relative().child(
        canvas(
            move |bounds, _, _| {
                measures
                    .borrow_mut()
                    .heights
                    .insert(index, bounds.size.height);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full(),
    )
}

/// The conversation area with what it measures to.
pub(super) fn measure_area(measures: &Measures) -> impl IntoElement + use<> {
    let measures = measures.clone();
    canvas(
        move |bounds, _, _| measures.borrow_mut().area = bounds,
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

impl ThreadView {
    /// The rows on screen, from the top one down as far as the area reaches,
    /// by the heights the rows last drew at.
    fn visible_rows(&self, cx: &App) -> Option<Range<usize>> {
        let measures = self.measures.borrow();
        let height = measures.area.size.height;
        if height <= px(0.) || self.rows.is_empty() {
            return None;
        }
        let top = self.scroller.read(cx).logical_scroll_top();
        let mut covered = -top.offset_in_item;
        let mut end = top.item_ix;
        while end < self.rows.len() && covered < height {
            // A row not drawn yet is taken to fill the rest.
            let Some(row) = measures.heights.get(&end) else {
                end = self.rows.len();
                break;
            };
            covered += *row;
            end += 1;
        }
        Some(top.item_ix..end.max(top.item_ix + 1))
    }

    /// The rail, or `None` when the thread has fewer than two prompts or
    /// there is no room beside the column.
    pub(super) fn render_rail(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let prompts: Vec<(usize, SharedString)> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(index, row)| match row {
                Row::Message {
                    author: Author::User,
                    text,
                    ..
                } => Some((index, text.clone())),
                _ => None,
            })
            .collect();
        let area = self.measures.borrow().area;
        let turn_rows: Vec<usize> = prompts.iter().map(|(index, _)| *index).collect();
        let rail = message_rail::rail(
            &turn_rows,
            self.visible_rows(cx),
            f32::from(area.size.height),
        )?;
        // The column sits centered in the list, inside its 12px gutters.
        let full = f32::from(area.size.width);
        let column = column_width(cx).map_or(full - 24., |width| f32::from(width).min(full - 24.));
        let right = (full + column) / 2.;
        if full - right < GAP + WIDTH {
            return None;
        }
        let theme = cx.theme();
        let (lit, unlit) = (theme.foreground, theme.muted_foreground.opacity(0.4));
        let top = (f32::from(area.size.height) - rail.height) / 2.;
        let reach = (rail.height / rail.ticks.len().max(2) as f32).clamp(4., 8.);
        let view = cx.weak_entity();
        let hovered = self.rail_hover.or_else(debug_hover);
        let popover = hovered.and_then(|index| rail.ticks.get(index)).map(|tick| {
            let text = message_rail::preview(&prompts[tick.turn].1).to_owned();
            // Beside the rail, toward the column, as a popover.
            div()
                .absolute()
                .top(px(top + tick.top - 14.))
                .right(px(full - right + 2.))
                .max_w(px(320.))
                .h(px(28.))
                .px_2p5()
                .flex()
                .items_center()
                .rounded(px(look::RADIUS_LG))
                .border_1()
                .border_color(theme.border)
                .bg(theme.popover)
                .shadow_md()
                .text_xs()
                .text_color(theme.popover_foreground)
                .child(div().min_w_0().truncate().child(text))
        });
        Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .children(popover)
                .child(
                    div()
                        .absolute()
                        .top(px(top))
                        .left(px(right + GAP))
                        .w(px(WIDTH))
                        .h(px(rail.height))
                        .children(rail.ticks.into_iter().enumerate().map(|(index, tick)| {
                            let row = prompts[tick.turn].0;
                            let view = view.clone();
                            let hover_view = view.clone();
                            let shown = hovered == Some(index);
                            div()
                                .id(("rail-tick", index))
                                .absolute()
                                .top(px(tick.top - reach / 2.))
                                .left_0()
                                .w(px(WIDTH))
                                .h(px(reach))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .child(
                                    div()
                                        .h(px(2.))
                                        .w(px(if shown { 16. } else { 12. }))
                                        .rounded_full()
                                        .bg(if tick.lit || shown { lit } else { unlit }),
                                )
                                .on_hover(move |hovering, _, cx| {
                                    let hovering = *hovering;
                                    let _ = hover_view.update(cx, |view, cx| {
                                        if hovering {
                                            view.rail_hover = Some(index);
                                        } else if view.rail_hover == Some(index) {
                                            view.rail_hover = None;
                                        }
                                        cx.notify();
                                    });
                                })
                                .on_click(move |_, _, cx| {
                                    // The view outlives its rail, so the update only fails while it closes.
                                    let _ = view.update(cx, |view, cx| {
                                        view.scroller.update(cx, |scroller, cx| {
                                            scroller.scroll_to_item(row, cx)
                                        });
                                        cx.notify();
                                    });
                                })
                        })),
                )
                .into_any_element(),
        )
    }
}

/// In a debug build, `TERN_DEBUG_RAIL_HOVER` names a tick to show as
/// pointed at, to check its preview without a pointer.
#[cfg(debug_assertions)]
fn debug_hover() -> Option<usize> {
    std::env::var("TERN_DEBUG_RAIL_HOVER").ok()?.parse().ok()
}

#[cfg(not(debug_assertions))]
fn debug_hover() -> Option<usize> {
    None
}
