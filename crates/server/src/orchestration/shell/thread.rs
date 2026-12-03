//! A shell row turned into the thread shell upstream sends: `shellThreadStateFromRow`,
//! `visibleItemCountForShell` and `shellFromState` in `orchestration-v2/ProjectionStore.ts`.
//!
//! Rust ports what an idle or settled thread needs, and a row that needs more is refused
//! (`Unported`): a pending runtime request or waiting card, pending background work from turn
//! items or a provider thread, and the rarely set thread fields `issues`, `linkOrigin`,
//! `delegatedFrom` and `workflowRun`. Values Rust sends are checked as the schemas check them;
//! fields a shell leaves out are trusted as upstream's own encoder wrote them under the pinned
//! ledger.

use std::collections::{HashMap, HashSet};

use jiff::Timestamp;
use serde_json::{Map, Value, json};

use super::rows::{Cell, ThreadRow};
use super::schemas::{
    FORKED_FROM, LAST_TITLE_REGENERATION, LIMIT_RECOVERY, LINEAGE, LINKED_PULL_REQUEST,
    MODEL_SELECTION, PROVIDER_GOAL, PULL_REQUEST_LINK, TITLE_REGENERATION, TOOL_OVERRIDES, opens,
    tags,
};
use crate::orchestration::schema::{Kind, TRIMMED, encode};

/// Why a row is not answered in Rust.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unported {
    /// A value the schema would refuse, or text serde would print otherwise.
    Invalid,
    /// A shell field Rust does not port yet.
    Field(&'static str),
}

type Read<T> = Result<T, Unported>;

/// A run of a fork's source thread (`ShellRun`).
#[derive(Debug, Clone)]
pub struct Run {
    pub ordinal: i64,
    pub rolled_back_at: Option<Timestamp>,
}

/// A provider thread, as much of it as the shell reads.
#[derive(Debug, Clone)]
pub struct ProviderThread {
    pub id: String,
    pub provider_instance_id: Value,
    pub app_thread_id: Option<String>,
    pub owner_node_id: Option<String>,
    pub created_at: Timestamp,
    pub goal: Value,
    pub has_background_tasks: bool,
}

impl ProviderThread {
    /// Reads `OrchestrationV2ProviderThreadJson`, keyed by the row's thread id or the payload's.
    pub fn read(thread_id: &str, payload: &str) -> Read<(String, Self)> {
        let value = exact_json(payload)?;
        let object = value.as_object().ok_or(Unported::Invalid)?;
        let get = |key| object.get(key).ok_or(Unported::Invalid);
        let nullable_id = |key| match get(key)? {
            Value::Null => Ok(None),
            id => Ok(Some(string(encode(&TRIMMED, id))?)),
        };
        let app_thread_id = nullable_id("appThreadId")?;
        let thread = Self {
            id: string(encode(&TRIMMED, get("id")?))?,
            provider_instance_id: valid(encode(&Kind::Slug, get("providerInstanceId")?))?,
            owner_node_id: nullable_id("ownerNodeId")?,
            created_at: time(get("createdAt")?)?,
            goal: match object.get("goal") {
                None | Some(Value::Null) => Value::Null,
                Some(goal) => valid(encode(&PROVIDER_GOAL, goal))?,
            },
            has_background_tasks: match object.get("pendingBackgroundTasks") {
                None => false,
                Some(Value::Array(tasks)) => !tasks.is_empty(),
                Some(_) => return Err(Unported::Invalid),
            },
            app_thread_id,
        };
        let key = if thread_id.is_empty() {
            thread.app_thread_id.clone().ok_or(Unported::Invalid)?
        } else {
            thread_id.to_owned()
        };
        Ok((key, thread))
    }
}

/// What the reads beside the thread rows found, by thread.
#[derive(Debug, Default)]
pub struct Context {
    pub runs: HashMap<String, HashMap<String, Run>>,
    pub run_item_counts: HashMap<String, Vec<(String, i64)>>,
    pub item_counts: HashMap<String, (i64, i64)>,
    pub provider_threads: HashMap<String, Vec<ProviderThread>>,
    /// Threads with a row in `selectShellPendingTurnItemRows`.
    pub pending: HashSet<String>,
}

