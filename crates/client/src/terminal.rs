//! The output of a running command, as it streams in.
//!
//! Upstream feeds the frames through a terminal emulator
//! (`upstream/packages/shared/src/terminalOutput.ts`) that keeps colors and
//! cursor moves. tern shows plain text: it drops escape sequences and lets a
//! carriage return start its line over, which is what progress bars rely on.

use tern_protocol::thread::{CommandOutputFrame, OutputFrameKind};

/// How much output to keep, in characters. Older output is dropped.
const MAX_CHARS: usize = 64 * 1024;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandOutput {
    pub text: String,
    /// Whether earlier output was dropped, here or on the server.
    pub truncated: bool,
    pub running: bool,
}

impl CommandOutput {
    pub fn apply(&mut self, frame: &CommandOutputFrame) {
        if frame.kind == OutputFrameKind::Replace {
            self.text.clear();
            self.truncated = false;
        }
        append(&mut self.text, &frame.text);
        self.truncated |= frame.truncated;
        self.running = frame.running;
        let length = self.text.chars().count();
        if length > MAX_CHARS {
            let cut = self
                .text
                .char_indices()
                .nth(length - MAX_CHARS)
                .map_or(0, |(index, _)| index);
            self.text.drain(..cut);
            self.truncated = true;
        }
    }
}

/// Adds `input` to `text` as a terminal would show it, in plain text.
fn append(text: &mut String, input: &str) {
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => skip_escape(&mut chars),
            '\r' if chars.peek() == Some(&'\n') => {}
            // Back to the start of the line: what follows overwrites it.
            '\r' => {
                let start = text.rfind('\n').map_or(0, |index| index + 1);
                text.truncate(start);
            }
            '\u{8}' => {
                if !text.ends_with('\n') {
                    text.pop();
                }
            }
            c if c.is_control() && c != '\n' && c != '\t' => {}
            c => text.push(c),
        }
    }
}

/// Skips one escape sequence after its ESC: a CSI such as a color, an OSC such
/// as a window title, or a two-character sequence.
fn skip_escape(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    match chars.next() {
        // CSI: parameters, then one final byte from `@` to `~`.
        Some('[') => {
            for c in chars.by_ref() {
                if ('@'..='~').contains(&c) {
                    break;
                }
            }
        }
        // OSC: up to BEL, or ESC \.
        Some(']') => {
            while let Some(c) = chars.next() {
                if c == '\u{7}' {
                    break;
                }
                if c == '\u{1b}' && chars.peek() == Some(&'\\') {
                    chars.next();
                    break;
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(kind: OutputFrameKind, text: &str, running: bool) -> CommandOutputFrame {
        CommandOutputFrame {
            kind,
            text: text.into(),
            truncated: false,
            running,
        }
    }

    fn shown(frames: &[(OutputFrameKind, &str)]) -> String {
        let mut output = CommandOutput::default();
        for (kind, text) in frames {
            output.apply(&frame(*kind, text, true));
        }
        output.text
    }

    #[test]
    fn appends_and_replaces() {
        use OutputFrameKind::{Append, Replace};
        assert_eq!(shown(&[(Replace, "a\n"), (Append, "b\n")]), "a\nb\n");
        assert_eq!(shown(&[(Append, "a\n"), (Replace, "b\n")]), "b\n");
    }

    #[test]
    fn drops_colors_and_titles() {
        assert_eq!(
            shown(&[(
                OutputFrameKind::Append,
                "\u{1b}[32m✓\u{1b}[0m ok\u{1b}]0;title\u{7}\n"
            )]),
            "✓ ok\n"
        );
    }

    #[test]
    fn a_carriage_return_starts_the_line_over() {
        use OutputFrameKind::Append;
        assert_eq!(
            shown(&[(Append, "done\n10%"), (Append, "\r50%\r100%\n")]),
            "done\n100%\n"
        );
        // Windows line endings are plain line ends.
        assert_eq!(shown(&[(Append, "a\r\nb\r\n")]), "a\nb\n");
    }

    #[test]
    fn keeps_a_bounded_tail() {
        let mut output = CommandOutput::default();
        let line = "x".repeat(1023) + "\n";
        for _ in 0..80 {
            output.apply(&frame(OutputFrameKind::Append, &line, true));
        }
        assert_eq!(output.text.chars().count(), MAX_CHARS);
        assert!(output.truncated);
        assert!(output.text.ends_with('\n'));
    }

    #[test]
    fn the_last_frame_ends_the_run() {
        let mut output = CommandOutput::default();
        output.apply(&frame(OutputFrameKind::Replace, "", true));
        assert!(output.running);
        output.apply(&frame(OutputFrameKind::Replace, "ok\n", false));
        assert!(!output.running);
        assert_eq!(output.text, "ok\n");
    }
}
