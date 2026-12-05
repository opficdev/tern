//! Folding a command's output through a small terminal, ported from upstream's
//! `packages/shared/src/terminalOutput.ts` (`appendTerminalOutput`, `terminalOutputTail`,
//! `normalizeTerminalOutput`): SGR sequences set the style, a carriage return or a cursor move
//! writes over what is there, other escape sequences are dropped, and only the last 64 lines
//! stay addressable. The text it leaves holds only SGR escapes, reset at each line's end.
//!
//! Text is kept as UTF-16 code units, as JavaScript strings are, since the budgets, the cuts and
//! the cursor arithmetic upstream does count them; columns count terminal cells, from the
//! Unicode tables `scripts/record-terminal-tables.mjs` records from upstream's Node.
//! `terminalOutputResumeText`, which only live output deltas need, is not ported: the bridge's
//! drivers send none.

use super::tables;

/// `TERMINAL_OUTPUT_TAIL_CHARS`: the default tail, in UTF-16 code units.
pub const TAIL_CHARS: usize = 64 * 1024;
/// `LIVE_LINES`.
const LIVE_LINES: usize = 64;
/// `MAX_PENDING_ESCAPE`.
const MAX_PENDING_ESCAPE: usize = 64;
/// `MAX_LINE_RUNS`.
const MAX_LINE_RUNS: usize = 2_048;

const ESC: u16 = 0x1b;
const NEWLINE: u16 = b'\n' as u16;

type Text = Vec<u16>;

fn utf16(text: &str) -> Text {
    text.encode_utf16().collect()
}

fn in_table(table: &[(u32, u32)], code: u32) -> bool {
    table
        .binary_search_by(|&(start, end)| {
            if end < code {
                std::cmp::Ordering::Less
            } else if start > code {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// The code point at `index` as `codePointAt` reads it, and its length in units.
fn code_point_at(text: &[u16], index: usize) -> (u32, usize) {
    let unit = text[index];
    if (0xd800..=0xdbff).contains(&unit)
        && let Some(&low) = text.get(index + 1)
        && (0xdc00..=0xdfff).contains(&low)
    {
        let code = 0x10000 + ((u32::from(unit) - 0xd800) << 10) + (u32::from(low) - 0xdc00);
        return (code, 2);
    }
    (u32::from(unit), 1)
}

/// The characters of `text` as `for…of` yields them: code points, lone surrogates alone.
fn characters(text: &[u16]) -> impl Iterator<Item = (u32, usize)> + '_ {
    let mut index = 0;
    std::iter::from_fn(move || {
        if index >= text.len() {
            return None;
        }
        let (code, length) = code_point_at(text, index);
        index += length;
        Some((code, length))
    })
}

fn is_ascii(text: &[u16]) -> bool {
    text.iter().all(|&unit| unit < 0x80)
}

/// `characterWidth`.
fn character_width(code: u32) -> usize {
    if in_table(tables::ZERO_WIDTH, code) {
        0
    } else if in_table(tables::WIDE, code) {
        2
    } else {
        1
    }
}

/// `textWidth`.
fn text_width(text: &[u16]) -> usize {
    if is_ascii(text) {
        return text.len();
    }
    characters(text)
        .map(|(code, _)| character_width(code))
        .sum()
}

/// `emojiBaseBefore`.
fn emoji_base_before(preceding: impl Iterator<Item = u32>) -> bool {
    for code in preceding {
        if !in_table(tables::VARIATION_SELECTOR, code) {
            return in_table(tables::EMOJI_MODIFIER_BASE, code);
        }
    }
    false
}

/// `isDetachedTailStart`: a mark, a modifier on an emoji or the second of a flag's pair, which a
/// cut must not leave at the start of what it keeps.
fn is_detached_tail_start<I: Iterator<Item = u32>>(code: u32, preceding: impl Fn() -> I) -> bool {
    if in_table(tables::DETACHED_MARK, code) {
        return true;
    }
    if in_table(tables::EMOJI_MODIFIER, code) {
        return emoji_base_before(preceding());
    }
    if in_table(tables::REGIONAL_INDICATOR, code) {
        let mut odd = false;
        for code in preceding() {
            if !in_table(tables::REGIONAL_INDICATOR, code) {
                break;
            }
            odd = !odd;
        }
        return odd;
    }
    false
}

/// `previousCharacters`: the characters before `end`, last first, past SGR sequences.
fn previous_characters(text: &[u16], end: usize) -> impl Iterator<Item = u32> + '_ {
    let mut end = end;
    std::iter::from_fn(move || {
        while end > 0 {
            if text[end - 1] == u16::from(b'm') {
                let mut start = end - 1;
                while start > 0 && matches!(text[start - 1], 0x30..=0x3b) {
                    start -= 1;
                }
                if start >= 2 && text[start - 2] == ESC && text[start - 1] == u16::from(b'[') {
                    end = start - 2;
                    continue;
                }
            }
            let pair = if end >= 2 {
                code_point_at(text, end - 2).0
            } else {
                0
            };
            let start = end - if pair > 0xffff { 2 } else { 1 };
            let code = code_point_at(&text[..end], start).0;
            end = start;
            return Some(code);
        }
        None
    })
}

/// A run of text in one style; `pen` is canonical SGR parameters, empty for the default.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Run {
    pen: String,
    text: Text,
}

/// A line's runs, with its width and length kept as upstream caches them, so a write at its end
/// does not measure it again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Line {
    runs: Vec<Run>,
    width: usize,
    length: usize,
}

