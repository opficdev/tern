//! One thread's conversation, kept current from the thread stream.
//!
//! Ported from `upstream/packages/client-runtime/src/state/orchestrationV2Projection.ts`
//! and the visibility rules in `upstream/packages/shared/src/orchestrationV2Timeline.ts`.

use std::collections::HashMap;

use tern_protocol::ids::{RunId, RuntimeRequestId, ThreadId, TurnItemId};

use crate::timeline::{self, Entry};
use tern_protocol::thread::{
    ApprovalDecision, ApprovalOption, MessageRole, ProjectedTurnItem, PromptSuggestion,
    ProviderSession, ResponseCapabilityKind, Run, RunAttempt, RunAttemptStatus, RunStatus,
    RuntimeRequestKind, RuntimeRequestStatus, ThreadChange, ThreadProjection, ThreadStreamItem,
    TurnItem, TurnItemContent, TurnItemVisibility, UserInputQuestion, UserMessageInputIntent,
};

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Thread {
    /// The last change applied. Pass as `after_sequence` to resume.
    pub sequence: u64,
    /// `None` until the first snapshot lands.
    pub projection: Option<ThreadProjection>,
    /// Whether the thread is current as of the moment the client subscribed.
    pub synchronized: bool,
}

/// Who wrote a [`Message`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Author {
    User,
    Assistant,
}

/// One message of the conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message<'a> {
    pub id: &'a TurnItemId,
    pub author: Author,
    pub text: &'a str,
    /// Whether more of the text is still on its way.
    pub streaming: bool,
    /// The names of what came with it, such as images.
    pub attachments: Vec<&'a str>,
    /// For a finished answer, the thread and run a fork from it starts at.
    pub fork: Option<(&'a ThreadId, &'a RunId)>,
    /// For an answer, its status when it did not complete, such as
    /// `interrupted`.
    pub unfinished: Option<&'static str>,
    /// ISO 8601: when it last changed.
    pub updated_at: Option<&'a str>,
}

/// A message waiting for the run under way to end.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct QueuedMessage<'a> {
    /// The run it starts, which cancelling it drops.
    pub run: &'a RunId,
    pub text: &'a str,
    /// Whether it carries attachments, such as images.
    pub attachments: bool,
    /// The run under way it can join now instead of waiting, when the
    /// provider can take it.
    pub steer_into: Option<&'a RunId>,
}

/// An approval the provider waits on.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingApproval<'a> {
    pub request_id: &'a RuntimeRequestId,
    pub kind: RuntimeRequestKind,
    /// What it asks to do, such as the command to run.
    pub prompt: Option<&'a str>,
    pub reason: Option<&'a str>,
    /// The choices to offer, in the order to show them.
    pub options: Vec<ApprovalOption>,
    /// Whether an answer can still reach the provider. When its process is
    /// gone, only interrupting or restarting the run helps.
    pub can_respond: bool,
}

impl PendingApproval<'_> {
    /// The usual choices, for a request that brings none of its own.
    fn default_options() -> Vec<ApprovalOption> {
        [
            (ApprovalDecision::Cancel, "Cancel"),
            (ApprovalDecision::Decline, "Decline"),
            (
                ApprovalDecision::AcceptForSession,
                "Always allow this session",
            ),
            (ApprovalDecision::Accept, "Approve"),
        ]
        .into_iter()
        .map(|(decision, label)| ApprovalOption {
            decision,
            label: label.to_owned(),
            warning: None,
        })
        .collect()
    }
}

/// Questions the provider waits on answers to.
#[derive(Debug, Clone, PartialEq)]
pub struct PendingQuestions<'a> {
    pub request_id: &'a RuntimeRequestId,
    pub questions: &'a [UserInputQuestion],
    /// Whether answers can still reach the provider.
    pub can_respond: bool,
}

impl Thread {
    /// Applies one stream item and reports whether the thread changed.
    pub fn apply(&mut self, item: ThreadStreamItem) -> bool {
        match item {
            ThreadStreamItem::Snapshot {
                snapshot_sequence,
                projection,
            } => {
                self.sequence = snapshot_sequence;
                self.projection = Some(*projection);
                true
            }
            ThreadStreamItem::Synchronized => {
                self.synchronized = true;
                false
            }
            ThreadStreamItem::Event { sequence, event } => {
                // A snapshot or an earlier event already covers it.
                if sequence <= self.sequence {
                    return false;
                }
                self.sequence = sequence;
                match &mut self.projection {
                    Some(projection) if projection.thread.id == event.thread_id => {
                        apply_change(projection, event.change)
                    }
                    _ => false,
                }
            }
            ThreadStreamItem::Unknown => false,
        }
    }

    /// The messages waiting in the queue, in the order they will go. They join
    /// the conversation when their run starts.
    pub fn queued_messages(&self) -> Vec<QueuedMessage<'_>> {
        let Some(projection) = &self.projection else {
            return Vec::new();
        };
        let steer_target = steer_target(projection);
        let mut queued: Vec<((u64, u64), QueuedMessage<'_>)> = projection
            .messages
            .iter()
            .filter(|message| message.role == MessageRole::User)
            .filter_map(|message| {
                let run = projection
                    .runs
                    .iter()
                    .find(|run| Some(&run.id) == message.run_id.as_ref())?;
                // As `deriveThreadQueueWorkflowState` in
                // `upstream/packages/client-runtime/src/state/threadWorkflows.ts`.
                (run.status == RunStatus::Queued).then_some((
                    (run.queue_position.unwrap_or(run.ordinal), run.ordinal),
                    QueuedMessage {
                        run: &run.id,
                        text: &message.text,
                        attachments: !message.attachments.is_empty(),
                        steer_into: steer_target.filter(|_| !run.fresh_context),
                    },
                ))
            })
            .collect();
        queued.sort_by_key(|(order, _)| *order);
        queued.into_iter().map(|(_, message)| message).collect()
    }

