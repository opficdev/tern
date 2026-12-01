//! Undoing the latest thread actions: settle, snooze, unpin and archive.
//!
//! Ported from `planThreadUndo` and the claims in
//! `upstream/packages/client-runtime/src/state/threadUndo.ts`, and from the
//! notice in `upstream/apps/web/src/hooks/showThreadUndoNotice.ts`. An
//! action can be undone until the notice goes, until the thread is changed
//! again in a way that makes the undo wrong, or until another kind of action
//! takes the notice over.

use std::time::Duration;

use jiff::Timestamp;
use tern_core::Shell;
use tern_protocol::command::Command;
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::ThreadShell;

use crate::{command, pin_order};

/// How long the notice stays after the latest action.
pub const NOTICE_FOR: Duration = Duration::from_secs(5);

/// An action that can be undone, as the notice names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Settled,
    Snoozed,
    Unpinned,
    Archived,
}

/// One change that puts back part of what an action changed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    /// Brings the thread back with the active anchor it had.
    Unsettle {
        restore_unsettled_at: Option<String>,
    },
    Unsnooze,
    /// Pins it again, where it was when it had a key.
    Pin {
        order_key: Option<String>,
    },
    ReorderActive {
        order_key: String,
    },
    Snooze {
        until: String,
    },
    Unarchive,
}

#[derive(Debug)]
struct Entry {
    action: Action,
    thread: ThreadId,
    steps: Vec<Step>,
    /// Whether the thread was on screen when it was archived, so undoing
    /// opens it again.
    reopen: bool,
}

/// What undoing the latest actions sends, and the thread to open again.
#[derive(Debug, Default)]
pub struct Undo {
    pub commands: Vec<Command>,
    pub reopen: Option<ThreadId>,
}

/// The actions that can still be undone, oldest first.
#[derive(Debug, Default)]
pub struct Undos {
    entries: Vec<Entry>,
}

impl Undos {
    /// Notes `command` before it goes to the server: an action that can be
    /// undone joins the notice, and a change that would make an earlier
    /// undo wrong ends it. `shell` is as it is before the command, and
    /// `on_screen` is the thread the main view shows. Tells whether an
    /// action joined, which starts the notice's time over.
    pub fn record(
        &mut self,
        command: &Command,
        shell: &Shell,
        on_screen: Option<&ThreadId>,
    ) -> bool {
        use Action::*;
        let row = |thread: &ThreadId| shell.threads.iter().find(|row| &row.id == thread);
        let (thread, ended, joined): (&ThreadId, &[Action], _) = match command {
            // A re-pin or re-snooze would bring a settled thread back.
            Command::ThreadSettle { thread_id, .. } => (
                thread_id,
                &[Unpinned, Snoozed],
                row(thread_id).map(|thread| (Settled, plan_settle(thread), false)),
            ),
            Command::ThreadUnpin { thread_id, .. } => (
                thread_id,
                &[],
                row(thread_id).map(|thread| (Unpinned, plan_unpin(thread), false)),
            ),
            Command::ThreadSnooze { thread_id, .. } => {
                (thread_id, &[], Some((Snoozed, vec![Step::Unsnooze], false)))
            }
            // These put back a place in the list, which archiving ends.
            Command::ThreadArchive { thread_id, .. } => (
                thread_id,
                &[Settled, Snoozed, Unpinned],
                Some((
                    Archived,
                    vec![Step::Unarchive],
                    on_screen == Some(thread_id),
                )),
            ),
            Command::ThreadUnsettle { thread_id, .. } => (thread_id, &[Settled], None),
            // Pinning clears a snooze, so older settle or snooze undos would
            // fight it.
            Command::ThreadPin { thread_id, .. } => {
                (thread_id, &[Unpinned, Settled, Snoozed], None)
            }
            Command::ThreadPinReorder { thread_id, .. } => (thread_id, &[Unpinned], None),
            Command::ThreadUnsnooze { thread_id, .. } => (thread_id, &[Snoozed], None),
            Command::ThreadUnarchive { thread_id, .. } => (thread_id, &[Archived], None),
            Command::ThreadDelete { thread_id, .. } => {
                (thread_id, &[Settled, Snoozed, Unpinned, Archived], None)
            }
            _ => return false,
        };
        self.end(thread, ended);
        let Some((action, steps, reopen)) = joined else {
            return false;
        };
        // The same action again on the same thread replaces the older undo.
        self.end(thread, &[action]);
        self.entries.push(Entry {
            action,
            thread: thread.clone(),
            steps,
            reopen,
        });
        true
    }

