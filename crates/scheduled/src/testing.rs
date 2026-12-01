//! Fakes of a server's scheduled tasks, for tests and examples that run
//! without a server. Behind the `testing` feature.

use jiff::{Timestamp, ToSpan as _};
use serde_json::{Value, json};
use tern_protocol::scheduled_task::ScheduledTaskList;

/// The project the fake tasks run in.
pub const PROJECT: &str = "project-1";

/// A server's tasks around `now`, one of each schedule: a fixed time on
/// weekdays whose last run succeeded, an interval whose last run failed, a
/// paused one-time run, and a webhook that never ran. The server runs fixed
/// times in Seoul.
pub fn task_list(now: Timestamp) -> ScheduledTaskList {
    let iso = |hours: i64| (now + hours.hours()).to_string();
    let tasks = vec![
        task(
            "task-1",
            "Nightly checks",
            json!({
                "schedule": {"type": "fixed_time", "timeOfDay": "2:00", "weekdays": [1, 2, 3, 4, 5]},
                "nextRunAt": iso(9),
                "lastRunAt": iso(-15),
                "lastRunStatus": "succeeded",
                "runCount": 12,
            }),
        ),
        task(
            "task-2",
            "Dependency updates",
            json!({
                "schedule": {"type": "interval", "everyMs": 21_600_000},
                "nextRunAt": iso(4),
                "lastRunAt": iso(-2),
                "lastRunStatus": "failed",
                "lastRunError": "The provider is not signed in.",
                "runCount": 3,
            }),
        ),
        task(
            "task-3",
            "Release notes",
            json!({
                "enabled": false,
                "schedule": {"type": "once", "runAt": iso(72)},
            }),
        ),
        task(
            "task-4",
            "Deploy hook",
            json!({"schedule": {"type": "webhook"}}),
        ),
    ];
    serde_json::from_value(json!({"tasks": tasks, "timeZone": "Asia/Seoul"}))
        .expect("the fake tasks read as a list")
}

/// A task in [`PROJECT`] that runs every hour, with `extra` over it.
fn task(id: &str, title: &str, extra: Value) -> Value {
    let mut value = json!({
        "id": id, "title": title, "prompt": "Check the project and report.", "enabled": true,
        "schedule": {"type": "interval", "everyMs": 3_600_000},
        "projectId": PROJECT, "threadId": null,
        "workspaceStrategy": {"type": "root"},
        "modelSelection": {"instanceId": "codex", "model": "gpt-5"},
        "runtimeMode": "full-access", "interactionMode": "default",
        "createdBy": "user", "creationSource": "web",
        "createdAt": "2026-11-01T00:00:00.000Z", "updatedAt": "2026-11-01T00:00:00.000Z",
        "nextRunAt": null, "lastRunAt": null, "lastRunStatus": "never",
        "lastRunError": null, "runCount": 0,
    });
    if let (Some(value), Some(extra)) = (value.as_object_mut(), extra.as_object()) {
        value.extend(extra.clone());
    }
    value
}