/// `ShellThreadState`: the shell's fields in order, with `visibleItemCount` still to come, and
/// what `visibleItemCountForShell` reads.
#[derive(Debug, Clone)]
pub struct State {
    pub id: String,
    pub archived: bool,
    before_visible: Map<String, Value>,
    after_visible: Map<String, Value>,
    item_count: i64,
    runless_item_count: i64,
    created_at: Timestamp,
    v1_import: bool,
    /// `inheritedRunFork`: the source thread and run of a run fork that is not a side chat.
    run_fork: Option<(String, String)>,
    runs: HashMap<String, Run>,
    inherited_run_ids: Option<HashSet<String>>,
    item_count_by_run: Vec<(String, i64)>,
}

/// The stored text as a value, when serde writes it back to the same text: then every number
/// and string copied from it prints as `JSON.stringify` printed it.
pub fn exact_json(text: &str) -> Read<Value> {
    let value: Value = serde_json::from_str(text).map_err(|_| Unported::Invalid)?;
    if serde_json::to_string(&value).ok().as_deref() != Some(text) {
        return Err(Unported::Invalid);
    }
    Ok(value)
}

fn valid(value: Option<Value>) -> Read<Value> {
    value.ok_or(Unported::Invalid)
}

fn string(value: Option<Value>) -> Read<String> {
    match value {
        Some(Value::String(text)) => Ok(text),
        _ => Err(Unported::Invalid),
    }
}

/// A time a schema reads with `DateTimeUtcFromString` and writes with `toISOString`. Only text
/// already in that form passes, so it goes out unchanged.
fn time(value: &Value) -> Read<Timestamp> {
    let text = value.as_str().ok_or(Unported::Invalid)?;
    let time: Timestamp = text.parse().map_err(|_| Unported::Invalid)?;
    (iso(time) == text).then_some(time).ok_or(Unported::Invalid)
}

