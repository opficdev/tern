//! Scheduled tasks: prompts the server sends to a project on a schedule.
//!
//! Ported from `upstream/packages/contracts/src/scheduledTask.ts`. Webhook
//! schedules decode, so the list shows them, but tern does not edit them.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

use crate::ids::{ProjectId, ScheduledTaskId, ThreadId};
use crate::shell::ModelSelection;

/// Streams [`ScheduledTaskList`]s, the whole list each time it changes.
pub const SUBSCRIBE_SCHEDULED_TASKS: &str = "scheduledTasks.subscribe";

/// Takes an [`UpsertScheduledTask`] and returns a [`ScheduledTaskResult`].
pub const UPSERT_SCHEDULED_TASK: &str = "scheduledTasks.upsert";

/// Takes a [`SetScheduledTaskEnabled`] and returns a [`ScheduledTaskResult`].
pub const SET_SCHEDULED_TASK_ENABLED: &str = "scheduledTasks.setEnabled";

/// Takes a [`ScheduledTaskRef`].
pub const DELETE_SCHEDULED_TASK: &str = "scheduledTasks.delete";

/// Takes a [`ScheduledTaskRef`] and returns a [`ScheduledTaskResult`].
pub const RUN_SCHEDULED_TASK_NOW: &str = "scheduledTasks.runNow";

/// The shortest interval the server accepts on save.
pub const MIN_INTERVAL_MS: u64 = 60_000;

/// When a task runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Schedule {
    /// Every `every_ms`, counted from the last run.
    #[serde(rename_all = "camelCase")]
    Interval { every_ms: u64 },
    /// At a time of day in the server's time zone, on some weekdays or every
    /// day.
    #[serde(rename_all = "camelCase")]
    FixedTime {
        /// `HH:MM`, the hour maybe unpadded.
        time_of_day: String,
        /// 0 is Sunday. Every day when absent or empty.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        weekdays: Option<Vec<u8>>,
    },
    /// Once, at an ISO 8601 time with an offset.
    #[serde(rename_all = "camelCase")]
    Once { run_at: String },
    /// On each request to the task's webhook URL.
    Webhook,
    /// A schedule a newer server added.
    #[serde(other)]
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Never,
    Running,
    Succeeded,
    Failed,
    #[serde(other)]
    Unknown,
}

/// Where a task's runs go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadMode {
    /// Each run starts a thread.
    NewThread,
    /// Every run goes to one thread and continues its conversation.
    Continue,
    /// Every run goes to one thread, each in a fresh session.
    FreshSession,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTask {
    pub id: ScheduledTaskId,
    pub title: String,
    pub prompt: String,
    pub enabled: bool,
    pub schedule: Schedule,
    pub project_id: ProjectId,
    /// The thread every run goes to, once one is bound.
    #[serde(default)]
    pub thread_id: Option<ThreadId>,
    /// Absent from servers before thread modes.
    #[serde(default)]
    pub thread_mode: Option<ThreadMode>,
    /// Kept whole, so an edit sends it back as it was.
    pub workspace_strategy: Value,
    pub model_selection: ModelSelection,
    pub runtime_mode: String,
    pub interaction_mode: String,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default)]
    pub next_run_at: Option<String>,
    #[serde(default)]
    pub last_run_at: Option<String>,
    pub last_run_status: RunStatus,
    #[serde(default)]
    pub last_run_error: Option<String>,
    #[serde(default)]
    pub run_count: u64,
    /// Why the task cannot run whatever `enabled` says.
    #[serde(default)]
    pub blocked_by_policy: Option<String>,
}

impl ScheduledTask {
    /// Where its runs go. Servers before thread modes continue a bound
    /// thread's conversation.
    pub fn thread_mode(&self) -> ThreadMode {
        self.thread_mode.unwrap_or(if self.thread_id.is_none() {
            ThreadMode::NewThread
        } else {
            ThreadMode::Continue
        })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledTaskList {
    /// Tasks tern cannot read are left out, so one does not cost the rest.
    #[serde(deserialize_with = "readable_tasks")]
    pub tasks: Vec<ScheduledTask>,
    /// The server's IANA zone, which fixed-time schedules run in. Absent
    /// from older servers.
    #[serde(default)]
    pub time_zone: Option<String>,
}

fn readable_tasks<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<ScheduledTask>, D::Error> {
    let values = Vec::<Value>::deserialize(deserializer)?;
    Ok(values
        .into_iter()
        .filter_map(|value| serde_json::from_value(value).ok())
        .collect())
}

/// Creates a task, or replaces the one `id` names.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UpsertScheduledTask {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<ScheduledTaskId>,
    /// Fails the save if the task was deleted since the form opened.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub require_existing: Option<bool>,
    pub title: String,
    pub prompt: String,
    pub enabled: bool,
    pub schedule: Schedule,
    pub project_id: ProjectId,
    pub workspace_strategy: Value,
    pub model_selection: ModelSelection,
    pub runtime_mode: String,
    pub interaction_mode: String,
    pub creation_source: &'static str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SetScheduledTaskEnabled {
    pub id: ScheduledTaskId,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScheduledTaskRef {
    pub id: ScheduledTaskId,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct ScheduledTaskResult {
    pub task: ScheduledTask,
}
