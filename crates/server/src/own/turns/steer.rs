//! Steering by interrupt and restart (`Orchestrator.dispatchSteerIntoRun`, its
//! `interrupt_restart` branch): a message sent to a running turn of a provider without active
//! steering supersedes the run's attempt. The run gets a new attempt and root node whose input is
//! the message, and the `provider-turn.restart` effect interrupts the running turn, waits for it
//! to settle and starts the run again (`EffectWorker`, `ProviderTurnControlService
//! .interruptAndAwaitTerminal`).
//!
//! Own mode takes the steer only on the run's own model and provider thread; a steer that
//! changes either needs the session restart or handoff it brings later.

use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};

use super::ids;
use super::intake::Message;
use super::schemas::{self, RUN, ordered};
use crate::own::threads::decide::{Effect, Event, Plan, Refusal};

/// What a restart steer needs from intake.
pub struct Restart<'a> {
    pub thread_id: &'a str,
    pub command_id: &'a str,
    pub message: &'a Message,
    pub target: &'a Map<String, Value>,
    pub model_selection: &'a Value,
    pub cwd: &'a str,
    /// `modelSwitchSince`, measured before the restart.
    pub model_switch: Value,
    /// The steer's `inputIntent`: `steer`, or `promoted_queued_to_steer`.
    pub intent: &'static str,
    pub now: String,
}

fn record(
    transaction: &Transaction<'_>,
    sql: &str,
    params: &[&str],
) -> rusqlite::Result<Option<Map<String, Value>>> {
    let stored: Option<String> = transaction
        .prepare_cached(sql)?
        .query_row(rusqlite::params_from_iter(params), |row| row.get(0))
        .optional()?;
    Ok(stored.and_then(|text| serde_json::from_str(&text).ok()))
}

fn refused(what: &str) -> Refusal {
    Refusal::NotApplied(what.to_owned())
}

