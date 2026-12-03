//! `orchestration.launchThread` in own mode, ported from `ws.ts` (the handler and its error
//! answer), `ThreadMessageIntake.launchThread` (claiming the first message's uploads),
//! `ThreadLaunchService` (`launch`, `prepareInBackground`) and `Orchestrator.ts`
//! (`threadCreateInitialMessage`, `dispatchPreparedRunRelease`).
//!
//! A launch commits `thread.create` with its first message, whose run waits in `preparing` with
//! a "Preparing workspace" item. The preparation then records the workspace on the thread
//! (`thread.metadata.update`, `<command id>:workspace`) and releases the run
//! (`prepared-run.release`, `<command id>:release`), which gets its checkpoint scope and starts
//! its turn. A launch the receipt already accepted answers again with `resumed`, and prepares a
//! run still waiting.
//!
//! A launch works in the project's own folder (`root`, on the branch it names or the one checked
//! out there), in a worktree another thread made (`existing_worktree`), or in a new worktree
//! (`worktree`), which the preparation makes through the bridge, with the project's setup script
//! after it (`workspace`). The scratch project's folders, task folders (a worktree that names
//! `repositories`, or of a project that tracks other folders), a thread the launch reuses, and a
//! first message with composer context are refused.
//!
//! A launch that asks for a generated title queues `thread-title.generate`, as upstream does,
//! which `titles` runs.

use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::decide::{Event, Plan, Refusal};
use super::thread::{self, iso};
use super::{Answer, Threads, commit, insert_receipt, read_receipt, records};
use crate::own::assets::claims;
use crate::own::turns::intake::{self, Create, Message, WORKSPACE_PREPARATION_INPUT};
use crate::shadow::schema::js_trim;

/// The schema's literals.
const SOURCES: &[&str] = &["web", "mobile", "mcp", "provider", "server"];
const RUNTIME_MODES: &[&str] = &[
    "approval-required",
    "auto-accept-edits",
    "auto",
    "full-access",
];
const INTERACTION_MODES: &[&str] = &["default", "plan"];

/// Where a launched thread works (`OrchestrationV2ThreadLaunchWorkspaceStrategy`).
#[derive(Debug, Clone, PartialEq)]
pub enum Strategy {
    /// The project's own folder, on `branch` or the one checked out there.
    Root { branch: Option<String> },
    /// A worktree another thread made.
    ExistingWorktree {
        worktree_path: String,
        branch: Option<String>,
    },
    /// A new worktree from `base_ref`, on `branch` or a temporary one.
    Worktree {
        base_ref: String,
        branch: Option<String>,
        start_from_origin: Option<bool>,
    },
}

impl Strategy {
    /// As the schema encodes it, which a preparing run keeps (`workspacePreparation`).
    pub fn encode(&self) -> Value {
        let mut object = Map::new();
        let branch_of = |object: &mut Map<String, Value>, branch: &Option<String>| {
            if let Some(branch) = branch {
                object.insert("branch".into(), json!(branch));
            }
        };
        match self {
            Self::Root { branch } => {
                object.insert("type".into(), json!("root"));
                branch_of(&mut object, branch);
            }
            Self::ExistingWorktree {
                worktree_path,
                branch,
            } => {
                object.insert("type".into(), json!("existing_worktree"));
                object.insert("worktreePath".into(), json!(worktree_path));
                branch_of(&mut object, branch);
            }
            Self::Worktree {
                base_ref,
                branch,
                start_from_origin,
            } => {
                object.insert("type".into(), json!("worktree"));
                object.insert("baseRef".into(), json!(base_ref));
                branch_of(&mut object, branch);
                if let Some(start) = start_from_origin {
                    object.insert("startFromOrigin".into(), json!(start));
                }
            }
        }
        Value::Object(object)
    }

    /// The branch it names.
    pub fn branch(&self) -> Option<&str> {
        match self {
            Self::Root { branch }
            | Self::ExistingWorktree { branch, .. }
            | Self::Worktree { branch, .. } => branch.as_deref(),
        }
    }
}

