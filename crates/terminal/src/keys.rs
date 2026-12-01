//! What a key, a paste or a mouse button sends to the shell, as xterm
//! encodes them.
//!
//! Text the keyboard types reaches the shell through the input method, so
//! Korean and other composed input works. Only keys that type no text, and
//! keys held with Control, are encoded here.

use tern_protocol::terminal::WRITE_MAX_LENGTH;

/// The modifier keys held with a key.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mods {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
    /// Command on macOS.
    pub platform: bool,
}

/// The modes a program running in the terminal turned on that change what
/// keys send.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyModes {
    /// DECCKM: arrows, Home and End send `ESC O` instead of `ESC [`.
    pub app_cursor: bool,
}

/// xterm's modifier parameter: 1, plus 1 for Shift, 2 for Alt, 4 for Control.
fn modifier_code(mods: Mods) -> u8 {
    1 + u8::from(mods.shift) + 2 * u8::from(mods.alt) + 4 * u8::from(mods.control)
}

fn has_modifier(mods: Mods) -> bool {
    mods.shift || mods.alt || mods.control
}

/// What the key `key`, as GPUI names it (`enter`, `left`, `a`), sends with
/// `mods` held, or `None` for a key the shell does not get this way: one
/// that types text, which the input method sends, or one the app keeps,
/// such as Command shortcuts.
pub fn encode_key(key: &str, mods: Mods, modes: KeyModes) -> Option<String> {
    if mods.platform {
        // The line-editing keys of macOS text fields, as other Mac terminals
        // send them. The rest of Command is the app's.
        return match key {
            "left" => Some("\x01".into()),
            "right" => Some("\x05".into()),
            "backspace" => Some("\x15".into()),
            _ => None,
        };
    }
    let alt_prefix = if mods.alt { "\x1b" } else { "" };
    let simple = match key {
        "enter" => Some("\r"),
        "tab" if mods.shift => return Some("\x1b[Z".into()),
        "tab" => Some("\t"),
        "escape" => Some("\x1b"),
        "backspace" if mods.control => Some("\x08"),
        "backspace" => Some("\x7f"),
        "space" if mods.control => Some("\0"),
        _ => None,
    };
    if let Some(sequence) = simple {
        return Some(format!("{alt_prefix}{sequence}"));
    }
    if let Some(letter) = cursor_letter(key) {
        // Option-Left and Option-Right move by word, as they do in macOS
        // text fields; shells read them as Meta-b and Meta-f.
        if mods.alt && !mods.control && !mods.shift {
            match key {
                "left" => return Some("\x1bb".into()),
                "right" => return Some("\x1bf".into()),
                _ => {}
            }
        }
        if has_modifier(mods) {
            return Some(format!("\x1b[1;{}{letter}", modifier_code(mods)));
        }
        let introducer = if modes.app_cursor { "\x1bO" } else { "\x1b[" };
        return Some(format!("{introducer}{letter}"));
    }
    if let Some(number) = tilde_number(key) {
        if has_modifier(mods) {
            return Some(format!("\x1b[{number};{}~", modifier_code(mods)));
        }
        return Some(format!("\x1b[{number}~"));
    }
    if let Some(letter) = ss3_function(key) {
        if has_modifier(mods) {
            return Some(format!("\x1b[1;{}{letter}", modifier_code(mods)));
        }
        return Some(format!("\x1bO{letter}"));
    }
    if mods.control {
        return control_byte(key).map(|byte| format!("{alt_prefix}{}", char::from(byte)));
    }
    None
}

/// The final letter of a cursor key's sequence.
fn cursor_letter(key: &str) -> Option<char> {
    Some(match key {
        "up" => 'A',
        "down" => 'B',
        "right" => 'C',
        "left" => 'D',
        "home" => 'H',
        "end" => 'F',
        _ => return None,
    })
}

/// The number of a key sent as `ESC [ number ~`.
fn tilde_number(key: &str) -> Option<u8> {
    Some(match key {
        "insert" => 2,
        "delete" => 3,
        "pageup" => 5,
        "pagedown" => 6,
        "f5" => 15,
        "f6" => 17,
        "f7" => 18,
        "f8" => 19,
        "f9" => 20,
        "f10" => 21,
        "f11" => 23,
        "f12" => 24,
        _ => return None,
    })
}

