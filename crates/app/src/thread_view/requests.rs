//! Approvals and questions the provider waits on.

use super::*;

impl ThreadView {
    pub(super) fn respond(
        &mut self,
        request: RuntimeRequestId,
        decision: ApprovalDecision,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        if !self.responding.insert(request.clone()) {
            return;
        }
        self.command_error = None;
        cx.emit(ThreadViewEvent::Dispatch(command::respond_to_approval(
            thread, request, decision,
        )));
        cx.notify();
    }

    /// The pending question with this id, with the request it belongs to.
    pub(super) fn pending_question(
        &self,
        request: &RuntimeRequestId,
        question: &str,
    ) -> Option<UserInputQuestion> {
        self.thread
            .pending_questions()
            .into_iter()
            .find(|pending| pending.request_id == request)?
            .questions
            .iter()
            .find(|candidate| candidate.id == question)
            .cloned()
    }

    pub(super) fn toggle_option(
        &mut self,
        request: RuntimeRequestId,
        question: String,
        value: String,
        cx: &mut Context<Self>,
    ) {
        let Some(found) = self.pending_question(&request, &question) else {
            return;
        };
        let drafts = self.question_drafts.entry(request.clone()).or_default();
        let draft = questions::toggle(&found, drafts.get(&question), &value);
        drafts.insert(question.clone(), draft);
        cx.notify();
    }

    pub(super) fn set_typed_answer(
        &mut self,
        request: RuntimeRequestId,
        question: String,
        text: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(found) = self.pending_question(&request, &question) else {
            return;
        };
        let drafts = self.question_drafts.entry(request).or_default();
        let draft = questions::set_custom(&found, drafts.get(&question), text);
        drafts.insert(question, draft);
        cx.notify();
    }

    pub(super) fn answer(&mut self, request: RuntimeRequestId, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        let answers = {
            let Some(pending) = self
                .thread
                .pending_questions()
                .into_iter()
                .find(|pending| pending.request_id == &request)
            else {
                return;
            };
            let empty = HashMap::new();
            let drafts = self.question_drafts.get(&request).unwrap_or(&empty);
            questions::answers(pending.questions, drafts)
        };
        let Some(answers) = answers else {
            return;
        };
        if !self.responding.insert(request.clone()) {
            return;
        }
        self.command_error = None;
        cx.emit(ThreadViewEvent::Dispatch(command::answer_questions(
            thread, request, answers,
        )));
        cx.notify();
    }

