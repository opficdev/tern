//! A file named in the conversation, shown beside it.

use std::path::Path;
use std::process::Command as Process;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{self, Editor, EditorState, Position};
use gpui_kit::component::native_menu::NativeMenu;
use gpui_kit::component::*;
use gpui_kit::*;

gpui_kit::actions!(
    file_panel,
    [
        /// Copies the open file's path.
        CopyFilePath,
        /// Copies the open file's path from the thread's folder.
        CopyRelativeFilePath,
        /// Copies `path:line` for the line the cursor is on.
        CopyFilePathWithLine,
        /// Shows the open file in Finder.
        RevealFile,
        /// Opens the file in the app macOS opens it with.
        OpenFileWithDefaultApp,
    ]
);

/// What the file panel's menu offers beyond its text.
#[derive(Debug, Clone, Copy, Default)]
pub struct FileMenu {
    /// Whether the file is inside the thread's folder.
    pub relative: bool,
    /// Whether the file is on this Mac, so Finder and its app can open it.
    pub on_this_mac: bool,
}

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

    /// The line the cursor is on, counted from one as links count.
    pub fn cursor_line(&self, cx: &App) -> Option<u32> {
        let editor = self.editor.as_ref()?;
        Some(editor.read(cx).cursor_position().line + 1)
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
        file_menu: FileMenu,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let editor = self.editor(window, cx);
        let menu_editor = editor.clone();
        let (theme, t) = (cx.theme(), crate::l10n::t(cx));
        let name = Path::new(self.path.as_ref())
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.path.to_string());
        let detail = match (self.line, self.truncated) {
            (Some(line), true) => (t.file_line_cut_short)(line),
            (Some(line), false) => (t.file_line)(line),
            (None, true) => t.cut_short.into(),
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
                            .label(t.close)
                            .on_click(move |_, window, cx| on_close(window, cx)),
                    ),
            )
            .child(
                div().flex_1().min_h_0().child(
                    Editor::new(&editor)
                        .readonly(true)
                        .bordered(false)
                        .h_full()
                        .context_menu(move |menu, _, cx| {
                            let selected = !menu_editor.read(cx).selected_range().is_empty();
                            file_menu_items(menu, selected, file_menu, cx)
                        }),
                ),
            )
            .into_any_element()
    }
}

fn file_menu_items(menu: NativeMenu, selected: bool, file: FileMenu, cx: &App) -> NativeMenu {
    let t = crate::l10n::t(cx);
    let menu = menu
        .menu_with_disabled(t.copy, !selected, Box::new(input::Copy))
        .menu(t.select_all, Box::new(input::SelectAll))
        .separator()
        .menu(t.copy_path, Box::new(CopyFilePath));
    let menu = if file.relative {
        menu.menu(t.copy_relative_path, Box::new(CopyRelativeFilePath))
    } else {
        menu
    };
    let menu = menu.menu(t.copy_path_with_line, Box::new(CopyFilePathWithLine));
    if file.on_this_mac {
        menu.separator()
            .menu(t.reveal_in_finder, Box::new(RevealFile))
            .menu(t.open_with_default_app, Box::new(OpenFileWithDefaultApp))
    } else {
        menu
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