pub fn iso(time: Timestamp) -> String {
    time.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// A column upstream reads with `DateTime.makeUnsafe`, or `null`.
fn column_time(cell: &Cell) -> Read<Value> {
    match cell {
        Cell::Null => Ok(Value::Null),
        Cell::Text(text) => {
            let value = Value::String(text.clone());
            time(&value)?;
            Ok(value)
        }
        _ => Err(Unported::Invalid),
    }
}

fn column_text(cell: &Cell) -> Read<Option<&str>> {
    cell.text().ok_or(Unported::Invalid)
}

/// `OrchestrationV2ProviderFailure`, as much as `threadErrorSummary` reads.
#[derive(Debug, Clone, PartialEq)]
struct Failure {
    class: Value,
    message: String,
    code: Value,
    reset_at: Value,
}

/// The `failure` of a stored error item, `None` for another item type.
fn failure(payload: &str) -> Read<Option<Failure>> {
    let item = exact_json(payload)?;
    let item = item.as_object().ok_or(Unported::Invalid)?;
    if item.get("type").and_then(Value::as_str) != Some("error") {
        return Ok(None);
    }
    let failure = item
        .get("failure")
        .and_then(Value::as_object)
        .ok_or(Unported::Invalid)?;
    let get = |key| failure.get(key).ok_or(Unported::Invalid);
    Ok(Some(Failure {
        class: valid(encode(
            &Kind::Literal(&[
                "usage_limit",
                "provider_error",
                "transport_error",
                "permission_error",
                "validation_error",
                "unknown",
            ]),
            get("class")?,
        ))?,
        message: string(encode(&Kind::Trimmed { max: Some(4096) }, get("message")?))?,
        code: match get("code")? {
            Value::Null => Value::Null,
            code => valid(encode(&Kind::Trimmed { max: Some(128) }, code))?,
        },
        reset_at: match failure.get("resetAt") {
            None | Some(Value::Null) => Value::Null,
            Some(Value::String(text)) => Value::String(text.clone()),
            Some(_) => return Err(Unported::Invalid),
        },
    }))
}

/// `threadErrorSummary` (`packages/shared/src/orchestrationV2ThreadError.ts`): `lastError`,
/// `lastErrorClass`, `lastErrorCode`, `usageLimitResetAt`.
fn error_summary(failure: Option<&Failure>, session_error: Option<&str>) -> [Value; 4] {
    let current = match session_error {
        Some(error) if Some(error) != failure.map(|failure| failure.message.as_str()) => None,
        _ => failure,
    };
    let reset_at = current
        .filter(|failure| failure.class == "usage_limit")
        .map_or(Value::Null, |failure| failure.reset_at.clone());
    let last_error = session_error
        .map(str::to_owned)
        .or_else(|| failure.map(|failure| failure.message.clone()))
        .map_or(Value::Null, Value::String);
    [
        last_error,
        current.map_or(Value::Null, |failure| failure.class.clone()),
        current.map_or(Value::Null, |failure| failure.code.clone()),
        reset_at,
    ]
}

/// `shellStatusFromStoredRunStatus`.
fn shell_status(status: Option<&str>) -> &str {
    match status {
        None => "idle",
        Some(
            status @ ("preparing" | "queued" | "starting" | "running" | "waiting" | "completed"
            | "interrupted" | "failed" | "cancelled" | "rolled_back"),
        ) => status,
        Some(_) => "failed",
    }
}

/// `pullRequestWatchTasks` (`packages/shared/src/orchestrationV2PendingBackgroundWork.ts`).
fn pull_request_watch_tasks(pull_requests: &[Value]) -> Read<Vec<Value>> {
    let mut tasks = Vec::new();
    for link in pull_requests {
        let Some(watch) = link.get("watch") else {
            continue;
        };
        if link["source"] == "stack-dismissed" {
            continue;
        }
        let (host, repository) = (
            link["host"].as_str().ok_or(Unported::Invalid)?,
            link["repository"].as_str().ok_or(Unported::Invalid)?,
        );
        // JavaScript lowers some non-ASCII letters otherwise than Rust does.
        if !host.is_ascii() || !repository.is_ascii() {
            return Err(Unported::Invalid);
        }
        let number = &link["number"];
        let mut task = Map::new();
        task.insert(
            "taskId".to_owned(),
            json!(format!(
                "pull-request-watch:{}/{}#{number}",
                host.to_ascii_lowercase(),
                repository.to_ascii_lowercase()
            )),
        );
        task.insert(
            "description".to_owned(),
            json!(format!("Watching pull request #{number}")),
        );
        let holds_nothing = watch.get("checksPending") == Some(&Value::Bool(false))
            && watch.get("until").and_then(Value::as_str) != Some("merged")
            && link["snapshot"].get("state").and_then(Value::as_str) != Some("merged");
        // `OrchestrationV2PendingBackgroundTask` writes `awaited` before `kind`.
        if !holds_nothing {
            task.insert("awaited".to_owned(), Value::Bool(true));
        }
        task.insert("kind".to_owned(), json!("monitor"));
        tasks.push(Value::Object(task));
    }
    Ok(tasks)
}

/// `providerInstanceHistoryForShell`.
fn provider_instance_history(thread_id: &str, threads: &[ProviderThread]) -> Read<Vec<Value>> {
    let mut own: Vec<&ProviderThread> = threads
        .iter()
        .filter(|thread| {
            thread.app_thread_id.as_deref() == Some(thread_id) && thread.owner_node_id.is_none()
        })
        .collect();
    own.sort_by(|left, right| {
        left.created_at
            .as_millisecond()
            .cmp(&right.created_at.as_millisecond())
            .then_with(|| left.id.cmp(&right.id))
    });
    // Ties fall to `localeCompare`, whose order Rust does not port; it matters only when the
    // tied threads ran different instances.
    for pair in own.windows(2) {
        if pair[0].created_at.as_millisecond() == pair[1].created_at.as_millisecond()
            && pair[0].provider_instance_id != pair[1].provider_instance_id
        {
            return Err(Unported::Field("providerInstanceHistory"));
        }
    }
    let mut history: Vec<Value> = Vec::new();
    for thread in own {
        if !history.contains(&thread.provider_instance_id) {
            history.push(thread.provider_instance_id.clone());
        }
    }
    Ok(history)
}

/// `shellThreadStateFromRow`.
pub fn state(row: &ThreadRow, context: &Context) -> Read<State> {
    for (pending, field) in [
        (&row.pending_request_payload_json, "pendingRuntimeRequest"),
        (
            &row.pending_secret_request_payload_json,
            "pendingRuntimeRequest",
        ),
        (
            &row.pending_link_request_payload_json,
            "pendingRuntimeRequest",
        ),
    ] {
        if *pending != Cell::Null {
            return Err(Unported::Field(field));
        }
    }
    if context.pending.contains(&row.thread_id) {
        return Err(Unported::Field("pendingBackgroundTasks"));
    }

    let payload = exact_json(&row.payload_json)?;
    let thread = payload.as_object().ok_or(Unported::Invalid)?;
    let get = |key| thread.get(key).ok_or(Unported::Invalid);
    let field = |key, kind: &Kind| valid(encode(kind, get(key)?));
    let nullable = |key, kind: &Kind| match get(key)? {
        Value::Null => Ok(Value::Null),
        value => valid(encode(kind, value)),
    };
    // `Schema.optional(Schema.NullOr(…))` read with `?? null`, and the decoding defaults of
    // `settledOverride`, `settledAt` and `lastVisitedAt`.
    let or_null = |key, kind: &Kind| match thread.get(key) {
        None | Some(Value::Null) => Ok(Value::Null),
        Some(value) => valid(encode(kind, value)),
    };
    for key in ["issues", "linkOrigin", "delegatedFrom", "workflowRun"] {
        match (key, thread.get(key)) {
            (_, None) | ("issues", Some(Value::Array(_))) => {}
            (key, Some(_)) => return Err(Unported::Field(key)),
        }
    }
    if thread
        .get("issues")
        .and_then(Value::as_array)
        .is_some_and(|issues| !issues.is_empty())
    {
        return Err(Unported::Field("issues"));
    }

    let id = string(encode(&TRIMMED, get("id")?))?;
    let lineage = field("lineage", &LINEAGE)?;
    let forked_from = nullable("forkedFrom", &FORKED_FROM)?;
    let created_at = time(get("createdAt")?)?;
    let updated_at = time(get("updatedAt")?)?;
    let archived_at = nullable("archivedAt", &Kind::DateTime)?;
    let history_origin = match thread.get("historyOrigin") {
        None => None,
        Some(origin) => Some(valid(encode(
            &Kind::Literal(&["native", "v1_import"]),
            origin,
        ))?),
    };
    let active_provider_thread_id = nullable("activeProviderThreadId", &TRIMMED)?;
    let pull_requests = match thread.get("pullRequests") {
        None => None,
        Some(links) => Some(valid(encode(&Kind::Array(&PULL_REQUEST_LINK), links))?),
    };
    let linked_pull_request = match thread.get("linkedPullRequest") {
        None => None,
        Some(Value::Null) => Some(Value::Null),
        Some(link) => Some(valid(encode(&LINKED_PULL_REQUEST, link))?),
    };
    let branch_pull_request = match thread.get("branchPullRequest") {
        None => None,
        Some(Value::Null) => Some(Value::Null),
        Some(link) => Some(valid(encode(&LINKED_PULL_REQUEST, link))?),
    };
    let pending_guest_messages = match thread.get("guestShare") {
        None | Some(Value::Null) => 0,
        Some(share) => share
            .get("messages")
            .and_then(Value::as_array)
            .ok_or(Unported::Invalid)?
            .iter()
            .filter(|message| message.get("status") == Some(&json!("pending")))
            .count(),
    };

    // The latest run, or the failed run that blocks the queue on a usage limit.
    let session_error = column_text(&row.last_error)?;
    let mut terminal_failure = match column_text(&row.terminal_failure_payload_json)? {
        None => None,
        Some(payload) => failure(payload)?,
    };
    let mut latest_run_id = column_text(&row.latest_run_id)?.map(str::to_owned);
    let mut latest_run_status = shell_status(column_text(&row.latest_run_status)?).to_owned();
    let mut latest_run_requested_at = column_time(&row.latest_run_requested_at)?;
    let mut latest_run_started_at = column_time(&row.latest_run_started_at)?;
    let mut latest_run_completed_at = column_time(&row.latest_run_completed_at)?;
    let mut latest_run_stop_requested = row.latest_run_stop_requested.is_one();
    let mut latest_run_background_wake = row.latest_run_background_wake.is_one();
    if let (Some(blocking_run_id), Some(payload)) = (
        column_text(&row.blocking_run_id)?,
        column_text(&row.blocking_failure_payload_json)?,
    ) {
        // Upstream reads this one leniently: an unreadable item blocks nothing.
        let blocking = failure(payload).ok().flatten();
        let [_, class, _, _] = error_summary(blocking.as_ref(), session_error);
        if class == "usage_limit" && blocking.is_some() {
            terminal_failure = blocking;
            latest_run_id = Some(blocking_run_id.to_owned());
            latest_run_stop_requested = row.blocking_run_stop_requested.is_one();
            latest_run_background_wake = row.blocking_run_background_wake.is_one();
            "failed".clone_into(&mut latest_run_status);
            latest_run_requested_at = column_time(&row.blocking_run_requested_at)?;
            latest_run_started_at = column_time(&row.blocking_run_started_at)?;
            latest_run_completed_at = column_time(&row.blocking_run_completed_at)?;
        }
    }
    let [
        last_error,
        last_error_class,
        last_error_code,
        usage_limit_reset_at,
    ] = error_summary(terminal_failure.as_ref(), session_error);

    let provider_threads = context
        .provider_threads
        .get(&id)
        .map(Vec::as_slice)
        .unwrap_or_default();
    let has_active_run = row.active_run_id != Cell::Null;
    let latest_run = latest_run_id
        .as_ref()
        .filter(|_| latest_run_status != "idle");
    // `derivePendingBackgroundWork`, given no pending turn items.
    let pending_background_tasks = if has_active_run {
        Vec::new()
    } else {
        let links = thread
            .get("pullRequests")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default();
        match latest_run {
            None => pull_request_watch_tasks(links)?,
            Some(_)
                if !matches!(
                    latest_run_status.as_str(),
                    "cancelled" | "completed" | "failed" | "interrupted" | "waiting"
                ) =>
            {
                Vec::new()
            }
            Some(_) => {
                let active = active_provider_thread_id.as_str();
                if provider_threads
                    .iter()
                    .filter(|thread| active.is_none_or(|active| thread.id == active))
                    .any(|thread| thread.has_background_tasks)
                {
                    return Err(Unported::Field("pendingBackgroundTasks"));
                }
                pull_request_watch_tasks(links)?
            }
        }
    };
    let history = provider_instance_history(&id, provider_threads)?;
    let goal = match &active_provider_thread_id {
        Value::String(active) => provider_threads
            .iter()
            .find(|thread| thread.id == *active)
            .map_or(Value::Null, |thread| thread.goal.clone()),
        _ => Value::Null,
    };
    let (item_count, runless_item_count) =
        context.item_counts.get(&id).copied().unwrap_or_default();

    let mut before = Map::new();
    let mut put = |key: &str, value: Value| {
        before.insert(key.to_owned(), value);
    };
    put(
        "createdBy",
        field("createdBy", &Kind::Literal(&["user", "agent", "system"]))?,
    );
    put(
        "creationSource",
        field(
            "creationSource",
            &Kind::Literal(&["web", "mobile", "mcp", "provider", "server"]),
        )?,
    );
    put("id", Value::String(id.clone()));
    put("projectId", field("projectId", &TRIMMED)?);
    put("title", field("title", &TRIMMED)?);
    put(
        "providerInstanceId",
        field("providerInstanceId", &Kind::Slug)?,
    );
    put("modelSelection", field("modelSelection", &MODEL_SELECTION)?);
    put(
        "runtimeMode",
        field(
            "runtimeMode",
            &Kind::Literal(&[
                "approval-required",
                "auto-accept-edits",
                "auto",
                "full-access",
            ]),
        )?,
    );
    put(
        "interactionMode",
        field("interactionMode", &Kind::Literal(&["default", "plan"]))?,
    );
    put("branch", nullable("branch", &Kind::GitRef)?);
    put("worktreePath", nullable("worktreePath", &TRIMMED)?);
    if let Some(link) = linked_pull_request {
        put("linkedPullRequest", link);
    }
    // `threadPullRequestsOf`: an older single link stands in for the list.
    let links = match (pull_requests, thread.get("linkedPullRequest")) {
        (Some(links), _) => links,
        (None, None | Some(Value::Null)) => json!([]),
        (None, Some(_)) => return Err(Unported::Field("pullRequests")),
    };
    put("pullRequests", links);
    if let Some(link) = branch_pull_request {
        put("branchPullRequest", link);
    }
    if thread.contains_key("issues") {
        put("issues", json!([]));
    }
    put("lineage", lineage.clone());
    put("forkedFrom", forked_from.clone());
    put("activeProviderThreadId", active_provider_thread_id.clone());
    if let Some(origin) = &history_origin {
        put("historyOrigin", origin.clone());
    }
    put(
        "latestRunId",
        latest_run_id.map_or(Value::Null, Value::String),
    );
    put("latestRunRequestedAt", latest_run_requested_at);
    put("latestRunStartedAt", latest_run_started_at);
    put("latestRunCompletedAt", latest_run_completed_at);
    put(
        "latestRunStopRequested",
        Value::Bool(latest_run_stop_requested),
    );
    put(
        "latestRunBackgroundWake",
        Value::Bool(latest_run_background_wake),
    );
    put(
        "activeRunId",
        column_text(&row.active_run_id)?.map_or(Value::Null, |id| json!(id)),
    );
    let activity_status = match column_text(&row.activity_run_status)? {
        Some(status @ ("preparing" | "starting" | "running" | "waiting")) => json!(status),
        _ => Value::Null,
    };
    put(
        "activityRunStartedAt",
        column_time(&row.activity_run_started_at)?,
    );
    put("activityRunStatus", activity_status);
    put("blockedOnThreadWait", Value::Bool(false));
    put("status", Value::String(latest_run_status));
    put("lastError", last_error);
    put("lastErrorClass", last_error_class);
    put("lastErrorCode", last_error_code);
    put("usageLimitResetAt", usage_limit_reset_at);
    put("pendingRuntimeRequest", Value::Null);
    put("pendingGuestMessageCount", json!(pending_guest_messages));
    put("latestVisibleMessage", Value::Null);
    put(
        "latestUserMessageAt",
        column_time(&row.latest_user_message_at)?,
    );
    put(
        "latestUserAuthoredMessageAt",
        column_time(&row.latest_user_authored_message_at)?,
    );
    put(
        "hasActionableProposedPlan",
        Value::Bool(row.has_actionable_proposed_plan.is_one()),
    );
    put(
        "pendingBackgroundTasks",
        Value::Array(pending_background_tasks),
    );
    put("providerInstanceHistory", Value::Array(history));
    put("goal", goal);
    put(
        "itemCount",
        valid(encode(&Kind::Int { min: Some(0) }, &json!(item_count)))?,
    );

    let mut after = Map::new();
    let mut put = |key: &str, value: Value| {
        after.insert(key.to_owned(), value);
    };
    put("createdAt", Value::String(iso(created_at)));
    put("updatedAt", Value::String(iso(updated_at)));
    put("archivedAt", archived_at.clone());
    put(
        "settledOverride",
        or_null("settledOverride", &Kind::Literal(&["settled", "active"]))?,
    );
    put("settledAt", or_null("settledAt", &Kind::DateTime)?);
    put("unsettledAt", or_null("unsettledAt", &Kind::DateTime)?);
    put("snoozedUntil", or_null("snoozedUntil", &Kind::DateTime)?);
    put("snoozedAt", or_null("snoozedAt", &Kind::DateTime)?);
    put("limitRecovery", or_null("limitRecovery", &LIMIT_RECOVERY)?);
    put("pinnedAt", or_null("pinnedAt", &Kind::DateTime)?);
    put(
        "autoSettleDisabledAt",
        or_null("autoSettleDisabledAt", &Kind::DateTime)?,
    );
    put("pinOrderKey", or_null("pinOrderKey", &TRIMMED)?);
    if thread.contains_key("activeOrderKey") {
        put("activeOrderKey", or_null("activeOrderKey", &TRIMMED)?);
    }
    if let Some(stored) = thread.get("tags") {
        let tags = tags(stored);
        if !tags.is_empty() {
            put("tags", Value::Array(tags));
        }
    }
    if let Some(overrides) = thread.get("toolOverrides") {
        put("toolOverrides", valid(encode(&TOOL_OVERRIDES, overrides))?);
    }
    put("lastVisitedAt", or_null("lastVisitedAt", &Kind::DateTime)?);
    put("opens", thread.get("opens").map_or(Value::Null, opens));
    put(
        "titleRegeneration",
        or_null("titleRegeneration", &TITLE_REGENERATION)?,
    );
    put(
        "lastTitleRegeneration",
        or_null("lastTitleRegeneration", &LAST_TITLE_REGENERATION)?,
    );
    put("deletedAt", nullable("deletedAt", &Kind::DateTime)?);

    let run_fork = match (&forked_from, lineage.get("sideChat")) {
        (Value::Object(fork), side_chat)
            if fork["type"] == "run" && side_chat != Some(&json!(true)) =>
        {
            Some((
                fork["threadId"]
                    .as_str()
                    .ok_or(Unported::Invalid)?
                    .to_owned(),
                fork["runId"].as_str().ok_or(Unported::Invalid)?.to_owned(),
            ))
        }
        _ => None,
    };
    let inherited_run_ids = match column_text(&row.fork_run_ids_json)? {
        None => None,
        Some(ids) => {
            let ids = exact_json(ids)?;
            let ids = valid(encode(&Kind::Array(&TRIMMED), &ids))?;
            Some(
                ids.as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|id| id.as_str().map(str::to_owned))
                    .collect(),
            )
        }
    };

    Ok(State {
        archived: archived_at != Value::Null,
        before_visible: before,
        after_visible: after,
        item_count,
        runless_item_count,
        created_at,
        v1_import: history_origin == Some(json!("v1_import")),
        run_fork,
        runs: context
            .runs
            .get(&row.thread_id)
            .cloned()
            .unwrap_or_default(),
        inherited_run_ids,
        item_count_by_run: context
            .run_item_counts
            .get(&row.thread_id)
            .cloned()
            .unwrap_or_default(),
        id,
    })
}

