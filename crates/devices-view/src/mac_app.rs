//! Mirrors one window of another Mac app and drives it without the user's
//! pointer or keyboard, for the debug "Mac app" tab.
//!
//! ScreenCaptureKit captures the window into IOSurface-backed CoreVideo
//! buffers GPUI draws as they are. Input goes to the app's process alone with
//! `CGEventPostToPid`, so the real cursor stays put and the front-most app
//! keeps focus. Each mouse event carries the target window's number and the
//! point in that window, as the window server stamps a real click, so AppKit
//! routes it there although the pointer is elsewhere.
//!
//! These are C and Objective-C APIs, and one of them,
//! `CGEventSetWindowLocation`, is private, so this module needs `unsafe`.
//! Every block states what it relies on.
#![allow(unsafe_code)]

use std::sync::{Arc, Mutex};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchQueueAttr, DispatchRetained};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, DefinedClass, define_class, msg_send};
use objc2_core_foundation::{CFRetained, CGPoint};
use objc2_core_graphics::{
    CGEvent, CGEventField, CGEventFlags, CGEventType, CGMouseButton, CGScrollEventUnit,
    CGWindowListCopyWindowInfo, CGWindowListOption, kCGNullWindowID,
};
use objc2_core_media::{CMSampleBuffer, CMTime};
use objc2_core_video::{CVPixelBuffer, kCVPixelFormatType_420YpCbCr8BiPlanarFullRange};
use objc2_foundation::{NSArray, NSDictionary, NSError, NSNumber, NSString};
use objc2_screen_capture_kit::{
    SCContentFilter, SCFrameStatus, SCShareableContent, SCStream, SCStreamConfiguration,
    SCStreamFrameInfoStatus, SCStreamOutput, SCStreamOutputType,
};

/// A window of another app, as the window server lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct AppWindow {
    pub id: u32,
    pub pid: i32,
    pub app: String,
    pub title: String,
    /// Its frame in global points, from the top left of the main display.
    pub frame: Frame,
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Frame {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl AppWindow {
    /// The app's name and the window's title, as the picker lists it.
    pub fn label(&self) -> String {
        if self.title.is_empty() {
            self.app.clone()
        } else {
            format!("{} — {}", self.app, self.title)
        }
    }
}

/// The windows of other apps on screen, front to back, leaving out tern's
/// own and those too small to use.
pub fn windows() -> Vec<AppWindow> {
    let own = std::process::id() as i32;
    window_list(
        CGWindowListOption::OptionOnScreenOnly | CGWindowListOption::ExcludeDesktopElements,
        kCGNullWindowID,
    )
    .into_iter()
    .filter(|window| window.pid != own && window.frame.width > 40. && window.frame.height > 40.)
    .collect()
}

/// The window numbered `id` as it is now, wherever it is.
pub fn window(id: u32) -> Option<AppWindow> {
    window_list(CGWindowListOption::OptionIncludingWindow, id)
        .into_iter()
        .find(|window| window.id == id)
}

fn window_list(option: CGWindowListOption, relative_to: u32) -> Vec<AppWindow> {
    let Some(list) = CGWindowListCopyWindowInfo(option, relative_to) else {
        return Vec::new();
    };
    // SAFETY: CFArray and NSArray are toll-free bridged, and the window
    // server's list holds dictionaries keyed by strings.
    let list: &NSArray<NSDictionary<NSString, AnyObject>> =
        unsafe { &*(CFRetained::as_ptr(&list).as_ptr() as *const _) };
    list.iter()
        .filter_map(|info| {
            // Layer 0 holds app windows; menus and the like sit above it.
            if number(&info, "kCGWindowLayer")? != 0. {
                return None;
            }
            let bounds = info.objectForKey(&NSString::from_str("kCGWindowBounds"))?;
            let bounds = bounds.downcast::<NSDictionary>().ok()?;
            // SAFETY: the window server keys bounds by strings.
            let bounds: &NSDictionary<NSString, AnyObject> =
                unsafe { &*(Retained::as_ptr(&bounds) as *const _) };
            Some(AppWindow {
                id: number(&info, "kCGWindowNumber")? as u32,
                pid: number(&info, "kCGWindowOwnerPID")? as i32,
                app: string(&info, "kCGWindowOwnerName").unwrap_or_default(),
                title: string(&info, "kCGWindowName").unwrap_or_default(),
                frame: Frame {
                    x: number(bounds, "X")?,
                    y: number(bounds, "Y")?,
                    width: number(bounds, "Width")?,
                    height: number(bounds, "Height")?,
                },
            })
        })
        .collect()
}

fn number(info: &NSDictionary<NSString, AnyObject>, key: &str) -> Option<f64> {
    let value = info.objectForKey(&NSString::from_str(key))?;
    Some(value.downcast::<NSNumber>().ok()?.doubleValue())
}

fn string(info: &NSDictionary<NSString, AnyObject>, key: &str) -> Option<String> {
    let value = info.objectForKey(&NSString::from_str(key))?;
    Some(value.downcast::<NSString>().ok()?.to_string())
}

// MARK: Capture

/// A captured picture of the window. CoreVideo buffers are reference
/// counted and safe to hand between threads.
#[derive(Clone)]
pub struct Picture(pub CFRetained<CVPixelBuffer>);

// SAFETY: CVPixelBuffer is a thread-safe CoreFoundation type.
unsafe impl Send for Picture {}

type OnPicture = Box<dyn Fn(Picture) + Send + Sync>;

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the ivars are
    // only read.
    #[unsafe(super(NSObject))]
    #[name = "TernMacAppStreamOutput"]
    #[ivars = OnPicture]
    struct Output;

    // SAFETY: NSObjectProtocol has no requirements beyond NSObject's.
    unsafe impl NSObjectProtocol for Output {}

    // SAFETY: the method below has the signature the protocol declares.
    unsafe impl SCStreamOutput for Output {
        #[unsafe(method(stream:didOutputSampleBuffer:ofType:))]
        fn did_output(
            &self,
            _stream: &SCStream,
            sample: &CMSampleBuffer,
            kind: SCStreamOutputType,
        ) {
            if kind != SCStreamOutputType::Screen || !is_new_picture(sample) {
                return;
            }
            // SAFETY: the sample buffer is valid for the call.
            if let Some(image) = unsafe { sample.image_buffer() } {
                (self.ivars())(Picture(image));
            }
        }
    }
);