impl Line {
    fn new() -> Self {
        Self::default()
    }

    /// `pushRun`.
    fn push(&mut self, pen: &str, text: &[u16]) {
        if text.is_empty() {
            return;
        }
        self.width += text_width(text);
        self.length += text.len();
        if let Some(last) = self.runs.last_mut()
            && last.pen == pen
        {
            last.text.extend_from_slice(text);
            return;
        }
        self.runs.push(Run {
            pen: pen.to_owned(),
            text: text.to_vec(),
        });
    }
}

/// `lineLength`: UTF-16 units.
fn line_length(line: &Line) -> usize {
    line.length
}

/// `lineWidth`: terminal columns.
fn line_width(line: &Line) -> usize {
    line.width
}

/// `previousRunCharacters`.
fn previous_run_characters(
    runs: &[Run],
    index: usize,
    end: usize,
) -> impl Iterator<Item = u32> + '_ {
    (0..=index).rev().flat_map(move |previous| {
        let text = &runs[previous].text;
        previous_characters(text, if previous == index { end } else { text.len() })
    })
}

fn spaces(count: usize) -> Text {
    vec![u16::from(b' '); count]
}

/// `sliceLine`: the columns from `start` to `end`.
fn slice_line(line: &Line, start: usize, end: usize) -> Line {
    let mut out = Line::new();
    let mut col = 0;
    let mut base: isize = 0;
    let mut base_end = 0;
    for run in &line.runs {
        if is_ascii(&run.text) {
            let run_end = col + run.text.len();
            if run_end > start && col < end {
                let from = start.saturating_sub(col);
                let to = run.text.len().min(end - col);
                out.push(&run.pen, &run.text[from..to]);
            }
            base = run_end as isize - 1;
            base_end = run_end;
            col = run_end;
            continue;
        }
        let mut text = Text::new();
        let mut index = 0;
        for (code, length) in characters(&run.text) {
            let character = &run.text[index..index + length];
            index += length;
            let width = character_width(code);
            if width > 0 {
                base = col as isize;
                base_end = col + width;
            }
            if width == 0 {
                if base >= start as isize && base < end as isize && base_end <= end {
                    text.extend_from_slice(character);
                }
            } else if col < end && col + width > start {
                // Overwriting either half of a wide glyph clears that glyph's other cell.
                if col >= start && col + width <= end {
                    text.extend_from_slice(character);
                } else {
                    text.extend(spaces(end.min(col + width) - start.max(col)));
                }
            }
            col += width;
        }
        out.push(&run.pen, &text);
    }
    out
}

/// `trimLineStart`: drops `count` units from the line's start, then any detached marks; the
/// columns it removed.
fn trim_line_start(line: &mut Line, count: usize) -> usize {
    let runs = &mut line.runs;
    let mut removed_width = 0;
    let mut removed_units = 0;
    let mut dropped = 0;
    let mut remaining = count;
    while dropped < runs.len() {
        let length = runs[dropped].text.len();
        let mut cut = remaining.min(length);
        // A retained tail must start at a complete character, with no detached marks.
        while cut < length {
            let (code, size) = code_point_at(&runs[dropped].text, cut);
            if !is_detached_tail_start(code, || previous_run_characters(runs, dropped, cut)) {
                break;
            }
            cut += size;
        }
        let run = &mut runs[dropped];
        removed_width += text_width(&run.text[..cut]);
        removed_units += cut;
        remaining = remaining.saturating_sub(cut);
        if cut < run.text.len() {
            run.text.drain(..cut);
            break;
        }
        dropped += 1;
    }
    runs.drain(..dropped);
    line.width -= removed_width;
    line.length -= removed_units;
    removed_width
}

/// `writeLine`.
fn write_line(line: &Line, col: usize, text: &[u16], pen: &str) -> Line {
    let length = line_width(line);
    if col == length {
        let mut runs = line.clone();
        runs.push(pen, text);
        return runs;
    }
    let mut runs = Line::new();
    for run in slice_line(line, 0, col.min(length)).runs {
        runs.push(&run.pen, &run.text);
    }
    if col > length {
        runs.push("", &spaces(col - length));
    }
    runs.push(pen, text);
    for run in slice_line(line, col + text_width(text), length).runs {
        runs.push(&run.pen, &run.text);
    }
    runs
}

/// `eraseLine`: 0 cursor to end, 1 start to cursor, 2 whole line.
fn erase_line(line: &Line, col: usize, mode: f64) -> Line {
    let length = line_width(line);
    if mode == 0.0 {
        return slice_line(line, 0, col);
    }
    if mode == 1.0 {
        let mut runs = Line::new();
        runs.push("", &spaces((col + 1).min(length)));
        for run in slice_line(line, col + 1, length).runs {
            runs.push(&run.pen, &run.text);
        }
        return runs;
    }
    if mode == 2.0 {
        Line::new()
    } else {
        line.clone()
    }
}

/// `sgr`.
fn sgr(pen: &str) -> Text {
    if pen.is_empty() {
        utf16("\u{1b}[0m")
    } else {
        utf16(&format!("\u{1b}[0;{pen}m"))
    }
}

/// `serializeLine`.
fn serialize_line(line: &Line) -> Text {
    let mut out = Text::new();
    let mut current = "";
    for run in &line.runs {
        if run.pen != current {
            out.extend(sgr(&run.pen));
            current = &run.pen;
        }
        out.extend_from_slice(&run.text);
    }
    if !current.is_empty() {
        out.extend(sgr(""));
    }
    out
}

