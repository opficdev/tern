//! Builds the commands the sidebar sends: pins, settles, snoozes, the
//! archive and the visits.
//!
//! Ported from `dispatchThreadMessage` in
//! `upstream/packages/client-runtime/src/operations/commands.ts`.

use tern_core::command::new_id;
use tern_protocol::command::Command;
use tern_protocol::ids::ThreadId;

pub fn archive_thread(thread: ThreadId) -> Command {
    Command::ThreadArchive {
        command_id: new_id(),
        thread_id: thread,
    }
}

pub fn pin_thread(thread: ThreadId, order_key: Option<String>) -> Command {
    Command::ThreadPin {
        command_id: new_id(),
        thread_id: thread,
        order_key,
    }
}

pub fn reorder_pin(thread: ThreadId, order_key: String) -> Command {
    Command::ThreadPinReorder {
        command_id: new_id(),
        thread_id: thread,
        order_key,
    }
}

pub fn reorder_active(thread: ThreadId, order_key: String) -> Command {
    Command::ThreadActiveReorder {
        command_id: new_id(),
        thread_id: thread,
        order_key,
    }
}

pub fn unpin_thread(thread: ThreadId) -> Command {
    Command::ThreadUnpin {
        command_id: new_id(),
        thread_id: thread,
    }
}

pub fn mark_unread(thread: ThreadId) -> Command {
    Command::ThreadMarkUnread {
        command_id: new_id(),
        thread_id: thread,
    }
}

pub fn settle_thread(thread: ThreadId) -> Command {
    Command::ThreadSettle {
        command_id: new_id(),
        thread_id: thread,
    }
}

pub fn unsettle_thread(thread: ThreadId) -> Command {
    Command::ThreadUnsettle {
        command_id: new_id(),
        thread_id: thread,
        reason: tern_protocol::command::UnsettleReason::User,
        restore_unsettled_at: None,
    }
}

/// Brings a settled thread back as undoing its settle does: at the active
/// anchor `unsettled_at` it had, or none, instead of at the top.
pub fn restore_unsettled(thread: ThreadId, unsettled_at: Option<String>) -> Command {
    Command::ThreadUnsettle {
        command_id: new_id(),
        thread_id: thread,
        reason: tern_protocol::command::UnsettleReason::User,
        restore_unsettled_at: Some(unsettled_at),
    }
}

pub fn snooze_thread(thread: ThreadId, until: String) -> Command {
    Command::ThreadSnooze {
        command_id: new_id(),
        thread_id: thread,
        snoozed_until: until,
    }
}

pub fn wake_thread(thread: ThreadId) -> Command {
    Command::ThreadUnsnooze {
        command_id: new_id(),
        thread_id: thread,
        reason: tern_protocol::command::UnsettleReason::User,
    }
}

pub fn unarchive_thread(thread: ThreadId) -> Command {
    Command::ThreadUnarchive {
        command_id: new_id(),
        thread_id: thread,
    }
}

/// Records that the user saw `thread`. `search_query` is the palette query
/// that picked it, when it opened from search.
pub fn visit(
    thread: ThreadId,
    visited_at: String,
    opened: bool,
    search_query: Option<String>,
) -> Command {
    Command::ThreadVisit {
        command_id: new_id(),
        thread_id: thread,
        visited_at,
        opened,
        search_query,
    }
}