/// Whether `sample` holds a new picture of the window. ScreenCaptureKit also
/// sends frames that repeat the last one while nothing changed, or that mark
/// the window hidden, and drawing those again only costs time.
fn is_new_picture(sample: &CMSampleBuffer) -> bool {
    // SAFETY: the sample buffer is valid for the call.
    let Some(attachments) = (unsafe { sample.sample_attachments_array(false) }) else {
        return true;
    };
    // SAFETY: CFArray and NSArray are toll-free bridged, and a sample's
    // attachments are dictionaries keyed by strings.
    let attachments: &NSArray<NSDictionary<NSString, AnyObject>> =
        unsafe { &*(CFRetained::as_ptr(&attachments).as_ptr() as *const _) };
    let Some(info) = attachments.firstObject() else {
        return true;
    };
    // SAFETY: the key is ScreenCaptureKit's constant.
    let key = unsafe { SCStreamFrameInfoStatus };
    info.objectForKey(key)
        .and_then(|status| status.downcast::<NSNumber>().ok())
        .is_none_or(|status| status.integerValue() == SCFrameStatus::Complete.0)
}

impl Output {
    fn new(on_picture: OnPicture) -> Retained<Self> {
        let this = Self::alloc().set_ivars(on_picture);
        // SAFETY: NSObject's `init` takes no arguments and returns the object.
        unsafe { msg_send![super(this), init] }
    }
}

/// The stream once ScreenCaptureKit found the window, and whether the
/// capture was stopped before it did.
#[derive(Default)]
struct State {
    stream: Option<(Retained<SCStream>, Retained<Output>)>,
    stopped: bool,
}

// SAFETY: SCStream may be driven from any thread, and the output's ivars
// are Send and Sync.
unsafe impl Send for State {}

/// Captures one window until dropped.
pub struct Capture {
    state: Arc<Mutex<State>>,
    _queue: DispatchRetained<DispatchQueue>,
}

