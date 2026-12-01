//! A small terminal that output is fed through, ported from the `Terminal`
//! class and `appendTerminalOutput` in
//! `upstream/packages/shared/src/terminalOutput.ts`.
//!
//! Only the last [`LIVE_LINES`] lines are in reach of the cursor, and lines do
//! not wrap. Lines that scroll out are settled: they no longer change.

use std::collections::VecDeque;

use super::line::{Line, text_width};
use super::pen::{Pen, csi_params};

/// How much output to keep, in UTF-16 units. Older output is dropped.
pub(super) const MAX_UNITS: usize = 64 * 1024;
/// The lines the cursor can still reach.
const LIVE_LINES: usize = 64;
/// The longest unfinished escape sequence kept for the next frame.
const MAX_PENDING_ESCAPE: usize = 64;
/// Past this many runs, a line folds its oldest ones into plain text.
const MAX_LINE_RUNS: usize = 2048;

const ESC: char = '\u{1b}';

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Saved {
    row: usize,
    col: usize,
    /// `ESC 7` saves the style too, `CSI s` does not.
    pen: Option<Pen>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Screen {
    /// Lines scrolled out of reach, oldest first.
    settled: VecDeque<Line>,
    /// The settled lines' length in UTF-16 units, one more each for its newline.
    settled_units: usize,
    /// The live lines. Never empty.
    lines: Vec<Line>,
    row: usize,
    col: usize,
    pen: Pen,
    saved: Option<Saved>,
    /// An escape sequence that the last frame ended in the middle of.
    pending: String,
    /// Whether output was dropped to stay within the limit.
    pub(super) truncated: bool,
    max_units: usize,
}

impl Default for Screen {
    fn default() -> Self {
        Self::with_limit(MAX_UNITS)
    }
}

/// What starts a string sequence (OSC, DCS, SOS, PM, APC) after ESC.
fn is_string_introducer(c: char) -> bool {
    matches!(c, ']' | 'P' | 'X' | '_' | '^')
}

/// The 8-bit control that stands for ESC and an introducer, as that introducer.
fn c1_introducer(c: char) -> Option<char> {
    match c {
        '\u{90}' => Some('P'),
        '\u{98}' => Some('X'),
        '\u{9b}' => Some('['),
        '\u{9d}' => Some(']'),
        '\u{9e}' => Some('^'),
        '\u{9f}' => Some('_'),
        _ => None,
    }
}

/// Where the escape sequence whose body starts at `body` ends, after the
/// introducer `next`, or `None` when the input ends first.
fn escape_end(input: &str, next: Option<char>, at: usize, body: usize) -> Option<usize> {
    let next = next?;
    // A second ESC restarts the sequence.
    if next == ESC {
        return Some(at);
    }
    let rest = input[body..].char_indices().map(|(i, c)| (body + i, c));
    if next == '[' {
        for (i, c) in rest {
            match c {
                // A new ESC cancels the unfinished CSI, so the next sequence parses intact.
                ESC => return Some(i),
                // CAN and SUB cancel it and are consumed.
                '\u{18}' | '\u{1a}' | '@'..='~' => return Some(i + 1),
                // A non-ASCII character aborts it and is consumed.
                c if !c.is_ascii() => return Some(i + c.len_utf8()),
                _ => {}
            }
        }
        return None;
    }
    if is_string_introducer(next) {
        // ST, or BEL for OSC, ends it. A newline does too, so a stray
        // introducer cannot hide the output after it.
        for (i, c) in rest {
            match c {
                '\u{7}' if next == ']' => return Some(i + 1),
                '\u{18}' | '\u{1a}' | '\u{9c}' => return Some(i + c.len_utf8()),
                '\n' => return Some(i),
                // An ESC that does not start ST ends the string and begins the next sequence.
                ESC => {
                    return match input[i + 1..].chars().next() {
                        None => None,
                        Some('\\') => Some(i + 2),
                        Some(_) => Some(i),
                    };
                }
                _ => {}
            }
        }
        return None;
    }
    // ECMA-35: intermediate bytes (0x20 to 0x2F) and then one final byte.
    let mut cursor = at;
    let mut chars = input[at..].chars();
    let mut last = chars.next();
    while let Some(c @ ' '..='/') = last {
        cursor += c.len_utf8();
        last = chars.next();
    }
    let last = last?;
    // After intermediates, a control or ESC is no final byte: it is handled on its own.
    if cursor > at && !('0'..='~').contains(&last) {
        return Some(cursor);
    }
    Some(cursor + last.len_utf8())
}

impl Screen {
    pub(super) fn with_limit(max_units: usize) -> Self {
        Self {
            settled: VecDeque::new(),
            settled_units: 0,
            lines: vec![Line::default()],
            row: 0,
            col: 0,
            pen: Pen::default(),
            saved: None,
            pending: String::new(),
            truncated: false,
            max_units,
        }
    }

    /// The lines to show, oldest first.
    pub(super) fn lines(&self) -> impl Iterator<Item = &Line> {
        self.settled.iter().chain(&self.lines)
    }

    /// How many lines [`Self::lines`] gives.
    pub(super) fn line_count(&self) -> usize {
        self.settled.len() + self.lines.len()
    }

    /// Applies one chunk of output.
    pub(super) fn feed(&mut self, chunk: &str) {
        let input = std::mem::take(&mut self.pending) + chunk;
        if input.is_empty() {
            return;
        }
        self.pending = self.feed_input(&input);
        self.bound();
    }

    fn write(&mut self, text: &str) {
        let line = &mut self.lines[self.row];
        line.write(self.col, text, self.pen);
        self.col += text_width(text);
        line.cap_runs(MAX_LINE_RUNS);
        if line.units() > self.max_units {
            let removed = line.trim_start(line.units() - self.max_units);
            self.truncated = true;
            self.col = self.col.saturating_sub(removed);
            if let Some(saved) = self.saved.as_mut().filter(|saved| saved.row == self.row) {
                saved.col = saved.col.saturating_sub(removed);
            }
        }
    }

    fn newline(&mut self) {
        self.row += 1;
        self.col = 0;
        if self.row == self.lines.len() {
            self.lines.push(Line::default());
        }
        while self.lines.len() > LIVE_LINES {
            self.scroll_out();
        }
    }

    /// Settles the top live line, and returns its length with its newline.
    fn scroll_out(&mut self) -> usize {
        let line = self.lines.remove(0);
        let units = line.units() + 1;
        self.settled_units += units;
        self.settled.push_back(line);
        self.row = self.row.saturating_sub(1);
        if let Some(saved) = &mut self.saved {
            saved.row = saved.row.saturating_sub(1);
        }
        // Within one large frame, keep the settled lines from growing far past the limit.
        if self.settled_units > 2 * self.max_units {
            self.trim_settled(self.max_units);
        }
        units
    }

    /// Drops settled lines from the top until they take at most `limit`.
    /// A cut that would keep most of a line keeps its end instead.
    fn trim_settled(&mut self, limit: usize) {
        if self.settled_units <= limit {
            return;
        }
        self.truncated = true;
        let mut over = self.settled_units - limit;
        while let Some(front) = self.settled.front() {
            if front.units() + 1 > over {
                break;
            }
            over -= front.units() + 1;
            self.settled_units -= front.units() + 1;
            self.settled.pop_front();
        }
        let Some(front) = self.settled.front_mut() else {
            return;
        };
        if over == 0 {
            return;
        }
        // Drop the partial first line too, unless that would discard most of what is kept.
        if front.units() - over < self.max_units / 4 {
            self.settled_units -= front.units() + 1;
            self.settled.pop_front();
        } else {
            let before = front.units();
            front.trim_start(over);
            self.settled_units -= before - front.units();
        }
    }

    fn move_to(&mut self, row: isize, col: isize) {
        self.row = row.clamp(0, self.lines.len() as isize - 1) as usize;
        // A huge column (ESC [ 999999999 C) would otherwise pad a line past any limit.
        self.col = col.clamp(0, 2 * MAX_UNITS as isize) as usize;
    }

    fn csi(&mut self, params: &str, last: char) {
        if !params
            .bytes()
            .all(|b| b.is_ascii_digit() || b == b';' || b == b':')
            || (last != 'm' && params.contains(':'))
        {
            return;
        }
        let numbers = if params.is_empty() {
            Vec::new()
        } else {
            csi_params(params)
        };
        if last == 'm' {
            self.pen.apply_sgr(&numbers);
            return;
        }
        let (row, col) = (self.row as isize, self.col as isize);
        let count = numbers.first().copied().unwrap_or(1).max(1) as isize;
        let mode = numbers.first().copied().unwrap_or(0);
        match last {
            'A' => self.move_to(row - count, col),
            'B' => self.move_to(row + count, col),
            'C' => self.move_to(row, col.saturating_add(count)),
            'D' => self.move_to(row, col - count),
            'E' => self.move_to(row + count, 0),
            'F' => self.move_to(row - count, 0),
            'G' => self.move_to(row, count - 1),
            // Rows count from the top of the live lines: there is no fixed height.
            'H' | 'f' => {
                let col = numbers.get(1).copied().unwrap_or(1).max(1) as isize;
                self.move_to(count - 1, col - 1);
            }
            'K' => self.lines[self.row].erase(self.col, mode),
            'J' => match mode {
                0 => {
                    self.lines[self.row].erase(self.col, 0);
                    self.lines.truncate(self.row + 1);
                }
                1 => {
                    for line in &mut self.lines[..self.row] {
                        *line = Line::default();
                    }
                    self.lines[self.row].erase(self.col, 1);
                }
                2 => {
                    self.lines = vec![Line::default()];
                    (self.row, self.col) = (0, 0);
                }
                3 => {
                    if !self.settled.is_empty() {
                        self.truncated = true;
                    }
                    self.settled.clear();
                    self.settled_units = 0;
                }
                _ => {}
            },
            's' => {
                self.saved = Some(Saved {
                    row: self.row,
                    col: self.col,
                    pen: None,
                });
            }
            'u' => {
                if let Some(saved) = self.saved {
                    self.move_to(saved.row as isize, saved.col as isize);
                }
            }
            _ => {}
        }
    }

    /// Applies a whole escape sequence, normalized to start with ESC and its
    /// 7-bit introducer.
    fn escape(&mut self, sequence: &str) {
        let mut chars = sequence.chars().skip(1);
        match (chars.next(), chars.next()) {
            (Some('['), _) => {
                let last = sequence.chars().last().unwrap_or(ESC);
                let end = sequence.len() - last.len_utf8();
                self.csi(sequence.get(2..end).unwrap_or(""), last);
            }
            (Some('7'), None) => {
                self.saved = Some(Saved {
                    row: self.row,
                    col: self.col,
                    pen: Some(self.pen),
                });
            }
            (Some('8'), None) => {
                if let Some(saved) = self.saved {
                    self.move_to(saved.row as isize, saved.col as isize);
                    if let Some(pen) = saved.pen {
                        self.pen = pen;
                    }
                }
            }
            (Some('M'), None) => self.move_to(self.row as isize - 1, self.col as isize),
            _ => {}
        }
    }

    /// Applies a control character, and tells whether it was one that moves
    /// the cursor or rings the bell.
    fn control(&mut self, c: char) -> bool {
        match c {
            '\n' => self.newline(),
            '\r' => self.col = 0,
            '\u{8}' => self.col = self.col.saturating_sub(1),
            '\u{7}' => {}
            _ => return false,
        }
        true
    }

    /// Applies `input`, and returns the unfinished escape sequence at its end.
    fn feed_input(&mut self, input: &str) -> String {
        let mut printable = 0;
        let mut index = 0;
        while let Some(c) = input[index..].chars().next() {
            let code = c as u32;
            if c == '\t' || (code >= 0x20 && code != 0x7f && !(0x80..=0x9f).contains(&code)) {
                index += c.len_utf8();
                continue;
            }
            if index > printable {
                self.write(&input[printable..index]);
            }
            printable = index + c.len_utf8();
            let c1 = c1_introducer(c);
            if c != ESC && c1.is_none() {
                self.control(c);
                index = printable;
                continue;
            }
            // `at` is where the introducer is, `body` where what follows it starts.
            let (at, next, body) = match c1 {
                Some(introducer) => (index, Some(introducer), printable),
                None => {
                    let mut at = printable;
                    // Controls between ESC and its introducer apply now.
                    while let Some(c) = input[at..].chars().next() {
                        if !self.control(c) {
                            break;
                        }
                        at += c.len_utf8();
                    }
                    let next = input[at..].chars().next();
                    (at, next, at + next.map_or(0, char::len_utf8))
                }
            };
            let end = escape_end(input, next, at, body);
            let rest = &input[if c1.is_some() { body } else { at }..end.unwrap_or(input.len())];
            let mut sequence = String::from(ESC);
            sequence.extend(c1);
            if next == Some('[') {
                // Controls inside a CSI apply now and are left out of it.
                for c in rest.chars() {
                    if !matches!(c, '\u{7}' | '\u{8}' | '\n' | '\r') {
                        sequence.push(c);
                    } else {
                        self.control(c);
                    }
                }
            } else {
                sequence.push_str(rest);
            }
            let Some(end) = end else {
                if sequence.encode_utf16().count() <= MAX_PENDING_ESCAPE {
                    return sequence;
                }
                // Keep the introducer, and a possible start of ST, so a long
                // string stays hidden until it ends.
                let mut chars = sequence.chars().skip(1);
                return match chars.next() {
                    Some(introducer) if is_string_introducer(introducer) => {
                        let mut kept = format!("{ESC}{introducer}");
                        if sequence.ends_with(ESC) {
                            kept.push(ESC);
                        }
                        kept
                    }
                    _ => String::new(),
                };
            };
            self.escape(&sequence);
            index = end;
            printable = end;
        }
        if input.len() > printable {
            self.write(&input[printable..]);
        }
        String::new()
    }

    /// Keeps the shown output within the limit after a frame.
    fn bound(&mut self) {
        let max = self.max_units;
        let line_units = |lines: &[Line]| -> usize {
            lines.iter().map(|line| line.units() + 1).sum::<usize>() - 1
        };
        let mut window = line_units(&self.lines);
        while window > max && self.row > 0 {
            window -= self.scroll_out();
        }
        // Lines below a cursor that moved up cannot scroll out: they keep only their ends.
        if window > max {
            let mut budget = max.saturating_sub(line_units(&self.lines[..=self.row]));
            for row in self.row + 1..self.lines.len() {
                budget = budget.saturating_sub(1);
                let line = &mut self.lines[row];
                let keep = line.units().min(budget);
                if keep < line.units() {
                    self.truncated = true;
                    let removed = line.trim_start(line.units() - keep);
                    if let Some(saved) = self.saved.as_mut().filter(|saved| saved.row == row) {
                        saved.col = saved.col.saturating_sub(removed);
                    }
                }
                budget = budget.saturating_sub(line.units());
            }
            window = line_units(&self.lines);
        }
        self.trim_settled(max.saturating_sub(window));
    }
}
