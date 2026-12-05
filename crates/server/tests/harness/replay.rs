//! Seeding a scratch upstream whose provider is the dev Replay agent, so threads get real runs,
//! messages and work items without a paid model.

use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::Connection;
use serde_json::{Value, json};

pub fn settings(node: &Path, checkout: &Path) -> Value {
    json!({
        "providerInstances": {
            "devReplay": {
                "displayName": "Replay (dev)",
                "driver": "acpRegistry",
                "config": {
                    "source": "local",
                    "commandPath": node,
                    "commandArgs": [checkout.join("apps/server/scripts/dev-replay-agent.ts")],
                },
            },
        },
    })
}

/// The Replay agent behind `fixtures/hold-replay-agent.mjs`, whose turns hold still where their
/// prompt says until the client cancels them: the same scenarios, under the same instance.
pub fn holding_settings(node: &Path, checkout: &Path) -> Value {
    let mut settings = settings(node, checkout);
    settings["providerInstances"]["devReplay"]["config"]["commandArgs"] = json!([
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/hold-replay-agent.mjs"),
        checkout.join("apps/server/scripts/dev-replay-agent.ts"),
    ]);
    settings
}

/// A turn of the holding agent that plays until its plan and waits there for a Stop or a steer.
pub const HOLD_AFTER_PLAN: &str = "[hold after the plan]";
/// A turn of the holding agent that waits for a Stop or a steer before its first frame.
pub const HOLD_FROM_START: &str = "[hold from the start]";

/// The message with `hold` added to its text.
pub fn held(mut message: Value, hold: &str) -> Value {
    let text = format!("{} {hold}", message["text"].as_str().unwrap_or_default());
    message["text"] = json!(text);
    message
}

pub fn create_thread(thread: &str, scenario: &str) -> Value {
    json!({
        "type": "thread.create",
        "commandId": format!("s-{thread}"),
        "threadId": thread,
        "projectId": "p-main",
        "title": format!("Thread {thread}"),
        "createdBy": "user",
        "creationSource": "web",
        "modelSelection": { "instanceId": "devReplay", "model": scenario },
        // The approval scenario asks only when approvals are required.
        "runtimeMode": if scenario == "approval" { "approval-required" } else { "full-access" },
        "interactionMode": "default",
        "branch": null,
        "worktreePath": null,
    })
}

pub fn message(thread: &str, index: usize) -> Value {
    json!({
        "type": "message.dispatch",
        "commandId": format!("s-{thread}-m{index}"),
        "threadId": thread,
        "messageId": format!("m-{thread}-{index}"),
        "text": format!("Message {index} to {thread}"),
        "attachments": [],
        "createdBy": "user",
        "creationSource": "web",
        "dispatchMode": { "type": "start_immediately" },
        "deliveryIntent": "auto",
    })
}

/// Waits until none of the thread's runs is under way, or one waits on the user.
pub async fn settle(db: &Path, thread: &str, runs: usize) {
    let started = Instant::now();
    loop {
        let (count, busy): (i64, i64) = Connection::open_with_flags(
            db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .and_then(|connection| {
            connection.query_row(
                "SELECT COUNT(*), COALESCE(SUM(status IN ('preparing', 'queued', 'starting', 'running')), 0) \
                 * NOT EXISTS (SELECT 1 FROM orchestration_v2_projection_runtime_requests \
                   WHERE thread_id = ?1 AND resolved_at IS NULL) \
                 FROM orchestration_v2_projection_runs WHERE thread_id = ?1",
                [thread],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        })
        .unwrap_or((0, 1));
        if count as usize >= runs && busy == 0 {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(300),
            "{thread} did not settle: {count} runs, {busy} busy"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// Waits until none of `thread`'s effects is pending or running, such as the checkpoint capture
/// a turn's end dispatches after its run settled, so the next command's sequence does not
/// depend on which of the two came first.
pub async fn effects_done(db: &Path, thread: &str) {
    let started = Instant::now();
    loop {
        let busy: i64 = Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .and_then(|connection| {
                connection.query_row(
                    "SELECT COUNT(*) FROM orchestration_v2_effect_outbox \
                     WHERE thread_id = ?1 AND status IN ('pending', 'running')",
                    [thread],
                    |row| row.get(0),
                )
            })
            .unwrap_or(1);
        if busy == 0 {
            return;
        }
        assert!(
            started.elapsed() < Duration::from_secs(300),
            "{thread}'s effects did not finish"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}
