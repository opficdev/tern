//! Keeping tern out of App Nap while it waits to carry work on.
//!
//! Ending the activity is an Objective-C call the bindings mark unsafe.
#![allow(unsafe_code)]

/// While it is held, macOS does not nap tern in the background, so its
/// timers fire on time with every window hidden. The Mac may still sleep;
/// tern looks again when it wakes.
pub struct Awake {
    #[cfg(target_os = "macos")]
    activity:
        objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2::runtime::NSObjectProtocol>>,
}

impl Awake {
    /// Starts holding it, giving `reason` to the system.
    pub fn begin(reason: &str) -> Self {
        #[cfg(target_os = "macos")]
        {
            use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
            let activity = NSProcessInfo::processInfo().beginActivityWithOptions_reason(
                NSActivityOptions::UserInitiatedAllowingIdleSystemSleep,
                &NSString::from_str(reason),
            );
            Self { activity }
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = reason;
            Self {}
        }
    }
}

#[cfg(target_os = "macos")]
impl Drop for Awake {
    fn drop(&mut self) {
        // SAFETY: the activity is the one `beginActivityWithOptions` gave.
        unsafe { objc2_foundation::NSProcessInfo::processInfo().endActivity(&self.activity) };
    }
}