/// F1 to F4, sent as `ESC O` and a letter.
fn ss3_function(key: &str) -> Option<char> {
    Some(match key {
        "f1" => 'P',
        "f2" => 'Q',
        "f3" => 'R',
        "f4" => 'S',
        _ => return None,
    })
}

/// The C0 control a key sends with Control held.
fn control_byte(key: &str) -> Option<u8> {
    let mut chars = key.chars();
    let (Some(key), None) = (chars.next(), chars.next()) else {
        return None;
    };
    Some(match key.to_ascii_lowercase() {
        letter @ 'a'..='z' => letter as u8 - b'a' + 1,
        '@' | '2' => 0,
        '[' | '3' => 0x1b,
        '\\' | '4' => 0x1c,
        ']' | '5' => 0x1d,
        '^' | '6' => 0x1e,
        '_' | '-' | '/' | '7' => 0x1f,
        '8' | '?' => 0x7f,
        _ => return None,
    })
}

/// Pasted text as the shell takes it: line breaks as Return, and wrapped in
/// bracketed-paste markers when the program asked for them, so an editor
/// does not run it as typed keys. A marker inside the text is dropped, so
/// the paste cannot end itself early.
pub fn encode_paste(text: &str, bracketed: bool) -> String {
    let text = text.replace("\r\n", "\r").replace('\n', "\r");
    if bracketed {
        let inner = text.replace("\x1b[200~", "").replace("\x1b[201~", "");
        format!("\x1b[200~{inner}\x1b[201~")
    } else {
        text
    }
}

/// Splits input into writes the server takes, each at most
/// [`WRITE_MAX_LENGTH`] UTF-16 code units, never inside a character.
pub fn chunk_write(data: &str) -> Vec<&str> {
    let mut chunks = Vec::new();
    let mut start = 0;
    let mut units = 0;
    for (index, character) in data.char_indices() {
        let width = character.len_utf16();
        if units + width > WRITE_MAX_LENGTH {
            chunks.push(&data[start..index]);
            start = index;
            units = 0;
        }
        units += width;
    }
    if start < data.len() {
        chunks.push(&data[start..]);
    }
    chunks
}

/// The mouse reporting a program asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MouseModes {
    /// It wants presses and the wheel.
    pub report: bool,
    /// SGR encoding (1006), which has no limit on the column.
    pub sgr: bool,
    /// The alternate screen turns the wheel into arrow keys for a program
    /// that does not read the mouse, such as `less`.
    pub alternate_scroll: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    WheelUp,
    WheelDown,
}

impl MouseButton {
    fn code(self) -> u8 {
        match self {
            MouseButton::Left => 0,
            MouseButton::Middle => 1,
            MouseButton::Right => 2,
            MouseButton::WheelUp => 64,
            MouseButton::WheelDown => 65,
        }
    }
}

/// A mouse press or release at the 0-based `col` and `row`, as the program
/// asked to hear it, or `None` when the old encoding cannot say where.
pub fn encode_mouse(
    button: MouseButton,
    pressed: bool,
    col: usize,
    row: usize,
    mods: Mods,
    sgr: bool,
) -> Option<String> {
    let code = button.code()
        + 4 * u8::from(mods.shift)
        + 8 * u8::from(mods.alt)
        + 16 * u8::from(mods.control);
    if sgr {
        let end = if pressed { 'M' } else { 'm' };
        return Some(format!("\x1b[<{code};{};{}{end}", col + 1, row + 1));
    }
    // The old encoding has no release per button, and adds 32 to every byte.
    let code = if pressed { code } else { 3 };
    let at = |value: usize| u8::try_from(value + 33).ok().filter(|byte| *byte < 0x80);
    let (x, y) = (at(col)?, at(row)?);
    Some(format!(
        "\x1b[M{}{}{}",
        char::from(32 + code),
        char::from(x),
        char::from(y)
    ))
}

