//! The screen of the device a thread has open, in a tab of the panel beside
//! the conversation: it turns with the device's screen, follows a foldable as
//! it folds, and takes touches. The device's frame, read from Xcode, can be
//! drawn around it.

use std::cell::Cell;
use std::rc::Rc;
#[cfg(target_os = "macos")]
use std::sync::Arc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_client::device::{
    Fold, Orientation, ScreenConfig, TouchPhase, fit, hinge_message, home_message,
    orientation_message, touch_message,
};
use tern_client::device_frame::FrameLayout;

use crate::prefs::{self, Prefs};

/// The width the picture takes before the panel has been measured.
const PICTURE_WIDTH: f32 = 320.;
/// The space kept around the picture.
const PICTURE_MARGIN: f32 = 16.;

/// Asks the workspace to send a helper message to the device.
pub struct DeviceInput(pub Vec<u8>);

impl EventEmitter<DeviceInput> for DevicePanel {}

#[cfg(target_os = "macos")]
type Overlay = crate::device_art::Overlay;
/// No frame is drawn off macOS, where there is no picture to frame.
#[cfg(not(target_os = "macos"))]
type Overlay = std::convert::Infallible;

pub struct DevicePanel {
    name: SharedString,
    /// The simulator's UDID.
    device: String,
    screen: Option<ScreenConfig>,
    status: Option<SharedString>,
    #[cfg(target_os = "macos")]
    frame: Option<crate::device_video::Frame>,
    /// How the device looks, from the Xcode on this Mac.
    #[cfg(target_os = "macos")]
    art: Arc<crate::device_art::DeviceArt>,
    /// The Xcode setting the art was read with.
    read_with: Option<Option<String>>,
    #[cfg(target_os = "macos")]
    _reading: Option<Task<()>>,
    /// The picture of the frame over the screen, and what it shows.
    #[cfg(target_os = "macos")]
    overlay: Option<(Overlay, Arc<RenderImage>)>,
    /// The picture being drawn, replaced when another is asked for first.
    #[cfg(target_os = "macos")]
    drawing: Option<(Overlay, Task<()>)>,
    /// Pictures no longer shown, to free on the next draw.
    #[cfg(target_os = "macos")]
    stale: Vec<Arc<RenderImage>>,
    /// The frame and screen as last laid out, turned, to place touches.
    shown: FrameLayout,
    /// The space the picture can take, as last laid out.
    area: Rc<Cell<gpui_kit::Size<Pixels>>>,
    /// Where the frame was last drawn, to place touches in it.
    bounds: Rc<Cell<Bounds<Pixels>>>,
    touching: bool,
    _prefs: Subscription,
}