/// `GitRefName`: trimmed of ASCII whitespace, not blank.
fn ref_name(object: &Map<String, Value>, key: &str) -> Result<Option<String>, Undecoded> {
    match object.get(key) {
        None => Ok(None),
        Some(Value::String(text)) => {
            let trimmed = text.trim_matches(|c: char| c.is_ascii_whitespace());
            if trimmed.is_empty() {
                Err(Undecoded::Invalid)
            } else {
                Ok(Some(trimmed.to_owned()))
            }
        }
        Some(_) => Err(Undecoded::Invalid),
    }
}

/// A launch own mode applies.
#[derive(Debug, Clone, PartialEq)]
pub struct Launch {
    pub command_id: String,
    pub project_id: String,
    pub thread_id: String,
    pub strategy: Strategy,
    pub create: Create,
    pub message: Option<Message>,
}

/// Why a launch's input is not applied.
#[derive(Debug, PartialEq)]
pub enum Undecoded {
    /// The schema refuses it.
    Invalid,
    /// Own mode does not apply it yet.
    NotApplied {
        command_id: String,
        project_id: String,
        what: String,
    },
}

fn trimmed(object: &Map<String, Value>, key: &str) -> Option<String> {
    let text = js_trim(object.get(key)?.as_str()?);
    (!text.is_empty()).then(|| text.to_owned())
}

fn literal(object: &Map<String, Value>, key: &str, allowed: &[&str]) -> Option<String> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| allowed.contains(value))
        .map(str::to_owned)
}

fn optional_bool(object: &Map<String, Value>, key: &str) -> Result<Option<bool>, Undecoded> {
    match object.get(key) {
        None => Ok(None),
        Some(Value::Bool(value)) => Ok(Some(*value)),
        Some(_) => Err(Undecoded::Invalid),
    }
}

/// `OrchestrationV2ThreadLaunchWorkspaceStrategy`: `Err(None)` when the schema refuses it, else
/// what own mode does not apply.
pub(crate) fn decode_strategy(strategy: &Map<String, Value>) -> Result<Strategy, Option<String>> {
    let invalid = |_: Undecoded| None;
    Ok(match strategy.get("type").and_then(Value::as_str) {
        Some("root") => Strategy::Root {
            branch: ref_name(strategy, "branch").map_err(invalid)?,
        },
        Some("existing_worktree") => Strategy::ExistingWorktree {
            worktree_path: trimmed(strategy, "worktreePath").ok_or(None)?,
            branch: ref_name(strategy, "branch").map_err(invalid)?,
        },
        Some("worktree") => {
            let base_ref = ref_name(strategy, "baseRef")
                .map_err(invalid)?
                .ok_or(None)?;
            let start_from_origin = optional_bool(strategy, "startFromOrigin").map_err(invalid)?;
            if strategy.contains_key("repositories") {
                return Err(Some("a worktree for chosen tracked folders".to_owned()));
            }
            Strategy::Worktree {
                base_ref,
                branch: ref_name(strategy, "branch").map_err(invalid)?,
                start_from_origin,
            }
        }
        _ => return Err(None),
    })
}

