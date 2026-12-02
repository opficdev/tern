//! Shows macOS notifications through `UNUserNotificationCenter` and hands
//! clicks on them back to the app.
//!
//! Hearing of a click takes an Objective-C class that conforms to
//! `UNUserNotificationCenterDelegate`, and declaring one is `unsafe` in objc2,
//! so this module is one of the places in tern that needs it. Every block
//! states what it relies on.
//!
//! The notification center works only in an app bundle with a bundle
//! identifier, and raises an exception otherwise. A bare `cargo run` binary
//! has none, so there every call here does nothing.
#![allow(unsafe_code)]

use std::sync::{Mutex, OnceLock};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AllocAnyThread, define_class, msg_send};
use objc2_foundation::{NSBundle, NSError, NSString};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNMutableNotificationContent, UNNotificationRequest,
    UNNotificationResponse, UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};
use tokio::sync::{mpsc, oneshot};

/// Where clicks go, once [`start`] set it.
static CLICKS: OnceLock<mpsc::UnboundedSender<String>> = OnceLock::new();

/// A notification waiting for the user to answer whether tern may show any.
struct Pending {
    identifier: String,
    title: String,
    body: String,
}

enum Authorization {
    /// Not asked yet in this launch.
    Unasked,
    /// Asked, with the notifications to show if the user allows them.
    Asking(Vec<Pending>),
    /// Answered. A notification the user does not allow, then or later in
    /// System Settings, macOS drops on its own.
    Answered,
}

static AUTHORIZATION: Mutex<Authorization> = Mutex::new(Authorization::Unasked);

define_class!(
    // SAFETY: NSObject has no subclassing requirements, and the class holds
    // no state of its own.
    #[unsafe(super(NSObject))]
    #[name = "TernNotificationDelegate"]
    struct Delegate;

    // SAFETY: NSObjectProtocol has no requirements beyond NSObject's.
    unsafe impl NSObjectProtocol for Delegate {}

    // SAFETY: the method below has the signature the protocol declares.
    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion_handler: &block2::DynBlock<dyn Fn()>,
        ) {
            // Each notification is named after its thread.
            let identifier = response.notification().request().identifier().to_string();
            if let Some(clicks) = CLICKS.get() {
                let _ = clicks.send(identifier);
            }
            completion_handler.call(());
        }
    }
);

impl Delegate {
    fn new() -> Retained<Self> {
        let this = Self::alloc().set_ivars(());
        // SAFETY: NSObject's `init` takes no arguments and returns the object.
        unsafe { msg_send![super(this), init] }
    }
}

/// The notification center, when tern runs as an app bundle.
fn center() -> Option<Retained<UNUserNotificationCenter>> {
    NSBundle::mainBundle().bundleIdentifier()?;
    Some(UNUserNotificationCenter::currentNotificationCenter())
}

/// Starts hearing of clicks on tern's notifications, and returns the
/// identifiers of those clicked. `None` outside an app bundle. Call it while the app launches, so
/// the click that launched it is heard too.
pub fn start() -> Option<mpsc::UnboundedReceiver<String>> {
    let center = center()?;
    let (sender, receiver) = mpsc::unbounded_channel();
    CLICKS.set(sender).ok()?;
    let delegate = Delegate::new();
    center.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    // The center holds its delegate weakly, and tern needs it until it quits.
    std::mem::forget(delegate);
    Some(receiver)
}

/// Shows a notification named `identifier`, which names its thread, in
/// place of any earlier one with that name.
/// The first one asks the user whether tern may show notifications.
pub fn show(identifier: &str, title: &str, body: &str) {
    let Some(center) = center() else {
        return;
    };
    let pending = Pending {
        identifier: identifier.to_owned(),
        title: title.into(),
        body: body.into(),
    };
    let mut authorization = AUTHORIZATION
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    match &mut *authorization {
        Authorization::Answered => add(&center, &pending),
        Authorization::Asking(queue) => queue.push(pending),
        Authorization::Unasked => {
            *authorization = Authorization::Asking(vec![pending]);
            drop(authorization);
            ask(&center, |_| {});
        }
    }
}

/// Asks whether tern may show notifications, and returns the answer, as
/// upstream asks when the user picks a mode that shows them. macOS asks the
/// user only the first time; after that it answers with what the user chose,
/// then or since in System Settings. `None` outside an app bundle, where
/// notifications never show.
pub fn request() -> Option<oneshot::Receiver<bool>> {
    let center = center()?;
    let (sender, receiver) = oneshot::channel();
    {
        let mut authorization = AUTHORIZATION
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if matches!(*authorization, Authorization::Unasked) {
            *authorization = Authorization::Asking(Vec::new());
        }
    }
    let sender = Mutex::new(Some(sender));
    ask(&center, move |granted| {
        let sender = sender
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .take();
        if let Some(sender) = sender {
            let _ = sender.send(granted);
        }
    });
    Some(receiver)
}

/// Asks macOS for leave to show alerts, then shows the notifications that
/// waited for the answer and hands the answer to `answered`.
///
/// It asks for alerts alone, as tern's notifications make no sound of their
/// own: [`crate::sound`] plays tern's. Asking for more later would not ask
/// the user again, as macOS asks only once.
fn ask(center: &UNUserNotificationCenter, answered: impl Fn(bool) + 'static) {
    let block = RcBlock::new(move |granted: Bool, _error: *mut NSError| {
        let granted = granted.as_bool();
        let mut authorization = AUTHORIZATION
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let queue = match std::mem::replace(&mut *authorization, Authorization::Answered) {
            Authorization::Asking(queue) => queue,
            _ => Vec::new(),
        };
        drop(authorization);
        if granted && let Some(center) = self::center() {
            for pending in &queue {
                add(&center, pending);
            }
        }
        answered(granted);
    });
    center.requestAuthorizationWithOptions_completionHandler(UNAuthorizationOptions::Alert, &block);
}

fn add(center: &UNUserNotificationCenter, pending: &Pending) {
    let content = UNMutableNotificationContent::new();
    content.setTitle(&NSString::from_str(&pending.title));
    content.setBody(&NSString::from_str(&pending.body));
    let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
        &NSString::from_str(&pending.identifier),
        &content,
        None,
    );
    // One that macOS refuses, as when the user declined, is dropped.
    center.addNotificationRequest_withCompletionHandler(&request, None);
}

/// Takes tern's notifications out of Notification Center, once the user is
/// back in tern and sees for themselves.
pub fn clear() {
    if let Some(center) = center() {
        center.removeAllDeliveredNotifications();
    }
}
