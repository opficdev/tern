//! The dialog that adds a project from a folder on the server's machine,
//! for a server macOS's own picker cannot see.

use std::path::Path;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogFooter;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_backend::Backend;
use tern_connections::{folders, project};
use tern_protocol::filesystem::BrowseResult;
use tern_ui::look::{Lucide, Spinner};

use crate::text::t;

pub struct FolderBrowser {
    /// The workspace's backend. The browser opens while the workspace is
    /// being updated, so it cannot reach the backend through the workspace.
    backend: Backend,
    /// The path typed or reached by clicking, such as `~/code/te`.
    input: Entity<InputState>,
    /// The folder last asked for.
    requested: Option<String>,
    /// The folder last listed, with what the server answered.
    listing: Option<(String, Result<BrowseResult, String>)>,
    _changes: Subscription,
}

impl FolderBrowser {
    fn new(backend: Backend, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(folders::START));
        let changes = cx.subscribe(&input, |this, _, event, cx| {
            if let InputEvent::Change = event {
                this.request(cx);
            }
        });
        let mut this = Self {
            backend,
            input,
            requested: None,
            listing: None,
            _changes: changes,
        };
        this.request(cx);
        this
    }

    fn query(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// Asks the server for the folder the typed path names, unless it is the
    /// one asked for last.
    fn request(&mut self, cx: &mut Context<Self>) {
        let query = self.query(cx);
        let folder = folders::browsable(&query).then(|| folders::directory(&query).to_owned());
        if folder != self.requested {
            self.requested = folder.clone();
            if let Some(folder) = folder {
                self.backend.browse(folder);
            }
        }
        cx.notify();
    }

    /// Takes the server's answer for `folder`. An answer for a folder the
    /// user has since left is out of date.
    pub fn receive(
        &mut self,
        folder: String,
        result: Result<BrowseResult, String>,
        cx: &mut Context<Self>,
    ) {
        if self.requested.as_ref() == Some(&folder) {
            self.listing = Some((folder, result));
            cx.notify();
        }
    }

    fn go_to(&mut self, query: String, window: &mut Window, cx: &mut Context<Self>) {
        // Setting the value sends no change event, so ask here.
        self.input
            .update(cx, |input, cx| input.set_value(query, window, cx));
        self.request(cx);
    }

    /// What the server answered for the folder the typed path names, if it
    /// has answered yet.
    fn current(&self) -> Option<&Result<BrowseResult, String>> {
        let (folder, result) = self.listing.as_ref()?;
        (self.requested.as_ref() == Some(folder)).then_some(result)
    }

    /// The folder "Add" adds now, if the typed path names one.
    fn chosen(&self, cx: &App) -> Option<String> {
        let Some(Ok(listing)) = self.current() else {
            return None;
        };
        folders::chosen(&self.query(cx), listing).map(str::to_owned)
    }

    /// The folder above the one listed, if there is one.
    fn up(&self) -> Option<String> {
        let Some(Ok(listing)) = self.current() else {
            return None;
        };
        folders::parent(&listing.parent_path)
    }
}

/// Adds the folder `browser` has chosen as a project and says whether it had
/// one.
fn add(browser: &Entity<FolderBrowser>, cx: &App) -> bool {
    let browser = browser.read(cx);
    let Some(folder) = browser.chosen(cx) else {
        return false;
    };
    if let Some(mutation) = project::add(Path::new(&folder)) {
        browser.backend.mutate_project(mutation);
    }
    true
}

impl Render for FolderBrowser {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (theme, t) = (cx.theme(), t(cx));
        let query = self.query(cx);
        let up = self.up();
        let field = h_flex()
            .gap_2()
            .child(
                Button::new("folder-up")
                    .ghost()
                    .small()
                    .icon(Lucide::ArrowUp)
                    .tooltip(t.folder_up)
                    .disabled(up.is_none())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(up) = up.clone() {
                            this.go_to(up, window, cx);
                        }
                    })),
            )
            .child(div().flex_1().child(Input::new(&self.input)));
        let note = |text: SharedString| {
            div()
                .p_2()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(text)
        };
        let body = if !folders::browsable(&query) {
            note(t.folder_path_hint.into()).into_any_element()
        } else {
            match self.current() {
                None => div().p_2().child(Spinner::new().small()).into_any_element(),
                Some(Err(error)) => note(error.clone().into()).into_any_element(),
                Some(Ok(listing)) => {
                    let entries = folders::visible(listing, folders::leaf(&query));
                    if entries.is_empty() {
                        note(t.no_folders.into()).into_any_element()
                    } else {
                        v_flex()
                            .children(entries.into_iter().enumerate().map(|(index, entry)| {
                                let target = folders::inside(&entry.full_path);
                                h_flex()
                                    .id(("folder", index))
                                    .gap_2()
                                    .px_2()
                                    .py_1()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .text_sm()
                                    .hover(|style| style.bg(theme.accent))
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_color(theme.muted_foreground)
                                            .child(Lucide::Folder),
                                    )
                                    .child(div().min_w_0().truncate().child(entry.name.clone()))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.go_to(target.clone(), window, cx);
                                    }))
                            }))
                            .into_any_element()
                    }
                }
            }
        };
        v_flex().gap_2().child(field).child(
            div()
                .id("folders")
                .h(px(320.))
                .overflow_y_scroll()
                .border_1()
                .border_color(theme.border)
                .rounded_md()
                .p_1()
                .child(body),
        )
    }
}

/// Opens the dialog that lists the folders of the server `backend` reaches,
/// starting at its home. The browser takes the server's answers through
/// [`FolderBrowser::receive`].
pub fn open(backend: Backend, window: &mut Window, cx: &mut App) -> WeakEntity<FolderBrowser> {
    let browser = cx.new(|cx| FolderBrowser::new(backend, window, cx));
    let weak = browser.downgrade();
    let focus = std::cell::Cell::new(true);
    window.open_dialog(cx, move |dialog, window, cx| {
        if focus.replace(false) {
            let input = browser.read(cx).input.clone();
            input.focus_handle(cx).focus(window, cx);
        }
        let can_add = browser.read(cx).chosen(cx).is_some();
        let (on_ok, on_button) = (browser.clone(), browser.clone());
        tern_ui::surfaces::dialog(dialog, cx)
            .title(t(cx).add_project)
            .child(browser.clone())
            .on_ok(move |_, window, cx| {
                if add(&on_ok, cx) {
                    window.close_dialog(cx);
                }
                false
            })
            .footer(
                DialogFooter::new()
                    .child(tern_ui::surfaces::dialog_cancel(t(cx).cancel))
                    .child(
                        Button::new("add-folder")
                            .primary()
                            .label(t(cx).add_project_prompt)
                            .disabled(!can_add)
                            .on_click(move |_, window, cx| {
                                if add(&on_button, cx) {
                                    window.close_dialog(cx);
                                }
                            }),
                    ),
            )
    });
    weak
}
