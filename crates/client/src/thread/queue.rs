//! The messages waiting behind a run, whether one can join it now, and the prompt to suggest next.

use super::*;

impl Thread {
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
            || !self.pending_approvals(Locale::English).is_empty()
            || !self.pending_questions().is_empty();
        (current && !waiting).then_some(suggestion)
    }

    /// Whether queued messages wait for the user to resume the queue, as they
    /// do after a stop.
    pub fn queue_held(&self) -> bool {
        self.projection
            .iter()
            .flat_map(|projection| &projection.runs)
            .any(|run| run.status == RunStatus::Queued && run.queue_held)
    }
}

/// The run under way a queued message can join now, if any.
///
/// Ported from `deriveThreadQueueWorkflowState` in
/// `upstream/packages/client-runtime/src/state/threadWorkflows.ts`, short of
/// compaction, which tern does not start.
pub(super) fn steer_target(projection: &ThreadProjection) -> Option<&RunId> {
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
pub(super) fn provider_session<'a>(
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
