//! The message rail beside the conversation, in place of its scrollbar: a
//! tick per prompt, lit while its turn is on screen, that takes the reader
//! to it. Ported from upstream's timeline minimap.

use std::cell::RefCell;
use std::ops::Range;

use tern_conversation::message_rail;

use super::*;

/// What the list measured as it drew, for the rail to read on the next
/// frame: each drawn row's height, by the row's id so an older page put
/// above the rows does not hand their heights to others, the conversation
/// area, and the view the rail is centered in, the area and the composer
/// together.
#[derive(Default)]
pub(super) struct Measured {
    heights: HashMap<SharedString, Pixels>,
    area: Bounds<Pixels>,
    frame: Bounds<Pixels>,
}

impl Measured {
    /// Forgets the heights of rows that are gone.
    pub(super) fn keep_rows(&mut self, rows: &[Row]) {
        let ids: HashSet<&SharedString> = rows.iter().map(Row::id).collect();
        self.heights.retain(|id, _| ids.contains(id));
    }
}

pub(super) type Measures = Rc<RefCell<Measured>>;

/// The row `id` with what it measures to, which the rail reads.
pub(super) fn measured(row: Div, id: SharedString, measures: &Measures) -> Div {
    let measures = measures.clone();
    row.relative().child(
        canvas(
            move |bounds, _, _| {
                measures
                    .borrow_mut()
                    .heights
                    .insert(id.clone(), bounds.size.height);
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
    measure(measures, |measured, bounds| measured.area = bounds)
}

/// The whole view, the rail's frame, with what it measures to.
pub(super) fn measure_frame(measures: &Measures) -> impl IntoElement + use<> {
    measure(measures, |measured, bounds| measured.frame = bounds)
}

fn measure(
    measures: &Measures,
    keep: fn(&mut Measured, Bounds<Pixels>),
) -> impl IntoElement + use<> {
    let measures = measures.clone();
    canvas(
        move |bounds, _, _| keep(&mut measures.borrow_mut(), bounds),
        |_, _, _, _| {},
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
}

impl ThreadView {
    /// Whether the conversation has a rail, which the column narrows for.
    pub(super) fn has_rail(&self) -> bool {
        !self.rows.is_empty() && message_rail::shows(self.turns)
    }

    /// How much further in than the list's gutter the column and the
    /// composer sit on each side, to leave the rail its room.
    pub fn lane_inset(&self) -> Pixels {
        px(message_rail::side_room(self.has_rail()) - message_rail::GUTTER)
    }

    /// The rows on screen, from the top one down as far as the area reaches,
    /// by the heights the rows last drew at.
    fn visible_rows(&self, cx: &App) -> Option<Range<usize>> {
        let measures = self.measures.borrow();
        let top = self.scroller.read(cx).logical_scroll_top();
        // A row not drawn yet counts as high as the drawn ones are on average.
        let drawn = measures.heights.len().max(1) as f32;
        let estimate = measures
            .heights
            .values()
            .map(|h| f32::from(*h))
            .sum::<f32>()
            / drawn;
        message_rail::visible_rows(
            top.item_ix,
            f32::from(top.offset_in_item),
            self.rows.len(),
            f32::from(measures.area.size.height),
            if estimate > 0. { estimate } else { 100. },
            |row| {
                let id = self.rows.get(row)?.id();
                measures.heights.get(id).map(|height| f32::from(*height))
            },
        )
    }

    /// The rail, or `None` when the thread has fewer than two prompts.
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
        // Prompts in pages not loaded yet come first.
        let older = self.turns.saturating_sub(prompts.len());
        let frame = self.measures.borrow().frame;
        let turn_rows: Vec<usize> = prompts.iter().map(|(index, _)| *index).collect();
        let rail = message_rail::rail(
            self.turns,
            &turn_rows,
            self.visible_rows(cx),
            f32::from(frame.size.height),
        )?;
        // The column sits centered, leaving the rail its room on the right.
        let full = f32::from(frame.size.width);
        let column = message_rail::column(full, column_width(cx).map(f32::from), true);
        let right = (full + column) / 2.;
        let theme = cx.theme();
        // Upstream's strips: muted at a quarter, the pointed one stronger,
        // and those of the turns on screen in the text color over them.
        let (unlit, pointed, lit) = (
            theme.muted_foreground.opacity(0.25),
            theme.muted_foreground.opacity(0.6),
            theme.foreground.opacity(0.55),
        );
        let top = (f32::from(frame.size.height) - rail.height) / 2.;
        let reach = (rail.height / rail.ticks.len().max(2) as f32).clamp(4., 8.);
        let view = cx.weak_entity();
        let hovered = self.rail_hover.or_else(debug_hover);
        // A prompt not loaded has nothing to preview.
        let popover = hovered
            .and_then(|index| rail.ticks.get(index))
            .filter(|tick| tick.loaded)
            .map(|tick| {
                let (row, text) = &prompts[tick.turn - older];
                let title = message_rail::preview(text).to_owned();
                let answer = self.answer_after(*row);
                // Upstream's preview card: the prompt's first line, then the
                // start of the answer, beside the rail toward the column.
                v_flex()
                    .absolute()
                    .top(px(top + tick.top))
                    .right(px(full - right + 4.))
                    .w(px(320.))
                    .mt(px(-22.))
                    .p_3()
                    .rounded(px(look::RADIUS_XL))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.popover)
                    .shadow_xl()
                    .text_sm()
                    .line_height(px(20.))
                    .text_color(theme.popover_foreground)
                    .child(div().min_w_0().truncate().font_medium().child(title))
                    .children(answer.map(|answer| {
                        div()
                            .mt_1()
                            .max_h(px(60.))
                            .overflow_hidden()
                            .text_color(theme.muted_foreground)
                            .child(answer)
                    }))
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
                        .left(px(right + message_rail::GAP))
                        .w(px(message_rail::WIDTH))
                        .h(px(rail.height))
                        .children(rail.ticks.into_iter().enumerate().map(|(index, tick)| {
                            let row = tick.loaded.then(|| prompts[tick.turn - older].0);
                            let view = view.clone();
                            let hover_view = view.clone();
                            // The fisheye: the pointed strip at full width,
                            // its neighbours a little shorter.
                            let width = match hovered.map(|hovered| hovered.abs_diff(index)) {
                                Some(0) => 24.,
                                Some(1) => 16.,
                                Some(2) => 10.,
                                _ => 8.,
                            };
                            let base = if hovered == Some(index) {
                                pointed
                            } else {
                                unlit
                            };
                            div()
                                .id(("rail-tick", index))
                                .absolute()
                                .top(px(tick.top - reach / 2.))
                                .left_0()
                                .w(px(message_rail::WIDTH))
                                .h(px(reach))
                                .flex()
                                .items_center()
                                .cursor_pointer()
                                .child(
                                    div()
                                        .h(px(2.))
                                        .w(px(width))
                                        .rounded_full()
                                        .bg(base)
                                        .when(tick.lit, |this| {
                                            this.child(div().size_full().rounded_full().bg(lit))
                                        }),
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
                                        // A prompt not loaded is above the
                                        // top, so the top goes up and the
                                        // page before it loads.
                                        view.scroller.update(cx, |scroller, cx| {
                                            scroller.scroll_to_item(row.unwrap_or(0), cx)
                                        });
                                        if row.is_none() {
                                            view.load_older(cx);
                                        }
                                        cx.notify();
                                    });
                                })
                        })),
                )
                .into_any_element(),
        )
    }
}

impl ThreadView {
    /// The start of the answer to the prompt at `row`: its turn's last
    /// message from the agent, on one line.
    fn answer_after(&self, row: usize) -> Option<SharedString> {
        self.rows[row + 1..]
            .iter()
            .take_while(|row| {
                !matches!(
                    row,
                    Row::Message {
                        author: Author::User,
                        ..
                    }
                )
            })
            .filter_map(|row| match row {
                Row::Message {
                    author: Author::Assistant,
                    text,
                    ..
                } => Some(text),
                _ => None,
            })
            .last()
            .map(|text| message_rail::plain(text).into())
            .filter(|text: &SharedString| !text.is_empty())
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
