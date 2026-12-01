//! The window's top bar, beside the traffic lights.

use tern_client::panel::{PanelTab, ToolTab};

use super::*;

/// The width of the border between the sidebar and the main area.
const DIVIDER: f32 = 1.;

/// The padding gpui-component's title bar gives its content in full screen
/// (0.75rem), on top of the padding tern sets.
const FULL_SCREEN_PADDING: f32 = 12.;

/// Where the bar's content starts in full screen, from the window's left
/// edge: the sidebar toggle then lines up with the sidebar's search icon.
const FULL_SCREEN_START: f32 = 11.;

/// Room for the traffic lights, where the bar's content starts otherwise.
const TRAFFIC_LIGHTS: f32 = 80.;

impl Workspace {
    /// The window's top bar, in place of the system title bar: the app and
    /// its sidebar controls beside the traffic lights, then what the main
    /// view shows, with its settings.
    pub(super) fn render_title_bar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let t = t(cx);
        // Where the bar's content starts. Full screen hides the traffic
        // lights, and gpui-component then pads the content itself, so tern
        // sets no padding and moves the content by what is left over.
        let (inset, padding, shift) = if window.is_fullscreen() {
            (
                FULL_SCREEN_START,
                0.,
                FULL_SCREEN_START - FULL_SCREEN_PADDING,
            )
        } else {
            (TRAFFIC_LIGHTS, TRAFFIC_LIGHTS, 0.)
        };
        let (padding, shift) = (px(padding), px(shift));
        // The settings page has a column of its own below, and no thread.
        if self.settings.is_some() {
            return TitleBar::new()
                .pl(padding)
                .child(
                    h_flex()
                        .size_full()
                        .child(
                            h_flex()
                                .flex_none()
                                .ml(shift)
                                .w(px(280. - inset - DIVIDER))
                                .child(div().text_sm().font_semibold().child("tern")),
                        )
                        .child(
                            h_flex()
                                .flex_1()
                                .h_full()
                                .border_l_1()
                                .border_color(cx.theme().border),
                        ),
                )
                .into_any_element();
        }
        let (title, context, settings) = match (self.draft.as_ref(), self.selected_thread()) {
            (Some(draft), _) => {
                let project = self
                    .shell()
                    .projects
                    .iter()
                    .find(|project| &project.id == draft);
                (
                    project.map(|project| SharedString::from((t.new_thread_in)(&project.title))),
                    // The title names the project already.
                    None,
                    project.map(|project| {
                        self.render_settings(Target::Draft(project.id.clone()), cx)
                            .into_any_element()
                    }),
                )
            }
            (None, Some(thread)) => {
                let project = self
                    .shell()
                    .projects
                    .iter()
                    .find(|project| project.id == thread.project_id)
                    .map(|project| project.title.clone());
                let context = match (project, thread.branch.clone()) {
                    (Some(project), Some(branch)) => Some(format!("{project} · {branch}")),
                    (project, branch) => project.or(branch),
                };
                (
                    Some(SharedString::from(thread.title.clone())),
                    context.map(SharedString::from),
                    Some(
                        self.render_settings(Target::Thread(thread.id.clone()), cx)
                            .into_any_element(),
                    ),
                )
            }
            (None, None) => (None, None, None),
        };
        let panel_toggles = self.render_panel_toggles(cx);
        let theme = cx.theme();
        // The left part lines up with the sidebar below it, past the traffic
        // lights the title bar leaves room for. The sidebar draws its border
        // inside its width, so the divider here starts one border earlier.
        let left = h_flex()
            .flex_none()
            .ml(shift)
            .when(!self.sidebar_hidden, |this| {
                this.w(px(self.sidebar_width(window, cx) - inset - DIVIDER))
            })
            .gap_1()
            .pr_2()
            .child(
                crate::look::icon_button(
                    "toggle-sidebar",
                    if self.sidebar_hidden {
                        crate::look::Lucide::PanelLeftOpen
                    } else {
                        crate::look::Lucide::PanelLeftClose
                    },
                    t.toggle_sidebar,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.sidebar_hidden = !this.sidebar_hidden;
                    cx.notify();
                })),
            )
            .child(div().text_sm().font_semibold().child("tern"))
            .child(div().flex_1());
        // As Orca's: the title, where it is in muted text, then ghost icon
        // buttons for what acts on it and for the panels.
        TitleBar::new()
            .pl(padding)
            .child(
                h_flex().size_full().child(left).child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .pl_3()
                        .pr_2()
                        .gap_2()
                        .justify_between()
                        .when(!self.sidebar_hidden, |this| {
                            this.border_l_1().border_color(theme.border)
                        })
                        .child(
                            h_flex()
                                .min_w_0()
                                .gap_2()
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .max_w(px(TITLE_WIDTH))
                                        .truncate()
                                        .text_sm()
                                        .font_medium()
                                        .children(title),
                                )
                                .children(context.map(|context| {
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(context)
                                }))
                                .children(
                                    self.draft
                                        .is_none()
                                        .then(|| self.render_pull_request_mark(cx))
                                        .flatten(),
                                ),
                        )
                        .child(
                            h_flex()
                                .flex_none()
                                .gap_1()
                                .children(self.render_git_actions(cx))
                                .children(settings)
                                .child(panel_toggles),
                        ),
                ),
            )
            .into_any_element()
    }

    /// The top bar's panel buttons: the Changes tab, as Cmd-D toggles it,
    /// and the right panel, put away or brought back with its tabs.
    fn render_panel_toggles(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let t = t(cx);
        let changes = PanelTab::Tool(ToolTab::Changes);
        let collapsed = self.panel_tabs.is_collapsed();
        let (icon, tooltip) = if collapsed {
            (Lucide::PanelRightOpen, t.show_right_panel)
        } else {
            (Lucide::PanelRightClose, t.hide_right_panel)
        };
        let terminal_open = self.selected.as_ref().is_some_and(|thread| {
            self.draft.is_none()
                && self
                    .servers
                    .active()
                    .is_some_and(|server| server.terminals.is_open(thread))
        });
        h_flex()
            .flex_none()
            .gap_1()
            .child(
                Button::new("toggle-terminal")
                    .ghost()
                    .small()
                    .icon(Lucide::SquareTerminal)
                    .selected(terminal_open)
                    .disabled(self.draft.is_some() || self.thread_folder().is_none())
                    .tooltip_with_action(t.terminal, &ToggleTerminal, None)
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_terminal(window, cx))),
            )
            .child(
                Button::new("toggle-changes")
                    .ghost()
                    .small()
                    .icon(Lucide::FileDiff)
                    .selected(self.panel_tabs.is_active(&changes))
                    .tooltip_with_action(t.changes, &ToggleChanges, None)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_changes(cx))),
            )
            .child(
                look::icon_button("toggle-right-panel", icon, tooltip)
                    .disabled(self.panel_tabs.is_empty())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.panel_tabs.toggle_collapsed();
                        // Putting the panel away keeps a live device in view.
                        if this.panel_tabs.is_collapsed() {
                            this.float_on_put_away(cx);
                        }
                        cx.notify();
                    })),
            )
    }
}

/// The widest the thread's title gets, leaving room for where it is.
const TITLE_WIDTH: f32 = 420.;