    /// The latest action and how many threads it was done to in a row, for
    /// the notice. `None` when there is nothing to undo.
    pub fn notice(&self) -> Option<(Action, usize)> {
        let latest = self.entries.last()?.action;
        let count = self
            .entries
            .iter()
            .rev()
            .take_while(|entry| entry.action == latest)
            .count();
        Some((latest, count))
    }

    /// Takes the latest actions of the notice's kind and gives what undoes
    /// them, or `None` when there is nothing to undo. `shell` is as it is
    /// now.
    pub fn take(&mut self, shell: &Shell, now: Timestamp) -> Option<Undo> {
        let (_, count) = self.notice()?;
        let group = self.entries.split_off(self.entries.len() - count);
        // Undoing puts these threads back as they were, so nothing older
        // about them still applies.
        self.entries
            .retain(|entry| !group.iter().any(|undone| undone.thread == entry.thread));
        let mut undo = Undo::default();
        for entry in group {
            if entry.reopen {
                undo.reopen = Some(entry.thread.clone());
            }
            for step in entry.steps {
                if let Some(command) = step_command(step, &entry.thread, shell, now) {
                    undo.commands.push(command);
                }
            }
        }
        Some(undo)
    }

    /// Forgets every action, as when the notice times out.
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    fn end(&mut self, thread: &ThreadId, actions: &[Action]) {
        self.entries
            .retain(|entry| !(&entry.thread == thread && actions.contains(&entry.action)));
    }
}

/// What puts a settled thread back: its active anchor, then its place in
/// the list, then its snooze, since pinning clears a snooze on the server.
fn plan_settle(thread: &ThreadShell) -> Vec<Step> {
    let mut steps = vec![Step::Unsettle {
        restore_unsettled_at: thread.unsettled_at.clone(),
    }];
    // A pinned thread is placed by its pin; settling clears a hand-made
    // place in the active list.
    if thread.pinned_at.is_some() {
        steps.push(pin(thread));
    } else if let Some(key) = &thread.active_order_key {
        steps.push(Step::ReorderActive {
            order_key: key.clone(),
        });
    }
    steps.extend(snooze(thread));
    steps
}

fn plan_unpin(thread: &ThreadShell) -> Vec<Step> {
    let mut steps = vec![pin(thread)];
    steps.extend(snooze(thread));
    steps
}

fn pin(thread: &ThreadShell) -> Step {
    Step::Pin {
        order_key: thread.pin_order_key.clone(),
    }
}

fn snooze(thread: &ThreadShell) -> Option<Step> {
    thread
        .snoozed_until
        .clone()
        .map(|until| Step::Snooze { until })
}