/// The restart's events and its `provider-turn.restart` effect, after `events` (the thread's
/// first visit, when it had none).
pub fn restart(
    transaction: &Transaction<'_>,
    input: Restart<'_>,
    mut events: Vec<Event>,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    let Restart {
        thread_id,
        command_id,
        message,
        target,
        model_selection,
        cwd,
        model_switch,
        intent,
        now,
    } = input;
    let text = |key: &str| target.get(key).and_then(Value::as_str).unwrap_or_default();
    let run_id = text("id").to_owned();
    let root_node_id = text("rootNodeId").to_owned();
    let attempt_id = text("activeAttemptId").to_owned();
    let instance = text("providerInstanceId").to_owned();
    let Some(provider_thread) = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_provider_threads \
         WHERE provider_thread_id = ?1",
        &[text("providerThreadId")],
    )?
    else {
        return Ok(Err(refused(
            "a steer into a run without its provider thread",
        )));
    };
    let Some(session_id) = provider_thread
        .get("providerSessionId")
        .and_then(Value::as_str)
        .map(str::to_owned)
    else {
        return Ok(Err(refused(
            "a steer into a run whose provider thread has no session",
        )));
    };
    let provider_turn: Option<String> = transaction
        .prepare_cached(
            "SELECT provider_turn_id FROM orchestration_v2_projection_provider_turns \
             WHERE thread_id = ?1 AND run_attempt_id = ?2 AND status = 'running' \
             ORDER BY ordinal DESC LIMIT 1",
        )?
        .query_row([thread_id, attempt_id.as_str()], |row| row.get(0))
        .optional()?;
    let Some(provider_turn_id) = provider_turn else {
        return Ok(Err(refused("a steer into a run without a running turn")));
    };
    let attempt_ordinal: i64 = transaction
        .prepare_cached(
            "SELECT COALESCE(MAX(attempt_ordinal), 0) + 1 \
             FROM orchestration_v2_projection_run_attempts WHERE run_id = ?1",
        )?
        .query_row([run_id.as_str()], |row| row.get(0))?;
    let next_attempt_id = ids::run_attempt(&run_id, attempt_ordinal);
    let next_root_id = ids::root_node_attempt(&run_id, attempt_ordinal);
    let current_attempt = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_run_attempts WHERE attempt_id = ?1",
        &[&attempt_id],
    )?;
    let current_root = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_nodes WHERE node_id = ?1",
        &[&root_node_id],
    )?;
    // `getNextTurnItemOrdinal`; the write gives it its place in the run's range.
    let item_ordinal: i64 = transaction
        .prepare_cached(
            "SELECT COALESCE(MAX(ordinal), 0) + 1 FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1",
        )?
        .query_row([thread_id], |row| row.get(0))?;
    let provider_thread_id = provider_thread["id"].clone();
    let scope_id = ids::root_scope(thread_id);
    let event = |kind: &'static str, node: &str, payload: Map<String, Value>| Event {
        kind,
        thread_id: thread_id.to_owned(),
        run_id: Some(run_id.clone()),
        node_id: Some(node.to_owned()),
        provider_instance_id: Some(instance.clone()),
        occurred_at: now.clone(),
        payload,
        ..Event::default()
    };
    let with = |record: &Map<String, Value>, changes: &[(&str, Value)]| {
        let mut out = record.clone();
        for (key, value) in changes {
            out.insert((*key).to_owned(), value.clone());
        }
        out
    };
    if let Some(attempt) = &current_attempt {
        events.push(event(
            "run-attempt.updated",
            &root_node_id,
            with(
                attempt,
                &[("status", json!("superseded")), ("completedAt", json!(now))],
            ),
        ));
    }
    if let Some(node) = &current_root {
        events.push(event(
            "node.updated",
            &root_node_id,
            with(
                node,
                &[
                    ("status", json!("interrupted")),
                    ("completedAt", json!(now)),
                ],
            ),
        ));
    }
    events.push(event(
        "run.updated",
        &next_root_id,
        schemas::with(
            target,
            &[
                ("providerInstanceId", json!(instance)),
                ("modelSelection", model_selection.clone()),
                ("providerThreadId", provider_thread_id.clone()),
                ("rootNodeId", json!(next_root_id)),
                ("activeAttemptId", json!(next_attempt_id)),
                ("userMessageId", json!(message.message_id)),
                ("status", json!("starting")),
                (
                    "contextHandoffId",
                    target
                        .get("contextHandoffId")
                        .cloned()
                        .unwrap_or(Value::Null),
                ),
            ],
            RUN,
        ),
    ));
    events.push(event(
        "run-attempt.created",
        &next_root_id,
        ordered(&[
            ("id", json!(next_attempt_id)),
            ("runId", json!(run_id)),
            ("attemptOrdinal", json!(attempt_ordinal)),
            ("rootNodeId", json!(next_root_id)),
            ("providerInstanceId", json!(instance)),
            ("providerThreadId", provider_thread_id.clone()),
            ("providerTurnId", Value::Null),
            ("reason", json!("steering_restart")),
            ("status", json!("pending")),
            ("startedAt", Value::Null),
            ("completedAt", Value::Null),
        ]),
    ));
    events.push(event(
        "node.updated",
        &next_root_id,
        ordered(&[
            ("id", json!(next_root_id)),
            ("threadId", json!(thread_id)),
            ("runId", json!(run_id)),
            ("parentNodeId", Value::Null),
            ("rootNodeId", json!(next_root_id)),
            ("kind", json!("root_turn")),
            ("status", json!("pending")),
            ("countsForRun", json!(true)),
            ("providerThreadId", provider_thread_id.clone()),
            ("providerTurnId", Value::Null),
            ("nativeItemRef", Value::Null),
            ("runtimeRequestId", Value::Null),
            ("checkpointScopeId", json!(scope_id)),
            ("startedAt", Value::Null),
            ("completedAt", Value::Null),
        ]),
    ));
    events.push(event(
        "checkpoint-scope.created",
        &next_root_id,
        ordered(&[
            ("id", json!(scope_id)),
            ("threadId", json!(thread_id)),
            ("runId", json!(run_id)),
            ("nodeId", json!(next_root_id)),
            ("parentScopeId", Value::Null),
            ("providerThreadId", provider_thread_id.clone()),
            ("kind", json!("root_run")),
            ("ordinalWithinParent", json!(0)),
            ("advancesAppRunCount", json!(true)),
            ("cwd", json!(cwd)),
            ("createdAt", json!(now)),
        ]),
    ));
    let mut stored = ordered(&[
        ("createdBy", json!(message.created_by)),
        ("creationSource", json!(message.creation_source)),
        ("id", json!(message.message_id)),
        ("threadId", json!(thread_id)),
        ("runId", json!(run_id)),
        ("nodeId", json!(next_root_id)),
        ("role", json!("user")),
        ("text", json!(message.text)),
        ("attachments", json!(message.attachments)),
        ("streaming", json!(false)),
        ("createdAt", json!(now)),
        ("updatedAt", json!(now)),
    ]);
    if let Some(notification) = &message.notification {
        stored.shift_insert(0, "notification".into(), notification.clone());
    }
    events.push(event("message.updated", &next_root_id, stored));
    let mut item = ordered(&[
        ("id", json!(ids::message_item(&message.message_id))),
        ("threadId", json!(thread_id)),
        ("runId", json!(run_id)),
        ("nodeId", json!(next_root_id)),
        ("providerThreadId", provider_thread_id.clone()),
        ("providerTurnId", Value::Null),
        ("nativeItemRef", Value::Null),
        ("parentItemId", Value::Null),
        ("ordinal", json!(item_ordinal)),
        ("status", json!("completed")),
        ("title", Value::Null),
        ("startedAt", json!(now)),
        ("completedAt", json!(now)),
        ("updatedAt", json!(now)),
        ("createdBy", json!(message.created_by)),
        ("creationSource", json!(message.creation_source)),
        ("type", json!("user_message")),
        ("messageId", json!(message.message_id)),
        ("inputIntent", json!(intent)),
        ("text", json!(message.text)),
        ("attachments", json!(message.attachments)),
    ]);
    if !model_switch.is_null() {
        item.insert("modelSwitch".into(), model_switch);
    }
    events.push(event("turn-item.updated", &next_root_id, item));
    let effects = vec![Effect {
        id: format!("effect:{command_id}:provider-turn.restart:{provider_turn_id}"),
        request: json!({
            "type": "provider-turn.restart",
            "providerSessionId": session_id,
            "providerThreadId": provider_thread_id,
            "providerTurnId": provider_turn_id,
            "interruptedAttemptId": attempt_id,
            "runId": run_id,
        }),
    }];
    Ok(Ok(Plan {
        events,
        effects,
        ..Plan::default()
    }))
}

