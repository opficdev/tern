//! A debug tab of the panel beside the conversation that mirrors one window
//! of another Mac app and drives it with clicks and keys, as the device tab
//! does a simulator, without moving the user's pointer or taking focus.

use std::cell::Cell;
use std::ops::Range;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_client::device::fit;
use tern_client::mac_app::{Picture, capture_size, key_code, key_press};

use crate::mac_app::{self, AppWindow, Button as MouseKind, Capture, Modifiers, Mouse, Target};

gpui_kit::actions!(
    tern,
    [
        /// Shows the debug mirror of another Mac app's window, or hides it.
        ToggleMacApp
    ]
);

/// The space kept around the picture.
const MARGIN: f32 = 12.;
/// How often the window's frame is read again, to follow a move or resize.
const FOLLOW: Duration = Duration::from_millis(500);

pub struct MacAppPanel {
    focus: FocusHandle,
    /// The windows to pick from, while none is mirrored.
    windows: Vec<AppWindow>,
    mirror: Option<Mirror>,
    error: Option<SharedString>,
    /// Text an input method is composing, shown until it is sent.
    marked: Option<String>,
    /// The button held down on the picture.
    pressed: Option<MouseKind>,
    /// The space the picture can take, as last laid out.
    area: Rc<Cell<gpui_kit::Size<Pixels>>>,
    /// Where the picture was last drawn, in window coordinates.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    _tasks: Vec<Task<()>>,
}

struct Mirror {
    window: AppWindow,
    capture: Capture,
    picture: Option<mac_app::Picture>,
    /// The pixel size the capture was asked for.
    pixels: (usize, usize),
    /// Pixels a point on the display tern draws on.
    scale: f64,
    frames: u32,
    since: Instant,
    fps: f32,
}

enum Update {
    Picture(mac_app::Picture),
    Error(String),
}