impl DevicePanel {
    pub fn new(name: String, device: String, cx: &mut Context<Self>) -> Self {
        // The frame setting redraws the panel, and the Xcode setting reads
        // the device's art again.
        let prefs = cx.observe_global::<Prefs>(|this, cx| {
            this.read_art(cx);
            cx.notify();
        });
        let mut panel = Self {
            name: name.into(),
            device,
            screen: None,
            status: None,
            #[cfg(target_os = "macos")]
            frame: None,
            #[cfg(target_os = "macos")]
            art: Arc::default(),
            read_with: None,
            #[cfg(target_os = "macos")]
            _reading: None,
            #[cfg(target_os = "macos")]
            overlay: None,
            #[cfg(target_os = "macos")]
            drawing: None,
            #[cfg(target_os = "macos")]
            stale: Vec::new(),
            shown: FrameLayout::bare(9., 19.5),
            area: Rc::default(),
            bounds: Rc::default(),
            touching: false,
            _prefs: prefs,
        };
        panel.read_art(cx);
        panel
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

    /// Reads how the device looks from the Xcode the settings name, unless
    /// it was read with that setting already.
    fn read_art(&mut self, cx: &mut Context<Self>) {
        let chosen = prefs::get(cx).xcode_path;
        if self.read_with.as_ref() == Some(&chosen) {
            return;
        }
        self.read_with = Some(chosen.clone());
        #[cfg(target_os = "macos")]
        {
            let device = self.device.clone();
            let read = cx.background_executor().spawn(async move {
                let developer_dir = crate::xcode::developer_dir(chosen.as_deref());
                crate::device_art::load(&device, developer_dir.as_deref())
            });
            self._reading = Some(cx.spawn(async move |this, cx| {
                let art = read.await;
                let _ = this.update(cx, |this, cx| {
                    this.art = Arc::new(art);
                    cx.notify();
                });
            }));
        }
        #[cfg(not(target_os = "macos"))]
        let _ = &self.device;
    }

    /// The size of the frames the hub sends, and how far the picture is
    /// turned from them: by the picture on screen when there is one, else by
    /// the hub's report.
    fn sent(&self) -> ((f32, f32), i32) {
        #[cfg(target_os = "macos")]
        if let Some(frame) = &self.frame {
            return (frame.sent_size(), frame.degrees);
        }
        match &self.screen {
            Some(screen) => ((screen.width, screen.height), screen.rotation()),
            None => ((9., 19.5), 0),
        }
    }

    /// The frame around the screen as it is built, how far it turns, and the
    /// picture that draws the frame and the screen's outline, if any.
    #[cfg(target_os = "macos")]
    fn look(&self, framed: bool, background: Hsla) -> (FrameLayout, i32, Option<Overlay>) {
        use crate::device_art::Art;
        use tern_client::device::shape_for;

        let ((width, height), degrees) = self.sent();
        let shape = shape_for(&self.art.shapes, width, height);
        // The chrome measures in points; without a profile, pixels will do.
        let (screen_width, screen_height) = shape.map_or((width, height), |shape| shape.points());
        let radii = shape.map_or([0.; 4], |shape| {
            shape.radii.map(|radius| radius / shape.scale)
        });
        let mask = shape.and_then(|shape| self.art.mask(shape));
        let chrome = shape
            .and_then(|shape| shape.chrome.as_deref())
            .and_then(|identifier| self.art.chrome(identifier));
        let (layout, art) = match chrome.filter(|_| framed) {
            Some(loaded) => (
                loaded.layout(screen_width, screen_height),
                Art::Chrome(loaded.clone()),
            ),
            None => (FrameLayout::bare(screen_width, screen_height), Art::Bare),
        };
        // A bare rectangle needs no picture over it.
        let outlined = mask.is_some() || radii.iter().any(|radius| *radius > 0.);
        let overlay = (matches!(art, Art::Chrome(_)) || outlined).then(|| Overlay {
            layout: layout.clone(),
            degrees,
            art,
            mask,
            radii,
            background: {
                let color = Rgba::from(background);
                [color.r, color.g, color.b, color.a]
            },
            width: 0,
            height: 0,
        });
        (layout, degrees, overlay)
    }

    #[cfg(not(target_os = "macos"))]
    fn look(&self, _: bool, _: Hsla) -> (FrameLayout, i32, Option<Overlay>) {
        let ((width, height), degrees) = self.sent();
        (FrameLayout::bare(width, height), degrees, None)
    }

    /// Whether Xcode's chrome for the shown screen was found, so its frame
    /// can be drawn. Without it the frame cannot be turned on, and the user
    /// may want to point tern at Xcode.
    fn frame_available(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            let ((width, height), _) = self.sent();
            tern_client::device::shape_for(&self.art.shapes, width, height)
                .and_then(|shape| shape.chrome.as_deref())
                .and_then(|identifier| self.art.chrome(identifier))
                .is_some()
        }
        #[cfg(not(target_os = "macos"))]
        false
    }

    /// Draws `overlay` off the UI thread, unless it is shown or being drawn
    /// already. The picture shown stays, stretched, until the new one is
    /// ready.
    #[cfg(target_os = "macos")]
    fn draw_overlay(&mut self, overlay: Option<Overlay>, cx: &mut Context<Self>) {
        let Some(overlay) = overlay else {
            self.stale
                .extend(self.overlay.take().map(|(_, image)| image));
            self.drawing = None;
            return;
        };
        let shown = self.overlay.as_ref().map(|(shown, _)| shown);
        let asked = self.drawing.as_ref().map(|(asked, _)| asked);
        if shown == Some(&overlay) || asked == Some(&overlay) {
            return;
        }
        let drawn = cx.background_executor().spawn({
            let overlay = overlay.clone();
            async move { crate::device_art::render(&overlay) }
        });
        let task = cx.spawn({
            let overlay = overlay.clone();
            async move |this, cx| {
                let image = drawn.await;
                let _ = this.update(cx, |this, cx| {
                    // A later picture was asked for while this one was drawn.
                    if this.drawing.as_ref().map(|(asked, _)| asked) != Some(&overlay) {
                        return;
                    }
                    if let Some((_, task)) = this.drawing.take() {
                        // This task is the one running; let it finish.
                        task.detach();
                    }
                    this.stale
                        .extend(this.overlay.take().map(|(_, image)| image));
                    this.overlay = image.map(|image| (overlay, image));
                    cx.notify();
                });
            }
        });
        self.drawing = Some((overlay, task));
    }

    /// Sends a touch at `position`, in window coordinates, when it falls on
    /// the screen, or ends one that left it. A touch on the frame is not the
    /// device's.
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
        let on_screen = self.shown.touch(x, y);
        match phase {
            TouchPhase::Begin if on_screen.is_none() || !screen.takes_touches() => return,
            TouchPhase::Begin => self.touching = true,
            TouchPhase::Move if !self.touching => return,
            TouchPhase::End if !self.touching => return,
            TouchPhase::End => self.touching = false,
            TouchPhase::Move => {}
        }
        // A drag that leaves the screen stops at its edge.
        let (x, y) = self.shown.screen_point(x, y);
        let (_, degrees) = self.sent();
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

