//! How an alert reaches the user: a sound, a macOS notification, both or
//! neither, from the notification mode and where the user is.
//!
//! Upstream plays the sound wherever the user is and shows a desktop
//! notification only while no window of the app has focus
//! (`ThreadNotificationCoordinator.tsx`). tern adds one rule of its own: an
//! alert about the thread the user is looking at in the active window says
//! nothing, as they see it happen. The rules are in `docs/notifications.md`.

use crate::mode::NotificationMode;

/// Where the user is when an alert arrives, as it bears on that alert's
/// thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Focus {
    /// tern is not the active window.
    Away,
    /// tern is the active window, showing something other than the thread.
    Elsewhere,
    /// tern is the active window, showing the thread.
    OnThread,
}

/// What an alert does.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Presentation {
    pub sound: bool,
    /// A macOS notification, which also counts its thread on the Dock badge.
    pub banner: bool,
}

/// What an alert does in `mode`, for a thread the user muted or not, with
/// the user at `focus`.
pub fn presentation(mode: NotificationMode, muted: bool, focus: Focus) -> Presentation {
    if muted || focus == Focus::OnThread {
        return Presentation::default();
    }
    Presentation {
        sound: mode.has_sound(),
        banner: mode.has_notifications() && focus == Focus::Away,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_thread_on_screen_in_the_active_window_stays_quiet() {
        for mode in NotificationMode::ALL {
            assert_eq!(
                presentation(mode, false, Focus::OnThread),
                Presentation::default()
            );
        }
    }

    #[test]
    fn another_thread_still_sounds_while_tern_is_in_front_without_a_banner() {
        assert_eq!(
            presentation(
                NotificationMode::NotificationsAndSound,
                false,
                Focus::Elsewhere
            ),
            Presentation {
                sound: true,
                banner: false,
            }
        );
        assert_eq!(
            presentation(NotificationMode::Notifications, false, Focus::Elsewhere),
            Presentation::default()
        );
    }

    #[test]
    fn away_from_tern_the_mode_decides() {
        let away = |mode| presentation(mode, false, Focus::Away);
        assert_eq!(away(NotificationMode::Off), Presentation::default());
        assert_eq!(
            away(NotificationMode::Notifications),
            Presentation {
                sound: false,
                banner: true,
            }
        );
        assert_eq!(
            away(NotificationMode::Sound),
            Presentation {
                sound: true,
                banner: false,
            }
        );
        assert_eq!(
            away(NotificationMode::NotificationsAndSound),
            Presentation {
                sound: true,
                banner: true,
            }
        );
    }

    #[test]
    fn a_muted_thread_says_nothing_anywhere() {
        for focus in [Focus::Away, Focus::Elsewhere, Focus::OnThread] {
            assert_eq!(
                presentation(NotificationMode::NotificationsAndSound, true, focus),
                Presentation::default()
            );
        }
    }
}