impl MacAppPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let follow = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(FOLLOW).await;
                if this.update(cx, |this, cx| this.follow(cx)).is_err() {
                    break;
                }
            }
        });
        Self {
            focus: cx.focus_handle(),
            windows: mac_app::windows(),
            mirror: None,
            error: None,
            marked: None,
            pressed: None,
            area: Rc::default(),
            bounds: Rc::default(),
            _tasks: vec![follow],
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.windows = mac_app::windows();
        cx.notify();
    }

    /// Starts mirroring `window`, at the pixel density of this display.
    fn pick(&mut self, window: AppWindow, scale: f32, cx: &mut Context<Self>) {
        let (updates, mut received) = tokio::sync::mpsc::unbounded_channel();
        let errors = updates.clone();
        let scale = f64::from(scale);
        let pixels = capture_size((window.frame.width, window.frame.height), 0., scale);
        let capture = Capture::start(
            window.id,
            pixels,
            move |picture| {
                let _ = updates.send(Update::Picture(picture));
            },
            move |error| {
                let _ = errors.send(Update::Error(error));
            },
        );
        self.mirror = Some(Mirror {
            window,
            capture,
            picture: None,
            pixels,
            scale,
            frames: 0,
            since: Instant::now(),
            fps: 0.,
        });
        self.error = None;
        // Keeps only the latest picture of those waiting, so a slow redraw
        // never falls behind.
        self._tasks.truncate(1);
        self._tasks.push(cx.spawn(async move |this, cx| {
            while let Some(mut update) = received.recv().await {
                let mut skipped = 0;
                while let Ok(next) = received.try_recv() {
                    update = next;
                    skipped += 1;
                }
                let alive = this.update(cx, |this, cx| this.receive(update, skipped, cx));
                if alive.is_err() {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn receive(&mut self, update: Update, skipped: u32, cx: &mut Context<Self>) {
        match update {
            Update::Picture(picture) => {
                let Some(mirror) = &mut self.mirror else {
                    return;
                };
                mirror.picture = Some(picture);
                mirror.frames += 1 + skipped;
                let elapsed = mirror.since.elapsed().as_secs_f32();
                if elapsed >= 1. {
                    mirror.fps = mirror.frames as f32 / elapsed;
                    mirror.frames = 0;
                    mirror.since = Instant::now();
                }
            }
            Update::Error(error) => self.error = Some(error.into()),
        }
        cx.notify();
    }

    /// Goes back to the list of windows.
    fn stop(&mut self, cx: &mut Context<Self>) {
        self.mirror = None;
        self._tasks.truncate(1);
        self.refresh(cx);
    }

    /// Reads the mirrored window's frame again, and captures at the size its
    /// picture is drawn, after the window or the panel was resized.
    fn follow(&mut self, cx: &mut Context<Self>) {
        let drawn = f32::from(self.bounds.get().size.width);
        let Some(mirror) = &mut self.mirror else {
            return;
        };
        let Some(window) = mac_app::window(mirror.window.id) else {
            return;
        };
        let pixels = capture_size(
            (window.frame.width, window.frame.height),
            drawn,
            mirror.scale,
        );
        if pixels != mirror.pixels {
            mirror.capture.resize(pixels);
            mirror.pixels = pixels;
            cx.notify();
        }
        if window.frame != mirror.window.frame {
            mirror.window = window;
            cx.notify();
        }
    }

    fn target(&self) -> Option<Target> {
        let window = &self.mirror.as_ref()?.window;
        Some(Target {
            pid: window.pid,
            window: window.id,
            frame: window.frame,
        })
    }

    /// Where `position`, in window coordinates, falls in the mirrored window.
    fn to_window(&self, position: Point<Pixels>) -> Option<(f64, f64)> {
        let mirror = self.mirror.as_ref()?;
        let bounds = self.bounds.get();
        picture(bounds).to_window(
            (mirror.window.frame.width, mirror.window.frame.height),
            (f32::from(position.x), f32::from(position.y)),
        )
    }

    fn on_picture(&self, position: Point<Pixels>) -> bool {
        picture(self.bounds.get()).contains((f32::from(position.x), f32::from(position.y)))
    }

    fn mouse(
        &mut self,
        kind: Mouse,
        position: Point<Pixels>,
        clicks: usize,
        modifiers: &gpui_kit::Modifiers,
    ) {
        let (Some(target), Some(at)) = (self.target(), self.to_window(position)) else {
            return;
        };
        mac_app::mouse(&target, kind, at, clicks as i64, held(modifiers));
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let button = match event.button {
            MouseButton::Left => MouseKind::Left,
            MouseButton::Right => MouseKind::Right,
            _ => return,
        };
        if !self.on_picture(event.position) {
            return;
        }
        window.focus(&self.focus, cx);
        self.pressed = Some(button);
        self.mouse(
            Mouse::Down(button),
            event.position,
            event.click_count,
            &event.modifiers,
        );
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent) {
        match self.pressed {
            Some(button) => self.mouse(Mouse::Drag(button), event.position, 1, &event.modifiers),
            None if self.on_picture(event.position) => {
                self.mouse(Mouse::Move, event.position, 1, &event.modifiers)
            }
            None => {}
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent) {
        let Some(button) = self.pressed.take() else {
            return;
        };
        self.mouse(
            Mouse::Up(button),
            event.position,
            event.click_count,
            &event.modifiers,
        );
    }

    fn scroll(&mut self, event: &ScrollEvent, window: &Window) {
        let (Some(target), Some(at)) = (self.target(), self.to_window(event.position)) else {
            return;
        };
        let delta = event.delta.pixel_delta(window.line_height());
        mac_app::scroll(
            &target,
            at,
            (f64::from(delta.x), f64::from(delta.y)),
            held(&event.modifiers),
        );
    }

    /// Sends a shortcut or a key that types nothing, such as an arrow, as
    /// it is. Other keys go on to the input method, which hands their text
    /// to [`EntityInputHandler::replace_text_in_range`].
    fn key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        let Some(target) = self.target() else {
            return;
        };
        let keystroke = &event.keystroke;
        let shortcut = keystroke.modifiers.platform || keystroke.modifiers.control;
        let Some(press) = key_press(&keystroke.key, keystroke.key_char.as_deref(), shortcut) else {
            return;
        };
        // Typed text, and any key while the input method composes, goes to
        // the input method.
        if press.text.is_some() || self.marked.is_some() {
            return;
        }
        mac_app::key(&target, press.code, None, held(&keystroke.modifiers));
        cx.stop_propagation();
    }

    fn type_text(&mut self, text: &str) {
        let Some(target) = self.target() else {
            return;
        };
        // One key per character, with the key that types it when there is
        // one, so an app that reads key codes sees the usual key.
        for character in text.chars() {
            let mut buffer = [0; 4];
            let character = character.encode_utf8(&mut buffer);
            let code = key_code(&character.to_lowercase()).unwrap_or_default();
            mac_app::key(&target, code, Some(character), Modifiers::default());
        }
    }

    fn render_picker(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let strings = &crate::l10n::t(cx).mac_app;
        let rows = self.windows.iter().enumerate().map(|(index, window)| {
            let picked = window.clone();
            div()
                .id(("mac-app-window", index))
                .px_3()
                .py_1p5()
                .rounded_md()
                .text_sm()
                .truncate()
                .hover(|this| this.bg(theme.list_hover))
                .cursor_pointer()
                .child(window.label())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.pick(picked.clone(), window.scale_factor(), cx)
                }))
        });
        v_flex()
            .id("mac-app-windows")
            .size_full()
            .overflow_y_scroll()
            .p_2()
            .gap_0p5()
            .child(
                div()
                    .px_3()
                    .pb_2()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(strings.hint),
            )
            .when(self.windows.is_empty(), |this| {
                this.child(
                    div()
                        .px_3()
                        .text_sm()
                        .text_color(theme.muted_foreground)
                        .child(strings.no_windows),
                )
            })
            .children(rows)
            .into_any_element()
    }

    fn render_mirror(&self, mirror: &Mirror, cx: &mut Context<Self>) -> AnyElement {
        let area = self.area.get();
        let aspect = (mirror.window.frame.width / mirror.window.frame.height.max(1.)) as f32;
        let (width, height) = if area.width > px(0.) && area.height > px(0.) {
            fit(
                aspect,
                f32::from(area.width) - 2. * MARGIN,
                f32::from(area.height) - 2. * MARGIN,
            )
        } else {
            (0., 0.)
        };
        let bounds = self.bounds.clone();
        let entity = cx.entity();
        let focus = self.focus.clone();
        let picture = div()
            .id("mac-app-picture")
            .relative()
            .w(px(width))
            .h(px(height))
            .bg(cx.theme().muted)
            .when_some(mirror.picture.clone(), |this, picture| {
                this.child(surface(picture.0).size_full().object_fit(ObjectFit::Fill))
            })
            .child(
                canvas(
                    move |area, _, _| bounds.set(area),
                    move |area, _, window, cx| {
                        window.handle_input(
                            &focus,
                            ElementInputHandler::new(area, entity.clone()),
                            cx,
                        );
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            );
        picture.into_any_element()
    }
}

/// The picture's place, from where it was drawn.
fn picture(bounds: Bounds<Pixels>) -> Picture {
    Picture {
        x: f32::from(bounds.origin.x),
        y: f32::from(bounds.origin.y),
        width: f32::from(bounds.size.width),
        height: f32::from(bounds.size.height),
    }
}

fn held(modifiers: &gpui_kit::Modifiers) -> Modifiers {
    Modifiers {
        command: modifiers.platform,
        shift: modifiers.shift,
        option: modifiers.alt,
        control: modifiers.control,
    }
}

impl EntityInputHandler for MacAppPanel {
    fn text_for_range(
        &mut self,
        _range: Range<usize>,
        _adjusted_range: &mut Option<Range<usize>>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<String> {
        None
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = self
            .marked
            .as_ref()
            .map_or(0, |marked| marked.encode_utf16().count());
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Range<usize>> {
        self.marked
            .as_ref()
            .map(|marked| 0..marked.encode_utf16().count())
    }

    fn unmark_text(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        // The input method gave up the composition without committing it.
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        text: &str,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = None;
        self.type_text(text);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _range: Option<Range<usize>>,
        new_text: &str,
        _new_selected_range: Option<Range<usize>>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.marked = (!new_text.is_empty()).then(|| new_text.to_owned());
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        _range_utf16: Range<usize>,
        element_bounds: Bounds<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        // The candidate window opens at the picture's top left.
        Some(Bounds::new(element_bounds.origin, size(px(1.), px(16.))))
    }

    fn character_index_for_point(
        &mut self,
        _point: Point<Pixels>,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

impl Focusable for MacAppPanel {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for MacAppPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (title, detail): (SharedString, SharedString) = match &self.mirror {
            Some(mirror) => (
                mirror.window.label().into(),
                match (&self.marked, &self.error) {
                    (Some(marked), _) => marked.clone().into(),
                    (None, Some(error)) => error.clone(),
                    (None, None) => format!(
                        "pid {}, {:.0} fps, {}x{} px",
                        mirror.window.pid, mirror.fps, mirror.pixels.0, mirror.pixels.1
                    )
                    .into(),
                },
            ),
            None => (
                crate::l10n::t(cx).mac_app.tab.into(),
                SharedString::default(),
            ),
        };
        let area = self.area.clone();
        let panel = cx.entity_id();
        let body = match &self.mirror {
            Some(mirror) => div()
                .relative()
                .flex_1()
                .min_h_0()
                .flex()
                .items_center()
                .justify_center()
                // Measures the space so the picture fits it.
                .child(
                    canvas(
                        move |bounds, _, cx| {
                            if area.replace(bounds.size) != bounds.size {
                                cx.notify(panel);
                            }
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
                .child(self.render_mirror(mirror, cx))
                .into_any_element(),
            None => div()
                .flex_1()
                .min_h_0()
                .child(self.render_picker(cx))
                .into_any_element(),
        };
        let theme = cx.theme();
        let strings = &crate::l10n::t(cx).mac_app;
        v_flex()
            .id("mac-app-panel")
            .size_full()
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, event, _, cx| this.key_down(event, cx)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event, window, cx| this.mouse_down(event, window, cx)),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event, window, cx| this.mouse_down(event, window, cx)),
            )
            .on_mouse_move(cx.listener(|this, event, _, _| this.mouse_move(event)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event, _, _| this.mouse_up(event)),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|this, event, _, _| this.mouse_up(event)),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, event, _, _| this.mouse_up(event)),
            )
            .on_mouse_up_out(
                MouseButton::Right,
                cx.listener(|this, event, _, _| this.mouse_up(event)),
            )
            .on_scroll(cx.listener(|this, event, window, _| this.scroll(event, window)))
            .child(
                h_flex()
                    .flex_none()
                    .h_10()
                    .px_3()
                    .gap_1()
                    .border_b_1()
                    .border_color(theme.border)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().truncate().child(title))
                            .when(!detail.is_empty(), |this| {
                                this.child(
                                    div()
                                        .text_xs()
                                        .truncate()
                                        .text_color(theme.muted_foreground)
                                        .child(detail),
                                )
                            }),
                    )
                    .map(|this| match self.mirror {
                        Some(_) => this.child(
                            Button::new("mac-app-windows-button")
                                .ghost()
                                .xsmall()
                                .label(strings.windows)
                                .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                        ),
                        None => this.child(
                            Button::new("mac-app-refresh")
                                .ghost()
                                .xsmall()
                                .label(strings.refresh)
                                .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                        ),
                    }),
            )
            .child(body)
    }
}