#[derive(Debug, Default)]
struct Attributes {
    bold: bool,
    dim: bool,
    italic: bool,
    underline: bool,
    strike: bool,
    inverse: bool,
    fg: String,
    bg: String,
}

/// `Number` of a parameter: digits only reach it, and an empty one is 0.
fn number(text: &str) -> f64 {
    if text.is_empty() {
        0.0
    } else {
        text.parse().unwrap_or(f64::NAN)
    }
}

/// JavaScript's `String(number)` for the integers a pen holds.
fn js_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e21 {
        format!("{value:.0}")
    } else {
        value.to_string()
    }
}

/// `ToInt32(value) & 255`.
fn byte(value: f64) -> u32 {
    if !value.is_finite() {
        return 0;
    }
    let wrapped = value.trunc().rem_euclid(4_294_967_296.0);
    (wrapped as u64 as u32) & 255
}

fn parse_pen(pen: &str) -> Attributes {
    let mut attributes = Attributes::default();
    if !pen.is_empty() {
        let params: Vec<f64> = pen.split(';').map(number).collect();
        apply_sgr(&mut attributes, &params);
    }
    attributes
}

fn format_pen(attributes: &Attributes) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for (on, code) in [
        (attributes.bold, "1"),
        (attributes.dim, "2"),
        (attributes.italic, "3"),
        (attributes.underline, "4"),
        (attributes.inverse, "7"),
        (attributes.strike, "9"),
    ] {
        if on {
            parts.push(code);
        }
    }
    if !attributes.fg.is_empty() {
        parts.push(&attributes.fg);
    }
    if !attributes.bg.is_empty() {
        parts.push(&attributes.bg);
    }
    parts.join(";")
}

/// `extendedColor`: a 5;n or 2;r;g;b color, and the next index.
fn extended_color(code: f64, params: &[f64], index: usize) -> (Option<String>, usize) {
    let code = js_number(code);
    match params.get(index + 1) {
        Some(&5.0) => match params.get(index + 2) {
            Some(&value) if value <= 255.0 => {
                (Some(format!("{code};5;{}", js_number(value))), index + 3)
            }
            _ => (None, index + 3),
        },
        Some(&2.0) => match (
            params.get(index + 2),
            params.get(index + 3),
            params.get(index + 4),
        ) {
            (Some(&r), Some(&g), Some(&b)) => (
                Some(format!("{code};2;{};{};{}", byte(r), byte(g), byte(b))),
                index + 5,
            ),
            _ => (None, index + 5),
        },
        _ => (None, index + 2),
    }
}

/// `applySgr`.
fn apply_sgr(attributes: &mut Attributes, params: &[f64]) {
    let reset = [0.0];
    let params = if params.is_empty() {
        &reset[..]
    } else {
        params
    };
    let mut index = 0;
    while index < params.len() {
        let code = params[index];
        if code == 0.0 || code.is_nan() {
            *attributes = Attributes::default();
        } else if code == 1.0 {
            attributes.bold = true;
        } else if code == 2.0 {
            attributes.dim = true;
        } else if code == 3.0 {
            attributes.italic = true;
        } else if code == 4.0 {
            attributes.underline = true;
        } else if code == 7.0 {
            attributes.inverse = true;
        } else if code == 9.0 {
            attributes.strike = true;
        } else if code == 22.0 {
            attributes.bold = false;
            attributes.dim = false;
        } else if code == 23.0 {
            attributes.italic = false;
        } else if code == 24.0 {
            attributes.underline = false;
        } else if code == 27.0 {
            attributes.inverse = false;
        } else if code == 29.0 {
            attributes.strike = false;
        } else if (30.0..=37.0).contains(&code) && code.fract() == 0.0
            || (90.0..=97.0).contains(&code) && code.fract() == 0.0
        {
            attributes.fg = js_number(code);
        } else if (40.0..=47.0).contains(&code) && code.fract() == 0.0
            || (100.0..=107.0).contains(&code) && code.fract() == 0.0
        {
            attributes.bg = js_number(code);
        } else if code == 39.0 {
            attributes.fg.clear();
        } else if code == 49.0 {
            attributes.bg.clear();
        } else if code == 38.0 || code == 48.0 || code == 58.0 {
            // 58 (underline colour) is consumed but not kept: nothing renders it.
            let (color, next) = extended_color(code, params, index);
            if let Some(color) = color
                && code != 58.0
            {
                if code == 38.0 {
                    attributes.fg = color;
                } else {
                    attributes.bg = color;
                }
            }
            index = next;
            continue;
        }
        index += 1;
    }
}