/// `OrchestrationV2ThreadLaunchInput`, as `ws.ts` passes it on: created by the user.
pub fn decode(input: &Value) -> Result<Launch, Undecoded> {
    let object = input.as_object().ok_or(Undecoded::Invalid)?;
    let command_id = trimmed(object, "commandId").ok_or(Undecoded::Invalid)?;
    let project_id = trimmed(object, "projectId").ok_or(Undecoded::Invalid)?;
    let not_applied = |what: &str| Undecoded::NotApplied {
        command_id: command_id.clone(),
        project_id: project_id.clone(),
        what: what.to_owned(),
    };
    let creation_source = match object.get("creationSource") {
        None => "web".to_owned(),
        Some(_) => literal(object, "creationSource", SOURCES).ok_or(Undecoded::Invalid)?,
    };
    let thread_id = match object.get("threadId") {
        None => None,
        Some(_) => Some(trimmed(object, "threadId").ok_or(Undecoded::Invalid)?),
    };
    let reuse = optional_bool(object, "reuseExistingThread")?;
    let title = trimmed(object, "title").ok_or(Undecoded::Invalid)?;
    let generate_title = optional_bool(object, "generateTitle")?;
    let model_selection = match intake::model_selection(object.get("modelSelection")) {
        Ok(selection) => selection,
        Err(None) => return Err(Undecoded::Invalid),
        Err(Some(what)) => return Err(not_applied(&what)),
    };
    let runtime_mode = literal(object, "runtimeMode", RUNTIME_MODES).ok_or(Undecoded::Invalid)?;
    let interaction_mode =
        literal(object, "interactionMode", INTERACTION_MODES).ok_or(Undecoded::Invalid)?;
    let strategy = object
        .get("workspaceStrategy")
        .and_then(Value::as_object)
        .ok_or(Undecoded::Invalid)?;
    let strategy = match decode_strategy(strategy) {
        Ok(strategy) => strategy,
        Err(None) => return Err(Undecoded::Invalid),
        Err(Some(what)) => return Err(not_applied(&what)),
    };
    let message = match object.get("initialMessage") {
        None => None,
        Some(Value::Object(message)) => {
            let Some(Value::String(text)) = message.get("text") else {
                return Err(Undecoded::Invalid);
            };
            let Some(Value::Array(sent)) = message.get("attachments") else {
                return Err(Undecoded::Invalid);
            };
            let mut attachments = Vec::with_capacity(sent.len());
            for attachment in sent {
                match crate::own::legacy::attachment(attachment) {
                    crate::own::legacy::Decoded::Value(value) => attachments.push(value),
                    crate::own::legacy::Decoded::Refused => return Err(Undecoded::Invalid),
                    crate::own::legacy::Decoded::Unported => {
                        return Err(not_applied("an attachment with a capture source (PR 13)"));
                    }
                }
            }
            if message.contains_key("context") {
                return Err(not_applied("a first message with composer context"));
            }
            let message_id = match message.get("messageId") {
                None => None,
                Some(_) => Some(trimmed(message, "messageId").ok_or(Undecoded::Invalid)?),
            };
            Some((message_id, text.clone(), attachments))
        }
        Some(_) => return Err(Undecoded::Invalid),
    };
    if reuse == Some(true) {
        return Err(not_applied("a launch that reuses a thread"));
    }
    let Some(thread_id) = thread_id else {
        return Err(not_applied("a launch without a thread id"));
    };
    let message = match message {
        None => None,
        Some((None, ..)) => return Err(not_applied("a first message without an id")),
        Some((Some(message_id), text, attachments)) => Some(Message {
            message_id,
            text,
            attachments,
            created_by: "user".to_owned(),
            creation_source: creation_source.clone(),
            prepare: Some(strategy.encode()),
            title_seed: (generate_title == Some(true)).then(|| title.clone()),
            queue: false,
            delivery_intent: None,
            notification: None,
            restart_continuation_of: None,
            switch: None,
            fork: None,
            import: None,
            fresh_context: false,
            scheduled_task_id: None,
            explicit_queue: false,
            steer: None,
        }),
    };
    // `launchBranch` and the worktree a launch starts in; a root launch without a branch takes
    // the one checked out, read when it commits.
    let (branch, worktree_path) = match &strategy {
        Strategy::ExistingWorktree { worktree_path, .. } => (
            strategy.branch().map(|branch| json!(branch)),
            json!(worktree_path),
        ),
        _ => (strategy.branch().map(|branch| json!(branch)), Value::Null),
    };
    Ok(Launch {
        command_id,
        project_id: project_id.clone(),
        thread_id,
        strategy,
        create: Create {
            project_id,
            title,
            title_renamed: None,
            model_selection,
            runtime_mode,
            interaction_mode,
            branch: branch.unwrap_or(Value::Null),
            worktree_path,
            created_by: "user".to_owned(),
            creation_source,
        },
        message,
    })
}

/// A failed step, as `ThreadLaunchError` names it.
#[derive(Debug)]
pub(super) struct Failure {
    pub(super) operation: &'static str,
    pub(super) cause: Value,
}

impl Failure {
    pub(super) fn new(operation: &'static str, cause: impl Into<Value>) -> Self {
        Self {
            operation,
            cause: cause.into(),
        }
    }

    fn not_applied(operation: &'static str, what: &str) -> Self {
        Self::new(
            operation,
            format!("tern-server does not apply {what} in own mode yet."),
        )
    }
}

