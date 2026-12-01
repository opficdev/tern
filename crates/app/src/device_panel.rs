//! The screen of the device a thread has open, in a tab of the panel beside
//! the conversation: it turns with the device's screen, follows a foldable as
//! it folds, and takes touches. The device's frame, read from Xcode, can be
//! drawn around it.

#[cfg(target_os = "macos")]
use std::sync::Arc;

use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_devices::device::{
    AndroidButton, Fold, Orientation, ScreenConfig, TouchPhase, android_button_message,
    android_touch_message, fit, hinge_message, home_message, orientation_message, touch_message,
};
use tern_devices::device_frame::FrameLayout;
use tern_protocol::device::DevicePlatform;

use crate::place::{Float, OpenWindow, Place};
use crate::prefs::{self, Prefs};
use tern_ui::look::{self, Lucide};

/// The width the picture takes before the panel has been measured.
const PICTURE_WIDTH: f32 = 320.;
/// The space kept around the picture.
const PICTURE_MARGIN: f32 = 16.;
/// How many pictures of the frame are kept, one for each place the screen
/// shows in at a time, and a few sizes while one is resized.
#[cfg(target_os = "macos")]
const OVERLAYS_KEPT: usize = 4;

/// Asks the workspace to send a helper message to the device.
pub struct DeviceInput(pub Vec<u8>);

/// Asks the workspace to show every device in place of this one, which
/// stays open on the server.
pub struct ShowDevices;

impl EventEmitter<DeviceInput> for DevicePanel {}
impl EventEmitter<ShowDevices> for DevicePanel {}
impl EventEmitter<Float> for DevicePanel {}
impl EventEmitter<OpenWindow> for DevicePanel {}

#[cfg(target_os = "macos")]
type Overlay = crate::device_art::Overlay;
/// No frame is drawn off macOS, where there is no picture to frame.
#[cfg(not(target_os = "macos"))]
type Overlay = std::convert::Infallible;

pub struct DevicePanel {
    name: SharedString,
    /// The simulator's UDID, or the emulator's name.
    device: String,
    platform: DevicePlatform,
    screen: Option<ScreenConfig>,
    status: Option<SharedString>,
    #[cfg(target_os = "macos")]
    frame: Option<tern_backend::device_video::Frame>,
    /// How the device looks, from the Xcode on this Mac.
    #[cfg(target_os = "macos")]
    art: Arc<crate::device_art::DeviceArt>,
    /// The Xcode setting the art was read with.
    read_with: Option<Option<String>>,
    #[cfg(target_os = "macos")]
    _reading: Option<Task<()>>,
    /// The pictures of the frame over the screen, and what each shows, the
    /// latest last: one for each place the screen shows in, such as the
    /// panel and a window of its own, at its size.
    #[cfg(target_os = "macos")]
    overlays: Vec<(Overlay, Arc<RenderImage>)>,
    /// The pictures being drawn.
    #[cfg(target_os = "macos")]
    drawing: Vec<(Overlay, Task<()>)>,
    /// Pictures no longer shown, to free on the next draw.
    #[cfg(target_os = "macos")]
    stale: Vec<Arc<RenderImage>>,
    /// The frame and screen as last laid out, turned, to place touches.
    shown: FrameLayout,
    /// Where the panel draws the picture.
    place: Place,
    touching: bool,
    /// Whether the screen shows in a window of its own too.
    in_window: bool,
    _prefs: Subscription,
}