/// `csiParams`: colon sub-parameters folded into the semicolon form.
fn csi_params(params: &str) -> Vec<f64> {
    #[derive(Clone, Copy)]
    enum Pending {
        Code,
        Mode,
        Values(u32),
    }
    let mut numbers = Vec::new();
    let mut pending = Pending::Code;
    for part in params.split(';') {
        let mut sub: Vec<f64> = part.split(':').map(number).collect();
        let head = sub[0];
        match pending {
            Pending::Values(count) => {
                numbers.push(head);
                pending = if count > 1 {
                    Pending::Values(count - 1)
                } else {
                    Pending::Code
                };
                continue;
            }
            Pending::Mode => {
                pending = Pending::Code;
                if sub.len() == 1 {
                    numbers.push(head);
                    if head == 5.0 {
                        pending = Pending::Values(1);
                    } else if head == 2.0 {
                        pending = Pending::Values(3);
                    }
                    continue;
                }
                // xterm also takes the mode's fields after colons (`38;2:255:0:0`).
                if head == 2.0 && sub.len() >= 5 {
                    sub.remove(1);
                }
                let take = if head == 5.0 {
                    2
                } else if head == 2.0 {
                    4
                } else {
                    1
                };
                numbers.extend(sub.iter().take(take));
                continue;
            }
            Pending::Code => {}
        }
        if sub.len() == 1 {
            numbers.push(head);
            if head == 38.0 || head == 48.0 || head == 58.0 {
                pending = Pending::Mode;
            }
            continue;
        }
        if head != 38.0 && head != 48.0 && head != 58.0 {
            // Other sub-parameters pick a style variant (`4:3` curly underline); keep only the
            // head, except that `4:0` turns underline off.
            numbers.push(if head == 4.0 && sub[1] == 0.0 {
                24.0
            } else {
                head
            });
            continue;
        }
        if sub[1] == 2.0 && sub.len() >= 6 {
            sub.remove(2);
        }
        // The group is one parameter, so fields past its mode's length must not leak out as
        // SGR codes of their own. Indexed colour has no colour-space id.
        let take = if sub[1] == 5.0 {
            3
        } else if sub[1] == 2.0 {
            5
        } else {
            2
        };
        numbers.extend(sub.iter().take(take));
    }
    numbers
}

/// `STRING_SEQUENCE_INTRODUCERS`.
fn is_string_introducer(unit: u16) -> bool {
    matches!(unit, 0x5d | 0x50 | 0x58 | 0x5f | 0x5e)
}

/// `C1_INTRODUCERS`.
fn is_c1_introducer(unit: u16) -> bool {
    matches!(unit, 0x90 | 0x98 | 0x9b | 0x9d | 0x9e | 0x9f)
}

/// `escapeLength`: the length of a complete escape sequence whose introducer follows `index`
/// (which is -1 for a C1 introducer at the input's start), or `None` while it is unfinished.
fn escape_length(input: &[u16], index: isize, next: Option<u16>) -> Option<usize> {
    let next = next?;
    let length = |cursor: usize| (cursor as isize - index) as usize;
    let first = (index + 2) as usize;
    // A second ESC restarts the sequence.
    if next == ESC {
        return Some(1);
    }
    if next == u16::from(b'[') {
        for cursor in first..input.len() {
            let code = input[cursor];
            // Like xterm.js, a new ESC cancels an unfinished CSI so the next sequence parses.
            if code == ESC {
                return Some(length(cursor));
            }
            // CAN and SUB cancel the CSI and are consumed.
            if code == 0x18 || code == 0x1a || (0x40..=0x7e).contains(&code) {
                return Some(length(cursor) + 1);
            }
            // Like xterm.js, a non-ASCII code point aborts the CSI and is consumed, both halves
            // of a surrogate pair.
            if code >= 0x80 {
                if (0xd800..=0xdbff).contains(&code) {
                    let low = *input.get(cursor + 1)?;
                    if (0xdc00..=0xdfff).contains(&low) {
                        return Some(length(cursor) + 2);
                    }
                }
                return Some(length(cursor) + 1);
            }
        }
        return None;
    }
    if is_string_introducer(next) {
        // ST (and BEL for OSC) ends string sequences; a newline stops them too, so stray binary
        // introducers cannot hide later output.
        for cursor in first..input.len() {
            let unit = input[cursor];
            if (next == 0x5d && unit == 0x07) || matches!(unit, 0x18 | 0x1a | 0x9c) {
                return Some(length(cursor) + 1);
            }
            if unit == NEWLINE {
                return Some(length(cursor));
            }
            // Like xterm.js, an ESC that does not start ST ends the string and begins the next
            // sequence.
            if unit == ESC {
                let after = *input.get(cursor + 1)?;
                return Some(if after == u16::from(b'\\') {
                    length(cursor) + 2
                } else {
                    length(cursor)
                });
            }
        }
        return None;
    }
    // ECMA-35: intermediate bytes (0x20-0x2F) precede one final byte.
    let mut cursor = (index + 1) as usize;
    while cursor < input.len() && (0x20..=0x2f).contains(&input[cursor]) {
        cursor += 1;
    }
    if cursor >= input.len() {
        return None;
    }
    // After intermediates, a control or ESC is not a final byte; end before it.
    let last = input[cursor];
    if cursor as isize > index + 1 && !(0x30..=0x7e).contains(&last) {
        return Some(length(cursor));
    }
    if (0xd800..=0xdbff).contains(&last) {
        let low = *input.get(cursor + 1)?;
        if (0xdc00..=0xdfff).contains(&low) {
            return Some(length(cursor) + 2);
        }
    }
    Some(length(cursor) + 1)
}

/// `indexOf` on units.
fn index_of(text: &[u16], needle: &[u16], from: usize) -> Option<usize> {
    if from > text.len() {
        return None;
    }
    if needle.is_empty() {
        return Some(from);
    }
    text[from..]
        .windows(needle.len())
        .position(|window| window == needle)
        .map(|found| found + from)
}

