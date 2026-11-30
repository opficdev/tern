//! A file named in the conversation, shown beside it.

use std::path::Path;
use std::process::Command as Process;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Editor, EditorState, Position};
use gpui_kit::component::*;
use gpui_kit::*;

/// What a file panel shows: the file as the server read it, and the line the
/// link pointed at.
pub struct FilePanel {
    pub path: SharedString,
    pub line: Option<u32>,
    pub truncated: bool,
    contents: Option<String>,
    editor: Option<Entity<EditorState>>,
}

impl FilePanel {
    pub fn new(path: String, line: Option<u32>, contents: String, truncated: bool) -> Self {
        Self {
            path: path.into(),
            line,
            truncated,
            contents: Some(contents),
            editor: None,
        }
    }

    /// The read-only editor that shows the file, made at the first render,
    /// which has the window it needs.
    fn editor(&mut self, window: &mut Window, cx: &mut App) -> Entity<EditorState> {
        if let Some(editor) = &self.editor {
            return editor.clone();
        }
        let contents = self.contents.take().unwrap_or_default();
        let language = language(&self.path);
        let line = self.line;
        let editor = cx.new(|cx| {
            let mut editor = EditorState::new(window, cx).default_value(contents);
            if let Some(language) = language {
                editor = editor.language(language);
            }
            if let Some(line) = line {
                // Lines count from zero here and from one in links.
                editor.set_cursor_position(Position::new(line.saturating_sub(1), 0), window, cx);
            }
            editor
        });
        self.editor = Some(editor.clone());
        editor
    }

    pub fn render(
        &mut self,
        on_close: impl Fn(&mut Window, &mut App) + 'static,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let editor = self.editor(window, cx);
        let theme = cx.theme();
        let name = Path::new(self.path.as_ref())
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.to_string());
        let detail = match (self.line, self.truncated) {
            (Some(line), true) => format!("line {line}, cut short by the server"),
            (Some(line), false) => format!("line {line}"),
            (None, true) => "cut short by the server".into(),
            (None, false) => String::new(),
        };
        v_flex()
            .w(px(520.))
            .flex_none()
            .h_full()
            .border_l_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .flex_none()
                    .h_12()
                    .px_3()
                    .gap_2()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().child(name))
                            .child(
                                div()
                                    .text_xs()
                                    .truncate()
                                    .text_color(theme.muted_foreground)
                                    .child(if detail.is_empty() {
                                        self.path.to_string()
                                    } else {
                                        format!("{}, {detail}", self.path)
                                    }),
                            ),
                    )
                    .child(
                        Button::new("close-file")
                            .ghost()
                            .small()
                            .label("Close")
                            .on_click(move |_, window, cx| on_close(window, cx)),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(Editor::new(&editor).readonly(true).bordered(false).h_full()),
            )
            .into_any_element()
    }
}

/// The highlighter's name for a file's language, from its extension.
fn language(path: &str) -> Option<&'static str> {
    let extension = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    Some(match extension.as_str() {
        "rs" => "rust",
        "ts" | "mts" | "cts" => "typescript",
        "tsx" => "tsx",
        "js" | "mjs" | "cjs" | "jsx" => "javascript",
        "json" => "json",
        "md" | "markdown" => "markdown",
        "toml" => "toml",
        "yaml" | "yml" => "yaml",
        "py" => "python",
        "go" => "go",
        "swift" => "swift",
        "html" => "html",
        "css" => "css",
        "sh" | "bash" | "zsh" => "bash",
        "c" | "h" => "c",
        "cpp" | "cc" | "hpp" => "cpp",
        _ => return None,
    })
}

/// Opens `path` in the default web browser. macOS has no command for the
/// browser itself, so this asks Launch Services which app opens web pages.
pub fn open_in_browser(path: &Path) {
    let browser = Process::new("/usr/bin/osascript")
        .args([
            "-l",
            "JavaScript",
            "-e",
            "ObjC.import('AppKit'); $.NSWorkspace.sharedWorkspace.URLForApplicationToOpenURL($.NSURL.URLWithString('https://example.com')).path.js",
        ])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .filter(|browser| !browser.is_empty())
        .unwrap_or_else(|| "Safari".to_owned());
    let _ = Process::new("/usr/bin/open")
        .arg("-a")
        .arg(browser)
        .arg(path)
        .spawn();
}
