//! The screen of the device a thread has open, in a tab of the panel beside
//! the conversation: it turns with the device's screen, follows a foldable as
//! it folds, and takes touches.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_client::device::{
    Fold, Orientation, ScreenConfig, ScreenShape, TouchPhase, fit, hinge_message, home_message,
    orientation_message, shape_for, touch_message,
};

/// The width the picture takes before the panel has been measured.
const PICTURE_WIDTH: f32 = 320.;
/// The space kept around the picture.
const PICTURE_MARGIN: f32 = 16.;

/// Asks the workspace to send a helper message to the device.
pub struct DeviceInput(pub Vec<u8>);

impl EventEmitter<DeviceInput> for DevicePanel {}

pub struct DevicePanel {
    name: SharedString,
    screen: Option<ScreenConfig>,
    status: Option<SharedString>,
    #[cfg(target_os = "macos")]
    frame: Option<crate::device_video::Frame>,
    /// The outlines of the device's screens, when its profile is on this Mac.
    shapes: Vec<ScreenShape>,
    /// The space the picture can take, as last laid out.
    area: Rc<Cell<gpui_kit::Size<Pixels>>>,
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
            shapes: Vec::new(),
            area: Rc::default(),
            bounds: Rc::default(),
            touching: false,
        }
    }

    /// The name its tab shows.
    pub fn name(&self) -> SharedString {
        self.name.clone()
    }

    pub fn set_screen(&mut self, screen: ScreenConfig, cx: &mut Context<Self>) {
        // A fold shows the other screen: the last picture of this one would
        // be stale there.
        #[cfg(target_os = "macos")]
        if self
            .frame
            .as_ref()
            .is_some_and(|frame| frame.feed != screen.feed())
        {
            self.frame = None;
        }
        self.screen = Some(screen);
        cx.notify();
    }

    pub fn set_status(&mut self, status: String, cx: &mut Context<Self>) {
        self.status = Some(status.into());
        cx.notify();
    }

    pub fn set_shapes(&mut self, shapes: Vec<ScreenShape>, cx: &mut Context<Self>) {
        self.shapes = shapes;
        cx.notify();
    }

    #[cfg(target_os = "macos")]
    pub fn set_frame(&mut self, frame: crate::device_video::Frame, cx: &mut Context<Self>) {
        // A frame sent before a fold is from the screen that went dark.
        if self
            .screen
            .as_ref()
            .is_some_and(|screen| screen.feed() != frame.feed)
        {
            return;
        }
        self.frame = Some(frame);
        self.status = None;
        cx.notify();
    }

    /// The width over the height of the picture, and how far it is turned
    /// from the frames the hub sends: by the picture on screen when there is
    /// one, else by the hub's report.
    fn picture_shape(&self) -> (f32, i32) {
        #[cfg(target_os = "macos")]
        if let Some(frame) = &self.frame {
            let (width, height) = frame.size();
            if height > 0. {
                return (width / height, frame.degrees);
            }
        }
        match &self.screen {
            Some(screen) => (screen.aspect(), screen.rotation()),
            None => (9. / 19.5, 0),
        }
    }

    /// The picture's corner radii as fractions of its width, clockwise from
    /// the top left, when the screen's outline is known.
    fn corners(&self) -> Option<[f32; 4]> {
        #[cfg(target_os = "macos")]
        if let Some(frame) = &self.frame {
            let (width, height) = frame.sent_size();
            return shape_for(&self.shapes, width, height)
                .map(|shape| shape.corners(frame.degrees));
        }
        let screen = self.screen.as_ref()?;
        shape_for(&self.shapes, screen.width, screen.height)
            .map(|shape| shape.corners(screen.rotation()))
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
            TouchPhase::Begin if !inside || !screen.takes_touches() => return,
            TouchPhase::Begin => self.touching = true,
            TouchPhase::Move if !self.touching => return,
            TouchPhase::End if !self.touching => return,
            TouchPhase::End => self.touching = false,
            TouchPhase::Move => {}
        }
        let (_, degrees) = self.picture_shape();
        cx.emit(DeviceInput(touch_message(degrees, phase, x, y)));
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

    /// Opens a closed foldable, or closes an open one.
    fn fold(&mut self, cx: &mut Context<Self>) {
        if let Some(fold) = self.screen.as_ref().and_then(ScreenConfig::fold) {
            cx.emit(DeviceInput(hinge_message(fold.toggled_angle())));
        }
    }

    fn picture(&self, cx: &mut Context<Self>) -> AnyElement {
        let (aspect, _) = self.picture_shape();
        let area = self.area.get();
        let (width, height) = if area.width > px(0.) && area.height > px(0.) {
            fit(
                aspect,
                f32::from(area.width) - 2. * PICTURE_MARGIN,
                f32::from(area.height) - 2. * PICTURE_MARGIN,
            )
        } else {
            (PICTURE_WIDTH, PICTURE_WIDTH / aspect)
        };
        let radii = self
            .corners()
            .map(|corners| corners.map(|corner| corner * width));
        let bounds = self.bounds.clone();
        let theme = cx.theme();
        let (background, placeholder) = (theme.background, theme.muted);
        let frame = div()
            .id("device-picture")
            .relative()
            .w(px(width))
            .h(px(height))
            .when(radii.is_none(), |this| this.rounded_md())
            .overflow_hidden()
            .bg(placeholder)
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
            this.child(
                surface(picture.buffer)
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            )
        });
        // A video surface takes no rounded corners, so the screen's outline
        // is drawn over it in the panel's color, after the picture.
        frame
            .child(
                canvas(
                    move |area, _, _| bounds.set(area),
                    move |area, _, window, _| {
                        if let Some(radii) = radii {
                            window.paint_quad(screen_outline(area, radii, background));
                        }
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .into_any_element()
    }
}

/// A frame around `area` in `color` whose inner edge has the screen's corner
/// `radii`, clockwise from the top left. It is as wide as the largest radius,
/// so its rounded outer edge still covers each corner of the picture.
fn screen_outline(area: Bounds<Pixels>, radii: [f32; 4], color: Hsla) -> PaintQuad {
    let width = radii.iter().copied().fold(0., f32::max) + 1.;
    let [top_left, top_right, bottom_right, bottom_left] = radii.map(|radius| px(radius + width));
    quad(
        area.dilate(px(width)),
        Corners {
            top_left,
            top_right,
            bottom_right,
            bottom_left,
        },
        transparent_black(),
        px(width),
        color,
        BorderStyle::Solid,
    )
}

impl Render for DevicePanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (theme, t) = (cx.theme(), crate::l10n::t(cx));
        let shown = self.screen.as_ref().map(ScreenConfig::shown);
        let fold = self.screen.as_ref().and_then(ScreenConfig::fold);
        let detail = match (&self.status, shown) {
            (Some(status), _) => status.clone(),
            (None, Some(Orientation::Portrait)) | (None, None) => SharedString::default(),
            (None, Some(orientation)) => orientation.key().replace('_', " ").into(),
        };
        let area = self.area.clone();
        let panel = cx.entity_id();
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
                    .when_some(fold, |this, fold| {
                        this.child(
                            Button::new("device-fold")
                                .ghost()
                                .xsmall()
                                .label(match fold {
                                    Fold::Closed => t.unfold,
                                    Fold::Open => t.fold,
                                })
                                .on_click(cx.listener(|this, _, _, cx| this.fold(cx))),
                        )
                    })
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
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    // Measures the space so the picture fits it; a new size
                    // lays out the panel again, and nothing else.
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
                    .child(self.picture(cx)),
            )
    }
}