impl DevicePanel {
    pub fn new(
        name: String,
        device: String,
        platform: DevicePlatform,
        cx: &mut Context<Self>,
    ) -> Self {
        // The frame setting redraws the panel, and the Xcode setting reads
        // the device's art again.
        let prefs = cx.observe_global::<Prefs>(|this, cx| {
            this.read_art(cx);
            cx.notify();
        });
        let mut panel = Self {
            name: name.into(),
            device,
            platform,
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
            overlays: Vec::new(),
            #[cfg(target_os = "macos")]
            drawing: Vec::new(),
            #[cfg(target_os = "macos")]
            stale: Vec::new(),
            shown: FrameLayout::bare(9., 19.5),
            place: Place::default(),
            touching: false,
            in_window: false,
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

    /// Says whether the screen shows in a window of its own, which the
    /// overflow menu offers to close.
    pub fn set_in_window(&mut self, in_window: bool, cx: &mut Context<Self>) {
        self.in_window = in_window;
        cx.notify();
    }

    pub fn set_status(&mut self, status: String, cx: &mut Context<Self>) {
        self.status = Some(status.into());
        cx.notify();
    }

    #[cfg(target_os = "macos")]
    pub fn set_frame(&mut self, frame: tern_backend::device_video::Frame, cx: &mut Context<Self>) {
        // An Android stream has no helper to report its screen: its frames
        // come upright, at the size the screen shows.
        if self.platform == DevicePlatform::Android {
            let (width, height) = frame.size();
            if self
                .screen
                .as_ref()
                .is_none_or(|screen| (screen.width, screen.height) != (width, height))
            {
                self.screen = Some(ScreenConfig {
                    width,
                    height,
                    ..ScreenConfig::default()
                });
            }
        }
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
        // Only a simulator's frame comes from Xcode.
        if self.platform != DevicePlatform::Ios {
            return;
        }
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
        use tern_devices::device::shape_for;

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
            tern_devices::device::shape_for(&self.art.shapes, width, height)
                .and_then(|shape| shape.chrome.as_deref())
                .and_then(|identifier| self.art.chrome(identifier))
                .is_some()
        }
        #[cfg(not(target_os = "macos"))]
        false
    }

    /// The picture to lay over the screen for `overlay`. One drawn for it
    /// already is kept; else it is drawn off the UI thread, and the picture
    /// drawn last for the same look stands in, stretched, until it is ready.
    #[cfg(target_os = "macos")]
    fn overlay_for(
        &mut self,
        overlay: Option<Overlay>,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        let overlay = overlay?;
        if let Some((_, image)) = self.overlays.iter().find(|(drawn, _)| *drawn == overlay) {
            return Some(image.clone());
        }
        if !self.drawing.iter().any(|(asked, _)| *asked == overlay) {
            let drawn = cx.background_executor().spawn({
                let overlay = overlay.clone();
                async move { crate::device_art::render(&overlay) }
            });
            let task = cx.spawn({
                let overlay = overlay.clone();
                async move |this, cx| {
                    let image = drawn.await;
                    let _ = this.update(cx, |this, cx| {
                        let Some(at) = this.drawing.iter().position(|(asked, _)| *asked == overlay)
                        else {
                            return;
                        };
                        // This task is the one running; let it finish.
                        this.drawing.remove(at).1.detach();
                        if let Some(image) = image {
                            this.overlays.push((overlay, image));
                        }
                        if this.overlays.len() > OVERLAYS_KEPT {
                            let (_, image) = this.overlays.remove(0);
                            this.stale.push(image);
                        }
                        cx.notify();
                    });
                }
            });
            self.drawing.push((overlay.clone(), task));
            if self.drawing.len() > OVERLAYS_KEPT {
                // Dropping a task stops it: a size passed in a resize.
                drop(self.drawing.remove(0));
            }
        }
        let any_size = |overlay: &Overlay| Overlay {
            width: 0,
            height: 0,
            ..overlay.clone()
        };
        let look = any_size(&overlay);
        self.overlays
            .iter()
            .rev()
            .find(|(drawn, _)| any_size(drawn) == look)
            .map(|(_, image)| image.clone())
    }

    /// Sends a touch at `position`, in window coordinates, when it falls on
    /// the screen of the frame drawn at `bounds`, or ends one that left it.
    /// A touch on the frame is not the device's.
    fn touch(
        &mut self,
        phase: TouchPhase,
        position: Point<Pixels>,
        bounds: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) {
        let Some(screen) = &self.screen else {
            return;
        };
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
        if self.platform == DevicePlatform::Android {
            cx.emit(DeviceInput(android_touch_message(phase, x, y)));
            return;
        }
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

    /// How many times as wide as it is tall the picture is drawn: the
    /// screen alone when `bare`, else with the device's frame when the
    /// setting shows it.
    pub fn screen_aspect(&self, bare: bool, cx: &App) -> f32 {
        let framed = !bare && prefs::get(cx).device_frame && self.frame_available();
        let (layout, degrees, _) = self.look(framed, cx.theme().background);
        layout.turned(degrees).aspect()
    }

    /// The radius of the screen's corners when it is drawn `width` wide,
    /// without the device's frame.
    pub fn screen_radius(&self, width: f32, cx: &App) -> f32 {
        let (layout, degrees, overlay) = self.look(false, cx.theme().background);
        let shown = layout.turned(degrees).width;
        #[cfg(target_os = "macos")]
        let radius = overlay.map_or(0., |overlay| overlay.radii.into_iter().fold(0., f32::max));
        #[cfg(not(target_os = "macos"))]
        let radius = {
            let _ = overlay;
            0.
        };
        if shown > 0. {
            radius * width / shown
        } else {
            0.
        }
    }

    /// The picture alone, as big as fits `place` with `margin` around it,
    /// for a place other than the panel: the floating player shows the
    /// screen `bare`, without the device's frame, and a window of its own
    /// follows the frame setting.
    pub fn screen(
        &mut self,
        place: &Place,
        margin: f32,
        bare: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entity = cx.entity_id();
        let picture = self.picture(place, margin, bare, window, cx);
        // The stream answered with an error and is trying again; the
        // picture shown last stays under the note.
        let reconnecting = self.status.is_some().then(|| {
            let theme = cx.theme();
            div()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.muted.opacity(0.8))
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(tern_ui::l10n::t(cx).reconnecting)
        });
        div()
            .relative()
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .child(place.measure(entity))
            .child(picture)
            .children(reconnecting)
            .into_any_element()
    }

    /// The picture, as big as fits `place` with `margin` around it. A
    /// `bare` one leaves out the device's frame.
    fn picture(
        &mut self,
        place: &Place,
        margin: f32,
        bare: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let framed = !bare && prefs::get(cx).device_frame && self.frame_available();
        let theme = cx.theme();
        let (background, placeholder) = (theme.background, tern_ui::theme::device_screen_off());
        let (layout, degrees, overlay) = self.look(framed, background);
        let shown = layout.turned(degrees);
        let area = place.area.get();
        let (width, height) = if area.width > px(0.) && area.height > px(0.) {
            fit(
                shown.aspect(),
                f32::from(area.width) - 2. * margin,
                f32::from(area.height) - 2. * margin,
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
        let (outlined, overlay) = {
            let pixels = window.scale_factor();
            let overlay = overlay.map(|overlay| Overlay {
                width: (width * pixels).round() as u32,
                height: (height * pixels).round() as u32,
                ..overlay
            });
            let outlined = overlay.is_some();
            let image = self.overlay_for(overlay, cx);
            for image in self.stale.drain(..) {
                let _ = window.drop_image(image);
            }
            (outlined, image)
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
        let picture = picture.when(self.frame.is_none(), |this| {
            this.flex().items_center().justify_center().child(
                tern_ui::look::Spinner::new()
                    .small()
                    .color(cx.theme().muted_foreground),
            )
        });
        #[cfg(target_os = "macos")]
        let picture = picture.when_some(self.frame.clone(), |this, picture| {
            this.child(
                surface(picture.buffer)
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            )
        });
        let frame = div()
            .id("device-picture")
            .relative()
            .w(px(width))
            .h(px(height))
            .child(picture);
        // The frame, with the screen's outline cut out of it, lies over the
        // video: a video surface takes no rounded corners.
        #[cfg(target_os = "macos")]
        let frame = frame.when_some(overlay, |this, image| {
            this.child(
                img(image)
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .object_fit(ObjectFit::Fill),
            )
        });
        let (down, moved, up) = (
            place.bounds.clone(),
            place.bounds.clone(),
            place.bounds.clone(),
        );
        frame
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                    this.touch(TouchPhase::Begin, event.position, down.get(), cx)
                }),
            )
            .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                this.touch(TouchPhase::Move, event.position, moved.get(), cx)
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseUpEvent, _, cx| {
                    this.touch(TouchPhase::End, event.position, up.get(), cx)
                }),
            )
            .child(place.track())
            .into_any_element()
    }
}

