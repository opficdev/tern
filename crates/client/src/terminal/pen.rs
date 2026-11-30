//! The style text is drawn in, as SGR sequences (`ESC [ … m`) set it.
//!
//! Ported from `parsePen`, `applySgr` and `csiParams` in
//! `upstream/packages/shared/src/terminalOutput.ts`.

/// A color as a program asked for it, before a palette resolves it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Color {
    /// One of the 256 xterm colors. The first 16 come from the theme's palette.
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// The style in force. The default pen is plain text.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Pen {
    pub fg: Option<Color>,
    pub bg: Option<Color>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub strike: bool,
}

impl Pen {
    pub fn is_plain(&self) -> bool {
        *self == Self::default()
    }

    /// Applies the parameters of one SGR sequence.
    pub(super) fn apply_sgr(&mut self, params: &[u32]) {
        if params.is_empty() {
            *self = Self::default();
            return;
        }
        let mut index = 0;
        while index < params.len() {
            let code = params[index];
            match code {
                0 => *self = Self::default(),
                1 => self.bold = true,
                2 => self.dim = true,
                3 => self.italic = true,
                4 => self.underline = true,
                7 => self.inverse = true,
                9 => self.strike = true,
                22 => (self.bold, self.dim) = (false, false),
                23 => self.italic = false,
                24 => self.underline = false,
                27 => self.inverse = false,
                29 => self.strike = false,
                30..=37 => self.fg = Some(Color::Indexed((code - 30) as u8)),
                90..=97 => self.fg = Some(Color::Indexed((code - 90 + 8) as u8)),
                40..=47 => self.bg = Some(Color::Indexed((code - 40) as u8)),
                100..=107 => self.bg = Some(Color::Indexed((code - 100 + 8) as u8)),
                39 => self.fg = None,
                49 => self.bg = None,
                38 | 48 | 58 => {
                    let (color, next) = extended_color(params, index);
                    // 58 (underline color) is read past but not kept: nothing draws it.
                    match (code, color) {
                        (38, Some(color)) => self.fg = Some(color),
                        (48, Some(color)) => self.bg = Some(color),
                        _ => {}
                    }
                    index = next;
                    continue;
                }
                _ => {}
            }
            index += 1;
        }
    }
}

/// Reads `5;n` or `2;r;g;b` after a 38, 48 or 58 at `index`, and returns the
/// color and the index after it.
fn extended_color(params: &[u32], index: usize) -> (Option<Color>, usize) {
    match params.get(index + 1) {
        Some(5) => {
            let color = params
                .get(index + 2)
                .filter(|value| **value <= 255)
                .map(|value| Color::Indexed(*value as u8));
            (color, index + 3)
        }
        Some(2) => {
            let color = match params.get(index + 2..index + 5) {
                Some([r, g, b]) => Some(Color::Rgb(*r as u8, *g as u8, *b as u8)),
                _ => None,
            };
            (color, index + 5)
        }
        _ => (None, index + 2),
    }
}

/// A CSI parameter: digits, with an empty one read as 0.
fn number(part: &str) -> u32 {
    part.bytes().fold(0u32, |value, digit| {
        value
            .saturating_mul(10)
            .saturating_add(u32::from(digit - b'0'))
    })
}

/// The numbers of an SGR's parameters. Colon sub-parameters carry an optional
/// color-space id that the semicolon form leaves out.
pub(super) fn csi_params(params: &str) -> Vec<u32> {
    #[derive(Clone, Copy)]
    enum Next {
        Code,
        Mode,
        /// How many color values still follow.
        Values(u32),
    }
    let mut numbers = Vec::new();
    // After a semicolon-form 38, 48 or 58 comes its mode, then that many color
    // values. Tracking them keeps a value from being read as a code.
    let mut next = Next::Code;
    for part in params.split(';') {
        let mut sub: Vec<u32> = part.split(':').map(number).collect();
        let head = sub[0];
        match next {
            Next::Values(count) => {
                numbers.push(head);
                next = if count > 1 {
                    Next::Values(count - 1)
                } else {
                    Next::Code
                };
                continue;
            }
            Next::Mode => {
                next = Next::Code;
                if sub.len() == 1 {
                    numbers.push(head);
                    next = match head {
                        5 => Next::Values(1),
                        2 => Next::Values(3),
                        _ => Next::Code,
                    };
                    continue;
                }
                // xterm also takes the mode's fields after colons (`38;2:255:0:0`).
                if head == 2 && sub.len() >= 5 {
                    sub.remove(1);
                }
                let take = match head {
                    5 => 2,
                    2 => 4,
                    _ => 1,
                };
                numbers.extend(sub.iter().take(take));
                continue;
            }
            Next::Code => {}
        }
        if sub.len() == 1 {
            numbers.push(head);
            if matches!(head, 38 | 48 | 58) {
                next = Next::Mode;
            }
            continue;
        }
        if !matches!(head, 38 | 48 | 58) {
            // Other sub-parameters pick a variant (`4:3` curly underline): keep
            // the head, except that `4:0` turns underline off.
            numbers.push(if head == 4 && sub[1] == 0 { 24 } else { head });
            continue;
        }
        if sub[1] == 2 && sub.len() >= 6 {
            sub.remove(2);
        }
        // The group is one parameter, so fields past its mode's length must not
        // leak out as codes of their own.
        let take = match sub[1] {
            5 => 3,
            2 => 5,
            _ => 2,
        };
        numbers.extend(sub.iter().take(take));
    }
    numbers
}