    /// The prompt to suggest the user sends next: `suggestion`, while it is
    /// for the thread's latest run, that run completed, and nothing waits on
    /// the user. `dismissed` names the run whose suggestion the user put away.
    ///
    /// Ported from `usePromptSuggestion` in
    /// `upstream/apps/web/src/components/chat/usePromptSuggestion.ts` and the
    /// checks around it in `ChatComposer.tsx`.
    pub fn suggested_prompt<'a>(
        &self,
        suggestion: Option<&'a PromptSuggestion>,
        dismissed: Option<&RunId>,
    ) -> Option<&'a PromptSuggestion> {
        let suggestion = suggestion?;
        let projection = self.projection.as_ref()?;
        let latest = projection.runs.iter().max_by_key(|run| run.ordinal)?;
        let current = latest.id == suggestion.run_id
            && latest.status == RunStatus::Completed
            && dismissed != Some(&suggestion.run_id)
            && !suggestion.text.trim().is_empty();
        let waiting = self.is_working()
            || !self.pending_approvals().is_empty()
            || !self.pending_questions().is_empty();
        (current && !waiting).then_some(suggestion)
    }

    /// Whether a run is under way or about to be. A held queue waits for the
    /// user, so it is not work.
    pub fn is_working(&self) -> bool {
        self.projection
            .iter()
            .flat_map(|projection| &projection.runs)
            .any(|run| run.status.is_live() && !(run.status == RunStatus::Queued && run.queue_held))
    }

    /// Whether queued messages wait for the user to resume the queue, as they
    /// do after a stop.
    pub fn queue_held(&self) -> bool {
        self.projection
            .iter()
            .flat_map(|projection| &projection.runs)
            .any(|run| run.status == RunStatus::Queued && run.queue_held)
    }

    /// The approvals the provider waits on, oldest first.
    ///
    /// Ported from `derivePendingThreadRequests` in
    /// `upstream/packages/client-runtime/src/state/threadRequests.ts`.
    pub fn pending_approvals(&self) -> Vec<PendingApproval<'_>> {
        let Some(projection) = &self.projection else {
            return Vec::new();
        };
        projection
            .runtime_requests
            .iter()
            .filter(|request| request.status == RuntimeRequestStatus::Pending)
            // Questions take answers, not a decision, and the other two are
            // handled without the user.
            .filter(|request| {
                !matches!(
                    request.kind,
                    RuntimeRequestKind::UserInput
                        | RuntimeRequestKind::AuthRefresh
                        | RuntimeRequestKind::DynamicToolCall
                )
            })
            .map(|request| {
                // The item says what the request is about. Without it the
                // request still waits, so it is still offered.
                let item =
                    projection
                        .turn_items
                        .iter()
                        .rev()
                        .find_map(|item| match &item.content {
                            TurnItemContent::ApprovalRequest {
                                request_id,
                                prompt,
                                reason,
                                options,
                                ..
                            } if request_id == &request.id => Some((prompt, reason, options)),
                            _ => None,
                        });
                let (prompt, reason, options) = item.unwrap_or((&None, &None, &None));
                let options = match options {
                    // A decision this client does not know cannot be sent.
                    Some(options) => options
                        .iter()
                        .filter(|option| option.decision != ApprovalDecision::Unknown)
                        .cloned()
                        .collect(),
                    None => PendingApproval::default_options(),
                };
                PendingApproval {
                    request_id: &request.id,
                    kind: request.kind,
                    prompt: prompt.as_deref().filter(|prompt| !prompt.is_empty()),
                    reason: reason.as_deref().filter(|reason| !reason.is_empty()),
                    options,
                    can_respond: request.response_capability.kind == ResponseCapabilityKind::Live,
                }
            })
            .collect()
    }

    /// The questions the provider waits on answers to, oldest first. A request
    /// whose item has not arrived has no questions to show yet, so it is left
    /// out.
    ///
    /// Ported from `derivePendingThreadRequests` in
    /// `upstream/packages/client-runtime/src/state/threadRequests.ts`.
    pub fn pending_questions(&self) -> Vec<PendingQuestions<'_>> {
        let Some(projection) = &self.projection else {
            return Vec::new();
        };
        projection
            .runtime_requests
            .iter()
            .filter(|request| {
                request.status == RuntimeRequestStatus::Pending
                    && request.kind == RuntimeRequestKind::UserInput
            })
            .filter_map(|request| {
                let questions = projection
                    .turn_items
                    .iter()
                    .rev()
                    .find_map(|item| match &item.content {
                        TurnItemContent::UserInputRequest {
                            request_id,
                            questions,
                        } if request_id == &request.id => Some(questions),
                        _ => None,
                    })?;
                Some(PendingQuestions {
                    request_id: &request.id,
                    questions,
                    can_respond: request.response_capability.kind
                        != ResponseCapabilityKind::NotResumable,
                })
            })
            .collect()
    }

    /// The conversation in display order.
    pub fn timeline(&self) -> Vec<Entry<'_>> {
        static NONE: std::sync::LazyLock<HashMap<TurnItemId, TurnItem>> =
            std::sync::LazyLock::new(HashMap::new);
        self.timeline_with(&NONE)
    }

    /// The conversation in display order, with the details of `fetched` items.
    pub fn timeline_with<'a>(
        &'a self,
        fetched: &'a HashMap<TurnItemId, TurnItem>,
    ) -> Vec<Entry<'a>> {
        self.projection
            .as_ref()
            .map(|projection| timeline::entries(&projection.visible_turn_items, fetched))
            .unwrap_or_default()
    }

    /// The messages of the conversation in display order.
    pub fn messages(&self) -> impl Iterator<Item = Message<'_>> {
        self.timeline().into_iter().filter_map(|entry| match entry {
            Entry::Message(message) => Some(message),
            _ => None,
        })
    }
}

