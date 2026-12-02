//! What macOS must allow before tern can mirror and drive another app's
//! window, and where in System Settings the user allows it.
//!
//! Capturing a window takes Screen Recording. Posting clicks and keys to
//! another app's process takes Accessibility, which macOS asks for as the
//! right to post events.

/// What macOS allows tern now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Permissions {
    pub screen_recording: bool,
    pub accessibility: bool,
}

/// A permission tern asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Permission {
    ScreenRecording,
    Accessibility,
}

impl Permission {
    /// The pane of System Settings that allows it.
    pub fn settings_url(self) -> &'static str {
        match self {
            Permission::ScreenRecording => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture"
            }
            Permission::Accessibility => {
                "x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility"
            }
        }
    }
}

/// What the tab can do with `permissions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gate {
    /// Nothing can be shown: the tab asks for this instead of a blank
    /// picture.
    Blocked(Permission),
    /// Windows can be shown. With `input` false, clicks and keys cannot
    /// reach the app, and a line over the picture asks for Accessibility.
    Open { input: bool },
}

pub fn gate(permissions: Permissions) -> Gate {
    if !permissions.screen_recording {
        return Gate::Blocked(Permission::ScreenRecording);
    }
    Gate::Open {
        input: permissions.accessibility,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn without_screen_recording_the_tab_asks_for_it_first() {
        for accessibility in [false, true] {
            assert_eq!(
                gate(Permissions {
                    screen_recording: false,
                    accessibility,
                }),
                Gate::Blocked(Permission::ScreenRecording)
            );
        }
    }

    #[test]
    fn without_accessibility_the_window_shows_but_takes_no_input() {
        assert_eq!(
            gate(Permissions {
                screen_recording: true,
                accessibility: false,
            }),
            Gate::Open { input: false }
        );
        assert_eq!(
            gate(Permissions {
                screen_recording: true,
                accessibility: true,
            }),
            Gate::Open { input: true }
        );
    }

    #[test]
    fn each_permission_opens_its_own_pane() {
        assert!(
            Permission::ScreenRecording
                .settings_url()
                .ends_with("Privacy_ScreenCapture")
        );
        assert!(
            Permission::Accessibility
                .settings_url()
                .ends_with("Privacy_Accessibility")
        );
    }
}