/// `OrchestrationV2ThreadLaunchError` for a failed step.
fn launch_error(launch: &Launch, failure: Failure) -> Value {
    let mut cause = json!({
        "name": "ThreadLaunchError",
        "message": format!(
            "Thread launch {} failed during {}.",
            launch.command_id, failure.operation
        ),
    });
    cause["cause"] = failure.cause;
    json!({
        "_tag": "OrchestrationV2ThreadLaunchError",
        "commandId": launch.command_id,
        "projectId": launch.project_id,
        "message": "Failed to launch thread",
        "cause": cause,
    })
}

/// What the launch's commit left.
struct Launched {
    sequence: i64,
    /// The receipt existed already.
    replayed: bool,
    /// The first message's run, when it still waits on its workspace.
    preparing_run: Option<String>,
    /// Whether the launch is prepared: its run is waiting, or it is a first launch without a
    /// message, whose workspace is still recorded.
    prepare: bool,
}

/// The project's folder, unless it is gone.
pub(crate) fn project_root(
    transaction: &Transaction<'_>,
    project_id: &str,
) -> rusqlite::Result<Option<String>> {
    transaction
        .prepare_cached(
            "SELECT workspace_root FROM projection_projects \
             WHERE project_id = ?1 AND deleted_at IS NULL",
        )?
        .query_row([project_id], |row| row.get(0))
        .optional()
}

/// `scratchFolderRoot`: the folder of the No project's threads.
pub(crate) fn is_scratch_root(state_dir: &Path, root: &str) -> bool {
    let Some(base) = state_dir.parent() else {
        return false;
    };
    let scratch = base.join("scratch");
    let resolve = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
    resolve(Path::new(root)) == resolve(&scratch)
}

/// The run the launch's message created, when it is still preparing.
fn preparing_run(
    transaction: &Transaction<'_>,
    thread_id: &str,
    message_id: &str,
) -> rusqlite::Result<Option<String>> {
    transaction
        .prepare_cached(
            "SELECT run_id FROM orchestration_v2_projection_runs WHERE thread_id = ?1 \
             AND json_extract(payload_json, '$.userMessageId') = ?2 AND status = 'preparing'",
        )?
        .query_row([thread_id, message_id], |row| row.get(0))
        .optional()
}

/// Commits an internal command (a launch's preparation, a title's completion) as upstream's
/// services dispatch it: a receipt already there answers for it; a decision upstream refuses
/// leaves a rejected receipt. `Err` carries why it was not committed.
pub(crate) fn commit_internal(
    transaction: &Transaction<'_>,
    command_id: &str,
    thread_id: &str,
    command_type: &str,
    plan: Result<Plan, Refusal>,
) -> rusqlite::Result<Result<i64, String>> {
    if let Some(receipt) = read_receipt(transaction, command_id)? {
        return Ok(match receipt.status.as_str() {
            "accepted" => Ok(receipt.result_sequence),
            _ => Err(receipt.error.unwrap_or_default()),
        });
    }
    let now = iso(Timestamp::now().as_millisecond());
    let message = match plan {
        Ok(plan) if plan.events.is_empty() && plan.effects.is_empty() => {
            let sequence = records::latest_sequence(transaction, thread_id)?;
            insert_receipt(
                transaction,
                command_id,
                thread_id,
                command_type,
                &now,
                sequence,
                None,
            )?;
            return Ok(Ok(sequence));
        }
        Ok(plan) => {
            let committed = commit(transaction, command_id, thread_id, command_type, &plan)?;
            return Ok(Ok(committed.sequence));
        }
        Err(Refusal::NotApplied(what)) => return Ok(Err(what)),
        Err(Refusal::Missing) => {
            format!("No orchestration projection exists for thread {thread_id}.")
        }
        Err(Refusal::Dispatch(cause)) => cause,
        Err(Refusal::Failed { message, .. } | Refusal::Caused { message, .. }) => message,
    };
    let sequence = records::latest_sequence(transaction, thread_id)?;
    insert_receipt(
        transaction,
        command_id,
        thread_id,
        command_type,
        &now,
        sequence,
        Some(&message),
    )?;
    Ok(Err(message))
}