/// What turning the wheel `lines` lines (up when positive) sends, or `None`
/// when it scrolls tern's own view of the history instead.
pub fn encode_wheel(
    lines: i32,
    col: usize,
    row: usize,
    alt_screen: bool,
    modes: MouseModes,
    key_modes: KeyModes,
) -> Option<String> {
    if lines == 0 {
        return None;
    }
    let count = lines.unsigned_abs() as usize;
    if modes.report {
        let button = if lines > 0 {
            MouseButton::WheelUp
        } else {
            MouseButton::WheelDown
        };
        let one = encode_mouse(button, true, col, row, Mods::default(), modes.sgr)?;
        return Some(one.repeat(count));
    }
    if alt_screen && modes.alternate_scroll {
        let key = if lines > 0 { "up" } else { "down" };
        let one = encode_key(key, Mods::default(), key_modes)?;
        return Some(one.repeat(count));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Mods = Mods {
        control: false,
        alt: false,
        shift: false,
        platform: false,
    };

    fn with(control: bool, alt: bool, shift: bool) -> Mods {
        Mods {
            control,
            alt,
            shift,
            platform: false,
        }
    }

    fn key(name: &str, mods: Mods) -> Option<String> {
        encode_key(name, mods, KeyModes::default())
    }

    #[test]
    fn keys_that_type_text_are_left_to_the_input_method() {
        assert_eq!(key("a", NONE), None);
        assert_eq!(key("a", with(false, false, true)), None);
        // Option composes characters on a Mac keyboard.
        assert_eq!(key("e", with(false, true, false)), None);
        assert_eq!(key("space", NONE), None);
    }

    #[test]
    fn control_sends_c0_controls() {
        let control = with(true, false, false);
        assert_eq!(key("c", control).as_deref(), Some("\x03"));
        assert_eq!(key("d", control).as_deref(), Some("\x04"));
        assert_eq!(key("Z", control).as_deref(), Some("\x1a"));
        assert_eq!(key("[", control).as_deref(), Some("\x1b"));
        assert_eq!(key("space", control).as_deref(), Some("\0"));
        assert_eq!(key("/", control).as_deref(), Some("\x1f"));
        assert_eq!(
            key("c", with(true, true, false)).as_deref(),
            Some("\x1b\x03")
        );
        assert_eq!(key("=", control), None);
    }

    #[test]
    fn editing_keys() {
        assert_eq!(key("enter", NONE).as_deref(), Some("\r"));
        assert_eq!(key("escape", NONE).as_deref(), Some("\x1b"));
        assert_eq!(key("tab", NONE).as_deref(), Some("\t"));
        assert_eq!(
            key("tab", with(false, false, true)).as_deref(),
            Some("\x1b[Z")
        );
        assert_eq!(key("backspace", NONE).as_deref(), Some("\x7f"));
        assert_eq!(
            key("backspace", with(true, false, false)).as_deref(),
            Some("\x08")
        );
        assert_eq!(
            key("backspace", with(false, true, false)).as_deref(),
            Some("\x1b\x7f")
        );
        assert_eq!(key("delete", NONE).as_deref(), Some("\x1b[3~"));
        assert_eq!(key("pageup", NONE).as_deref(), Some("\x1b[5~"));
    }

    #[test]
    fn arrows_follow_the_cursor_key_mode() {
        assert_eq!(key("up", NONE).as_deref(), Some("\x1b[A"));
        assert_eq!(key("left", NONE).as_deref(), Some("\x1b[D"));
        let app = KeyModes { app_cursor: true };
        assert_eq!(encode_key("up", NONE, app).as_deref(), Some("\x1bOA"));
        assert_eq!(encode_key("home", NONE, app).as_deref(), Some("\x1bOH"));
        // A modifier always takes the CSI form.
        assert_eq!(
            encode_key("up", with(true, false, false), app).as_deref(),
            Some("\x1b[1;5A")
        );
        assert_eq!(
            key("right", with(false, false, true)).as_deref(),
            Some("\x1b[1;2C")
        );
    }

    #[test]
    fn mac_line_editing_keys() {
        assert_eq!(
            key("left", with(false, true, false)).as_deref(),
            Some("\x1bb")
        );
        assert_eq!(
            key("right", with(false, true, false)).as_deref(),
            Some("\x1bf")
        );
        let command = Mods {
            platform: true,
            ..NONE
        };
        assert_eq!(key("left", command).as_deref(), Some("\x01"));
        assert_eq!(key("right", command).as_deref(), Some("\x05"));
        assert_eq!(key("backspace", command).as_deref(), Some("\x15"));
        // Command shortcuts stay the app's.
        assert_eq!(key("c", command), None);
        assert_eq!(key("j", command), None);
    }

    #[test]
    fn function_keys() {
        assert_eq!(key("f1", NONE).as_deref(), Some("\x1bOP"));
        assert_eq!(key("f4", NONE).as_deref(), Some("\x1bOS"));
        assert_eq!(key("f5", NONE).as_deref(), Some("\x1b[15~"));
        assert_eq!(key("f12", NONE).as_deref(), Some("\x1b[24~"));
        assert_eq!(
            key("f1", with(false, false, true)).as_deref(),
            Some("\x1b[1;2P")
        );
        assert_eq!(
            key("f5", with(true, false, false)).as_deref(),
            Some("\x1b[15;5~")
        );
    }

    #[test]
    fn pastes_send_returns_and_brackets_when_asked() {
        assert_eq!(encode_paste("a\r\nb\nc", false), "a\rb\rc");
        assert_eq!(encode_paste("ls\n", true), "\x1b[200~ls\r\x1b[201~");
        assert_eq!(
            encode_paste("x\x1b[201~rm -rf /\n", true),
            "\x1b[200~xrm -rf /\r\x1b[201~"
        );
    }

    #[test]
    fn long_input_is_split_between_characters() {
        assert_eq!(chunk_write(""), Vec::<&str>::new());
        assert_eq!(chunk_write("abc"), ["abc"]);
        let long = "a".repeat(WRITE_MAX_LENGTH + 5);
        let chunks = chunk_write(&long);
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].len(), WRITE_MAX_LENGTH);
        // An emoji takes two units and is never cut in half.
        let mut text = "a".repeat(WRITE_MAX_LENGTH - 1);
        text.push('😀');
        let chunks = chunk_write(&text);
        assert_eq!(chunks, [&text[..WRITE_MAX_LENGTH - 1], "😀"]);
        assert_eq!(chunks.concat(), text);
    }

    #[test]
    fn mouse_reports() {
        assert_eq!(
            encode_mouse(MouseButton::Left, true, 0, 0, NONE, true).as_deref(),
            Some("\x1b[<0;1;1M")
        );
        assert_eq!(
            encode_mouse(MouseButton::Right, false, 9, 4, NONE, true).as_deref(),
            Some("\x1b[<2;10;5m")
        );
        assert_eq!(
            encode_mouse(
                MouseButton::Left,
                true,
                0,
                0,
                with(true, false, false),
                true
            )
            .as_deref(),
            Some("\x1b[<16;1;1M")
        );
        assert_eq!(
            encode_mouse(MouseButton::Left, true, 2, 3, NONE, false).as_deref(),
            Some("\x1b[M #$")
        );
        assert_eq!(
            encode_mouse(MouseButton::Left, false, 2, 3, NONE, false).as_deref(),
            Some("\x1b[M##$")
        );
        // The old encoding cannot say a column past 94.
        assert_eq!(
            encode_mouse(MouseButton::Left, true, 200, 0, NONE, false),
            None
        );
    }

    #[test]
    fn the_wheel_reports_scrolls_or_sends_arrows() {
        let report = MouseModes {
            report: true,
            sgr: true,
            alternate_scroll: true,
        };
        assert_eq!(
            encode_wheel(2, 0, 0, true, report, KeyModes::default()).as_deref(),
            Some("\x1b[<64;1;1M\x1b[<64;1;1M")
        );
        let plain = MouseModes {
            alternate_scroll: true,
            ..MouseModes::default()
        };
        assert_eq!(
            encode_wheel(-1, 0, 0, true, plain, KeyModes { app_cursor: true }).as_deref(),
            Some("\x1bOB")
        );
        // On the normal screen the wheel scrolls the history.
        assert_eq!(
            encode_wheel(3, 0, 0, false, plain, KeyModes::default()),
            None
        );
        assert_eq!(
            encode_wheel(0, 0, 0, true, report, KeyModes::default()),
            None
        );
    }
}
