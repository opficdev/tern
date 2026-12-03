//! `RunExecutionService.startRootRun` after the turn started: the session's events, ingested as
//! the run's, until the turn ends and the run is settled.
//!
//! Each event first passes the streaming filter (`stream`). Snapshots (nodes, messages, turn
//! items, plans) go to the commit batcher until the root turn ends; every other event is a
//! control, which waits for the stream's queued snapshots, then writes alone. A held streaming
//! item takes its position at once, so it keeps its place among items that began after it. The
//! root provider thread's updates are written only while the run is current, and after the
//! terminal only while the run still owns the thread. `turn.terminal` settles the run
//! (`writeFinalRunEvents`) and queues its checkpoint.
//!
//! Not ported, as the Replay provider's turns need none of it: child and background work
//! tracking, routing between threads, Stop and interrupt requests, workspace handoffs and the
//! `system_notice` an interrupted turn adds.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};

use jiff::Timestamp;
use rusqlite::{OptionalExtension, Transaction};
use serde_json::{Map, Value, json};
use tokio::sync::oneshot;

use super::batch::{Batch, Outcome, Priority};
use super::ingest::{self, Input};
use super::start::{run_current, write_events};
use super::stream::{Filter, Mode};
use super::write::{self, Domain, Writer};
use super::{Session, Turns};
use crate::own::threads::decide::Effect;
use crate::own::threads::thread::iso;

/// The most snapshots a stream holds before it waits for their outcomes.
const MAX_PENDING: usize = 64;

/// The run under way, as the running transition wrote it.
pub(super) struct Run {
    pub thread_id: String,
    pub run: Map<String, Value>,
    pub attempt: Map<String, Value>,
    pub root_node: Map<String, Value>,
    pub scope_id: String,
    pub provider_thread_id: String,
    pub provider_thread: Map<String, Value>,
    pub instance_id: String,
    pub session_id: String,
    pub delegated: bool,
}

impl Run {
    fn id(&self) -> &str {
        self.run["id"].as_str().unwrap_or_default()
    }

    fn root_id(&self) -> &str {
        self.root_node["id"].as_str().unwrap_or_default()
    }

    fn attempt_id(&self) -> &str {
        self.attempt["id"].as_str().unwrap_or_default()
    }

    fn input(&self) -> Input<'_> {
        Input {
            thread_id: &self.thread_id,
            run_id: self.id(),
            node_id: self.root_id(),
            provider_instance_id: &self.instance_id,
        }
    }
}