/// `launchBranch` for a root launch: the branch checked out in the project's folder
/// (`GitWorkflowService.currentBranch`), or none outside Git, on a detached head, or when Git
/// fails.
pub(super) fn current_branch(root: &str) -> Option<String> {
    if !intake::in_repository(root) {
        return None;
    }
    let output = std::process::Command::new("git")
        .args(["-C", root, "symbolic-ref", "--quiet", "HEAD"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let branch = text
        .trim_matches(|c: char| c.is_ascii_whitespace())
        .strip_prefix("refs/heads/")
        .unwrap_or(text.trim_matches(|c: char| c.is_ascii_whitespace()));
    (!branch.is_empty()).then(|| branch.to_owned())
}

pub(super) fn record(
    transaction: &Transaction<'_>,
    sql: &str,
    id: &str,
) -> rusqlite::Result<Option<Map<String, Value>>> {
    let stored: Option<String> = transaction
        .prepare_cached(sql)?
        .query_row([id], |row| row.get(0))
        .optional()?;
    Ok(stored.and_then(|stored| serde_json::from_str(&stored).ok()))
}

/// `dispatchPreparedRunRelease`: the run's checkpoint scope, its preparation item completed, the
/// run starting, and the effect that starts its turn.
pub(super) fn release(
    transaction: &Transaction<'_>,
    command_id: &str,
    thread_id: &str,
    run_id: &str,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let not_waiting = || {
        Ok(Err(Refusal::Dispatch(format!(
            "Run {run_id} is not awaiting workspace preparation."
        ))))
    };
    let Some(run) = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_runs WHERE run_id = ?1",
        run_id,
    )?
    else {
        return not_waiting();
    };
    let text = |record: &Map<String, Value>, key: &str| {
        record
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let node = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_nodes WHERE node_id = ?1",
        &text(&run, "rootNodeId"),
    )?;
    let provider_thread = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
         WHERE provider_thread_id = ?1",
        &text(&run, "providerThreadId"),
    )?;
    let item: Option<Map<String, Value>> = transaction
        .prepare_cached(
            "SELECT payload_json FROM orchestration_v2_projection_turn_items \
             WHERE run_id = ?1 AND type = 'command_execution' \
               AND json_extract(payload_json, '$.input') = ?2",
        )?
        .query_row(
            rusqlite::params![run_id, WORKSPACE_PREPARATION_INPUT],
            |row| row.get::<_, String>(0),
        )
        .optional()?
        .and_then(|stored| serde_json::from_str(&stored).ok());
    let attempt = transaction
        .prepare_cached(
            "SELECT 1 FROM orchestration_v2_projection_run_attempts WHERE attempt_id = ?1",
        )?
        .exists([text(&run, "activeAttemptId")])?;
    let (Some(mut node), Some(_), Some(mut item), true) = (node, provider_thread, item, attempt)
    else {
        return not_waiting();
    };
    if run.get("status").and_then(Value::as_str) != Some("preparing") {
        return not_waiting();
    }
    let thread = match thread::read(transaction, thread_id)? {
        Some(Ok(thread)) => thread,
        None => return Ok(Err(Refusal::Missing)),
        Some(Err(_)) => {
            return Ok(Err(Refusal::NotApplied(
                "a thread whose stored payload Rust cannot write back exactly".to_owned(),
            )));
        }
    };
    let Some((cwd, _)) = intake::workspace(transaction, &thread)? else {
        return Ok(Err(Refusal::Dispatch(
            "The thread's project is gone.".to_owned(),
        )));
    };
    let now = iso(Timestamp::now().as_millisecond());
    let instance = run
        .get("providerInstanceId")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let node_id = text(&node, "id");
    let scoped = |kind: &'static str, payload: Map<String, Value>| Event {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: Some(run_id.to_owned()),
        node_id: Some(node_id.clone()),
        provider_instance_id: instance.clone(),
        occurred_at: now.clone(),
        payload,
        ..Event::default()
    };
    let scope_id = crate::own::turns::ids::root_scope(thread_id);
    let scope = crate::own::turns::schemas::ordered(&[
        ("id", json!(scope_id)),
        ("threadId", json!(thread_id)),
        ("runId", json!(run_id)),
        ("nodeId", json!(node_id)),
        ("parentScopeId", Value::Null),
        ("providerThreadId", json!(text(&run, "providerThreadId"))),
        ("kind", json!("root_run")),
        ("ordinalWithinParent", json!(0)),
        ("advancesAppRunCount", json!(true)),
        ("cwd", json!(cwd)),
        ("createdAt", json!(now)),
    ]);
    node.insert("checkpointScopeId".into(), json!(scope_id));
    item.insert("status".into(), json!("completed"));
    item.insert("title".into(), json!("Workspace ready"));
    item.insert("output".into(), json!("Workspace preparation completed."));
    item.insert("exitCode".into(), json!(0));
    item.insert("completedAt".into(), json!(now));
    item.insert("updatedAt".into(), json!(now));
    let mut started = run.clone();
    started.insert("status".into(), json!("starting"));
    Ok(Ok(Plan {
        events: vec![
            scoped("checkpoint-scope.created", scope),
            scoped("node.updated", node),
            scoped("turn-item.updated", item),
            scoped("run.updated", started),
        ],
        effects: vec![super::decide::Effect {
            id: format!("effect:{command_id}:provider-turn.start:{run_id}"),
            request: json!({ "type": "provider-turn.start", "runId": run_id }),
        }],
        ..Plan::default()
    }))
}