fn apply_change(projection: &mut ThreadProjection, change: ThreadChange) -> bool {
    match change {
        ThreadChange::Run(run) => {
            let left_the_queue = run.status != RunStatus::Queued
                && projection
                    .runs
                    .iter()
                    .any(|known| known.id == run.id && known.status == RunStatus::Queued);
            let id = run.id.clone();
            upsert(&mut projection.runs, run, |run| &run.id);
            drop_hidden_rows(projection);
            if left_the_queue {
                restore_queued_input(projection, &id);
            }
            true
        }
        ThreadChange::RunAttempt(attempt) => {
            upsert(&mut projection.attempts, attempt, |attempt| &attempt.id);
            drop_hidden_rows(projection);
            true
        }
        ThreadChange::TurnItem(item) => {
            let item = *item;
            // Streamed updates land on the newest items, so search from the end.
            let known = projection
                .turn_items
                .iter()
                .rposition(|known| known.id == item.id);
            // Only interrupt requests can change whether another item shows.
            let recheck_rows = is_interrupt_request(&item)
                || known.is_some_and(|index| is_interrupt_request(&projection.turn_items[index]));
            match known {
                Some(index) => projection.turn_items[index] = item.clone(),
                None => projection.turn_items.push(item.clone()),
            }
            if recheck_rows {
                drop_hidden_rows(projection);
            }
            if is_shown(projection, &item) {
                show(&mut projection.visible_turn_items, item);
            } else {
                hide(&mut projection.visible_turn_items, &item.id);
            }
            true
        }
        ThreadChange::Message(message) => {
            upsert(&mut projection.messages, message, |message| &message.id);
            true
        }
        ThreadChange::RuntimeRequest(request) => {
            upsert(&mut projection.runtime_requests, request, |request| {
                &request.id
            });
            true
        }
        ThreadChange::Thread(thread) => {
            projection.thread = thread;
            true
        }
        ThreadChange::ProviderSession(session) => {
            upsert(&mut projection.provider_sessions, session, |session| {
                &session.id
            });
            true
        }
        ThreadChange::ProviderSessionDetached(detached) => {
            projection
                .provider_sessions
                .retain(|session| session.id != detached.provider_session_id);
            true
        }
        ThreadChange::ProviderThread(provider_thread) => {
            // The thread moves to a provider thread once one really serves it.
            if provider_thread.app_thread_id.as_ref() == Some(&projection.thread.id)
                && !provider_thread.is_queued_placeholder()
            {
                projection.thread.active_provider_thread_id = Some(provider_thread.id.clone());
            }
            upsert(
                &mut projection.provider_threads,
                provider_thread,
                |thread| &thread.id,
            );
            true
        }
        ThreadChange::ProviderTurn(turn) => {
            upsert(&mut projection.provider_turns, turn, |turn| &turn.id);
            true
        }
        ThreadChange::Other => false,
    }
}

/// The run under way a queued message can join now, if any.
///
/// Ported from `deriveThreadQueueWorkflowState` in
/// `upstream/packages/client-runtime/src/state/threadWorkflows.ts`, short of
/// compaction, which tern does not start.
fn steer_target(projection: &ThreadProjection) -> Option<&RunId> {
    let active = projection.runs.iter().rev().find(|run| {
        matches!(
            run.status,
            RunStatus::Preparing | RunStatus::Starting | RunStatus::Running | RunStatus::Waiting
        )
    })?;
    // The server refuses to steer into a run that Stop has reached.
    let stop_requested = projection
        .turn_items
        .iter()
        .any(|item| item.run_id.as_ref() == Some(&active.id) && is_interrupt_request(item));
    if stop_requested {
        return None;
    }
    let turns = provider_session(projection, active).map(|session| &session.capabilities.turns);
    let can_steer = turns.is_some_and(|turns| {
        turns.supports_active_steering
            || (turns.supports_interrupt && turns.supports_steering_by_interrupt_restart)
    });
    let steerable_turn = active.status == RunStatus::Running
        && active.active_attempt_id.as_ref().is_some_and(|attempt| {
            projection.provider_turns.iter().any(|turn| {
                turn.run_attempt_id.as_ref() == Some(attempt) && turn.status == "running"
            })
        });
    let starting = matches!(active.status, RunStatus::Preparing | RunStatus::Starting);
    // Before the session attaches, a steer can wait for its provider turn.
    let allowed = (starting && (turns.is_none() || can_steer)) || (steerable_turn && can_steer);
    allowed.then_some(&active.id)
}

/// The provider session serving `active`, or else the thread's latest live
/// one.
///
/// Ported from `resolveThreadProviderSession` in
/// `upstream/packages/client-runtime/src/state/threadWorkflows.ts`.
fn provider_session<'a>(
    projection: &'a ThreadProjection,
    active: &Run,
) -> Option<&'a ProviderSession> {
    let provider_thread_id = active
        .provider_thread_id
        .as_ref()
        .or(projection.thread.active_provider_thread_id.as_ref());
    let provider_thread = provider_thread_id
        .and_then(|id| {
            projection
                .provider_threads
                .iter()
                .find(|thread| &thread.id == id)
        })
        .or_else(|| {
            projection.provider_threads.iter().find(|thread| {
                thread.app_thread_id.as_ref() == Some(&projection.thread.id)
                    && thread.provider_session_id.is_some()
            })
        });
    match provider_thread.and_then(|thread| thread.provider_session_id.as_ref()) {
        Some(id) => projection
            .provider_sessions
            .iter()
            .find(|session| &session.id == id),
        None => projection
            .provider_sessions
            .iter()
            .rev()
            .find(|session| session.status != "stopped" && session.status != "error"),
    }
}

fn is_interrupt_request(item: &TurnItem) -> bool {
    item.content == TurnItemContent::RunInterruptRequest
}

fn is_queued_input(item: &TurnItem) -> bool {
    matches!(
        item.content,
        TurnItemContent::UserMessage {
            input_intent: UserMessageInputIntent::QueuedTurn,
            ..
        }
    )
}

/// A run that started received its queued input, even if recovery cancelled it later.
fn is_held(run: &Run) -> bool {
    run.status == RunStatus::Queued
        || (run.status == RunStatus::Cancelled && run.started_at.is_none())
}

/// Whether an item of this thread belongs in the conversation.
fn is_shown(projection: &ThreadProjection, item: &TurnItem) -> bool {
    shows(
        &projection.runs,
        &projection.attempts,
        &projection.turn_items,
        item,
    )
}