/// What ingestion keeps between events.
struct State {
    /// `latestProviderThread`: the adapter's last stored root thread, as it sent it.
    latest_provider_thread: Map<String, Value>,
    root_terminal_seen: bool,
    finalized: bool,
    terminal: Option<Value>,
    owner_lost: bool,
    /// The root thread's last snapshot reported background work.
    pending_work: bool,
    filter: Filter,
    /// Held streaming items whose position is reserved.
    reserved: HashSet<String>,
    /// Finalization settled the run's items; a held snapshot must not reopen them.
    idle_closed: bool,
    /// The checkpoint effect finalization queued.
    queued_effects: bool,
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The entity key of a snapshot the batcher takes, or `None` for a control.
fn snapshot_key(event: &Value) -> Option<String> {
    let entity = match event["type"].as_str()? {
        "node.updated" => &event["node"],
        "message.updated" => &event["message"],
        "turn_item.updated" => &event["turnItem"],
        "plan.updated" => &event["plan"],
        _ => return None,
    };
    Some(format!(
        "{}:{}",
        event["type"].as_str().unwrap_or_default(),
        entity["id"].as_str().unwrap_or_default()
    ))
}

/// Starts ingesting the session's events for `run`.
pub(super) fn execute(turns: Arc<Turns>, session: Arc<Session>, run: Run, mode: Mode) {
    tokio::spawn(consume(turns, session, Arc::new(run), mode));
}

/// What wakes the stream.
enum Signal {
    Event(Value),
    IdleFlush,
    End,
}

async fn consume(turns: Arc<Turns>, session: Arc<Session>, run: Arc<Run>, mode: Mode) {
    let mut events = session.events.lock().await;
    let state = Arc::new(Mutex::new(State {
        latest_provider_thread: run.provider_thread.clone(),
        root_terminal_seen: false,
        finalized: false,
        terminal: None,
        owner_lost: false,
        pending_work: false,
        filter: Filter::new(mode),
        reserved: HashSet::new(),
        idle_closed: false,
        queued_effects: false,
    }));
    let stream = turns.batcher.stream(Some(Priority {
        thread_id: run.thread_id.clone(),
        delegated: run.delegated,
    }));
    let mut pending: VecDeque<oneshot::Receiver<Outcome>> = VecDeque::new();
    let failure = loop {
        let flush_at = {
            let state = lock(&state);
            if state.idle_closed {
                None
            } else {
                state.filter.next_idle_flush_at()
            }
        };
        let signal = tokio::select! {
            event = events.recv() => event.map_or(Signal::End, Signal::Event),
            () = sleep_until(flush_at), if flush_at.is_some() => Signal::IdleFlush,
        };
        let batched = match &signal {
            Signal::Event(event) if turns.batcher.enabled() && !lock(&state).root_terminal_seen => {
                snapshot_key(event)
            }
            _ => None,
        };
        if let (Some(key), Signal::Event(event)) = (batched, &signal) {
            let bytes = event.to_string().len();
            let (run, state, event) = (run.clone(), state.clone(), event.clone());
            let work = Box::new(move |transaction: &Transaction<'_>, batch: &mut Batch| {
                process(transaction, batch, &run, &mut lock(&state), &event)
            });
            pending.push_back(stream.enqueue(key, bytes, work).await);
            if pending.len() >= MAX_PENDING
                && let Err(error) = settle(&mut pending, 1).await
            {
                break Some(error);
            }
            continue;
        }
        // A control waits for the stream's queued snapshots.
        if !pending.is_empty() {
            stream.set_finishing(true);
        }
        let settled = settle(&mut pending, usize::MAX).await;
        stream.set_finishing(false);
        if let Err(error) = settled {
            break Some(error);
        }
        let written = match signal {
            Signal::End => break None,
            Signal::Event(event) => {
                control(
                    &turns,
                    &run,
                    &state,
                    move |transaction, batch, run, state| {
                        process(transaction, batch, run, state, &event)
                    },
                )
                .await
            }
            Signal::IdleFlush => control(&turns, &run, &state, flush_idle).await,
        };
        if let Err(error) = written {
            break Some(error);
        }
        if should_stop(&lock(&state)) {
            break None;
        }
    };
    drop(stream);
    drop(events);
    let ended = {
        let state = lock(&state);
        state.terminal.is_none()
    };
    if ended || failure.is_some() {
        // A lost session or a failed write: the run would never settle.
        let message = failure
            .unwrap_or_else(|| "Provider event stream ended without a root terminal.".to_owned());
        tracing::warn!(run = run.id(), %message, "a run's ingestion ended early");
        let terminal = json!({
            "type": "turn.terminal",
            "driver": run.provider_thread["driver"],
            "status": "failed",
            "providerThreadId": run.provider_thread_id,
            "providerTurnId": format!("ingest-failure:{}", run.id()),
            "failureItemOrdinal": 1,
            "threadDisposition": "reusable",
            "failure": { "class": "unknown", "message": message, "code": null, "retryable": null },
        });
        let written = control(
            &turns,
            &run,
            &state,
            move |transaction, batch, run, state| {
                if state.finalized {
                    return Ok(());
                }
                process(transaction, batch, run, state, &terminal)
            },
        )
        .await;
        if let Err(error) = written {
            tracing::warn!(run = run.id(), %error, "a run could not be settled");
        }
    }
    turns.mark_idle(&run.thread_id, &session);
    if lock(&state).queued_effects {
        turns.run_effects_later(&run.thread_id);
    }
}

async fn sleep_until(at: Option<i64>) {
    let Some(at) = at else {
        return std::future::pending().await;
    };
    let wait = at - Timestamp::now().as_millisecond();
    if wait > 0 {
        tokio::time::sleep(std::time::Duration::from_millis(wait.unsigned_abs())).await;
    }
}

/// Waits for up to `count` queued snapshots, in order.
async fn settle(
    pending: &mut VecDeque<oneshot::Receiver<Outcome>>,
    count: usize,
) -> Result<(), String> {
    for _ in 0..count {
        let Some(next) = pending.pop_front() else {
            break;
        };
        match next.await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => return Err(error),
            Err(_) => return Err("a queued snapshot was dropped".to_owned()),
        }
    }
    Ok(())
}