/// The launches whose preparation is scheduled (`reservePreparation`).
#[derive(Default)]
pub struct Preparations(Mutex<HashSet<String>>);

impl Preparations {
    fn reserve(&self, command_id: &str) -> bool {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(command_id.to_owned())
    }

    pub(super) fn release(&self, command_id: &str) {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(command_id);
    }
}

impl Threads {
    /// `orchestration.launchThread`: `{ threadId, projection, resumed, sequence }`, or the error
    /// upstream answers.
    pub async fn launch(self: &Arc<Self>, input: &Value) -> Answer {
        let launch = match decode(input) {
            Ok(launch) => launch,
            Err(Undecoded::Invalid) => {
                return Answer::Defect(
                    "The orchestration.launchThread payload does not match its schema.".to_owned(),
                );
            }
            Err(Undecoded::NotApplied {
                command_id,
                project_id,
                what,
            }) => {
                let cause = Failure::not_applied("create-thread", &what);
                return Answer::Exit(Err(json!({
                    "_tag": "OrchestrationV2ThreadLaunchError",
                    "commandId": command_id,
                    "projectId": project_id,
                    "message": "Failed to launch thread",
                    "cause": {
                        "name": "ThreadLaunchError",
                        "message": format!("Thread launch {command_id} failed during {}.", cause.operation),
                        "cause": cause.cause,
                    },
                })));
            }
        };
        self.launch_decoded(launch).await
    }

    /// A decoded launch, as `ThreadLaunchService.launch` runs it for the server's own callers
    /// too (a scheduled task's run).
    pub(crate) async fn launch_decoded(self: &Arc<Self>, mut launch: Launch) -> Answer {
        // `checkWorktreeBase`: a new worktree's base and branch are checked before anything is
        // written, unless the launch was accepted already.
        if let Err(answer) = self.check_worktree_base(&launch).await {
            return answer;
        }
        // `ThreadMessageIntake.launchThread`: the first message's uploads are claimed for the
        // new thread first.
        let mut claimed_paths = Vec::new();
        if let Some(message) = &mut launch.message
            && !message.attachments.is_empty()
        {
            match claims::claim(&self.assets, &launch.thread_id, &message.attachments).await {
                Ok(claimed) => {
                    message.attachments = claimed.attachments;
                    claimed_paths = claimed.paths;
                }
                Err(error) => {
                    let error = error.to_json();
                    return Answer::Exit(Err(json!({
                        "_tag": "OrchestrationV2ThreadLaunchError",
                        "commandId": launch.command_id,
                        "projectId": launch.project_id,
                        "message": error["message"],
                        "cause": error,
                    })));
                }
            }
        }
        let this = self.clone();
        let blocking = launch.clone();
        let committed = tokio::task::spawn_blocking(move || this.commit_launch(&blocking))
            .await
            .unwrap_or_else(|error| {
                Ok(Err(Failure::new(
                    "create-thread",
                    format!("the launch's task ended: {error}"),
                )))
            });
        let committed = match committed {
            Ok(committed) => committed,
            Err(error) => Err(Failure::new("create-thread", error.to_string())),
        };
        if !claimed_paths.is_empty() {
            match &committed {
                Ok(_) => {
                    let stored = self.stored_attachments(&launch.command_id);
                    claims::release_unused(&self.assets, &claimed_paths, &stored);
                }
                Err(_) => claims::release(&claimed_paths),
            }
        }
        let launched = match committed {
            Ok(launched) => launched,
            Err(failure) => return Answer::Exit(Err(launch_error(&launch, failure))),
        };
        let projection = match crate::own::reads::wire_projection(&self.db, &launch.thread_id) {
            Ok(projection) => projection,
            Err(error) => {
                return Answer::Exit(Err(launch_error(
                    &launch,
                    Failure::new("create-thread", error),
                )));
            }
        };
        if launched.prepare && self.preparations.reserve(&launch.command_id) {
            self.prepare_later(&launch, launched.preparing_run);
        }
        self.run_effects_later(&launch.thread_id);
        let mut answer = Map::new();
        answer.insert("threadId".into(), json!(launch.thread_id));
        answer.insert("projection".into(), projection);
        answer.insert("resumed".into(), json!(launched.replayed));
        if launch.message.is_some() {
            answer.insert("sequence".into(), json!(launched.sequence));
        }
        Answer::Exit(Ok(Value::Object(answer)))
    }