impl DevicePanel {
    /// The header's overflow menu: floating the screen, and a window of
    /// its own, which it offers to close while one is open.
    fn render_more(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = cx.weak_entity();
        let in_window = self.in_window;
        look::icon_button("device-more", Lucide::Ellipsis, tern_ui::l10n::t(cx).more).dropdown_menu(
            move |menu, _, cx| {
                let t = tern_ui::l10n::t(cx);
                let (float, open) = (panel.clone(), panel.clone());
                menu.item(
                    PopupMenuItem::new(t.float)
                        .icon(Lucide::PictureInPicture2)
                        .on_click(move |_, _, cx| {
                            let _ = float.update(cx, |_, cx| cx.emit(Float));
                        }),
                )
                .item(
                    PopupMenuItem::new(if in_window {
                        t.close_window
                    } else {
                        t.open_in_window
                    })
                    .icon(Lucide::AppWindow)
                    .on_click(move |_, _, cx| {
                        let _ = open.update(cx, |_, cx| cx.emit(OpenWindow));
                    }),
                )
            },
        )
    }
}

impl Render for DevicePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = tern_ui::l10n::t(cx);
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
        let android = self.platform == DevicePlatform::Android;
        let place = self.place.clone();
        let panel = cx.entity_id();
        let picture = self.picture(&place, PICTURE_MARGIN, false, window, cx);
        let theme = cx.theme();
        v_flex()
            .size_full()
            // The tab names the device. Its row holds what the tab does not
            // say: how the device is turned or why it is not showing, and its
            // controls.
            .child(
                look::panel_header(cx)
                    .child(
                        look::icon_button("device-list", Lucide::List, t.devices.device_list)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(ShowDevices))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(detail),
                    )
                    .when_some(fold, |this, fold| {
                        let (icon, tooltip) = match fold {
                            Fold::Closed => (Lucide::UnfoldHorizontal, t.unfold),
                            Fold::Open => (Lucide::FoldHorizontal, t.fold),
                        };
                        this.child(
                            look::icon_button("device-fold", icon, tooltip)
                                .on_click(cx.listener(|this, _, _, cx| this.fold(cx))),
                        )
                    })
                    .when(android, |this| {
                        let press = |button| {
                            cx.listener(move |_, _, _, cx| {
                                cx.emit(DeviceInput(android_button_message(button)))
                            })
                        };
                        this.child(
                            look::icon_button("device-back", Lucide::ChevronLeft, t.devices.back)
                                .on_click(press(AndroidButton::Back)),
                        )
                        .child(
                            look::icon_button("device-home", Lucide::House, t.home)
                                .on_click(press(AndroidButton::Home)),
                        )
                        .child(
                            look::icon_button("device-recents", Lucide::Square, t.devices.recents)
                                .on_click(press(AndroidButton::Recents)),
                        )
                    })
                    .when(!android, |this| {
                        this.child(
                            look::icon_button("device-home", Lucide::House, t.home).on_click(
                                cx.listener(|_, _, _, cx| cx.emit(DeviceInput(home_message()))),
                            ),
                        )
                        .child(
                            look::icon_button("device-turn", Lucide::RotateCw, t.rotate)
                                .on_click(cx.listener(|this, _, _, cx| this.turn(cx))),
                        )
                    })
                    .child(
                        look::icon_button("device-float", Lucide::PictureInPicture2, t.float)
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Float))),
                    )
                    .child(self.render_more(cx))
                    .when(!android, |this| {
                        this.child(
                            look::icon_button(
                                "device-frame",
                                Lucide::Smartphone,
                                if available {
                                    t.show_device_frame
                                } else {
                                    t.device_frame_missing
                                },
                            )
                            .selected(framed)
                            .disabled(!available)
                            .on_click(move |_, _, cx| prefs::set_device_frame(!framed, cx)),
                        )
                    }),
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
                    // Measures the space so the picture fits it.
                    .child(place.measure(panel))
                    .child(picture)
                    .context_menu(move |menu, _, cx| {
                        let t = tern_ui::l10n::t(cx);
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
