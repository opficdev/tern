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
                let mut state =
                    InputState::new(window, cx).placeholder(t(cx).own_answer_placeholder);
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
                let hover = look::hover_fill(cx);
                h_flex()
                    .id(("question-option", index * 1024 + option_index))
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(if selected { theme.ring } else { theme.border })
                    .when(selected, |this| this.bg(hover))
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover))
                    .child(
                        div()
                            .flex_none()
                            .size_4()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .border_1()
                            .border_color(if selected { theme.primary } else { theme.input })
                            .when(selected, |this| {
                                this.bg(theme.primary).child(
                                    Icon::new(Lucide::Check)
                                        .size_3()
                                        .text_color(theme.primary_foreground),
                                )
                            }),
                    )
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
                Some(true) => (t(cx).choose_any)(&question.header),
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

        request_card(cx)
            .gap_3()
            .child(request_header(
                Lucide::MessageCircleQuestionMark,
                theme.info,
                t(cx).question_title,
                cx,
            ))
            .children(questions.collect::<Vec<_>>())
            .child(if pending.can_respond {
                h_flex()
                    .justify_end()
                    .child(
                        Button::new(("answer", index))
                            .small()
                            .primary()
                            .label(t(cx).submit_answers)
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
                    .child(t(cx).provider_gone)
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
        let (label, detail_label) = approval_labels(approval.kind, t(cx));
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

        request_card(cx)
            .gap_2()
            .child(request_header(
                Lucide::TriangleAlert,
                theme.warning,
                title,
                cx,
            ))
            .when_some(approval.prompt, |this, prompt| {
                this.child(
                    div()
                        .px_3()
                        .py_2()
                        .rounded(px(look::RADIUS_LG))
                        .border_1()
                        .border_color(look::code_border(cx))
                        .bg(look::code_surface(cx))
                        .font_family(theme.mono_font_family.clone())
                        .text_xs()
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
                    .child(t(cx).provider_gone)
                    .into_any_element()
            })
    }
}

/// The card a pending approval or question shows in, above the composer, as
/// Orca's cards: `rounded-xl border bg-card px-3.5 py-3 shadow-xs`.
fn request_card(cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .px_3p5()
        .py_3()
        .rounded(px(look::RADIUS_XL))
        .border_1()
        .border_color(theme.border)
        .bg(theme.popover)
        .shadow_xs()
        .text_sm()
}

/// The first line of a request card: what it waits for, after an icon in
/// the color of its kind.
fn request_header(
    icon: Lucide,
    color: Hsla,
    title: impl Into<SharedString>,
    cx: &App,
) -> impl IntoElement {
    h_flex()
        .gap_1p5()
        .text_xs()
        .font_medium()
        .text_color(cx.theme().muted_foreground)
        .child(Icon::new(icon).size_3p5().text_color(color))
        .child(title.into())
}

/// What an approval of each kind is called, and what its prompt names.
pub(super) fn approval_labels(
    kind: RuntimeRequestKind,
    t: &l10n::Strings,
) -> (&'static str, &'static str) {
    match kind {
        RuntimeRequestKind::Command => t.command_approval,
        RuntimeRequestKind::FileChange => t.file_change_approval,
        RuntimeRequestKind::FileRead => t.file_read_approval,
        RuntimeRequestKind::Permission => t.permission_approval,
        RuntimeRequestKind::McpElicitation => t.app_access_approval,
        _ => t.other_approval,
    }
}