impl Capture {
    /// Starts capturing window `id` at `width` by `height` pixels. Pictures
    /// go to `on_picture` on a capture thread, and a failure to `on_error`.
    pub fn start(
        id: u32,
        (width, height): (usize, usize),
        on_picture: impl Fn(Picture) + Send + Sync + 'static,
        on_error: impl Fn(String) + Send + Sync + 'static,
    ) -> Self {
        let state = Arc::new(Mutex::new(State::default()));
        let queue = DispatchQueue::new("tern.mac-app.capture", DispatchQueueAttr::SERIAL);
        let output = Output::new(Box::new(on_picture));
        let found = {
            let state = state.clone();
            let queue = queue.clone();
            RcBlock::new(
                move |content: *mut SCShareableContent, error: *mut NSError| {
                    // SAFETY: ScreenCaptureKit passes either valid content or an
                    // error, each alive for the call.
                    let (content, error) = unsafe { (content.as_ref(), error.as_ref()) };
                    let Some(content) = content else {
                        on_error(error.map_or_else(
                            || "Screen capture is unavailable".into(),
                            |error| error.localizedDescription().to_string(),
                        ));
                        return;
                    };
                    let Ok(mut state) = state.lock() else {
                        return;
                    };
                    if state.stopped {
                        return;
                    }
                    // SAFETY: the content's windows are valid SCWindows.
                    let window = unsafe { content.windows() }
                        .iter()
                        .find(|window| unsafe { window.windowID() } == id);
                    let Some(window) = window else {
                        on_error("The window is gone".into());
                        return;
                    };
                    // SAFETY: the window comes from the content just listed.
                    let filter = unsafe {
                        SCContentFilter::initWithDesktopIndependentWindow(
                            SCContentFilter::alloc(),
                            &window,
                        )
                    };
                    let config = configuration(width, height);
                    // SAFETY: the filter and configuration are valid, and a
                    // stream needs no delegate.
                    let stream = unsafe {
                        SCStream::initWithFilter_configuration_delegate(
                            SCStream::alloc(),
                            &filter,
                            &config,
                            None,
                        )
                    };
                    // SAFETY: the output outlives the stream, which `Drop` stops.
                    let added = unsafe {
                        stream.addStreamOutput_type_sampleHandlerQueue_error(
                            ProtocolObject::from_ref(&*output),
                            SCStreamOutputType::Screen,
                            Some(&queue),
                        )
                    };
                    if let Err(error) = added {
                        on_error(error.localizedDescription().to_string());
                        return;
                    }
                    // SAFETY: the stream is configured; a failure to start shows
                    // as no pictures.
                    unsafe { stream.startCaptureWithCompletionHandler(None) };
                    state.stream = Some((stream, output.clone()));
                },
            )
        };
        // SAFETY: the block lives until ScreenCaptureKit calls it.
        unsafe {
            SCShareableContent::getShareableContentExcludingDesktopWindows_onScreenWindowsOnly_completionHandler(
                true, false, &found,
            )
        };
        Self {
            state,
            _queue: queue,
        }
    }

    /// Captures at `width` by `height` pixels from now on, as after the
    /// window was resized.
    pub fn resize(&self, (width, height): (usize, usize)) {
        let Ok(state) = self.state.lock() else {
            return;
        };
        if let Some((stream, _)) = &state.stream {
            // SAFETY: the configuration is valid; a failure keeps the size.
            unsafe {
                stream.updateConfiguration_completionHandler(&configuration(width, height), None)
            };
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        let Ok(mut state) = self.state.lock() else {
            return;
        };
        state.stopped = true;
        if let Some((stream, _)) = state.stream.take() {
            // SAFETY: stopping a running stream; the output may still get a
            // last picture, which it hands on harmlessly.
            unsafe { stream.stopCaptureWithCompletionHandler(None) };
        }
    }
}

/// Pictures GPUI can draw: biplanar 4:2:0, at up to 60 a second, without
/// the cursor.
fn configuration(width: usize, height: usize) -> Retained<SCStreamConfiguration> {
    // SAFETY: plain setters on a fresh configuration.
    unsafe {
        let config = SCStreamConfiguration::new();
        config.setWidth(width.max(1));
        config.setHeight(height.max(1));
        config.setPixelFormat(kCVPixelFormatType_420YpCbCr8BiPlanarFullRange);
        config.setMinimumFrameInterval(CMTime::new(1, 60));
        config.setShowsCursor(false);
        config.setQueueDepth(5);
        config.setIgnoreShadowsSingleWindow(true);
        config
    }
}

// MARK: Input

/// Where input goes: one app's process, aimed at one of its windows.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Target {
    pub pid: i32,
    pub window: u32,
    /// The window's frame in global points, to turn a point in the window
    /// into a point on screen.
    pub frame: Frame,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mouse {
    Move,
    Down(Button),
    Drag(Button),
    Up(Button),
}

/// Modifier keys held with an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Modifiers {
    pub command: bool,
    pub shift: bool,
    pub option: bool,
    pub control: bool,
}