    /// Gives each pending question its starting draft, and a text field when it
    /// takes typed answers. Fields need the window, so this runs as the view
    /// renders.
    pub(super) fn prepare_questions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let waiting: Vec<(RuntimeRequestId, UserInputQuestion)> = self
            .thread
            .pending_questions()
            .into_iter()
            .flat_map(|pending| {
                pending
                    .questions
                    .iter()
                    .map(|question| (pending.request_id.clone(), question.clone()))
            })
            .collect();
        for (request, question) in waiting {
            let draft = self
                .question_drafts
                .entry(request.clone())
                .or_default()
                .entry(question.id.clone())
                .or_insert_with(|| questions::initial_draft(&question))
                .clone();
            let key = (request.clone(), question.id.clone());
            if question.allow_custom_answer == Some(false)
                || self.question_inputs.contains_key(&key)
            {
                continue;
            }
            let state = cx.new(|cx| {
                let mut state = InputState::new(window, cx).placeholder("Or type your own answer");
                if let Some(text) = &draft.custom {
                    state.set_value(text.clone(), window, cx);
                }
                state
            });
            let changes = cx.subscribe(&state, move |this, state, event, cx| {
                if let InputEvent::Change = event {
                    let text = state.read(cx).value();
                    this.set_typed_answer(request.clone(), question.id.clone(), &text, cx);
                }
            });
            self.question_inputs.insert(
                key,
                QuestionInput {
                    state,
                    _changes: changes,
                },
            );
        }
    }

    /// Ported from `ComposerPendingUserInputPanel` in `upstream/apps/web`.
    pub(super) fn render_questions(
        &self,
        index: usize,
        pending: PendingQuestions<'_>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let request = pending.request_id.clone();
        let empty = HashMap::new();
        let drafts = self.question_drafts.get(&request).unwrap_or(&empty);
        let ready = questions::answers(pending.questions, drafts).is_some();
        let responding = self.responding.contains(&request);
        let mut option_index = 0;

        let questions = pending.questions.iter().map(|question| {
            let draft = drafts.get(&question.id);
            let options = question.options.iter().map(|option| {
                let value = questions::option_value(option).to_owned();
                let selected = questions::is_selected(question, draft, &value);
                option_index += 1;
                let (request, question) = (request.clone(), question.id.clone());
                h_flex()
                    .id(("question-option", index * 1024 + option_index))
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(if selected {
                        theme.primary
                    } else {
                        theme.border
                    })
                    .bg(if selected {
                        theme.accent
                    } else {
                        theme.background
                    })
                    .cursor_pointer()
                    .child(
                        v_flex()
                            .min_w_0()
                            .child(div().text_sm().child(option.label.clone()))
                            .when(option.description.trim() != option.label.trim(), |this| {
                                this.child(
                                    div()
                                        .text_xs()
                                        .text_color(theme.muted_foreground)
                                        .child(option.description.clone()),
                                )
                            }),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_option(request.clone(), question.clone(), value.clone(), cx)
                    }))
            });
            let input = self
                .question_inputs
                .get(&(request.clone(), question.id.clone()))
                .map(|input| Input::new(&input.state));
            let hint = match question.multi_select {
                Some(true) => format!("{} · Choose any", question.header),
                _ => question.header.clone(),
            };
            v_flex()
                .gap_2()
                .child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(hint),
                )
                .child(div().text_sm().child(question.question.clone()))
                .child(v_flex().gap_1().children(options.collect::<Vec<_>>()))
                .children(input)
        });

        v_flex()
            .gap_3()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(theme.warning)
            .bg(theme.secondary)
            .children(questions.collect::<Vec<_>>())
            .child(if pending.can_respond {
                h_flex()
                    .justify_end()
                    .child(
                        Button::new(("answer", index))
                            .small()
                            .primary()
                            .label("Submit answers")
                            .disabled(!ready || responding)
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.answer(request.clone(), cx)),
                            ),
                    )
                    .into_any_element()
            } else {
                div()
                    .text_xs()
                    .text_color(theme.warning)
                    .child("Provider process is gone. Interrupt or restart the run to respond.")
                    .into_any_element()
            })
    }

    /// Ported from `TimelinePendingApprovalRow` and
    /// `ComposerPendingApprovalActions` in `upstream/apps/web`.
    pub(super) fn render_approval(
        &self,
        index: usize,
        approval: PendingApproval<'_>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let (label, detail_label) = approval_labels(approval.kind);
        let responding = self.responding.contains(approval.request_id);
        let theme = cx.theme();
        let title = match approval.prompt {
            Some(_) => detail_label,
            None => label,
        };
        let buttons = approval
            .options
            .iter()
            .enumerate()
            .map(|(position, option)| {
                let request = approval.request_id.clone();
                let decision = option.decision;
                let button = Button::new(("approval", index * 16 + position))
                    .small()
                    .label(option.label.clone())
                    .disabled(responding || !approval.can_respond)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.respond(request.clone(), decision, cx)
                    }));
                match decision {
                    ApprovalDecision::Accept => button.primary(),
                    ApprovalDecision::Decline => button.outline(),
                    _ => button.ghost(),
                }
            });

        v_flex()
            .gap_2()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(theme.warning)
            .bg(theme.secondary)
            .child(
                div()
                    .text_sm()
                    .text_color(theme.muted_foreground)
                    .child(title),
            )
            .when_some(approval.prompt, |this, prompt| {
                this.child(
                    div()
                        .font_family(theme.mono_font_family.clone())
                        .text_sm()
                        .whitespace_normal()
                        .child(prompt.to_owned()),
                )
            })
            .when_some(approval.reason, |this, reason| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(reason.to_owned()),
                )
            })
            .child(if approval.can_respond {
                h_flex()
                    .flex_wrap()
                    .justify_end()
                    .gap_2()
                    .children(buttons)
                    .into_any_element()
            } else {
                div()
                    .text_xs()
                    .text_color(theme.warning)
                    .child("Provider process is gone. Interrupt or restart the run to respond.")
                    .into_any_element()
            })
    }
}

/// What an approval of each kind is called, and what its prompt names.
pub(super) fn approval_labels(kind: RuntimeRequestKind) -> (&'static str, &'static str) {
    match kind {
        RuntimeRequestKind::Command => ("Command approval", "Command"),
        RuntimeRequestKind::FileChange => ("File change approval", "File change"),
        RuntimeRequestKind::FileRead => ("File read approval", "File to read"),
        RuntimeRequestKind::Permission => ("App permission approval", "Permission request"),
        RuntimeRequestKind::McpElicitation => ("App access approval", "App access request"),
        _ => ("Approval", "Request"),
    }
}