fn starts_with_at(text: &[u16], prefix: &[u16], at: usize) -> bool {
    text.get(at..at + prefix.len()) == Some(prefix)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Saved {
    row: usize,
    col: usize,
    pen: Option<String>,
}

/// `TerminalScreen`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Screen {
    settled: (Text, Text),
    /// Never empty.
    lines: Vec<Line>,
    row: usize,
    col: usize,
    pen: String,
    saved: Option<Saved>,
}

/// `TerminalOutputState`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct State {
    /// Fixed lines followed by the live window; holds only SGR escapes.
    text: Text,
    truncated: bool,
    /// An unfinished escape sequence or high surrogate awaiting the next chunk.
    pending: Text,
    screen: Screen,
}

impl Default for State {
    /// `EMPTY_TERMINAL_OUTPUT`.
    fn default() -> Self {
        Self {
            text: Text::new(),
            truncated: false,
            pending: Text::new(),
            screen: Screen {
                settled: (Text::new(), Text::new()),
                lines: vec![Line::new()],
                row: 0,
                col: 0,
                pen: String::new(),
                saved: None,
            },
        }
    }
}

impl State {
    pub fn text(&self) -> String {
        String::from_utf16_lossy(&self.text)
    }

    pub fn truncated(&self) -> bool {
        self.truncated
    }
}

struct Terminal {
    settled_head: Text,
    settled_tail: Text,
    lines: Vec<Line>,
    row: usize,
    col: usize,
    pen: String,
    saved: Option<Saved>,
    /// Output was discarded on purpose (scrollback cleared or window over budget).
    dropped: bool,
    max_chars: usize,
}

impl Terminal {
    fn new(screen: &Screen, max_chars: usize) -> Self {
        Self {
            settled_head: screen.settled.0.clone(),
            settled_tail: screen.settled.1.clone(),
            lines: screen.lines.clone(),
            row: screen.row,
            col: screen.col,
            pen: screen.pen.clone(),
            saved: screen.saved.clone(),
            dropped: false,
            max_chars,
        }
    }

    fn write(&mut self, text: &[u16]) {
        let mut line = std::mem::take(&mut self.lines[self.row]);
        if self.col == line_width(&line) {
            line.push(&self.pen, text);
        } else {
            line = write_line(&line, self.col, text, &self.pen);
        }
        self.col += text_width(text);
        if line.runs.len() > MAX_LINE_RUNS {
            // Flatten old runs so later trimming stays cheap.
            let keep = line.runs.len() - MAX_LINE_RUNS / 8;
            let plain: Text = line.runs[..keep]
                .iter()
                .flat_map(|run| run.text.iter().copied())
                .collect();
            let mut runs = vec![Run {
                pen: String::new(),
                text: plain,
            }];
            runs.extend(line.runs.drain(keep..));
            line.runs = runs;
        }
        // The output budget is UTF-16 units; cursor positions are terminal columns.
        let current = line_length(&line);
        if current > self.max_chars {
            let removed = trim_line_start(&mut line, current - self.max_chars);
            self.dropped = true;
            self.col = self.col.saturating_sub(removed);
            if let Some(saved) = &mut self.saved
                && saved.row == self.row
            {
                saved.col = saved.col.saturating_sub(removed);
            }
        }
        self.lines[self.row] = line;
    }

    fn newline(&mut self) {
        self.row += 1;
        self.col = 0;
        if self.row == self.lines.len() {
            self.lines.push(Line::new());
        }
        while self.lines.len() > LIVE_LINES {
            self.scroll_out();
        }
    }

    /// `scrollOut`: the line's length in units.
    fn scroll_out(&mut self) -> usize {
        let line = self.lines.remove(0);
        let length = line_length(&line);
        self.settle(&line);
        self.row = self.row.saturating_sub(1);
        if let Some(saved) = &mut self.saved {
            saved.row = saved.row.saturating_sub(1);
        }
        length
    }

    fn settle(&mut self, line: &Line) {
        self.settled_tail.extend(serialize_line(line));
        self.settled_tail.push(NEWLINE);
        if self.settled_head.len() + self.settled_tail.len() > 2 * self.max_chars {
            let parts = tail_parts(
                vec![
                    std::mem::take(&mut self.settled_head),
                    std::mem::take(&mut self.settled_tail),
                ],
                self.max_chars,
            )
            .0;
            let mut parts = parts.into_iter();
            self.settled_head = parts.next().unwrap_or_default();
            self.settled_tail = parts.next().unwrap_or_default();
            self.dropped = true;
        }
    }

    fn move_to(&mut self, row: f64, col: f64) {
        let last = (self.lines.len() - 1) as f64;
        self.row = row.min(last).max(0.0) as usize;
        // A huge column (ESC[999999999C) would otherwise pad a line past any string limit.
        self.col = col.min((2 * TAIL_CHARS) as f64).max(0.0) as usize;
    }

