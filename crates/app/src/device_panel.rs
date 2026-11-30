//! The screen of the device a thread has open, in a tab of the panel beside
//! the conversation: it turns with the device's screen and takes touches.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_client::device::{
    Orientation, ScreenConfig, TouchPhase, home_message, orientation_message, touch_message,
};

/// The width the picture takes in the panel.
const PICTURE_WIDTH: f32 = 320.;

/// Asks the workspace to send a helper message to the device.
pub struct DeviceInput(pub Vec<u8>);

impl EventEmitter<DeviceInput> for DevicePanel {}

pub struct DevicePanel {
    name: SharedString,
    screen: Option<ScreenConfig>,
    status: Option<SharedString>,
    #[cfg(target_os = "macos")]
    frame: Option<crate::device_video::Frame>,
    /// Where the picture was last drawn, to place touches in it.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    touching: bool,
}

impl DevicePanel {
    pub fn new(name: String) -> Self {
        Self {
            name: name.into(),
            screen: None,
            status: None,
            #[cfg(target_os = "macos")]
            frame: None,
            bounds: Rc::default(),
            touching: false,
        }
    }

    /// The name its tab shows.
    pub fn name(&self) -> SharedString {
        self.name.clone()
    }

    pub fn set_screen(&mut self, screen: ScreenConfig, cx: &mut Context<Self>) {
        self.screen = Some(screen);
        cx.notify();
    }

    pub fn set_status(&mut self, status: String, cx: &mut Context<Self>) {
        self.status = Some(status.into());
        cx.notify();
    }

    #[cfg(target_os = "macos")]
    pub fn set_frame(&mut self, frame: crate::device_video::Frame, cx: &mut Context<Self>) {
        self.frame = Some(frame);
        self.status = None;
        cx.notify();
    }

    /// Sends a touch at `position`, in window coordinates, when it falls on
    /// the picture, or ends one that left it.
    fn touch(&mut self, phase: TouchPhase, position: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(screen) = &self.screen else {
            return;
        };
        let bounds = self.bounds.get();
        if bounds.size.width <= px(0.) || bounds.size.height <= px(0.) {
            return;
        }
        let x = (position.x - bounds.origin.x) / bounds.size.width;
        let y = (position.y - bounds.origin.y) / bounds.size.height;
        let inside = (0. ..=1.).contains(&x) && (0. ..=1.).contains(&y);
        match phase {
            TouchPhase::Begin if !inside => return,
            TouchPhase::Begin => self.touching = true,
            TouchPhase::Move if !self.touching => return,
            TouchPhase::End if !self.touching => return,
            TouchPhase::End => self.touching = false,
            TouchPhase::Move => {}
        }
        cx.emit(DeviceInput(touch_message(screen.rotation(), phase, x, y)));
    }

    /// Turns the device a quarter from the way its screen is drawn, which
    /// stays right when something else, such as the agent's CLI, turned it.
    fn turn(&mut self, cx: &mut Context<Self>) {
        let current = self
            .screen
            .as_ref()
            .map(ScreenConfig::shown)
            .unwrap_or_default();
        cx.emit(DeviceInput(orientation_message(current.turned())));
    }

    fn picture(&self, cx: &mut Context<Self>) -> AnyElement {
        let aspect = self
            .screen
            .as_ref()
            .map(ScreenConfig::aspect)
            .unwrap_or(9. / 19.5);
        let (width, height) = (px(PICTURE_WIDTH), px(PICTURE_WIDTH / aspect));
        let bounds = self.bounds.clone();
        let theme = cx.theme();
        let frame = div()
            .id("device-picture")
            .relative()
            .w(width)
            .h(height)
            .rounded_md()
            .overflow_hidden()
            .bg(theme.muted)
            .child(
                canvas(move |area, _, _| bounds.set(area), |_, _, _, _| {})
                    .absolute()
                    .size_full(),
            )
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| {
                    this.touch(TouchPhase::Begin, event.position, cx)
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                this.touch(TouchPhase::Move, event.position, cx)
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, event: &MouseUpEvent, _, cx| {
                    this.touch(TouchPhase::End, event.position, cx)
                }),
            );
        #[cfg(target_os = "macos")]
        let frame = frame.when_some(self.frame.clone(), |this, picture| {
            this.child(surface(picture.0).size_full().object_fit(ObjectFit::Fill))
        });
        frame.into_any_element()
    }
}

impl Render for DevicePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (theme, t) = (cx.theme(), crate::l10n::t(cx));
        let shown = self.screen.as_ref().map(ScreenConfig::shown);
        let detail = match (&self.status, shown) {
            (Some(status), _) => status.clone(),
            (None, Some(Orientation::Portrait)) | (None, None) => SharedString::default(),
            (None, Some(orientation)) => orientation.key().replace('_', " ").into(),
        };
        v_flex()
            .size_full()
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
                            .child(div().text_sm().truncate().child(self.name.clone()))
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
                    .child(
                        Button::new("device-home")
                            .ghost()
                            .xsmall()
                            .label(t.home)
                            .on_click(
                                cx.listener(|_, _, _, cx| cx.emit(DeviceInput(home_message()))),
                            ),
                    )
                    .child(
                        Button::new("device-turn")
                            .ghost()
                            .xsmall()
                            .label(t.rotate)
                            .on_click(cx.listener(|this, _, _, cx| this.turn(cx))),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .p_4()
                    .flex()
                    .justify_center()
                    .child(self.picture(cx)),
            )
    }
}