/// Runs a control's work in its own transaction, off the async threads.
async fn control(
    turns: &Arc<Turns>,
    run: &Arc<Run>,
    state: &Arc<Mutex<State>>,
    work: impl FnOnce(&Transaction<'_>, &mut Batch, &Run, &mut State) -> rusqlite::Result<()>
    + Send
    + 'static,
) -> Result<(), String> {
    let (db, run, state) = (turns.db.clone(), run.clone(), state.clone());
    tokio::task::spawn_blocking(move || {
        db.write(|transaction| {
            let mut batch = Batch::default();
            work(transaction, &mut batch, &run, &mut lock(&state))?;
            batch.finish(transaction)
        })
    })
    .await
    .map_err(|error| error.to_string())?
    .map_err(|error| error.to_string())
}

/// `shouldStopProviderEventIngestion`, for a root turn with no children.
fn should_stop(state: &State) -> bool {
    let Some(terminal) = &state.terminal else {
        return false;
    };
    if terminal["status"] != "completed" {
        return terminal["status"] != "failed" || state.owner_lost || !state.pending_work;
    }
    state.owner_lost || !state.pending_work
}

/// `ingestEvent`: one event of the stream, in the caller's transaction.
fn process(
    transaction: &Transaction<'_>,
    batch: &mut Batch,
    run: &Run,
    state: &mut State,
    event: &Value,
) -> rusqlite::Result<()> {
    let now = Timestamp::now().as_millisecond();
    let delivered = state.filter.filter(event, now);
    let mut stored = 0;
    if let Some(delivered) = &delivered {
        stored = ingest_delivered(transaction, batch, run, state, event, delivered)?;
    } else if event["type"] == "turn_item.updated"
        && matches!(
            event["turnItem"]["type"].as_str(),
            Some("assistant_message" | "reasoning")
        )
        && event["turnItem"]["streaming"] == true
    {
        let item = &event["turnItem"];
        let id = item["id"].as_str().unwrap_or_default();
        if !state.reserved.contains(id) {
            write::allocate(
                transaction,
                item["threadId"].as_str().unwrap_or(&run.thread_id),
                id,
                item["runId"].as_str(),
                None,
                false,
            )?;
            state.reserved.insert(id.to_owned());
        }
    }
    if event["type"] == "provider_thread.updated"
        && event["providerThread"]["id"] == run.provider_thread_id.as_str()
        && stored > 0
    {
        state.latest_provider_thread = adapter_thread(run, &event["providerThread"]);
        state.pending_work = event["pendingBackgroundWork"] == true
            || event["providerThread"]["pendingBackgroundTasks"]
                .as_array()
                .is_some_and(|tasks| !tasks.is_empty());
    }
    if event["type"] == "turn.terminal" {
        state.terminal = Some(event.clone());
        state.root_terminal_seen = true;
        finalize(transaction, batch, run, state, event)?;
    }
    Ok(())
}

/// The adapter's provider thread as upstream holds it in process. The bridge decodes the turn's
/// input, which adds `pendingBackgroundTasks` and `goal` to a running thread that had neither, and
/// the adapter spreads that thread into its updates. Upstream's adapter gets the thread
/// undecoded, so a default the running thread lacked is not there.
fn adapter_thread(run: &Run, thread: &Value) -> Map<String, Value> {
    let mut thread = thread.as_object().cloned().unwrap_or_default();
    for (key, default) in [("pendingBackgroundTasks", json!([])), ("goal", Value::Null)] {
        if !run.provider_thread.contains_key(key) && thread.get(key) == Some(&default) {
            thread.shift_remove(key);
        }
    }
    thread
}

/// `ingestDelivered`: the event's domain events, with the root provider thread's guard. Returns
/// how many were stored.
fn ingest_delivered(
    transaction: &Transaction<'_>,
    batch: &mut Batch,
    run: &Run,
    state: &mut State,
    event: &Value,
    delivered: &Value,
) -> rusqlite::Result<usize> {
    let mut events = ingest::normalize(transaction, batch, &run.input(), delivered)?;
    if events.is_empty() {
        return Ok(0);
    }
    let root_thread_update = event["type"] == "provider_thread.updated"
        && event["providerThread"]["id"] == run.provider_thread_id.as_str();
    if root_thread_update {
        if state.root_terminal_seen {
            if !owns_provider_thread(transaction, run)? {
                state.owner_lost = true;
                return Ok(0);
            }
        } else if !run_current(
            transaction,
            &run.thread_id,
            run.id(),
            run.attempt_id(),
            "running",
        )? {
            return Ok(0);
        }
    }
    let writer = Writer {
        command_id: None,
        provider_session_id: Some(&run.session_id),
    };
    let writers = vec![writer; events.len()];
    write_events(transaction, batch, &mut events, &writers)?;
    Ok(events.len())
}

/// `writeIfProviderThreadOwner`: the run's attempt is active and the thread's last run is this.
fn owns_provider_thread(transaction: &Transaction<'_>, run: &Run) -> rusqlite::Result<bool> {
    let current: Option<(Option<String>, Option<i64>)> = transaction
        .prepare_cached(
            "SELECT json_extract(r.payload_json, '$.activeAttemptId'), p.last_run_ordinal \
             FROM orchestration_v2_projection_provider_threads p \
             JOIN orchestration_v2_projection_runs r ON r.run_id = ?1 AND r.thread_id = p.thread_id \
             WHERE p.provider_thread_id = ?2 LIMIT 1",
        )?
        .query_row([run.id(), &run.provider_thread_id], |row| {
            Ok((row.get(0)?, row.get(1)?))
        })
        .optional()?;
    Ok(current.is_some_and(|(attempt, ordinal)| {
        attempt.as_deref() == Some(run.attempt_id()) && ordinal == run.run["ordinal"].as_i64()
    }))
}

/// `flushIdleAssistantText`: the held snapshots due now, delivered whole.
fn flush_idle(
    transaction: &Transaction<'_>,
    batch: &mut Batch,
    run: &Run,
    state: &mut State,
) -> rusqlite::Result<()> {
    if state.idle_closed {
        return Ok(());
    }
    let now = Timestamp::now().as_millisecond();
    for event in state.filter.take_idle_flushes(now) {
        let thread = match event["type"].as_str() {
            Some("message.updated") => &event["message"]["threadId"],
            _ => &event["turnItem"]["threadId"],
        };
        // Settling the root run closed its messages.
        if state.finalized && thread == run.thread_id.as_str() {
            continue;
        }
        ingest_delivered(transaction, batch, run, state, &event, &event)?;
    }
    Ok(())
}

/// `writeFinalRunEvents`: the attempt, the run and its root node settled with the turn's status,
/// the provider thread idle, and the checkpoint effect, if the run is still running.
fn finalize(
    transaction: &Transaction<'_>,
    batch: &mut Batch,
    run: &Run,
    state: &mut State,
    terminal: &Value,
) -> rusqlite::Result<()> {
    if state.finalized {
        return Ok(());
    }
    state.finalized = true;
    state.idle_closed = true;
    if !run_current(
        transaction,
        &run.thread_id,
        run.id(),
        run.attempt_id(),
        "running",
    )? {
        return Ok(());
    }
    let status = terminal["status"].as_str().unwrap_or("failed");
    if status == "interrupted" {
        tracing::warn!(
            run = run.id(),
            "own mode does not record why a provider stopped a turn yet"
        );
    }
    let completed_at = iso(Timestamp::now().as_millisecond());
    let settled = |payload: &Map<String, Value>| {
        let mut payload = payload.clone();
        payload.insert("status".into(), json!(status));
        payload.insert("completedAt".into(), json!(completed_at));
        payload
    };
    let attempt = settled(&run.attempt);
    let mut finished_run = settled(&run.run);
    finished_run.shift_remove("delegatedCompletion");
    let mut root = settled(&run.root_node);
    root.insert("checkpointScopeId".into(), json!(run.scope_id));
    let mut provider_thread = state.latest_provider_thread.clone();
    let thread_status = if terminal["threadDisposition"] == "broken" {
        "error"
    } else {
        "idle"
    };
    provider_thread.insert("status".into(), json!(thread_status));
    provider_thread.insert("updatedAt".into(), json!(completed_at));
    let run_scoped = |kind: &'static str, payload: Map<String, Value>| Domain {
        kind,
        thread_id: run.thread_id.clone(),
        run_id: Some(run.id().to_owned()),
        node_id: Some(run.root_id().to_owned()),
        provider_instance_id: Some(run.instance_id.clone()),
        occurred_at: completed_at.clone(),
        payload,
        ..Domain::default()
    };
    let mut events = [
        run_scoped("run-attempt.updated", attempt),
        run_scoped("run.updated", finished_run),
        run_scoped("node.updated", root),
        Domain {
            kind: "provider-thread.updated",
            thread_id: run.thread_id.clone(),
            provider_instance_id: Some(run.instance_id.clone()),
            occurred_at: completed_at.clone(),
            payload: provider_thread,
            ..Domain::default()
        },
    ];
    write_events(transaction, batch, &mut events, &[Writer::default(); 4])?;
    if matches!(status, "completed" | "interrupted" | "cancelled") {
        let command_id = format!("command:effect:checkpoint.capture:{}", run.id());
        crate::own::threads::effects::enqueue(
            transaction,
            &command_id,
            &run.thread_id,
            &[Effect {
                id: format!("effect:checkpoint.capture:{}", run.id()),
                request: json!({
                    "type": "checkpoint.capture",
                    "runId": run.id(),
                    "scopeId": run.scope_id,
                }),
            }],
        )?;
        state.queued_effects = true;
    }
    Ok(())
}