    fn csi(&mut self, params: &[u16], last: u16) {
        let digits_only = params.iter().all(|&unit| matches!(unit, 0x30..=0x3b));
        let has_colon = params.contains(&0x3a);
        let last = char::from_u32(u32::from(last)).unwrap_or('\u{fffd}');
        if !digits_only || (last != 'm' && has_colon) {
            return;
        }
        let params: String = params.iter().map(|&unit| unit as u8 as char).collect();
        if last == 'm' {
            let mut attributes = parse_pen(&self.pen);
            let numbers = if params.is_empty() {
                Vec::new()
            } else {
                csi_params(&params)
            };
            apply_sgr(&mut attributes, &numbers);
            self.pen = format_pen(&attributes);
            return;
        }
        let numbers = if params.is_empty() {
            Vec::new()
        } else {
            csi_params(&params)
        };
        // `numbers[0] || 1`: an absent, zero or NaN count is 1.
        let or_one = |value: Option<&f64>| match value {
            Some(&value) if value != 0.0 && !value.is_nan() => value,
            _ => 1.0,
        };
        let count = or_one(numbers.first()).max(1.0);
        let (row, col) = (self.row as f64, self.col as f64);
        match last {
            'A' => self.move_to(row - count, col),
            'B' => self.move_to(row + count, col),
            'C' => self.move_to(row, col + count),
            'D' => self.move_to(row, col - count),
            'E' => self.move_to(row + count, 0.0),
            'F' => self.move_to(row - count, 0.0),
            'G' => self.move_to(row, count - 1.0),
            // Rows count from the top of the window: there is no fixed screen height.
            'H' | 'f' => self.move_to(count - 1.0, or_one(numbers.get(1)).max(1.0) - 1.0),
            'K' => {
                let mode = numbers.first().copied().unwrap_or(0.0);
                self.lines[self.row] = erase_line(&self.lines[self.row], self.col, mode);
            }
            'J' => {
                let mode = numbers.first().copied().unwrap_or(0.0);
                if mode == 0.0 {
                    self.lines[self.row] = erase_line(&self.lines[self.row], self.col, 0.0);
                    self.lines.truncate(self.row + 1);
                } else if mode == 1.0 {
                    for row in 0..self.row {
                        self.lines[row] = Line::new();
                    }
                    self.lines[self.row] = erase_line(&self.lines[self.row], self.col, 1.0);
                } else if mode == 3.0 {
                    if !self.settled_head.is_empty() || !self.settled_tail.is_empty() {
                        self.dropped = true;
                    }
                    self.settled_head.clear();
                    self.settled_tail.clear();
                } else if mode == 2.0 {
                    self.lines = vec![Line::new()];
                    self.row = 0;
                    self.col = 0;
                }
            }
            's' => {
                self.saved = Some(Saved {
                    row: self.row,
                    col: self.col,
                    pen: None,
                });
            }
            'u' => {
                if let Some(saved) = self.saved.clone() {
                    self.move_to(saved.row as f64, saved.col as f64);
                }
            }
            _ => {}
        }
    }

    fn escape(&mut self, sequence: &[u16]) {
        if sequence.get(1) == Some(&u16::from(b'[')) {
            let params = &sequence[2..sequence.len().saturating_sub(1).max(2)];
            self.csi(params, *sequence.last().unwrap_or(&0));
        } else if sequence == [ESC, u16::from(b'7')] {
            self.saved = Some(Saved {
                row: self.row,
                col: self.col,
                pen: Some(self.pen.clone()),
            });
        } else if sequence == [ESC, u16::from(b'8')] {
            if let Some(saved) = self.saved.clone() {
                self.move_to(saved.row as f64, saved.col as f64);
                if let Some(pen) = saved.pen {
                    self.pen = pen;
                }
            }
        } else if sequence == [ESC, u16::from(b'M')] {
            self.move_to(self.row as f64 - 1.0, self.col as f64);
        }
    }

    fn control(&mut self, code: Option<u16>) -> bool {
        match code {
            Some(0x0a) => self.newline(),
            Some(0x0d) => self.col = 0,
            Some(0x08) => self.col = self.col.saturating_sub(1),
            // BEL has no screen effect.
            Some(0x07) => {}
            _ => return false,
        }
        true
    }

    /// Applies `input`; the unfinished escape left at its end.
    fn feed(&mut self, input: &[u16]) -> Text {
        let mut printable = 0;
        let mut index = 0;
        while index < input.len() {
            let code = input[index];
            if code == 0x09 || (code >= 0x20 && code != 0x7f && !(0x80..=0x9f).contains(&code)) {
                index += 1;
                continue;
            }
            if index > printable {
                self.write(&input[printable..index]);
            }
            printable = index + 1;
            let c1 = is_c1_introducer(code).then(|| code - 0x40);
            if code == ESC || c1.is_some() {
                // A C1 introducer stands in for ESC plus its 7-bit introducer.
                let mut start = if c1.is_none() { index + 1 } else { index };
                while c1.is_none() && self.control(input.get(start).copied()) {
                    start += 1;
                }
                let next = c1.or_else(|| input.get(start).copied());
                let end = escape_length(input, start as isize - 1, next)
                    .map(|length| (start as isize - 1 + length as isize) as usize);
                let rest_start = if c1.is_none() { start } else { start + 1 };
                let rest_end = end.unwrap_or(input.len());
                let mut sequence = vec![ESC];
                sequence.extend(c1);
                if rest_start < rest_end {
                    sequence.extend_from_slice(&input[rest_start..rest_end]);
                }
                if sequence.get(1) == Some(&u16::from(b'[')) {
                    // Apply controls now and leave them out of the CSI, pending fragment too.
                    let mut kept = Text::with_capacity(sequence.len());
                    for unit in sequence {
                        if matches!(unit, 0x07 | 0x08 | 0x0a | 0x0d) {
                            self.control(Some(unit));
                        } else {
                            kept.push(unit);
                        }
                    }
                    sequence = kept;
                }
                let Some(end) = end else {
                    if sequence.len() <= MAX_PENDING_ESCAPE {
                        return sequence;
                    }
                    // Keep the introducer and a possible ST prefix so long string payloads stay
                    // hidden until they end.
                    if is_string_introducer(sequence[1]) {
                        let mut kept = sequence[..2].to_vec();
                        if sequence.last() == Some(&ESC) {
                            kept.push(ESC);
                        }
                        return kept;
                    }
                    return Text::new();
                };
                self.escape(&sequence);
                index = end;
                printable = end;
            } else {
                self.control(Some(code));
                index += 1;
            }
        }
        if let Some(&last) = input.last()
            && (0xd800..=0xdbff).contains(&last)
        {
            if input.len() - 1 > printable {
                self.write(&input[printable..input.len() - 1]);
            }
            return vec![last];
        }
        if input.len() > printable {
            self.write(&input[printable..]);
        }
        Text::new()
    }
}

