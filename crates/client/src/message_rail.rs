//! The rail beside the conversation: a short tick per prompt of the user's,
//! lit while its turn is on screen, that takes the reader to it.
//!
//! Ported from the timeline minimap of
//! `upstream/apps/web/src/components/chat/MessagesTimeline.logic.ts`
//! (`resolveTimelineMinimapHeightStyle`, `resolveTimelineMinimapMarkCount`,
//! `resolveTimelineMinimapMarkIndex`, `isTimelineMinimapTurnVisible`).

use std::ops::Range;

/// How far apart ticks sit while the rail has room.
pub const SPACING: f32 = 8.;
/// Ticks closer than this merge into one, which then stands for its
/// neighbours too.
pub const MIN_SPACING: f32 = 5.;
/// The fewest turns that show a rail.
pub const MIN_TURNS: usize = 2;
/// The room the rail leaves above and below it in the conversation area.
const MARGIN: f32 = 236.;
/// The rail is never shorter than this, even in a short area.
const MIN_HEIGHT: f32 = 64.;

/// The rail as drawn.
#[derive(Debug, Clone, PartialEq)]
pub struct Rail {
    /// From the first tick's center to the last one's.
    pub height: f32,
    pub ticks: Vec<Tick>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tick {
    /// Where its center sits, from the rail's top.
    pub top: f32,
    /// The first turn it stands for, which a click goes to.
    pub turn: usize,
    /// Whether a turn it stands for is on screen.
    pub lit: bool,
}

/// The rail for turns starting at `turn_rows`, rows of the conversation in
/// order, in an area `area` high, with `visible` the rows on screen. `None`
/// with fewer than two turns.
pub fn rail(turn_rows: &[usize], visible: Option<Range<usize>>, area: f32) -> Option<Rail> {
    let turns = turn_rows.len();
    if turns < MIN_TURNS {
        return None;
    }
    let height = height(turns, area);
    let count = tick_count(turns, height);
    let mut ticks: Vec<Tick> = (0..count)
        .map(|index| Tick {
            top: index as f32 / (count - 1) as f32 * height,
            turn: usize::MAX,
            lit: false,
        })
        .collect();
    for turn in 0..turns {
        let tick = &mut ticks[tick_of(turn, turns, count)];
        tick.turn = tick.turn.min(turn);
        tick.lit |= visible.as_ref().is_some_and(|visible| {
            turn_visible(turn_rows[turn], turn_rows.get(turn + 1).copied(), visible)
        });
    }
    // A tick no turn rounds to has nothing to stand for.
    ticks.retain(|tick| tick.turn != usize::MAX);
    Some(Rail { height, ticks })
}

/// How tall the rail is: ticks [`SPACING`] apart, but no taller than the
/// area leaves room for.
pub fn height(turns: usize, area: f32) -> f32 {
    let natural = (turns.saturating_sub(1) as f32 * SPACING).max(1.);
    natural.min((area - MARGIN).max(MIN_HEIGHT))
}

/// How many ticks fit `height`, as upstream's
/// `resolveTimelineMinimapMarkCount`. Past that, neighbouring turns share one.
pub fn tick_count(turns: usize, height: f32) -> usize {
    if height <= 0. {
        return turns;
    }
    let capacity = (height / MIN_SPACING).floor() as usize + 1;
    turns.min(capacity.max(2))
}

/// The tick nearest `turn`'s own place on the rail.
pub fn tick_of(turn: usize, turns: usize, ticks: usize) -> usize {
    if ticks >= turns {
        return turn;
    }
    ((turn as f32 / (turns - 1) as f32) * (ticks - 1) as f32).round() as usize
}

/// Whether a turn, from its prompt's row up to the next prompt's, shows in
/// `visible`, so a long answer keeps its tick lit.
pub fn turn_visible(start: usize, next: Option<usize>, visible: &Range<usize>) -> bool {
    !visible.is_empty() && start < visible.end && next.is_none_or(|next| next > visible.start)
}

/// The first line of a prompt, for the preview beside its tick.
pub fn preview(text: &str) -> &str {
    text.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or_default()
}

/// An answer as plain text on one line, for the preview beside a tick:
/// without the marks Markdown draws with, such as headings, emphasis, code
/// ticks and link targets.
pub fn plain(markdown: &str) -> String {
    let lines = markdown.lines().map(|line| {
        let line = line.trim_start();
        let line = line.trim_start_matches('#').trim_start();
        line.strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .unwrap_or(line)
    });
    let text = lines.collect::<Vec<_>>().join(" ");
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '`' | '*' => {}
            // A link keeps its text and drops where it goes.
            ']' if chars.peek() == Some(&'(') => {
                for c in chars.by_ref() {
                    if c == ')' {
                        break;
                    }
                }
            }
            '[' => {}
            c => out.push(c),
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The rows on screen in an area `area` high: from `top`, scrolled
/// `offset` into it, down as far as the rows reach by `height`, each row's
/// height as last drawn. A row not drawn yet, such as one an older page just
/// put above the others, counts as `estimate` high, so the rows lit do not
/// jump to all of those below it until it draws. `None` with no rows or no
/// area.
pub fn visible_rows(
    top: usize,
    offset: f32,
    rows: usize,
    area: f32,
    estimate: f32,
    height: impl Fn(usize) -> Option<f32>,
) -> Option<Range<usize>> {
    if area <= 0. || rows == 0 || top >= rows {
        return None;
    }
    let mut covered = -offset;
    let mut end = top;
    while end < rows && covered < area {
        covered += height(end).unwrap_or(estimate).max(1.);
        end += 1;
    }
    Some(top..end.max(top + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rows_on_screen_are_those_the_area_reaches() {
        let heights = [100., 50., 200., 80., 300.];
        let height = |row: usize| heights.get(row).copied();
        // From the second row, 20 into it, a 260 high area reaches the fourth.
        assert_eq!(visible_rows(1, 20., 5, 260., 100., height), Some(1..4));
        assert_eq!(visible_rows(0, 0., 0, 260., 100., height), None);
        assert_eq!(visible_rows(0, 0., 5, 0., 100., height), None);
    }

    #[test]
    fn a_row_not_drawn_yet_counts_as_the_estimate_not_as_the_rest() {
        // Rows 1 and 2 have not drawn; at 100 each the area ends at row 2.
        let height = |row: usize| (row != 1 && row != 2).then_some(100.);
        assert_eq!(visible_rows(0, 0., 40, 250., 100., height), Some(0..3));
    }

    #[test]
    fn a_short_thread_shows_no_rail() {
        assert_eq!(rail(&[0], Some(0..3), 600.), None);
        assert_eq!(rail(&[], None, 600.), None);
    }

    #[test]
    fn ticks_sit_evenly_apart_while_they_fit() {
        let rail = rail(&[0, 4, 9, 12], None, 600.).unwrap();
        assert_eq!(rail.height, 24.);
        let tops: Vec<f32> = rail.ticks.iter().map(|tick| tick.top).collect();
        assert_eq!(tops, [0., 8., 16., 24.]);
        let turns: Vec<usize> = rail.ticks.iter().map(|tick| tick.turn).collect();
        assert_eq!(turns, [0, 1, 2, 3]);
    }

    #[test]
    fn many_turns_squeeze_the_rail_then_share_ticks() {
        // 60 turns would want 472px; a 400px area leaves 164px.
        let rows: Vec<usize> = (0..60).map(|turn| turn * 3).collect();
        let rail = rail(&rows, None, 400.).unwrap();
        assert_eq!(rail.height, 164.);
        // At least 5px apart: 33 ticks, the last at the bottom.
        assert_eq!(rail.ticks.len(), 33);
        assert_eq!(rail.ticks.last().unwrap().top, 164.);
        assert_eq!(rail.ticks.last().unwrap().turn, 59);
        assert!(
            rail.ticks
                .windows(2)
                .all(|pair| pair[1].top - pair[0].top >= MIN_SPACING)
        );
        // The rail never gets shorter than its least.
        assert_eq!(height(60, 100.), 64.);
    }

    #[test]
    fn the_turns_on_screen_light_their_ticks() {
        // Turns start at rows 0, 5, 10 and 20; rows 7 to 12 show.
        let rail = rail(&[0, 5, 10, 20], Some(7..13), 600.).unwrap();
        let lit: Vec<bool> = rail.ticks.iter().map(|tick| tick.lit).collect();
        // The second turn runs to row 9, so it still shows; the third starts
        // on screen; the last starts below it.
        assert_eq!(lit, [false, true, true, false]);
    }

    #[test]
    fn a_long_answer_keeps_its_turn_lit() {
        // The last turn starts above the screen and runs to the end.
        assert!(turn_visible(20, None, &(30..34)));
        assert!(!turn_visible(20, Some(30), &(30..34)));
        assert!(!turn_visible(0, None, &(0..0)));
    }

    #[test]
    fn a_shared_tick_is_lit_by_any_of_its_turns_and_goes_to_the_first() {
        let rows: Vec<usize> = (0..100).collect();
        let rail = rail(&rows, Some(50..51), 300.).unwrap();
        let lit: Vec<&Tick> = rail.ticks.iter().filter(|tick| tick.lit).collect();
        assert_eq!(lit.len(), 1);
        assert!(lit[0].turn <= 50);
        assert_eq!(
            tick_of(lit[0].turn, 100, rail.ticks.len()),
            tick_of(50, 100, rail.ticks.len())
        );
    }

    #[test]
    fn an_answer_previews_as_plain_text() {
        assert_eq!(
            plain("## Done\n\nI fixed `parse` in **two** places.\n- See [the docs](https://x.dev)"),
            "Done I fixed parse in two places. See the docs"
        );
    }

    #[test]
    fn the_preview_is_the_first_line_with_words() {
        assert_eq!(preview("\n  Fix the build\nthen test"), "Fix the build");
        assert_eq!(preview(""), "");
    }
}