impl Modifiers {
    fn flags(self) -> CGEventFlags {
        let mut flags = CGEventFlags::empty();
        for (held, flag) in [
            (self.command, CGEventFlags::MaskCommand),
            (self.shift, CGEventFlags::MaskShift),
            (self.option, CGEventFlags::MaskAlternate),
            (self.control, CGEventFlags::MaskControl),
        ] {
            if held {
                flags |= flag;
            }
        }
        flags
    }
}

// SAFETY: CoreGraphics exports it on every macOS tern runs on. It sets the
// point AppKit reads into `NSEvent.locationInWindow`, in the window's points
// from its top left. Without it a posted event lands on the window's corner.
unsafe extern "C" {
    fn CGEventSetWindowLocation(event: &CGEvent, location: CGPoint);
}

/// Undocumented: the window number AppKit reads into `NSEvent.windowNumber`.
const WINDOW_NUMBER_FIELD: CGEventField = CGEventField(51);

/// Posts `event` to the target's process, stamped with its window, and with
/// `at` in the window's points when it is a mouse event.
fn post(target: &Target, event: &CGEvent, at: Option<(f64, f64)>) {
    let window = i64::from(target.window);
    CGEvent::set_integer_value_field(
        Some(event),
        CGEventField::MouseEventWindowUnderMousePointer,
        window,
    );
    CGEvent::set_integer_value_field(
        Some(event),
        CGEventField::MouseEventWindowUnderMousePointerThatCanHandleThisEvent,
        window,
    );
    CGEvent::set_integer_value_field(Some(event), WINDOW_NUMBER_FIELD, window);
    if let Some((x, y)) = at {
        // SAFETY: the event is a valid mouse event.
        unsafe { CGEventSetWindowLocation(event, CGPoint::new(x, y)) };
    }
    CGEvent::post_to_pid(target.pid, Some(event));
}

/// Sends a mouse event at `at`, in the window's points from its top left.
pub fn mouse(target: &Target, kind: Mouse, at: (f64, f64), clicks: i64, modifiers: Modifiers) {
    let (event_type, button) = match kind {
        Mouse::Move => (CGEventType::MouseMoved, CGMouseButton::Left),
        Mouse::Down(Button::Left) => (CGEventType::LeftMouseDown, CGMouseButton::Left),
        Mouse::Down(Button::Right) => (CGEventType::RightMouseDown, CGMouseButton::Right),
        Mouse::Drag(Button::Left) => (CGEventType::LeftMouseDragged, CGMouseButton::Left),
        Mouse::Drag(Button::Right) => (CGEventType::RightMouseDragged, CGMouseButton::Right),
        Mouse::Up(Button::Left) => (CGEventType::LeftMouseUp, CGMouseButton::Left),
        Mouse::Up(Button::Right) => (CGEventType::RightMouseUp, CGMouseButton::Right),
    };
    let global = CGPoint::new(target.frame.x + at.0, target.frame.y + at.1);
    let Some(event) = CGEvent::new_mouse_event(None, event_type, global, button) else {
        return;
    };
    CGEvent::set_flags(Some(&event), modifiers.flags());
    CGEvent::set_integer_value_field(
        Some(&event),
        CGEventField::MouseEventClickState,
        clicks.max(1),
    );
    post(target, &event, Some(at));
}

/// Scrolls by `delta` points, right and down, at `at` in the window.
pub fn scroll(target: &Target, at: (f64, f64), delta: (f64, f64), modifiers: Modifiers) {
    let Some(event) = CGEvent::new_scroll_wheel_event2(
        None,
        CGScrollEventUnit::Pixel,
        2,
        delta.1.round() as i32,
        delta.0.round() as i32,
        0,
    ) else {
        return;
    };
    CGEvent::set_location(
        Some(&event),
        CGPoint::new(target.frame.x + at.0, target.frame.y + at.1),
    );
    CGEvent::set_flags(Some(&event), modifiers.flags());
    post(target, &event, Some(at));
}

/// Presses and lets go of the key with virtual key code `code`, typing
/// `text` when given, whatever keyboard layout the app reads.
pub fn key(target: &Target, code: u16, text: Option<&str>, modifiers: Modifiers) {
    let text: Vec<u16> = text
        .map(|text| text.encode_utf16().collect())
        .unwrap_or_default();
    for down in [true, false] {
        let Some(event) = CGEvent::new_keyboard_event(None, code, down) else {
            return;
        };
        CGEvent::set_flags(Some(&event), modifiers.flags());
        if !text.is_empty() {
            // SAFETY: the pointer and length describe `text`.
            unsafe {
                CGEvent::keyboard_set_unicode_string(Some(&event), text.len() as _, text.as_ptr())
            };
        }
        post(target, &event, None);
    }
}