/// `styleAt`: the style in force at `index` and where a cut there may start.
fn style_at(text: &[u16], index: usize) -> (usize, Text) {
    let line_start = text[..index]
        .iter()
        .rposition(|&unit| unit == NEWLINE)
        .map_or(0, |found| found + 1);
    let mut prefix = Text::new();
    let mut cursor = line_start;
    let open = [ESC, u16::from(b'[')];
    while cursor < index {
        let Some(found) = index_of(text, &open, cursor).filter(|&found| found < index) else {
            break;
        };
        let Some(end) = index_of(text, &[u16::from(b'm')], found) else {
            break;
        };
        if end >= index {
            return (end + 1, text[found..=end].to_vec());
        }
        prefix = text[found..=end].to_vec();
        cursor = end + 1;
    }
    if prefix == sgr("") {
        prefix.clear();
    }
    (index, prefix)
}

/// `terminalOutputTail`: the last `max_chars`, preferring to start on a fresh line.
fn tail(text: &[u16], max_chars: usize) -> (Text, bool) {
    if text.len() <= max_chars {
        return (text.to_vec(), false);
    }
    let start = text.len() - max_chars;
    if text[start - 1] == NEWLINE {
        return (text[start..].to_vec(), true);
    }
    // Drop the partial first line unless that would discard most of the tail.
    if let Some(newline) = index_of(text, &[NEWLINE], start)
        && ((newline - start) as f64) < max_chars as f64 / 4.0
    {
        return (text[newline + 1..].to_vec(), true);
    }
    // Cutting inside a line: never split an escape, keep the colour in force, and skip detached
    // marks and modifiers, and lone low surrogates.
    let (mut start, mut prefix) = style_at(text, start);
    let open = [ESC, u16::from(b'[')];
    while start < text.len() {
        if starts_with_at(text, &open, start) {
            let Some(end) = index_of(text, &[u16::from(b'm')], start + 2) else {
                break;
            };
            let sequence = text[start..=end].to_vec();
            prefix = if sequence == sgr("") {
                Text::new()
            } else {
                sequence
            };
            start = end + 1;
            continue;
        }
        let (code, length) = code_point_at(text, start);
        if !is_detached_tail_start(code, || previous_characters(text, start)) {
            break;
        }
        start += length;
    }
    if start < text.len() {
        prefix.extend_from_slice(&text[start..]);
        (prefix, true)
    } else {
        (Text::new(), true)
    }
}

/// `terminalOutputTailParts`: `tail` of the parts' concatenation, kept as parts.
fn tail_parts(parts: Vec<Text>, max_chars: usize) -> (Vec<Text>, bool) {
    let total: usize = parts.iter().map(Vec::len).sum();
    if total <= max_chars {
        return (parts, false);
    }
    let start = total - max_chars;
    let mut previous_ended_with_newline = false;
    let mut offset = 0;
    for (index, part) in parts.iter().enumerate() {
        if offset + part.len() > start {
            let local_start = start as isize - offset as isize;
            if local_start >= 0 {
                let local = local_start as usize;
                let fresh = if local == 0 {
                    previous_ended_with_newline
                } else {
                    part[local - 1] == NEWLINE
                };
                if fresh {
                    let mut kept = vec![part[local..].to_vec()];
                    kept.extend(parts[index + 1..].iter().cloned());
                    return (kept, true);
                }
            }
            if let Some(newline) = index_of(part, &[NEWLINE], local_start.max(0) as usize) {
                if (offset + newline) as f64 - start as f64 >= max_chars as f64 / 4.0 {
                    break;
                }
                let mut kept = vec![part[newline + 1..].to_vec()];
                kept.extend(parts[index + 1..].iter().cloned());
                return (kept, true);
            }
        }
        if !part.is_empty() {
            previous_ended_with_newline = part.last() == Some(&NEWLINE);
        }
        offset += part.len();
    }
    (vec![tail(&parts.concat(), max_chars).0], true)
}