fn step_command(step: Step, thread: &ThreadId, shell: &Shell, now: Timestamp) -> Option<Command> {
    let thread = thread.clone();
    Some(match step {
        Step::Unsettle {
            restore_unsettled_at,
        } => command::restore_unsettled(thread, restore_unsettled_at),
        Step::Unsnooze => command::wake_thread(thread),
        // A pin without a key goes to the top, as a new pin does.
        Step::Pin { order_key } => {
            command::pin_thread(thread, order_key.or_else(|| pin_order::top_key(shell)))
        }
        Step::ReorderActive { order_key } => command::reorder_active(thread, order_key),
        // The server refuses to snooze until a time that has passed.
        Step::Snooze { until } => {
            let ended = until.parse::<Timestamp>().is_ok_and(|until| until <= now);
            if ended {
                return None;
            }
            command::snooze_thread(thread, until)
        }
        Step::Unarchive => command::unarchive_thread(thread),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str) -> ThreadShell {
        let mut shell = Shell::default();
        include_str!("../../protocol/tests/fixtures/shell-stream.jsonl")
            .lines()
            .flat_map(|frame| tern_protocol::rpc::decode_frame(frame).unwrap())
            .flat_map(|message| match message {
                tern_protocol::rpc::ServerMessage::Chunk { values, .. } => values,
                other => panic!("expected only chunks, got {other:?}"),
            })
            .take(1)
            .for_each(|value| {
                shell.apply(serde_json::from_value(value).unwrap());
            });
        let mut row = shell.threads.remove(0);
        row.id = ThreadId(id.into());
        row
    }

    fn shell(rows: Vec<ThreadShell>) -> Shell {
        Shell {
            threads: rows,
            ..Shell::default()
        }
    }

    fn id(id: &str) -> ThreadId {
        ThreadId(id.into())
    }

    fn now() -> Timestamp {
        "2026-11-30T12:00:00Z".parse().unwrap()
    }

    /// The commands' types and what they carry, without their random ids.
    fn sent(undo: &Undo) -> Vec<serde_json::Value> {
        undo.commands
            .iter()
            .map(|command| {
                let mut value = serde_json::to_value(command).unwrap();
                value.as_object_mut().unwrap().remove("commandId");
                value
            })
            .collect()
    }

    #[test]
    fn undoing_a_settle_puts_back_the_anchor_pin_and_snooze() {
        let mut thread = row("a");
        thread.unsettled_at = Some("2026-11-29T10:00:00.000Z".into());
        thread.pinned_at = Some("2026-11-28T10:00:00.000Z".into());
        thread.pin_order_key = Some("m".into());
        thread.active_order_key = Some("k".into());
        thread.snoozed_until = Some("2026-12-01T09:00:00.000Z".into());
        let shell = shell(vec![thread]);
        let mut undos = Undos::default();
        undos.record(&command::settle_thread(id("a")), &shell, None);
        assert_eq!(undos.notice(), Some((Action::Settled, 1)));
        let undo = undos.take(&shell, now()).unwrap();
        assert_eq!(
            sent(&undo),
            [
                serde_json::json!({"type": "thread.unsettle", "threadId": "a", "reason": "user",
                    "restoreUnsettledAt": "2026-11-29T10:00:00.000Z"}),
                serde_json::json!({"type": "thread.pin", "threadId": "a", "orderKey": "m"}),
                serde_json::json!({"type": "thread.snooze", "threadId": "a",
                    "snoozedUntil": "2026-12-01T09:00:00.000Z"}),
            ]
        );
        assert_eq!(undos.notice(), None);
    }

    #[test]
    fn an_unpinned_settle_puts_back_its_place_and_clears_a_missing_anchor() {
        let mut thread = row("a");
        thread.active_order_key = Some("k".into());
        let shell = shell(vec![thread]);
        let mut undos = Undos::default();
        undos.record(&command::settle_thread(id("a")), &shell, None);
        let undo = undos.take(&shell, now()).unwrap();
        assert_eq!(
            sent(&undo),
            [
                serde_json::json!({"type": "thread.unsettle", "threadId": "a", "reason": "user",
                    "restoreUnsettledAt": null}),
                serde_json::json!({"type": "thread.active.reorder", "threadId": "a",
                    "orderKey": "k"}),
            ]
        );
    }

    #[test]
    fn a_snooze_that_ended_meanwhile_is_not_put_back() {
        let mut thread = row("a");
        thread.pinned_at = Some("2026-11-28T10:00:00.000Z".into());
        thread.pin_order_key = Some("m".into());
        thread.snoozed_until = Some("2026-11-30T11:00:00.000Z".into());
        let shell = shell(vec![thread]);
        let mut undos = Undos::default();
        undos.record(&command::unpin_thread(id("a")), &shell, None);
        assert_eq!(undos.notice(), Some((Action::Unpinned, 1)));
        let undo = undos.take(&shell, now()).unwrap();
        assert_eq!(
            sent(&undo),
            [serde_json::json!({"type": "thread.pin", "threadId": "a", "orderKey": "m"})]
        );
    }

    #[test]
    fn a_pin_without_a_key_goes_back_to_the_top() {
        let mut other = row("b");
        other.pinned_at = Some("2026-11-28T10:00:00.000Z".into());
        other.pin_order_key = Some("m".into());
        let mut thread = row("a");
        thread.pinned_at = Some("2026-11-28T10:00:00.000Z".into());
        let shell = shell(vec![thread, other]);
        let mut undos = Undos::default();
        undos.record(&command::unpin_thread(id("a")), &shell, None);
        let undo = undos.take(&shell, now()).unwrap();
        let key = sent(&undo)[0]["orderKey"].as_str().unwrap().to_owned();
        assert!(key.as_str() < "m");
    }

    #[test]
    fn actions_of_one_kind_in_a_row_undo_together() {
        let shell = shell(vec![row("a"), row("b"), row("c")]);
        let mut undos = Undos::default();
        undos.record(&command::snooze_thread(id("a"), "x".into()), &shell, None);
        undos.record(&command::settle_thread(id("b")), &shell, None);
        undos.record(&command::settle_thread(id("c")), &shell, None);
        assert_eq!(undos.notice(), Some((Action::Settled, 2)));
        let undo = undos.take(&shell, now()).unwrap();
        let threads: Vec<_> = sent(&undo)
            .iter()
            .map(|value| value["threadId"].clone())
            .collect();
        assert_eq!(threads, ["b", "c"]);
        // The older snooze takes the notice back.
        assert_eq!(undos.notice(), Some((Action::Snoozed, 1)));
    }

    #[test]
    fn a_change_that_would_make_an_undo_wrong_ends_it() {
        let shell = shell(vec![row("a"), row("b")]);
        let mut undos = Undos::default();
        undos.record(&command::settle_thread(id("a")), &shell, None);
        undos.record(&command::unsettle_thread(id("a")), &shell, None);
        assert_eq!(undos.notice(), None);

        undos.record(&command::snooze_thread(id("a"), "x".into()), &shell, None);
        undos.record(&command::pin_thread(id("a"), None), &shell, None);
        assert_eq!(undos.notice(), None);

        // Settling a thread supersedes undoing its snooze, but not another's.
        undos.record(&command::snooze_thread(id("a"), "x".into()), &shell, None);
        undos.record(&command::snooze_thread(id("b"), "x".into()), &shell, None);
        undos.record(&command::settle_thread(id("a")), &shell, None);
        undos.record(&command::archive_thread(id("a")), &shell, None);
        assert_eq!(undos.notice(), Some((Action::Archived, 1)));
        undos.record(&command::unarchive_thread(id("a")), &shell, None);
        assert_eq!(undos.notice(), Some((Action::Snoozed, 1)));
    }

    #[test]
    fn the_same_action_again_counts_once() {
        let shell = shell(vec![row("a")]);
        let mut undos = Undos::default();
        assert!(undos.record(&command::snooze_thread(id("a"), "x".into()), &shell, None));
        // Doing it again starts the notice's time over.
        assert!(undos.record(&command::snooze_thread(id("a"), "y".into()), &shell, None));
        assert_eq!(undos.notice(), Some((Action::Snoozed, 1)));
        assert!(!undos.record(&command::wake_thread(id("a")), &shell, None));
    }

    #[test]
    fn undoing_an_archive_reopens_the_thread_only_if_it_was_on_screen() {
        let shell = shell(vec![row("a"), row("b")]);
        let mut undos = Undos::default();
        undos.record(&command::archive_thread(id("a")), &shell, Some(&id("a")));
        let undo = undos.take(&shell, now()).unwrap();
        assert_eq!(
            sent(&undo),
            [serde_json::json!({"type": "thread.unarchive", "threadId": "a"})]
        );
        assert_eq!(undo.reopen, Some(id("a")));

        undos.record(&command::archive_thread(id("b")), &shell, Some(&id("a")));
        assert_eq!(undos.take(&shell, now()).unwrap().reopen, None);
    }

    #[test]
    fn other_commands_leave_the_notice_alone() {
        let shell = shell(vec![row("a")]);
        let mut undos = Undos::default();
        undos.record(&command::settle_thread(id("a")), &shell, None);
        undos.record(&command::mark_unread(id("a")), &shell, None);
        assert_eq!(undos.notice(), Some((Action::Settled, 1)));
        assert!(undos.take(&shell, now()).is_some());
        assert!(undos.take(&shell, now()).is_none());
    }
}