fn shows(runs: &[Run], attempts: &[RunAttempt], items: &[TurnItem], item: &TurnItem) -> bool {
    let run = item
        .run_id
        .as_ref()
        .and_then(|id| runs.iter().find(|run| &run.id == id));
    if let Some(run) = run {
        if run.status == RunStatus::RolledBack {
            return false;
        }
        // A steer can return to the queue before delivery. Its item stays out of
        // the conversation until its run starts, and for good if it never does.
        if is_queued_input(item) && is_held(run) {
            return false;
        }
    }
    !is_superseded_interrupt(attempts, items, item)
}

/// Whether the item is the result of an interrupt that a steer replaced. A
/// stop-then-steer leaves a matching request and its result stays. A plain
/// steer leaves no request, and its result would only be noise.
fn is_superseded_interrupt(attempts: &[RunAttempt], items: &[TurnItem], item: &TurnItem) -> bool {
    let (TurnItemContent::RunInterruptResult, Some(run_id), Some(node_id)) =
        (&item.content, &item.run_id, &item.node_id)
    else {
        return false;
    };
    attempts.iter().any(|attempt| {
        &attempt.run_id == run_id
            && &attempt.root_node_id == node_id
            && attempt.status == RunAttemptStatus::Superseded
    }) && !items.iter().any(|candidate| {
        is_interrupt_request(candidate) && candidate.run_id.as_ref() == Some(run_id)
    })
}

/// Takes the rows a run or attempt change has hidden out of the conversation.
/// Their items stay in `turn_items`.
fn drop_hidden_rows(projection: &mut ThreadProjection) {
    let ThreadProjection {
        runs,
        attempts,
        turn_items,
        visible_turn_items,
        ..
    } = projection;
    let before = visible_turn_items.len();
    visible_turn_items.retain(|row| {
        row.visibility != TurnItemVisibility::Local || shows(runs, attempts, turn_items, &row.item)
    });
    if visible_turn_items.len() != before {
        renumber(visible_turn_items);
    }
}

/// Brings back the input of a run that has left the queue. The item's own
/// update can arrive before or after the run's.
fn restore_queued_input(projection: &mut ThreadProjection, run: &RunId) {
    let restored: Vec<TurnItem> = projection
        .turn_items
        .iter()
        .filter(|item| item.run_id.as_ref() == Some(run) && is_queued_input(item))
        .filter(|item| is_shown(projection, item))
        .cloned()
        .collect();
    for item in restored {
        show(&mut projection.visible_turn_items, item);
    }
}

/// Puts an item of this thread into the conversation, replacing its old row.
fn show(rows: &mut Vec<ProjectedTurnItem>, item: TurnItem) {
    let known = rows.iter().rposition(|row| row.source_item_id == item.id);
    if let Some(index) = known {
        let row = &mut rows[index];
        if row.visibility == TurnItemVisibility::Local
            && row.source_thread_id == item.thread_id
            && row.item.ordinal == item.ordinal
        {
            // The common case: a streamed update to a row that keeps its place.
            row.item = item;
            return;
        }
        rows.remove(index);
    }
    // The item goes before the first later local row. Upstream breaks a tie
    // between equal ordinals with a locale-aware comparison of the ids. They
    // are ASCII, so comparing them as plain text orders them the same way.
    let position = rows
        .iter()
        .position(|row| {
            row.visibility == TurnItemVisibility::Local
                && (row.item.ordinal, &row.item.id) > (item.ordinal, &item.id)
        })
        .unwrap_or(rows.len());
    rows.insert(
        position,
        ProjectedTurnItem {
            position: 0,
            visibility: TurnItemVisibility::Local,
            source_thread_id: item.thread_id.clone(),
            source_item_id: item.id.clone(),
            item,
        },
    );
    renumber(rows);
}

fn hide(rows: &mut Vec<ProjectedTurnItem>, item: &TurnItemId) {
    if let Some(index) = rows.iter().position(|row| &row.source_item_id == item) {
        rows.remove(index);
        renumber(rows);
    }
}

fn renumber(rows: &mut [ProjectedTurnItem]) {
    for (position, row) in rows.iter_mut().enumerate() {
        row.position = position as u32;
    }
}