    fn picture(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let framed = prefs::get(cx).device_frame && self.frame_available();
        let theme = cx.theme();
        let (background, placeholder) = (theme.background, theme.muted);
        let (layout, degrees, overlay) = self.look(framed, background);
        let shown = layout.turned(degrees);
        let area = self.area.get();
        let (width, height) = if area.width > px(0.) && area.height > px(0.) {
            fit(
                shown.aspect(),
                f32::from(area.width) - 2. * PICTURE_MARGIN,
                f32::from(area.height) - 2. * PICTURE_MARGIN,
            )
        } else {
            (PICTURE_WIDTH, PICTURE_WIDTH / shown.aspect())
        };
        let scale = if shown.width > 0. {
            width / shown.width
        } else {
            0.
        };
        let screen = shown.screen.scaled(scale);
        self.shown = shown;
        #[cfg(target_os = "macos")]
        let outlined = {
            let pixels = window.scale_factor();
            let overlay = overlay.map(|overlay| Overlay {
                width: (width * pixels).round() as u32,
                height: (height * pixels).round() as u32,
                ..overlay
            });
            let outlined = overlay.is_some();
            self.draw_overlay(overlay, cx);
            for image in self.stale.drain(..) {
                let _ = window.drop_image(image);
            }
            outlined
        };
        #[cfg(not(target_os = "macos"))]
        let outlined = {
            let _ = (window, overlay);
            false
        };

        let picture = div()
            .absolute()
            .left(px(screen.x))
            .top(px(screen.y))
            .w(px(screen.width))
            .h(px(screen.height))
            .when(!outlined, |this| this.rounded_md())
            .overflow_hidden()
            .bg(placeholder);
        #[cfg(target_os = "macos")]
        let picture = picture.when_some(self.frame.clone(), |this, picture| {
            this.child(
                surface(picture.buffer)
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            )
        });
        let bounds = self.bounds.clone();
        let frame = div()
            .id("device-picture")
            .relative()
            .w(px(width))
            .h(px(height))
            .child(picture);
        // The frame, with the screen's outline cut out of it, lies over the
        // video: a video surface takes no rounded corners.
        #[cfg(target_os = "macos")]
        let frame = frame.when_some(self.overlay.as_ref(), |this, (_, image)| {
            this.child(
                img(image.clone())
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            )
        });
        frame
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
            )
            .child(
                canvas(move |area, _, _| bounds.set(area), |_, _, _, _| {})
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
            )
            .into_any_element()
    }
}

impl Render for DevicePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = crate::l10n::t(cx);
        let shown = self.screen.as_ref().map(ScreenConfig::shown);
        let fold = self.screen.as_ref().and_then(ScreenConfig::fold);
        let detail = match (&self.status, shown) {
            (Some(status), _) => status.clone(),
            (None, Some(Orientation::Portrait)) | (None, None) => SharedString::default(),
            (None, Some(Orientation::PortraitUpsideDown)) => t.orientation_upside_down.into(),
            (None, Some(Orientation::LandscapeLeft)) => t.orientation_landscape_left.into(),
            (None, Some(Orientation::LandscapeRight)) => t.orientation_landscape_right.into(),
        };
        let available = self.frame_available();
        let framed = prefs::get(cx).device_frame && available;
        let area = self.area.clone();
        let panel = cx.entity_id();
        let picture = self.picture(window, cx);
        let theme = cx.theme();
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
                    )
                    .child(
                        Button::new("device-frame")
                            .ghost()
                            .xsmall()
                            .label(t.device_frame)
                            .selected(framed)
                            .disabled(!available)
                            .tooltip(if available {
                                t.show_device_frame
                            } else {
                                t.device_frame_missing
                            })
                            .on_click(move |_, _, cx| prefs::set_device_frame(!framed, cx)),
                    ),
            )
            .child(
                div()
                    .id("device-area")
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
                    .child(picture)
                    .context_menu(move |menu, _, cx| {
                        let t = crate::l10n::t(cx);
                        menu.item(
                            PopupMenuItem::new(t.show_device_frame)
                                .checked(framed)
                                .disabled(!available)
                                .on_click(move |_, _, cx| prefs::set_device_frame(!framed, cx)),
                        )
                        // Says what is missing, and offers to point tern at it.
                        .when(!available, |menu| {
                            menu.separator()
                                .item(PopupMenuItem::new(t.device_frame_missing).disabled(true))
                                .item(
                                    PopupMenuItem::new(t.choose_xcode)
                                        .on_click(|_, _, cx| crate::xcode::choose(cx)),
                                )
                        })
                    }),
            )
    }
}