/// `dispatchQueuedMessagePromoteToSteer`: a queued message steers the running turn instead. The
/// queued run is cancelled and its message restarts the target run.
pub fn promote(
    transaction: &Transaction<'_>,
    command_id: &str,
    thread_id: &str,
    queued_run_id: &str,
    target_run_id: &str,
    providers_now: i64,
) -> rusqlite::Result<Result<Plan, Refusal>> {
    use crate::own::threads::control;
    let dispatch = |cause: String| Ok(Err(Refusal::Dispatch(cause)));
    let Some(thread) = record(
        transaction,
        "SELECT payload_json FROM orchestration_v2_projection_threads WHERE thread_id = ?1",
        &[thread_id],
    )?
    else {
        return Ok(Err(Refusal::Missing));
    };
    if !thread.get("archivedAt").is_none_or(Value::is_null)
        || !thread.get("deletedAt").is_none_or(Value::is_null)
    {
        return dispatch(format!("Thread {thread_id} is not active."));
    }
    let runs = control::runs(transaction, thread_id)?;
    let text = |run: &Map<String, Value>, key: &str| {
        run.get(key).and_then(Value::as_str).map(str::to_owned)
    };
    let Some(queued) = runs
        .iter()
        .find(|run| text(run, "id").as_deref() == Some(queued_run_id))
        .filter(|run| text(run, "status").as_deref() == Some("queued"))
    else {
        return dispatch(format!("Queued run {queued_run_id} is not queued."));
    };
    let queued_message = match text(queued, "userMessageId") {
        Some(id) => control::message(transaction, thread_id, &id)?,
        None => None,
    };
    let has_execution = ["rootNodeId", "activeAttemptId"]
        .iter()
        .all(|key| text(queued, key).is_some());
    let Some(queued_message) = queued_message.filter(|_| has_execution) else {
        return dispatch(format!(
            "Queued run {queued_run_id} is missing message or execution state."
        ));
    };
    if queued_message.contains_key("delegatedCompletion")
        || queued_message.contains_key("notification")
    {
        return dispatch("Automatic completion deliveries cannot be promoted to Steer.".to_owned());
    }
    // `queuedRunModelSelection`.
    let model_selection = if queued_message.get("followsThreadSelection") == Some(&json!(true)) {
        thread.get("modelSelection").cloned().unwrap_or(Value::Null)
    } else {
        queued.get("modelSelection").cloned().unwrap_or(Value::Null)
    };
    let Some(target) = runs
        .iter()
        .find(|run| text(run, "id").as_deref() == Some(target_run_id))
    else {
        return dispatch(format!("Target run {target_run_id} was not found."));
    };
    let status = text(target, "status").unwrap_or_default();
    let attempt = text(target, "activeAttemptId").unwrap_or_default();
    let turn_running: bool = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_provider_turns \
             WHERE thread_id = ?1 AND run_attempt_id = ?2 AND status = 'running')",
        )?
        .query_row([thread_id, attempt.as_str()], |row| row.get(0))?;
    let stopped: bool = transaction
        .prepare_cached(
            "SELECT EXISTS (SELECT 1 FROM orchestration_v2_projection_turn_items \
             WHERE thread_id = ?1 AND run_id = ?2 AND type = 'run_interrupt_request')",
        )?
        .query_row([thread_id, target_run_id], |row| row.get(0))?;
    // Upstream parks the steer until a turn that has not started runs.
    if matches!(status.as_str(), "preparing" | "starting")
        || (status == "running" && !turn_running && !stopped)
    {
        return Ok(Err(Refusal::NotApplied(
            "a queued message promoted to steer a turn that has not started (PR 10i)".to_owned(),
        )));
    }
    if queued.contains_key("freshContext") || queued.contains_key("outputSchema") {
        return Ok(Err(Refusal::NotApplied(
            "promoting a message that starts a fresh session or asks for a result".to_owned(),
        )));
    }
    if status != "running" {
        return dispatch(format!(
            "Target run {target_run_id} is {status} and cannot be steered."
        ));
    }
    if stopped {
        return dispatch(format!(
            "Target run {target_run_id} is stopping and cannot be steered."
        ));
    }
    if !turn_running {
        return dispatch(format!(
            "No running provider turn found for active run {target_run_id}."
        ));
    }
    if !super::selection::selections_equal(
        target.get("modelSelection").unwrap_or(&Value::Null),
        &model_selection,
    ) {
        return Ok(Err(Refusal::NotApplied(
            "a steer that changes the running turn's model (PR 10i)".to_owned(),
        )));
    }
    let turns = super::intake::session_turn_capabilities(transaction, target)?;
    if turns["supportsActiveSteering"] == true {
        return Ok(Err(Refusal::NotApplied(
            "a steer into a provider's running turn (with the cutover)".to_owned(),
        )));
    }
    if turns["supportsInterrupt"] != true || turns["supportsSteeringByInterruptRestart"] != true {
        return Ok(Err(Refusal::NotApplied(
            "a steer the provider cannot take".to_owned(),
        )));
    }
    let Some((cwd, _)) = super::intake::workspace(
        transaction,
        &match crate::own::threads::thread::read(transaction, thread_id)? {
            Some(Ok(thread)) => thread,
            _ => return Ok(Err(Refusal::Missing)),
        },
    )?
    else {
        return Ok(Err(Refusal::NotApplied(
            "a thread whose project is gone".to_owned(),
        )));
    };
    let now = crate::own::threads::thread::iso(providers_now);
    let events = control::cancellation(transaction, thread_id, queued, &now)?;
    let model_switch = super::intake::model_switch_since(transaction, thread_id, &model_selection)?;
    let message = Message {
        message_id: text(&queued_message, "id").unwrap_or_default(),
        text: text(&queued_message, "text").unwrap_or_default(),
        attachments: queued_message
            .get("attachments")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        created_by: text(&queued_message, "createdBy").unwrap_or_default(),
        creation_source: text(&queued_message, "creationSource").unwrap_or_default(),
        prepare: None,
        title_seed: None,
        queue: false,
        delivery_intent: None,
        notification: None,
        restart_continuation_of: None,
        switch: None,
        fresh_context: false,
        scheduled_task_id: None,
        explicit_queue: false,
    };
    restart(
        transaction,
        Restart {
            thread_id,
            command_id,
            message: &message,
            target,
            model_selection: &model_selection,
            cwd: &cwd,
            model_switch,
            intent: "promoted_queued_to_steer",
            now,
        },
        events,
    )
}