/// `appendTerminalOutput`.
pub fn append(state: &State, chunk: &[u16], max_chars: usize) -> State {
    let mut input = state.pending.clone();
    input.extend_from_slice(chunk);
    if input.is_empty() {
        return state.clone();
    }
    let mut terminal = Terminal::new(&state.screen, max_chars);
    let pending = terminal.feed(&input);
    let mut truncated = state.truncated;
    let mut window: usize = terminal.lines.iter().map(line_length).sum();
    while window > max_chars && terminal.row > 0 {
        window -= terminal.scroll_out();
    }
    // Lines below a cursor that moved up can't scroll out; they keep only their ends.
    if window > max_chars {
        let mut budget = max_chars as isize;
        for row in 0..=terminal.row {
            budget -= line_length(&terminal.lines[row]) as isize;
        }
        for row in terminal.row + 1..terminal.lines.len() {
            let length = line_length(&terminal.lines[row]);
            let keep = budget.clamp(0, length as isize) as usize;
            if keep < length {
                truncated = true;
                let mut runs = terminal.lines[row].clone();
                let removed = trim_line_start(&mut runs, length - keep);
                terminal.lines[row] = runs;
                if let Some(saved) = &mut terminal.saved
                    && saved.row == row
                {
                    saved.col = saved.col.saturating_sub(removed);
                }
            }
            budget -= line_length(&terminal.lines[row]) as isize;
        }
    }
    if terminal.dropped {
        truncated = true;
    }
    let (settled, settled_truncated) = tail_parts(
        vec![terminal.settled_head.clone(), terminal.settled_tail.clone()],
        max_chars,
    );
    let mut lines = Text::new();
    for (index, line) in terminal.lines.iter().enumerate() {
        if index > 0 {
            lines.push(NEWLINE);
        }
        lines.extend(serialize_line(line));
    }
    let mut parts = settled.clone();
    parts.push(lines);
    let (parts, tail_truncated) = tail_parts(parts, max_chars);
    let mut settled = settled.into_iter();
    State {
        text: parts.concat(),
        truncated: truncated || settled_truncated || tail_truncated,
        pending,
        screen: Screen {
            settled: (
                settled.next().unwrap_or_default(),
                settled.next().unwrap_or_default(),
            ),
            lines: terminal.lines,
            row: terminal.row,
            col: terminal.col,
            pen: terminal.pen,
            saved: terminal.saved,
        },
    }
}

/// `normalizeTerminalOutput`: `text` folded through the terminal, in units of `max_chars`.
pub fn normalize(text: &[u16], max_chars: usize) -> State {
    append(&State::default(), text, max_chars)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fold(chunks: &[&str]) -> String {
        let mut state = State::default();
        for chunk in chunks {
            state = append(&state, &utf16(chunk), TAIL_CHARS);
        }
        state.text()
    }

    /// `terminalOutputPlainText`: the text without its SGR sequences.
    fn plain(text: &str) -> String {
        regex::Regex::new("\u{1b}\\[[0-?]*[ -/]*[@-~]")
            .unwrap()
            .replace_all(text, "")
            .into_owned()
    }

    #[test]
    fn controls_inside_an_escape_apply_across_every_split() {
        let red = "\u{1b}[0;31mX\u{1b}[0m";
        for (input, expected) in [
            ("abc\u{1b}[\r31mX", format!("{red}bc")),
            ("abc\u{1b}\r[31mX", format!("{red}bc")),
            ("abc\u{1b}[\u{7}\r31mX", format!("{red}bc")),
            ("abc\u{1b}\n[31mX", format!("abc\n{red}")),
            ("abcde\u{1b}\u{8}\u{8}[31mX", format!("abc{red}e")),
            ("abc\u{1b}\r\u{1b}[31mX", format!("{red}bc")),
            ("abc\u{1b}\rXhidden\u{1b}\\Z", "Zbc".to_owned()),
        ] {
            let units = utf16(input);
            for cut in 0..=units.len() {
                let state = append(&State::default(), &units[..cut], TAIL_CHARS);
                assert_eq!(
                    append(&state, &units[cut..], TAIL_CHARS).text(),
                    expected,
                    "{input:?} cut at {cut}"
                );
            }
        }
    }

    #[test]
    fn a_progress_bar_keeps_its_latest_frame() {
        assert_eq!(
            fold(&["[1/3]", "\r[2/3]", "\r[3/3] done\nnext"]),
            "[3/3] done\nnext"
        );
    }

    #[test]
    fn unicode_is_overwritten_at_terminal_columns() {
        for (input, expected) in [
            ("😀\u{1b}[1Gx", "x "),
            ("界a\u{1b}[3GZ", "界Z"),
            ("e\u{301}a\u{1b}[2GZ", "e\u{301}Z"),
            ("𐐀a\u{1b}[2GZ", "𐐀Z"),
            ("界a\u{8}Z", "界Z"),
            ("界a\u{1b}[2GZ", " Za"),
            ("a界b\rXY", "XY b"),
            ("e\u{301}a\rZ", "Za"),
            ("界a\u{1b}[2G\u{1b}[K", " "),
            ("界a\u{1b}[1G\u{1b}[1K", "  a"),
            ("\u{1b}[31m界\u{1b}[32ma\u{1b}[3GZ", "界Z"),
            ("e\u{1b}[31m\u{301}a\u{1b}[1GZ", "Za"),
        ] {
            assert_eq!(plain(&fold(&[input])), expected, "{input:?}");
            let units = utf16(input);
            for cut in 1..units.len() {
                let state = append(&State::default(), &units[..cut], TAIL_CHARS);
                assert_eq!(
                    plain(&append(&state, &units[cut..], TAIL_CHARS).text()),
                    expected,
                    "{input:?} cut at {cut}"
                );
            }
        }
    }

    #[test]
    fn a_long_output_keeps_its_last_lines() {
        let text: String = (0..2000).map(|line| format!("line {line}\n")).collect();
        let state = normalize(&utf16(&text), 100);
        assert!(state.truncated());
        assert!(state.text().ends_with("line 1999\n"));
        assert!(state.text().encode_utf16().count() <= 100);
        assert!(state.text().starts_with("line "));
    }
}
