//! The window's top bar, beside the traffic lights.

use super::*;

impl Workspace {
    /// The window's top bar, in place of the system title bar: the app and
    /// its sidebar controls beside the traffic lights, then what the main
    /// view shows, with its settings.
    pub(super) fn render_title_bar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let t = t(cx);
        // Room for the traffic lights, which full screen hides, so the bar's
        // controls then sit at the left edge as in other full-screen apps.
        let inset = if window.is_fullscreen() { 12. } else { 80. };
        // The settings page has a column of its own below, and no thread.
        if self.settings.is_some() {
            return TitleBar::new()
                .pl(px(inset))
                .child(
                    h_flex()
                        .size_full()
                        .child(
                            h_flex()
                                .flex_none()
                                .w(px(280. - inset))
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
        let (title, settings) = match (self.draft.as_ref(), self.selected_thread()) {
            (Some(draft), _) => {
                let project = self
                    .shell()
                    .projects
                    .iter()
                    .find(|project| &project.id == draft);
                (
                    project.map(|project| SharedString::from((t.new_thread_in)(&project.title))),
                    project.map(|project| {
                        self.render_settings(Target::Draft(project.id.clone()), cx)
                            .into_any_element()
                    }),
                )
            }
            (None, Some(thread)) => (
                Some(SharedString::from(thread.title.clone())),
                Some(
                    self.render_settings(Target::Thread(thread.id.clone()), cx)
                        .into_any_element(),
                ),
            ),
            (None, None) => (None, None),
        };
        let theme = cx.theme();
        // The left part lines up with the sidebar below it, past the traffic
        // lights the title bar leaves room for.
        let left = h_flex()
            .flex_none()
            .when(!self.sidebar_hidden, |this| {
                this.w(px(self.sidebar_width(window, cx) - inset))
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
        TitleBar::new()
            .pl(px(inset))
            .child(
                h_flex().size_full().child(left).child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .px_3()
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
                                        .min_w_0()
                                        .truncate()
                                        .text_sm()
                                        .font_medium()
                                        .children(title),
                                )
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
                                .children(settings),
                        ),
                ),
            )
            .into_any_element()
    }
}