/// `itemCountThroughRun`.
fn item_count_through_run(
    source: &State,
    run_id: &str,
    fork_created_at: Timestamp,
    inherited_run_ids: Option<&HashSet<String>>,
) -> i64 {
    let Some(run_ordinal) = source.runs.get(run_id).map(|run| run.ordinal) else {
        return 0;
    };
    let mut count = if source.v1_import {
        source.runless_item_count
    } else {
        0
    };
    for (item_run_id, item_count) in &source.item_count_by_run {
        let Some(item_run) = source.runs.get(item_run_id) else {
            continue;
        };
        let kept = match inherited_run_ids {
            Some(ids) => ids.contains(item_run_id),
            // `isRolledBackBeforeFork`.
            None => !item_run
                .rolled_back_at
                .is_some_and(|rolled_back| rolled_back < fork_created_at),
        };
        if item_run.ordinal <= run_ordinal && kept {
            count += item_count;
        }
    }
    count
}

/// `visibleItemCountForShell`: a run fork shows its source's items through the fork's run, a
/// fork marker, and its own.
pub fn visible_item_count(
    id: &str,
    states: &HashMap<String, State>,
    seen: &HashSet<String>,
) -> i64 {
    let Some(state) = states.get(id) else {
        return 0;
    };
    let Some((source_id, run_id)) = &state.run_fork else {
        return state.item_count;
    };
    if seen.contains(&state.id) {
        return state.item_count;
    }
    let Some(source) = states.get(source_id) else {
        return state.item_count;
    };
    let inherited_prefix = if source.run_fork.is_some() {
        let mut seen = seen.clone();
        seen.insert(state.id.clone());
        visible_item_count(&source.id, states, &seen) - source.item_count
    } else {
        0
    };
    inherited_prefix
        + item_count_through_run(
            source,
            run_id,
            state.created_at,
            state.inherited_run_ids.as_ref(),
        )
        + 1
        + state.item_count
}

/// `shellFromState`.
pub fn shell(state: &State, visible_item_count: i64) -> Read<Value> {
    let mut shell = state.before_visible.clone();
    shell.insert(
        "visibleItemCount".to_owned(),
        valid(encode(
            &Kind::Int { min: Some(0) },
            &json!(visible_item_count),
        ))?,
    );
    shell.extend(state.after_visible.clone());
    Ok(Value::Object(shell))
}

/// The run of a fork's source, from `ShellRunRow`.
pub fn run(ordinal: i64, rolled_back_at: Option<&str>) -> Read<Run> {
    Ok(Run {
        ordinal,
        rolled_back_at: match rolled_back_at {
            None => None,
            Some(text) => Some(time(&Value::String(text.to_owned()))?),
        },
    })
}
