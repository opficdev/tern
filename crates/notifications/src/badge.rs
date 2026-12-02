//! The count on tern's Dock icon: the threads with a macOS notification the
//! user has not seen yet.
//!
//! Ported from how `ThreadNotificationCoordinator.tsx` keeps its `pending`
//! notifications, one per thread tag, and hands their number to
//! `setNotificationBadge`, which `apps/desktop/src/ipc/methods/notificationBadge.ts`
//! puts on the Dock. A thread counts once however many notifications it
//! sent, and the count clears when the user comes back to the app.

use std::collections::BTreeSet;

/// The threads counted, each named by its key (`ServerThread::key` in
/// `tern-connections`), since ids repeat across servers.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Badge(BTreeSet<String>);

impl Badge {
    /// Counts the thread a notification was shown for. Whether the count
    /// changed.
    pub fn notified(&mut self, key: &str) -> bool {
        self.0.insert(key.to_owned())
    }

    /// Clears the count, as when the user comes back to tern or changes the
    /// notification mode. Whether the count changed.
    pub fn seen(&mut self) -> bool {
        let changed = !self.0.is_empty();
        self.0.clear();
        changed
    }

    /// Stops counting the threads `gone` names, as when the user mutes one
    /// or removes its server. Whether the count changed.
    pub fn forget(&mut self, gone: impl Fn(&str) -> bool) -> bool {
        let before = self.0.len();
        self.0.retain(|key| !gone(key));
        before != self.0.len()
    }

    pub fn count(&self) -> usize {
        self.0.len()
    }

    /// What the Dock icon shows: the count, or nothing at zero.
    pub fn label(&self) -> Option<String> {
        (self.count() > 0).then(|| self.count().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_thread_counts_once_however_often_it_notifies() {
        let mut badge = Badge::default();
        assert!(badge.notified("ws://a#1"));
        assert!(!badge.notified("ws://a#1"));
        assert!(badge.notified("ws://a#2"));
        assert_eq!(badge.label().as_deref(), Some("2"));
    }

    #[test]
    fn coming_back_clears_the_count() {
        let mut badge = Badge::default();
        assert!(!badge.seen());
        badge.notified("ws://a#1");
        assert!(badge.seen());
        assert_eq!(badge.label(), None);
    }

    #[test]
    fn a_muted_thread_or_a_removed_server_leaves_the_count() {
        let mut badge = Badge::default();
        badge.notified("ws://a#1");
        badge.notified("ws://a#2");
        badge.notified("ws://b#1");
        assert!(badge.forget(|key| key == "ws://a#2"));
        assert!(badge.forget(|key| key.starts_with("ws://b#")));
        assert!(!badge.forget(|key| key.starts_with("ws://b#")));
        assert_eq!(badge.count(), 1);
    }
}
