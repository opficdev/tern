//! Keeps the window's presence up to date for the backends, which report it
//! to their servers. See [`tern_client::activity`].

use std::time::Instant;

use gpui_kit::*;
use tern_client::activity::Presence;
use tokio::sync::watch;

use super::Workspace;

/// The window's presence and what keeps it current.
pub(super) struct Watcher {
    pub(super) presence: watch::Sender<Presence>,
    _activation: Subscription,
    _visibility: Subscription,
    _keystrokes: Subscription,
}

impl Watcher {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let presence = watch::Sender::new(Presence::new(
            window.is_visible(),
            window.is_window_active(),
            Instant::now(),
        ));
        let activation = cx.observe_window_activation(window, |this, window, _| {
            let focused = window.is_window_active();
            this.presence.presence.send_if_modified(|presence| {
                let changed = presence.focused != focused;
                presence.focused = focused;
                changed
            });
        });
        let visibility = {
            let presence = presence.clone();
            window.observe_window_visibility(move |visibility, _, _| {
                let visible = visibility.is_visible();
                presence.send_if_modified(|presence| {
                    let changed = presence.visible != visible;
                    presence.visible = visible;
                    changed
                });
            })
        };
        let keystrokes = cx.observe_keystrokes(|this, _, _, _| this.presence.interact());
        Self {
            presence,
            _activation: activation,
            _visibility: visibility,
            _keystrokes: keystrokes,
        }
    }

    /// Notes input, which wakes the backends only after a quiet spell.
    fn interact(&self) {
        interact(&self.presence);
    }

    /// Notes the pointer's input anywhere in the window. Draws nothing.
    pub(super) fn pointer_listener(&self) -> impl IntoElement {
        let presence = self.presence.clone();
        canvas(
            |_, _, _| {},
            move |_, (), window, _| {
                let on_move = presence.clone();
                window.on_mouse_event(move |_: &MouseMoveEvent, phase, _, _| {
                    if phase == DispatchPhase::Capture {
                        interact(&on_move);
                    }
                });
                let on_down = presence.clone();
                window.on_mouse_event(move |_: &MouseDownEvent, phase, _, _| {
                    if phase == DispatchPhase::Capture {
                        interact(&on_down);
                    }
                });
                window.on_mouse_event(move |_: &ScrollEvent, phase, _, _| {
                    if phase == DispatchPhase::Capture {
                        interact(&presence);
                    }
                });
            },
        )
        .absolute()
        .size_full()
    }
}

fn interact(presence: &watch::Sender<Presence>) {
    presence.send_if_modified(|presence| presence.interact(Instant::now()));
}
