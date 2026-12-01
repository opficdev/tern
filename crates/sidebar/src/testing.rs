//! A fake server's projects and threads, for examples that run without a
//! server. Behind the `testing` feature.

use jiff::{Timestamp, ToSpan as _};
use serde_json::{Value, json};
use tern_core::Shell;
use tern_protocol::shell::{ProjectShell, ThreadShell};

/// Two projects and their threads around `now`, one in each state a card
/// shows: at work, waiting on an approval or an answer, finished unseen,
/// failed, pinned, quiet, snoozed and settled.
pub fn shell(now: Timestamp) -> Shell {
    let iso = |minutes: i64| (now + minutes.minutes()).to_string();
    let projects = vec![
        project("tern", "tern", "/work/tern"),
        project("prism", "prism", "/work/prism"),
    ];
    let threads = vec![
        thread(
            "working",
            "tern",
            "Port the sidebar to its own crate",
            json!({
                "status": "running",
                "branch": "chore/crates-stage-11",
                "latestRunRequestedAt": iso(-4),
                "latestRunStartedAt": iso(-3),
                "latestUserAuthoredMessageAt": iso(-4),
            }),
        ),
        thread(
            "approval",
            "tern",
            "Fix the list's scroll jump",
            json!({
                "status": "running",
                "branch": "fix/scroll-jump",
                "pendingRuntimeRequest": {"id": "request-1", "kind": "command", "createdAt": iso(-1)},
                "latestUserAuthoredMessageAt": iso(-20),
            }),
        ),
        thread(
            "done",
            "tern",
            "Review the pull request",
            json!({
                "status": "completed",
                "branch": "feat/usage-limits",
                "pullRequests": [{
                    "host": "github.com",
                    "repository": "example/tern",
                    "number": 171,
                    "url": "https://github.com/example/tern/pull/171",
                    "source": "agent",
                    "linkedAt": iso(-30),
                    "snapshot": null,
                }],
                "latestRunCompletedAt": iso(-6),
                "lastVisitedAt": iso(-40),
                "latestUserAuthoredMessageAt": iso(-45),
            }),
        ),
        thread(
            "pinned",
            "prism",
            "Write the release notes",
            json!({
                "pinnedAt": iso(-600),
                "pinOrderKey": "a0",
                "latestRunCompletedAt": iso(-150),
                "lastVisitedAt": iso(-120),
            }),
        ),
        thread(
            "failed",
            "prism",
            "Try the new model",
            json!({"status": "failed", "latestUserAuthoredMessageAt": iso(-90)}),
        ),
        thread(
            "question",
            "prism",
            "Ask which schedule to keep",
            json!({
                "status": "running",
                "pendingRuntimeRequest": {"id": "request-2", "kind": "user_input", "createdAt": iso(-2)},
                "latestUserAuthoredMessageAt": iso(-12),
            }),
        ),
        thread(
            "quiet",
            "prism",
            "Sketch the settings page",
            json!({
                "latestRunCompletedAt": iso(-3 * 24 * 60),
                "lastVisitedAt": iso(-3 * 24 * 60 + 5),
                "latestUserAuthoredMessageAt": iso(-3 * 24 * 60 - 10),
            }),
        ),
        thread(
            "snoozed",
            "tern",
            "Look at the flaky test",
            json!({"snoozedUntil": iso(18 * 60), "snoozedAt": iso(-30)}),
        ),
        thread(
            "settled",
            "tern",
            "Bump the baseline",
            json!({"settledOverride": "settled", "settledAt": iso(-24 * 60)}),
        ),
    ];
    Shell {
        projects,
        threads,
        synchronized: true,
        ..Shell::default()
    }
}

/// `base` with `extra`'s fields over it.
fn merged(mut base: Value, extra: Value) -> Value {
    if let (Value::Object(base), Value::Object(extra)) = (&mut base, extra) {
        base.extend(extra);
    }
    base
}

fn project(id: &str, title: &str, root: &str) -> ProjectShell {
    serde_json::from_value(json!({
        "id": id, "title": title, "workspaceRoot": root,
        "createdAt": "2026-11-01T00:00:00.000Z", "updatedAt": "2026-11-01T00:00:00.000Z",
    }))
    .expect("a fake project reads as the server's")
}

fn thread(id: &str, project: &str, title: &str, extra: Value) -> ThreadShell {
    serde_json::from_value(merged(
        json!({
            "id": id, "projectId": project, "title": title,
            "modelSelection": {"instanceId": "codex", "model": "gpt-5"},
            "runtimeMode": "full-access", "interactionMode": "default",
            "lineage": {"relationshipToParent": null}, "status": "idle",
            "pendingRuntimeRequest": null, "latestVisibleMessage": null,
            "createdAt": "2026-11-29T00:00:00.000Z", "updatedAt": "2026-11-29T00:00:00.000Z",
            "archivedAt": null, "deletedAt": null,
        }),
        extra,
    ))
    .expect("a fake thread reads as the server's")
}