    /// `thread.create` with its first message, in one transaction.
    fn commit_launch(&self, launch: &Launch) -> rusqlite::Result<Result<Launched, Failure>> {
        self.db.write(|transaction| {
            let Some(root) = project_root(transaction, &launch.project_id)? else {
                return Ok(Err(Failure::new("resolve-project", "Project not found.")));
            };
            if is_scratch_root(&self.state_dir, &root) {
                return Ok(Err(Failure::not_applied(
                    "create-thread",
                    "a launch into the No project's folders",
                )));
            }
            let message_id = launch
                .message
                .as_ref()
                .map(|message| message.message_id.as_str());
            if let Some(receipt) = read_receipt(transaction, &launch.command_id)? {
                if receipt.status != "accepted" {
                    return Ok(Err(Failure::new(
                        "create-thread",
                        json!({
                            "name": "OrchestratorCommandPreviouslyRejectedError",
                            "message": format!(
                                "Command {} was previously rejected: {}",
                                launch.command_id,
                                receipt.error.unwrap_or_else(|| "Previously rejected.".to_owned())
                            ),
                        }),
                    )));
                }
                let preparing_run = match message_id {
                    Some(id) => preparing_run(transaction, &receipt.thread_id, id)?,
                    None => None,
                };
                return Ok(Ok(Launched {
                    sequence: receipt.result_sequence,
                    replayed: true,
                    prepare: preparing_run.is_some(),
                    preparing_run,
                }));
            }
            let now = Timestamp::now().as_millisecond();
            // `launchBranch`: a root launch that names no branch starts on the one checked out.
            let mut create = launch.create.clone();
            if launch.strategy == (Strategy::Root { branch: None }) {
                create.branch = current_branch(&root).map_or(Value::Null, |branch| json!(branch));
            }
            let created = intake::create(transaction, &launch.thread_id, &create, now)?;
            let plan = match (created, &launch.message) {
                (Err(refusal), _) => Err(refusal),
                (Ok(plan), None) => Ok(plan),
                (Ok(mut plan), Some(message)) => {
                    // `threadCreateInitialMessage`: the message is decided against the thread the
                    // command creates, which the savepoint holds only while it is decided.
                    transaction.execute_batch("SAVEPOINT launch")?;
                    let decided = match plan.events[0].thread.as_ref() {
                        Some(created) => thread::write(transaction, created).and_then(|()| {
                            intake::message(
                                transaction,
                                &launch.thread_id,
                                &launch.command_id,
                                message,
                                self.turns.as_ref(),
                                now,
                            )
                        }),
                        None => Ok(Err(Refusal::NotApplied(
                            "a thread Rust cannot write exactly".to_owned(),
                        ))),
                    };
                    transaction.execute_batch("ROLLBACK TO launch; RELEASE launch")?;
                    match decided? {
                        Ok(message_plan) => {
                            plan.events.extend(message_plan.events);
                            plan.effects.extend(message_plan.effects);
                            Ok(plan)
                        }
                        Err(refusal) => Err(refusal),
                    }
                }
            };
            let operation = if launch.message.is_some() {
                "dispatch-message"
            } else {
                "create-thread"
            };
            let plan = match plan {
                Ok(plan) => plan,
                Err(Refusal::NotApplied(what)) => {
                    return Ok(Err(Failure::not_applied(operation, &what)));
                }
                Err(refusal) => {
                    let message = match refusal {
                        Refusal::Failed { message, .. } | Refusal::Caused { message, .. } => {
                            message
                        }
                        Refusal::Dispatch(cause) => cause,
                        _ => format!(
                            "No orchestration projection exists for thread {}.",
                            launch.thread_id
                        ),
                    };
                    let sequence = records::latest_sequence(transaction, &launch.thread_id)?;
                    insert_receipt(
                        transaction,
                        &launch.command_id,
                        &launch.thread_id,
                        "thread.create",
                        &iso(Timestamp::now().as_millisecond()),
                        sequence,
                        Some(&message),
                    )?;
                    return Ok(Err(Failure::new("create-thread", message)));
                }
            };
            let committed = commit(
                transaction,
                &launch.command_id,
                &launch.thread_id,
                "thread.create",
                &plan,
            )?;
            for (sequence, keys) in committed.undefined {
                self.db.note_undefined(sequence, keys);
            }
            let preparing_run = match message_id {
                Some(id) => preparing_run(transaction, &launch.thread_id, id)?,
                None => None,
            };
            Ok(Ok(Launched {
                sequence: committed.sequence,
                replayed: committed.replayed,
                prepare: if message_id.is_some() {
                    preparing_run.is_some()
                } else {
                    !committed.replayed
                },
                preparing_run,
            }))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> Value {
        json!({
            "commandId": " c ",
            "threadId": "t",
            "projectId": "p",
            "title": " Fix the build ",
            "generateTitle": true,
            "modelSelection": { "instanceId": "replay", "model": "m" },
            "runtimeMode": "full-access",
            "interactionMode": "default",
            "workspaceStrategy": { "type": "root" },
            "initialMessage": { "messageId": "m", "text": "Fix the build", "attachments": [] },
        })
    }

    #[test]
    fn a_launch_seeds_its_title_and_prepares_its_root_folder() {
        let launch = decode(&input()).unwrap();
        assert_eq!(launch.command_id, "c");
        assert_eq!(launch.create.title, "Fix the build");
        assert_eq!(launch.create.creation_source, "web");
        let message = launch.message.unwrap();
        assert_eq!(message.title_seed.as_deref(), Some("Fix the build"));
        assert_eq!(message.prepare, Some(json!({ "type": "root" })));
    }

    #[test]
    fn a_worktree_launch_starts_on_the_branch_it_names_and_prepares_its_strategy() {
        let mut input = input();
        input["workspaceStrategy"] = json!({
            "startFromOrigin": true, "branch": " fix/build ", "baseRef": "main", "type": "worktree",
        });
        let launch = decode(&input).unwrap();
        assert_eq!(launch.create.branch, json!("fix/build"));
        assert_eq!(launch.create.worktree_path, Value::Null);
        // Kept as the schema encodes it, whatever order the client sent.
        assert_eq!(
            serde_json::to_string(&launch.message.unwrap().prepare).unwrap(),
            r#"{"type":"worktree","baseRef":"main","branch":"fix/build","startFromOrigin":true}"#
        );
        input["workspaceStrategy"] =
            json!({ "type": "existing_worktree", "worktreePath": "/w/t3-1" });
        let launch = decode(&input).unwrap();
        assert_eq!(launch.create.worktree_path, json!("/w/t3-1"));
        assert_eq!(launch.create.branch, Value::Null);
    }

    #[test]
    fn task_folders_and_reused_threads_are_not_applied() {
        for (key, value) in [
            (
                "workspaceStrategy",
                json!({ "type": "worktree", "baseRef": "main", "repositories": [] }),
            ),
            ("reuseExistingThread", json!(true)),
        ] {
            let mut input = input();
            input[key] = value;
            assert!(matches!(decode(&input), Err(Undecoded::NotApplied { .. })));
        }
        for strategy in [
            json!({ "type": "elsewhere" }),
            json!({ "type": "worktree", "baseRef": "  " }),
            json!({ "type": "existing_worktree" }),
        ] {
            let mut input = input();
            input["workspaceStrategy"] = strategy;
            assert_eq!(decode(&input), Err(Undecoded::Invalid));
        }
    }
}