/// Replaces the entity with the same id in place, or appends a new one.
fn upsert<T, K: PartialEq>(entities: &mut Vec<T>, entity: T, key: impl Fn(&T) -> &K) {
    match entities
        .iter()
        .position(|existing| key(existing) == key(&entity))
    {
        Some(index) => entities[index] = entity,
        None => entities.push(entity),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::rpc::{ServerMessage, decode_frame};
    use tern_protocol::thread::ThreadEvent;
    use tern_protocol::thread::TurnItemStatus;
    use tern_protocol::thread::{
        ProviderCapabilities, ProviderThread, ProviderTurn, TurnCapabilities,
    };

    /// The frames `tern-protocol` records from an upstream server: a thread
    /// that takes one message and answers with a turn that waits for an
    /// approval. It holds three snapshots: of the empty thread, of the thread
    /// while the approval waits, and of the thread after the turn.
    fn recorded_items() -> Vec<ThreadStreamItem> {
        include_str!("../../protocol/tests/fixtures/thread-stream.jsonl")
            .lines()
            .flat_map(|frame| decode_frame(frame).unwrap())
            .flat_map(|message| match message {
                ServerMessage::Chunk { values, .. } => values,
                other => panic!("expected only chunks, got {other:?}"),
            })
            .map(|value| serde_json::from_value(value).unwrap())
            .collect()
    }

    /// The thread after every recorded item.
    fn recorded_thread() -> Thread {
        let mut thread = Thread::default();
        for item in recorded_items() {
            thread.apply(item);
        }
        thread
    }

    fn projection(thread: &Thread) -> &ThreadProjection {
        thread.projection.as_ref().unwrap()
    }

    fn texts(thread: &Thread) -> Vec<(Author, &str)> {
        thread
            .messages()
            .map(|message| {
                (
                    message.author,
                    message.text.split('\n').next().unwrap_or_default(),
                )
            })
            .collect()
    }

    fn event(thread: &Thread, sequence: u64, change: ThreadChange) -> ThreadStreamItem {
        ThreadStreamItem::Event {
            sequence,
            event: ThreadEvent {
                thread_id: projection(thread).thread.id.clone(),
                change,
            },
        }
    }

    /// The user's message and the run it started.
    fn first_message(thread: &Thread) -> (TurnItem, Run) {
        let item = projection(thread).turn_items[0].clone();
        assert!(matches!(item.content, TurnItemContent::UserMessage { .. }));
        let run = projection(thread).runs[0].clone();
        assert_eq!(item.run_id.as_ref(), Some(&run.id));
        (item, run)
    }

    #[test]
    fn following_the_events_reaches_the_servers_next_snapshot() {
        let mut thread = Thread::default();
        let mut compared = 0;
        for item in recorded_items() {
            if let (ThreadStreamItem::Snapshot { projection, .. }, Some(followed)) =
                (&item, &thread.projection)
            {
                assert_eq!(followed, &**projection);
                compared += 1;
            }
            thread.apply(item);
        }
        assert_eq!(compared, 2);
        assert!(thread.synchronized);
    }

    /// The thread as the second recorded snapshot holds it: the provider
    /// waits for approval to change files.
    fn waiting_thread() -> Thread {
        let mut thread = Thread::default();
        let snapshot = recorded_items()
            .into_iter()
            .filter(|item| matches!(item, ThreadStreamItem::Snapshot { .. }))
            .nth(1)
            .unwrap();
        thread.apply(snapshot);
        thread
    }

    fn decisions(approval: &PendingApproval<'_>) -> Vec<ApprovalDecision> {
        approval
            .options
            .iter()
            .map(|option| option.decision)
            .collect()
    }

    #[test]
    fn offers_the_approval_the_provider_waits_on() {
        let thread = waiting_thread();
        let approvals = thread.pending_approvals();
        assert_eq!(approvals.len(), 1);
        let approval = &approvals[0];
        assert_eq!(approval.kind, RuntimeRequestKind::FileChange);
        assert!(approval.can_respond);
        assert_eq!(
            decisions(approval),
            [
                ApprovalDecision::Cancel,
                ApprovalDecision::Decline,
                ApprovalDecision::AcceptForSession,
                ApprovalDecision::Accept,
            ],
        );
    }

    #[test]
    fn an_answered_approval_is_no_longer_offered() {
        let mut thread = waiting_thread();
        let mut request = projection(&thread).runtime_requests[0].clone();
        request.status = RuntimeRequestStatus::Resolved;
        let sequence = thread.sequence + 1;
        assert!(thread.apply(event(
            &thread,
            sequence,
            ThreadChange::RuntimeRequest(request)
        )));
        assert!(thread.pending_approvals().is_empty());

        // The recording ends with every request answered.
        assert!(recorded_thread().pending_approvals().is_empty());
    }

    #[test]
    fn a_request_whose_provider_is_gone_cannot_be_answered() {
        let mut thread = waiting_thread();
        let projection = thread.projection.as_mut().unwrap();
        projection.runtime_requests[0].response_capability.kind =
            ResponseCapabilityKind::NotResumable;
        assert!(!thread.pending_approvals()[0].can_respond);
    }

    #[test]
    fn offers_the_providers_own_choices_it_knows() {
        let mut thread = waiting_thread();
        let projection = thread.projection.as_mut().unwrap();
        let request_id = projection.runtime_requests[0].id.clone();
        let item = projection
            .turn_items
            .iter_mut()
            .find(|item| matches!(&item.content, TurnItemContent::ApprovalRequest { request_id: id, .. } if *id == request_id))
            .unwrap();
        let TurnItemContent::ApprovalRequest {
            prompt, options, ..
        } = &mut item.content
        else {
            unreachable!();
        };
        *prompt = Some("rm -rf build".into());
        let option = |decision, label: &str| ApprovalOption {
            decision,
            label: label.into(),
            warning: None,
        };
        *options = Some(vec![
            option(ApprovalDecision::AcceptAlways, "Always"),
            option(ApprovalDecision::Unknown, "Later"),
            option(ApprovalDecision::Decline, "No"),
        ]);

        let approvals = thread.pending_approvals();
        assert_eq!(approvals[0].prompt, Some("rm -rf build"));
        assert_eq!(
            decisions(&approvals[0]),
            [ApprovalDecision::AcceptAlways, ApprovalDecision::Decline],
        );
    }

    #[test]
    fn a_request_without_its_item_is_still_offered() {
        let mut thread = waiting_thread();
        let projection = thread.projection.as_mut().unwrap();
        projection
            .turn_items
            .retain(|item| !matches!(item.content, TurnItemContent::ApprovalRequest { .. }));
        let approvals = thread.pending_approvals();
        assert_eq!(approvals.len(), 1);
        assert_eq!(approvals[0].prompt, None);
        assert_eq!(approvals[0].options.len(), 4);
    }

    #[test]
    fn questions_and_requests_the_user_does_not_answer_are_not_approvals() {
        for kind in [
            RuntimeRequestKind::UserInput,
            RuntimeRequestKind::AuthRefresh,
            RuntimeRequestKind::DynamicToolCall,
        ] {
            let mut thread = waiting_thread();
            thread.projection.as_mut().unwrap().runtime_requests[0].kind = kind;
            assert!(thread.pending_approvals().is_empty(), "{kind:?}");
        }
    }

    /// The recorded `question` scenario: one question, asked and answered.
    fn question_items() -> Vec<ThreadStreamItem> {
        include_str!("../../protocol/tests/fixtures/thread-question.jsonl")
            .lines()
            .flat_map(|frame| decode_frame(frame).unwrap())
            .flat_map(|message| match message {
                ServerMessage::Chunk { values, .. } => values,
                other => panic!("expected only chunks, got {other:?}"),
            })
            .map(|value| serde_json::from_value(value).unwrap())
            .collect()
    }

    #[test]
    fn offers_the_questions_the_provider_waits_on() {
        let mut thread = Thread::default();
        let mut asked = Vec::new();
        for item in question_items() {
            thread.apply(item);
            asked.push(thread.pending_questions().len());
        }
        asked.dedup();
        // None, then the question until it is answered, then none.
        assert_eq!(asked, [0, 1, 0]);
        // A question is not an approval.
        assert!(thread.pending_approvals().is_empty());
    }

    #[test]
    fn reads_the_question_while_it_waits() {
        let mut thread = Thread::default();
        for item in question_items() {
            thread.apply(item);
            if let [pending] = thread.pending_questions().as_slice() {
                assert!(pending.can_respond);
                assert_eq!(pending.questions.len(), 1);
                assert_eq!(pending.questions[0].options.len(), 2);
                assert_eq!(pending.questions[0].allow_custom_answer, Some(false));
                return;
            }
        }
        panic!("the question never waited");
    }

    #[test]
    fn lists_messages_queued_behind_the_run() {
        let mut thread = recorded_thread();
        assert!(thread.queued_messages().is_empty());
        let projection = thread.projection.as_mut().unwrap();
        let mut message = |ordinal: u64, text: &str, status: RunStatus| {
            let mut run = projection.runs[0].clone();
            run.id = RunId(format!("run-{ordinal}"));
            run.ordinal = ordinal;
            run.status = status;
            projection.runs.push(run);
            let mut message = projection.messages[0].clone();
            message.id = tern_protocol::ids::MessageId(format!("message-{ordinal}"));
            message.run_id = Some(RunId(format!("run-{ordinal}")));
            message.text = text.into();
            projection.messages.push(message);
        };
        message(3, "third", RunStatus::Queued);
        message(2, "second", RunStatus::Queued);
        // A run that started took its message into the conversation.
        message(4, "started", RunStatus::Running);
        let texts: Vec<&str> = thread
            .queued_messages()
            .iter()
            .map(|message| message.text)
            .collect();
        assert_eq!(texts, ["second", "third"]);
    }

    #[test]
    fn a_moved_message_goes_where_it_was_put() {
        let mut thread = recorded_thread();
        let projection = thread.projection.as_mut().unwrap();
        for (ordinal, position) in [(2, None), (3, Some(1))] {
            let mut run = projection.runs[0].clone();
            run.id = RunId(format!("run-{ordinal}"));
            run.ordinal = ordinal;
            run.status = RunStatus::Queued;
            run.queue_position = position;
            projection.runs.push(run);
            let mut message = projection.messages[0].clone();
            message.id = tern_protocol::ids::MessageId(format!("message-{ordinal}"));
            message.run_id = Some(RunId(format!("run-{ordinal}")));
            message.text = format!("sent {ordinal}");
            projection.messages.push(message);
        }
        let texts: Vec<&str> = thread
            .queued_messages()
            .iter()
            .map(|message| message.text)
            .collect();
        assert_eq!(texts, ["sent 3", "sent 2"]);
    }

    /// The recorded thread with a run under way in a provider session that
    /// steers as `turns` says, and one message queued behind it.
    fn running_with_queue(turns: TurnCapabilities) -> Thread {
        use tern_protocol::ids::{MessageId, ProviderSessionId, ProviderThreadId};
        let mut thread = recorded_thread();
        let projection = thread.projection.as_mut().unwrap();
        let attempt = projection.attempts[0].id.clone();
        let mut active = projection.runs[0].clone();
        active.id = RunId("active".into());
        active.ordinal = 2;
        active.status = RunStatus::Running;
        active.active_attempt_id = Some(attempt.clone());
        active.provider_thread_id = None;
        let mut queued = active.clone();
        queued.id = RunId("queued".into());
        queued.ordinal = 3;
        queued.status = RunStatus::Queued;
        queued.active_attempt_id = None;
        projection.runs.extend([active, queued]);
        let mut message = projection.messages[0].clone();
        message.id = MessageId("queued-message".into());
        message.run_id = Some(RunId("queued".into()));
        projection.messages.push(message);
        let session = ProviderSessionId("session".into());
        projection.thread.active_provider_thread_id = Some(ProviderThreadId("provider".into()));
        projection.provider_threads = vec![ProviderThread {
            id: ProviderThreadId("provider".into()),
            app_thread_id: Some(projection.thread.id.clone()),
            provider_session_id: Some(session.clone()),
            status: "active".into(),
            first_run_ordinal: Some(1),
            native_thread_ref: None,
        }];
        projection.provider_sessions = vec![ProviderSession {
            id: session,
            status: "ready".into(),
            capabilities: ProviderCapabilities { turns },
        }];
        projection.provider_turns = vec![ProviderTurn {
            id: "turn".into(),
            run_attempt_id: Some(attempt),
            status: "running".into(),
        }];
        thread
    }

    fn steer_into(thread: &Thread) -> Option<RunId> {
        let queued = thread.queued_messages();
        assert_eq!(queued.len(), 1);
        queued[0].steer_into.cloned()
    }

    fn restarts() -> TurnCapabilities {
        TurnCapabilities {
            supports_active_steering: false,
            supports_interrupt: true,
            supports_steering_by_interrupt_restart: true,
        }
    }

    #[test]
    fn a_queued_message_joins_a_running_turn_the_provider_can_steer() {
        let active = Some(RunId("active".into()));
        assert_eq!(steer_into(&running_with_queue(restarts())), active);
        let cannot = TurnCapabilities {
            supports_steering_by_interrupt_restart: false,
            ..restarts()
        };
        assert_eq!(steer_into(&running_with_queue(cannot)), None);
    }

    #[test]
    fn a_stopped_run_or_a_fresh_start_cannot_be_joined() {
        let mut stopped = running_with_queue(restarts());
        let projection = stopped.projection.as_mut().unwrap();
        let mut request = projection.turn_items[0].clone();
        request.id = TurnItemId("interrupt".into());
        request.run_id = Some(RunId("active".into()));
        request.content = TurnItemContent::RunInterruptRequest;
        projection.turn_items.push(request);
        assert_eq!(steer_into(&stopped), None);

        let mut fresh = running_with_queue(restarts());
        let projection = fresh.projection.as_mut().unwrap();
        projection.runs.last_mut().unwrap().fresh_context = true;
        assert_eq!(steer_into(&fresh), None);
    }

    #[test]
    fn a_starting_run_takes_a_steer_before_its_session_attaches() {
        let mut starting = running_with_queue(restarts());
        let projection = starting.projection.as_mut().unwrap();
        projection.provider_sessions.clear();
        projection.provider_turns.clear();
        let active = projection
            .runs
            .iter_mut()
            .find(|run| run.id.0 == "active")
            .unwrap();
        active.status = RunStatus::Starting;
        assert_eq!(steer_into(&starting), Some(RunId("active".into())));
        // Running without a provider turn to join, it cannot.
        let projection = starting.projection.as_mut().unwrap();
        let active = projection
            .runs
            .iter_mut()
            .find(|run| run.id.0 == "active")
            .unwrap();
        active.status = RunStatus::Running;
        assert_eq!(steer_into(&starting), None);
    }

    #[test]
    fn suggests_the_next_prompt_only_after_the_latest_run_completed() {
        let mut thread = recorded_thread();
        let run = projection(&thread).runs[0].id.clone();
        assert_eq!(projection(&thread).runs[0].status, RunStatus::Completed);
        let suggestion = |run: &RunId, text: &str| PromptSuggestion {
            run_id: run.clone(),
            text: text.into(),
        };
        let current = suggestion(&run, "Add tests for clamp");
        assert_eq!(
            thread.suggested_prompt(Some(&current), None),
            Some(&current)
        );
        // Put away for this run, it stays away.
        assert_eq!(thread.suggested_prompt(Some(&current), Some(&run)), None);
        assert_eq!(
            thread.suggested_prompt(Some(&suggestion(&run, "  ")), None),
            None
        );
        assert_eq!(thread.suggested_prompt(None, None), None);
        // A suggestion for an older run is out of date.
        let older = suggestion(&RunId("older".into()), "Old idea");
        assert_eq!(thread.suggested_prompt(Some(&older), None), None);
        // While a newer run works, there is nothing to suggest.
        let projection = thread.projection.as_mut().unwrap();
        let mut newer = projection.runs[0].clone();
        newer.id = RunId("newer".into());
        newer.ordinal += 1;
        newer.status = RunStatus::Running;
        projection.runs.push(newer);
        assert_eq!(thread.suggested_prompt(Some(&current), None), None);
    }

    #[test]
    fn a_held_queue_waits_for_the_user() {
        let mut thread = recorded_thread();
        assert!(!thread.is_working());
        let projection = thread.projection.as_mut().unwrap();
        let mut run = projection.runs[0].clone();
        run.id = RunId("queued".into());
        run.status = RunStatus::Queued;
        run.queue_held = true;
        projection.runs.push(run);
        assert!(thread.queue_held());
        assert!(!thread.is_working());
        thread
            .projection
            .as_mut()
            .unwrap()
            .runs
            .last_mut()
            .unwrap()
            .queue_held = false;
        assert!(!thread.queue_held());
        assert!(thread.is_working());
    }

    #[test]
    fn works_while_the_run_is_live() {
        let mut thread = Thread::default();
        let mut working = Vec::new();
        for item in recorded_items() {
            thread.apply(item);
            working.push(thread.is_working());
        }
        working.dedup();
        // Idle before the message, live through the approval, idle after the turn.
        assert_eq!(working, [false, true, false]);
    }

    #[test]
    fn lists_the_messages_in_order() {
        let thread = recorded_thread();
        assert_eq!(
            texts(&thread),
            [
                (Author::User, "hi"),
                (
                    Author::Assistant,
                    "The project has a single math module. I will add a `clamp` helper beside `sum`.",
                ),
                (Author::Assistant, "## Done"),
            ],
        );
        assert!(thread.messages().all(|message| !message.streaming));
    }

    #[test]
    fn a_streamed_update_replaces_its_row() {
        let mut thread = Thread::default();
        let mut lengths = Vec::new();
        for item in recorded_items() {
            let changed = thread.apply(item);
            let streaming: Vec<usize> = thread
                .messages()
                .filter(|message| message.streaming)
                .map(|message| message.text.len())
                .collect();
            if changed && !streaming.is_empty() {
                assert_eq!(streaming.len(), 1);
                lengths.push(streaming[0]);
            }
        }
        // The last answer streams in two parts before it completes.
        lengths.dedup();
        assert!(lengths.len() >= 2, "{lengths:?}");
        assert_eq!(texts(&recorded_thread()).len(), 3);
    }

    #[test]
    fn ignores_an_event_the_snapshot_already_covers() {
        let mut thread = recorded_thread();
        let before = thread.clone();
        let (mut item, _) = first_message(&thread);
        item.status = TurnItemStatus::Failed;

        let stale = event(
            &thread,
            thread.sequence,
            ThreadChange::TurnItem(Box::new(item)),
        );
        assert!(!thread.apply(stale));
        assert_eq!(thread, before);
    }

    #[test]
    fn ignores_an_event_of_another_thread() {
        let mut thread = recorded_thread();
        let before = projection(&thread).clone();
        let (mut item, _) = first_message(&thread);
        item.status = TurnItemStatus::Failed;
        let sequence = thread.sequence + 1;

        let foreign = ThreadStreamItem::Event {
            sequence,
            event: ThreadEvent {
                thread_id: tern_protocol::ids::ThreadId("another".into()),
                change: ThreadChange::TurnItem(Box::new(item)),
            },
        };
        assert!(!thread.apply(foreign));
        assert_eq!(projection(&thread), &before);
        // The cursor still moves, so a resume does not replay the event.
        assert_eq!(thread.sequence, sequence);
    }

    #[test]
    fn an_unknown_event_only_moves_the_cursor() {
        let mut thread = recorded_thread();
        let before = projection(&thread).clone();
        let sequence = thread.sequence + 5;

        assert!(!thread.apply(event(&thread, sequence, ThreadChange::Other)));
        assert_eq!(projection(&thread), &before);
        assert_eq!(thread.sequence, sequence);
    }

    #[test]
    fn a_new_item_lands_in_ordinal_order() {
        let mut thread = recorded_thread();
        let rows = projection(&thread).visible_turn_items.len();
        let (mut item, _) = first_message(&thread);
        // Between the second and the third recorded item.
        item.id = TurnItemId("turn-item:late".into());
        item.ordinal = projection(&thread).visible_turn_items[1].item.ordinal;

        let sequence = thread.sequence + 1;
        assert!(thread.apply(event(
            &thread,
            sequence,
            ThreadChange::TurnItem(Box::new(item))
        )));

        let visible = &projection(&thread).visible_turn_items;
        assert_eq!(visible.len(), rows + 1);
        let ordinals: Vec<u64> = visible.iter().map(|row| row.item.ordinal).collect();
        assert!(ordinals.is_sorted(), "{ordinals:?}");
        assert!(
            visible
                .iter()
                .enumerate()
                .all(|(position, row)| row.position as usize == position)
        );
        assert_eq!(
            visible
                .iter()
                .filter(|row| row.source_item_id.as_str() == "turn-item:late")
                .count(),
            1,
        );
    }

    #[test]
    fn a_rolled_back_run_leaves_the_conversation() {
        let mut thread = recorded_thread();
        let items = projection(&thread).turn_items.len();
        let (_, mut run) = first_message(&thread);
        run.status = RunStatus::RolledBack;

        let sequence = thread.sequence + 1;
        assert!(thread.apply(event(&thread, sequence, ThreadChange::Run(run))));

        assert!(projection(&thread).visible_turn_items.is_empty());
        assert_eq!(thread.messages().count(), 0);
        // The items stay, so a later change of the run can bring them back.
        assert_eq!(projection(&thread).turn_items.len(), items);
    }

    #[test]
    fn queued_input_shows_once_its_run_starts() {
        let mut thread = recorded_thread();
        let rows = projection(&thread).visible_turn_items.len();
        let (mut item, mut run) = first_message(&thread);
        let TurnItemContent::UserMessage { input_intent, .. } = &mut item.content else {
            unreachable!();
        };
        *input_intent = UserMessageInputIntent::QueuedTurn;
        run.status = RunStatus::Queued;
        run.started_at = None;
        let mut sequence = thread.sequence;
        let mut next = |thread: &mut Thread, change| {
            sequence += 1;
            let item = event(thread, sequence, change);
            thread.apply(item)
        };

        // The run goes back to the queue: its input leaves the conversation.
        assert!(next(
            &mut thread,
            ThreadChange::TurnItem(Box::new(item.clone()))
        ));
        assert!(next(&mut thread, ThreadChange::Run(run.clone())));
        assert_eq!(projection(&thread).visible_turn_items.len(), rows - 1);
        assert_eq!(texts(&thread)[0].0, Author::Assistant);

        // An update to the hidden item does not bring it back.
        assert!(next(
            &mut thread,
            ThreadChange::TurnItem(Box::new(item.clone()))
        ));
        assert_eq!(projection(&thread).visible_turn_items.len(), rows - 1);

        // A run cancelled before it started never delivered its input.
        run.status = RunStatus::Cancelled;
        assert!(next(&mut thread, ThreadChange::Run(run.clone())));
        assert_eq!(projection(&thread).visible_turn_items.len(), rows - 1);

        run.status = RunStatus::Queued;
        assert!(next(&mut thread, ThreadChange::Run(run.clone())));
        run.status = RunStatus::Starting;
        assert!(next(&mut thread, ThreadChange::Run(run)));
        assert_eq!(projection(&thread).visible_turn_items.len(), rows);
        assert_eq!(texts(&thread)[0], (Author::User, "hi"));
        assert_eq!(projection(&thread).visible_turn_items[0].position, 0);
    }

    #[test]
    fn pending_queued_input_is_not_a_message_yet() {
        let mut thread = recorded_thread();
        let (mut item, _) = first_message(&thread);
        let TurnItemContent::UserMessage { input_intent, .. } = &mut item.content else {
            unreachable!();
        };
        *input_intent = UserMessageInputIntent::QueuedTurn;
        item.status = TurnItemStatus::Pending;

        let sequence = thread.sequence + 1;
        assert!(thread.apply(event(
            &thread,
            sequence,
            ThreadChange::TurnItem(Box::new(item))
        )));
        // The row is there, as on the server, but it is not shown as a message.
        assert_eq!(
            projection(&thread).visible_turn_items[0].item.status,
            TurnItemStatus::Pending
        );
        assert_eq!(texts(&thread)[0].0, Author::Assistant);
    }

    #[test]
    fn a_superseded_interrupt_result_shows_only_with_its_request() {
        let mut thread = recorded_thread();
        let rows = projection(&thread).visible_turn_items.len();
        let (message, _) = first_message(&thread);
        let mut attempt = projection(&thread).attempts[0].clone();
        attempt.status = RunAttemptStatus::Superseded;
        let part = |id: &str, ordinal, content| TurnItem {
            id: TurnItemId(id.into()),
            node_id: Some(attempt.root_node_id.clone()),
            ordinal,
            content,
            ..message.clone()
        };
        let result = part(
            "turn-item:result",
            9_000_002,
            TurnItemContent::RunInterruptResult,
        );
        let request = part(
            "turn-item:request",
            9_000_001,
            TurnItemContent::RunInterruptRequest,
        );
        let mut sequence = thread.sequence;
        let mut next = |thread: &mut Thread, change| {
            sequence += 1;
            let item = event(thread, sequence, change);
            thread.apply(item)
        };

        // The result of a plain steer: its attempt is superseded and nothing asked for it.
        next(
            &mut thread,
            ThreadChange::TurnItem(Box::new(result.clone())),
        );
        assert_eq!(projection(&thread).visible_turn_items.len(), rows + 1);
        next(&mut thread, ThreadChange::RunAttempt(attempt));
        assert_eq!(projection(&thread).visible_turn_items.len(), rows);

        // A stop-then-steer leaves a request, and then both show.
        next(&mut thread, ThreadChange::TurnItem(Box::new(request)));
        assert_eq!(projection(&thread).visible_turn_items.len(), rows + 1);
        next(&mut thread, ThreadChange::TurnItem(Box::new(result)));
        assert_eq!(projection(&thread).visible_turn_items.len(), rows + 2);
    }
}
