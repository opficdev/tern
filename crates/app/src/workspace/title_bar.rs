//! The window's top bar, beside the traffic lights.

use super::*;

impl Workspace {
    /// The window's top bar, in place of the system title bar: the app and
    /// its sidebar controls beside the traffic lights, then what the main
    /// view shows, with its settings.
    pub(super) fn render_title_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let (title, settings) = match (self.draft.as_ref(), self.selected_thread()) {
            (Some(draft), _) => {
                let project = self
                    .shell
                    .projects
                    .iter()
                    .find(|project| &project.id == draft);
                (
                    project.map(|project| {
                        SharedString::from(format!("New thread in {}", project.title))
                    }),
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
            .when(!self.sidebar_hidden, |this| this.w(px(255. - 80.)))
            .gap_1()
            .pr_2()
            .child(
                Button::new("toggle-sidebar")
                    .ghost()
                    .xsmall()
                    .icon(if self.sidebar_hidden {
                        IconName::PanelLeftOpen
                    } else {
                        IconName::PanelLeftClose
                    })
                    .tooltip("Toggle Sidebar")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.sidebar_hidden = !this.sidebar_hidden;
                        cx.notify();
                    })),
            )
            .child(div().text_sm().font_semibold().child("tern"))
            .child(div().flex_1())
            .when(!self.sidebar_hidden, |this| {
                this.child(
                    Button::new("add-project")
                        .ghost()
                        .xsmall()
                        .label("Add project")
                        .disabled(self.backend.is_none())
                        .on_click(cx.listener(|this, _, _, cx| this.pick_project(cx))),
                )
            });
        TitleBar::new()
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
                        .child(div().min_w_0().truncate().text_sm().children(title))
                        .children(settings),
                ),
            )
            .into_any_element()
    }
}
