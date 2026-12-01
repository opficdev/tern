//! Keeps the window's presence up to date for the backends, which report it
//! to their servers. See [`tern_core::activity`].

use std::time::Instant;

use gpui_kit::*;
use tern_core::activity::Presence;
use tokio::sync::watch;

/// The window's presence and what keeps it current.
pub struct Watcher {
    pub presence: watch::Sender<Presence>,
    _activation: Subscription,
    _visibility: Subscription,
    _keystrokes: Subscription,
}

impl Watcher {
    /// Watches `window` for its owner, an entity that keeps the watcher
    /// where `watcher` finds it.
    pub fn new<T: 'static>(
        window: &mut Window,
        cx: &mut Context<T>,
        watcher: fn(&T) -> &Watcher,
    ) -> Self {
        let presence = watch::Sender::new(Presence::new(
            window.is_visible(),
            window.is_window_active(),
            Instant::now(),
        ));
        let activation = cx.observe_window_activation(window, move |this, window, _| {
            let focused = window.is_window_active();
            watcher(this).presence.send_if_modified(|presence| {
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
        let keystrokes = cx.observe_keystrokes(move |this, _, _, _| watcher(this).interact());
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
    pub fn pointer_listener(&self) -> impl IntoElement {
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
