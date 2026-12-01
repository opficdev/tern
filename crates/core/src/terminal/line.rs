//! One line of output as runs of text in one style.

use unicode_width::UnicodeWidthChar as _;

use super::pen::Pen;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Run {
    pub pen: Pen,
    pub text: String,
}

/// A line, with its width in terminal columns and its length in UTF-16 units
/// (what upstream's limits count) kept up to date.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Line {
    runs: Vec<Run>,
    width: usize,
    units: usize,
}

pub(super) fn char_width(c: char) -> usize {
    c.width().unwrap_or(1)
}

pub(super) fn text_width(text: &str) -> usize {
    if text.is_ascii() {
        text.len()
    } else {
        text.chars().map(char_width).sum()
    }
}

fn units(text: &str) -> usize {
    if text.is_ascii() {
        text.len()
    } else {
        text.chars().map(char::len_utf16).sum()
    }
}

/// Adds `text` to `runs`, joining it to the last run when the style is the same.
fn push_run(runs: &mut Vec<Run>, pen: Pen, text: &str) {
    if text.is_empty() {
        return;
    }
    match runs.last_mut() {
        Some(last) if last.pen == pen => last.text.push_str(text),
        _ => runs.push(Run {
            pen,
            text: text.to_owned(),
        }),
    }
}

impl Line {
    fn from_runs(runs: Vec<Run>) -> Self {
        let width = runs.iter().map(|run| text_width(&run.text)).sum();
        let units = runs.iter().map(|run| units(&run.text)).sum();
        Self { runs, width, units }
    }

    pub fn runs(&self) -> &[Run] {
        &self.runs
    }

    pub(super) fn units(&self) -> usize {
        self.units
    }

    /// The runs between columns `start` and `end`. Cutting through a wide glyph
    /// leaves spaces in the cells it kept.
    fn slice(&self, start: usize, end: usize, out: &mut Vec<Run>) {
        let mut col = 0;
        // The cells of the last glyph that takes room, which a mark joins.
        let (mut base, mut base_end) = (0, 0);
        for run in &self.runs {
            if run.text.is_ascii() {
                let run_end = col + run.text.len();
                if run_end > start && col < end {
                    let from = start.saturating_sub(col);
                    let to = (end - col).min(run.text.len());
                    push_run(out, run.pen, &run.text[from..to]);
                }
                (base, base_end, col) = (run_end - 1, run_end, run_end);
                continue;
            }
            let mut text = String::new();
            for c in run.text.chars() {
                let width = char_width(c);
                if width > 0 {
                    (base, base_end) = (col, col + width);
                }
                if width == 0 {
                    if base >= start && base < end && base_end <= end {
                        text.push(c);
                    }
                } else if col < end && col + width > start {
                    if col >= start && col + width <= end {
                        text.push(c);
                    } else {
                        // Overwriting either half of a wide glyph clears its other cell.
                        let cells = end.min(col + width) - start.max(col);
                        text.extend(std::iter::repeat_n(' ', cells));
                    }
                }
                col += width;
            }
            push_run(out, run.pen, &text);
        }
    }

    /// Writes `text` at column `col`, over what is there, padding with spaces
    /// when the line is shorter.
    pub(super) fn write(&mut self, col: usize, text: &str, pen: Pen) {
        if col == self.width {
            push_run(&mut self.runs, pen, text);
            self.width += text_width(text);
            self.units += units(text);
            return;
        }
        let mut runs = Vec::new();
        self.slice(0, col.min(self.width), &mut runs);
        if col > self.width {
            push_run(&mut runs, Pen::default(), &" ".repeat(col - self.width));
        }
        push_run(&mut runs, pen, text);
        self.slice(col + text_width(text), self.width, &mut runs);
        *self = Self::from_runs(runs);
    }

    /// Erase in line: 0 from the cursor to the end, 1 from the start to the
    /// cursor, 2 the whole line.
    pub(super) fn erase(&mut self, col: usize, mode: u32) {
        let mut runs = Vec::new();
        match mode {
            0 => self.slice(0, col, &mut runs),
            1 => {
                let blank = (col + 1).min(self.width);
                push_run(&mut runs, Pen::default(), &" ".repeat(blank));
                self.slice(col + 1, self.width, &mut runs);
            }
            2 => {}
            _ => return,
        }
        *self = Self::from_runs(runs);
    }

    /// Folds the oldest runs into one plain run once a line holds more than
    /// `max`, so color-per-character output stays cheap to edit.
    pub(super) fn cap_runs(&mut self, max: usize) {
        if self.runs.len() <= max {
            return;
        }
        let keep = self.runs.len() - max / 8;
        let plain: String = self.runs.drain(..keep).map(|run| run.text).collect();
        self.runs.insert(
            0,
            Run {
                pen: Pen::default(),
                text: plain,
            },
        );
    }

    /// Drops at least `count` UTF-16 units from the start, ending on a whole
    /// character with no mark left detached from its base. Returns the columns
    /// dropped.
    pub(super) fn trim_start(&mut self, count: usize) -> usize {
        let mut remaining = count;
        let (mut removed_width, mut removed_units) = (0, 0);
        let mut dropped = 0;
        while dropped < self.runs.len() {
            let run = &self.runs[dropped];
            let (mut cut, mut cut_units) = (0, 0);
            for c in run.text.chars() {
                if cut_units >= remaining {
                    break;
                }
                cut += c.len_utf8();
                cut_units += c.len_utf16();
            }
            while let Some(c) = run.text[cut..].chars().next() {
                let before = run.text[..cut].chars().rev().chain(
                    self.runs[..dropped]
                        .iter()
                        .rev()
                        .flat_map(|run| run.text.chars().rev()),
                );
                if !detached(c, before) {
                    break;
                }
                cut += c.len_utf8();
                cut_units += c.len_utf16();
            }
            removed_width += text_width(&run.text[..cut]);
            removed_units += cut_units;
            remaining = remaining.saturating_sub(cut_units);
            if cut < run.text.len() {
                self.runs[dropped].text.drain(..cut);
                break;
            }
            dropped += 1;
        }
        self.runs.drain(..dropped);
        self.width -= removed_width;
        self.units -= removed_units;
        removed_width
    }
}

fn is_regional_indicator(c: char) -> bool {
    ('\u{1f1e6}'..='\u{1f1ff}').contains(&c)
}

fn is_variation_selector(c: char) -> bool {
    ('\u{fe00}'..='\u{fe0f}').contains(&c) || ('\u{e0100}'..='\u{e01ef}').contains(&c)
}

/// Whether `c` belongs to the character before it (`before`, nearest first),
/// so a cut must not start a line with it.
fn detached(c: char, mut before: impl Iterator<Item = char>) -> bool {
    if char_width(c) == 0 {
        return true;
    }
    // A skin tone joins the emoji before it.
    if ('\u{1f3fb}'..='\u{1f3ff}').contains(&c) {
        return before
            .find(|c| !is_variation_selector(*c))
            .is_some_and(|base| !base.is_ascii() && char_width(base) == 2);
    }
    // Flags are pairs of regional indicators.
    if is_regional_indicator(c) {
        return before.take_while(|c| is_regional_indicator(*c)).count() % 2 == 1;
    }
    false
}
