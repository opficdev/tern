//! The controls rail beside the mirrored window, in the device rail's look:
//! bring the app to the front, its appearance, a screenshot and more, then
//! how big the picture is drawn.

use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::*;
use tern_devices::controls::Control;
use tern_devices::mac_app::apps::{self, AppearanceChange};
use tern_devices::mac_app::zoom::Zoom;
use tern_ui::look::Lucide;

pub(super) use crate::device_panel::{RAIL_GAP, RAIL_PILL};
use crate::device_panel::{rail_button, rail_divider, rail_pill};
use crate::place::{Float, OpenWindow};

use super::{CloseMacApp, MacAppPanel, Mirror};

const ON: Control = Control { enabled: true };

impl MacAppPanel {
    pub(super) fn render_rail(&self, mirror: &Mirror, cx: &mut Context<Self>) -> Div {
        let r = crate::text::t(cx).mac_app;
        let panel = cx.weak_entity();
        let pid = mirror.app.pid;

        // macOS can keep one app light while it is dark, not the reverse.
        let system_dark = matches!(
            cx.window_appearance(),
            WindowAppearance::Dark | WindowAppearance::VibrantDark
        );
        let kept_light = mirror.kept_light.unwrap_or(false);
        let change = mirror
            .app
            .bundle_id
            .as_ref()
            .and(mirror.kept_light)
            .and_then(|_| apps::appearance_change(system_dark, kept_light));
        let shows_light = kept_light || !system_dark;
        let appearance_icon = if shows_light {
            Lucide::Sun
        } else {
            Lucide::Moon
        };
        let appearance_label = match change {
            Some(_) => r.appearance,
            None => r.appearance_unavailable,
        };
        let appearance = rail_button(
            "mac-app-appearance",
            appearance_icon,
            appearance_label,
            Control {
                enabled: change.is_some(),
            },
        );
        let appearance =
            match change {
                Some(change) => {
                    let panel = panel.clone();
                    appearance
                        .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                            let r = crate::text::t(cx).mac_app;
                            let label = match change {
                                AppearanceChange::KeepLight => r.keep_light,
                                AppearanceChange::FollowSystem => r.follow_system,
                            };
                            let icon = match change {
                                AppearanceChange::KeepLight => Lucide::Sun,
                                AppearanceChange::FollowSystem => Lucide::SunMoon,
                            };
                            let panel = panel.clone();
                            menu.min_w(px(220.))
                                .item(PopupMenuItem::new(r.relaunch_note).disabled(true))
                                .separator()
                                .item(PopupMenuItem::new(label).icon(icon).on_click(
                                    move |_, _, cx| {
                                        let _ = panel.update(cx, |this, cx| {
                                            this.change_appearance(change, cx)
                                        });
                                    },
                                ))
                        })
                        .into_any_element()
                }
                None => appearance.into_any_element(),
            };

        let screenshot_label = if self.screenshot_pending {
            r.capturing
        } else {
            r.screenshot
        };
        let in_window = self.in_window;
        let bundle = mirror.app.bundle.clone();
        let more = rail_button("mac-app-more", Lucide::Ellipsis, r.more, ON)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let t = crate::text::t(cx);
                let r = t.mac_app;
                let act = |action: fn(&mut MacAppPanel, &mut Context<MacAppPanel>)| {
                    let panel = panel.clone();
                    move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
                        let _ = panel.update(cx, action);
                    }
                };
                let menu = menu
                    .item(
                        PopupMenuItem::new(r.float)
                            .icon(Lucide::PictureInPicture2)
                            .on_click(act(|_, cx| cx.emit(Float))),
                    )
                    .item(
                        PopupMenuItem::new(if in_window {
                            t.close_window
                        } else {
                            t.open_in_window
                        })
                        .icon(Lucide::AppWindow)
                        .on_click(act(|_, cx| cx.emit(OpenWindow))),
                    )
                    .item(
                        PopupMenuItem::new(r.other_window)
                            .icon(Lucide::List)
                            .on_click(act(|this, cx| this.stop(cx))),
                    );
                let menu = match bundle.clone() {
                    Some(bundle) => menu.item(
                        PopupMenuItem::new(r.show_in_finder)
                            .icon(Lucide::FolderOpen)
                            .on_click(move |_, _, _| crate::mac_app::reveal_in_finder(&bundle)),
                    ),
                    None => menu,
                };
                menu.item(
                    PopupMenuItem::new(r.close_panel)
                        .icon(Lucide::X)
                        .on_click(act(|_, cx| cx.emit(CloseMacApp))),
                )
                .separator()
                .item(PopupMenuItem::new(r.quit_app).icon(Lucide::Power).on_click(
                    move |_, _, _| {
                        crate::mac_app::quit(pid);
                    },
                ))
            });

        let zoom = self.zoom;
        rail_pill(cx)
            .p_2()
            .child(
                rail_button("mac-app-front", Lucide::MonitorUp, r.bring_to_front, ON).on_click(
                    move |_, _, _| {
                        crate::mac_app::bring_to_front(pid);
                    },
                ),
            )
            .child(rail_divider(cx))
            .child(appearance)
            .child(
                rail_button(
                    "mac-app-screenshot",
                    Lucide::Camera,
                    screenshot_label,
                    Control {
                        enabled: !self.screenshot_pending,
                    },
                )
                .on_click(cx.listener(|this, _, _, cx| this.screenshot(cx))),
            )
            .child(more)
            .child(rail_divider(cx))
            .child(
                rail_button("mac-app-fit", Lucide::Shrink, r.fit, ON)
                    .selected(zoom == Zoom::Fit)
                    .on_click(cx.listener(|this, _, _, cx| this.set_zoom(Zoom::Fit, cx))),
            )
            .child(
                rail_button("mac-app-actual", Lucide::Expand, r.actual_size, ON)
                    .selected(zoom == Zoom::Actual)
                    .on_click(cx.listener(|this, _, _, cx| this.set_zoom(Zoom::Actual, cx))),
            )
            .child(
                rail_button("mac-app-reset", Lucide::Maximize, r.reset_view, ON)
                    .on_click(cx.listener(|this, _, _, cx| this.reset_view(cx))),
            )
    }
}
