//! What a thread row says about its thread at the time's place: a status
//! such as working, or how long ago it was active.
//!
//! Ported from `resolveThreadStatus` in
//! `upstream/apps/web/src/components/Sidebar.logic.ts`, the status chip in
//! `upstream/apps/web/src/components/sidebar/SidebarThreadRow.tsx`, and the
//! durations in `upstream/packages/client-runtime/src/state/models.ts` and
//! `upstream/apps/web/src/timestampFormat.ts`.

use jiff::Timestamp;
use tern_protocol::shell::{ShellThreadStatus, ThreadShell};

use crate::has_unseen_completion;

/// A thread's status, where a row shows one in place of its time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    /// A request for permission waits on the user.
    Approval,
    /// A question waits on the user's answer.
    Input,
    /// A run is about to start.
    SettingUp,
    /// A run is under way, since this time when it is known.
    Working(Option<Timestamp>),
    /// The run waits on something other than the user.
    Waiting,
    Failed,
    /// A run finished since the user last saw the thread.
    Done,
}

impl Status {
    /// The status `thread` shows, or `None` when its row shows the time.
    pub fn of(thread: &ThreadShell) -> Option<Self> {
        if let Some(request) = &thread.pending_runtime_request {
            return Some(if request.kind == "user_input" {
                Self::Input
            } else {
                Self::Approval
            });
        }
        Some(match thread.status {
            ShellThreadStatus::Preparing
            | ShellThreadStatus::Queued
            | ShellThreadStatus::Starting => Self::SettingUp,
            ShellThreadStatus::Running => Self::Working(working_since(thread)),
            ShellThreadStatus::Waiting => Self::Waiting,
            ShellThreadStatus::Failed => Self::Failed,
            _ if has_unseen_completion(thread) => Self::Done,
            _ => return None,
        })
    }
}

/// Whether `thread` is at work with nothing to ask the user, which puts it
/// on the working shelf.
///
/// Ported from `isThreadWorking` in
/// `upstream/packages/client-runtime/src/state/threadInbox.ts`.
pub fn is_working(thread: &ThreadShell) -> bool {
    thread.pending_runtime_request.is_none() && thread.status.is_live()
}

/// When the work under way began: the activity's start when the server
/// gives one, else the latest run's while it has not ended.
pub fn working_since(thread: &ThreadShell) -> Option<Timestamp> {
    if let Some(at) = parse(thread.activity_run_started_at.as_deref()) {
        return Some(at);
    }
    if thread.latest_run_completed_at.is_some() {
        return None;
    }
    parse(thread.latest_run_started_at.as_deref())
        .or_else(|| parse(thread.latest_run_requested_at.as_deref()))
}

/// When `thread` was last active: the latest of the user's message and its
/// latest run's request, start and end, else its last update.
///
/// Ported from `resolveThreadActivityTimestamp` in
/// `upstream/packages/client-runtime/src/state/threadSort.ts`.
pub fn active_at(thread: &ThreadShell) -> Option<Timestamp> {
    [
        &thread.latest_user_message_at,
        &thread.latest_run_requested_at,
        &thread.latest_run_started_at,
        &thread.latest_run_completed_at,
    ]
    .into_iter()
    .filter_map(|at| parse(at.as_deref()))
    .max()
    .or_else(|| parse(Some(&thread.updated_at)))
}

/// How long work has gone on, in the largest unit that fits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elapsed {
    Seconds(i64),
    Minutes(i64),
    HoursMinutes(i64, i64),
}

impl Elapsed {
    /// The time from `since` to `now`, never below zero.
    pub fn between(since: Timestamp, now: Timestamp) -> Self {
        let seconds = now.duration_since(since).as_secs().max(0);
        if seconds < 60 {
            Self::Seconds(seconds)
        } else if seconds < 60 * 60 {
            Self::Minutes(seconds / 60)
        } else {
            Self::HoursMinutes(seconds / 3600, seconds % 3600 / 60)
        }
    }
}

/// How long ago something happened, rounded down to the largest unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ago {
    /// Under a minute ago, or in the future, as a clock a little ahead puts it.
    Now,
    Minutes(i64),
    Hours(i64),
    Days(i64),
}

impl Ago {
    pub fn between(at: Timestamp, now: Timestamp) -> Self {
        let seconds = now.duration_since(at).as_secs();
        if seconds < 60 {
            Self::Now
        } else if seconds < 60 * 60 {
            Self::Minutes(seconds / 60)
        } else if seconds < 24 * 60 * 60 {
            Self::Hours(seconds / 3600)
        } else {
            Self::Days(seconds / 86_400)
        }
    }
}

fn parse(at: Option<&str>) -> Option<Timestamp> {
    at?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Timestamp {
        text.parse().unwrap()
    }

    #[test]
    fn elapsed_time_counts_seconds_then_minutes_then_hours() {
        let start = at("2026-11-30T03:00:00Z");
        let after = |seconds: i64| {
            Elapsed::between(start, start + jiff::SignedDuration::from_secs(seconds))
        };
        assert_eq!(after(0), Elapsed::Seconds(0));
        assert_eq!(after(14), Elapsed::Seconds(14));
        assert_eq!(after(59), Elapsed::Seconds(59));
        assert_eq!(after(60), Elapsed::Minutes(1));
        assert_eq!(after(3599), Elapsed::Minutes(59));
        assert_eq!(after(3600), Elapsed::HoursMinutes(1, 0));
        assert_eq!(after(2 * 3600 + 5 * 60 + 9), Elapsed::HoursMinutes(2, 5));
        // A server clock a little ahead does not count backwards.
        assert_eq!(after(-5), Elapsed::Seconds(0));
    }

    #[test]
    fn relative_time_rounds_down_to_minutes_hours_and_days() {
        let now = at("2026-11-30T03:00:00Z");
        let ago = |seconds: i64| Ago::between(now - jiff::SignedDuration::from_secs(seconds), now);
        assert_eq!(ago(-30), Ago::Now);
        assert_eq!(ago(59), Ago::Now);
        assert_eq!(ago(60), Ago::Minutes(1));
        assert_eq!(ago(3599), Ago::Minutes(59));
        assert_eq!(ago(3 * 3600 + 59 * 60), Ago::Hours(3));
        assert_eq!(ago(20 * 3600), Ago::Hours(20));
        assert_eq!(ago(24 * 3600), Ago::Days(1));
        assert_eq!(ago(9 * 86_400 + 3600), Ago::Days(9));
    }
}
