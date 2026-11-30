//! The composer: sending, stopping, images, drafts, and the suggested prompt.

use super::*;

impl ThreadView {
    /// Sends what the composer holds and empties it. The message shows once
    /// the server echoes it back, which is a moment later.
    pub(super) fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value();
        let has_images = !self.attachments.is_empty();
        let event = match &self.open {
            Some(thread) => match command::send_message(thread.clone(), &text, has_images) {
                Some(command) => {
                    ThreadViewEvent::Send(command, std::mem::take(&mut self.attachments))
                }
                None => return,
            },
            None if self.draft.is_some() && (!text.trim().is_empty() || has_images) => {
                ThreadViewEvent::StartThread(
                    text.to_string(),
                    std::mem::take(&mut self.attachments),
                )
            }
            None => return,
        };
        self.composer
            .update(cx, |composer, cx| composer.set_value("", window, cx));
        self.command_error = None;
        cx.emit(event);
        cx.notify();
    }

    pub(super) fn stop(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        if self.stopping {
            return;
        }
        self.stopping = true;
        self.command_error = None;
        cx.emit(ThreadViewEvent::Dispatch(command::stop_thread(thread)));
        cx.notify();
    }

    /// Asks for images and attaches those a provider takes.
    pub(super) fn pick_attachments(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(t(cx).attach.into()),
        });
        let t = t(cx);
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = paths.await else {
                return;
            };
            // Reading and encoding is slow for large images, so it runs off the UI thread.
            let read = cx
                .background_executor()
                .spawn(async move {
                    paths
                        .into_iter()
                        .map(|path| {
                            let name = path
                                .file_name()
                                .map(|name| name.to_string_lossy().into_owned())
                                .unwrap_or_default();
                            std::fs::read(&path)
                                .map_err(|error| (t.could_not_read)(&name, &error.to_string()))
                                .and_then(|bytes| {
                                    attachments::attach(&name, bytes)
                                        .map_err(|error| (t.attach_error)(&error))
                                })
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.command_error = None;
                for image in read {
                    let checked = image.and_then(|image| {
                        attachments::check_more(&this.attachments, &image)
                            .map(|()| image)
                            .map_err(|error| (t.attach_error)(&error))
                    });
                    match checked {
                        Ok(image) => this.attachments.push(image),
                        Err(error) => this.command_error = Some(error.into()),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Keeps the composer's draft for where it was, and brings back the one
    /// kept for where it is now.
    pub(super) fn move_draft(&mut self, cx: &mut Context<Self>) {
        let place = match (&self.open, &self.draft) {
            (Some(thread), _) => Some(Place::Thread(thread.clone())),
            (None, Some(project)) => Some(Place::New(project.clone())),
            (None, None) => None,
        };
        if place == self.place {
            return;
        }
        // A restore still waiting for a render is what the composer holds.
        let text = self
            .restore
            .take()
            .unwrap_or_else(|| self.composer.read(cx).value().to_string());
        let current = drafts::Draft {
            text,
            attachments: std::mem::take(&mut self.attachments),
        };
        let kept = self
            .drafts
            .switch(self.place.take(), current, place.as_ref());
        self.place = place;
        self.attachments = kept.attachments;
        self.restore = Some(kept.text);
        cx.notify();
    }

    /// Takes the provider's guess at the next prompt of `thread`.
    pub fn set_suggestion(
        &mut self,
        thread: &ThreadId,
        suggestion: Option<PromptSuggestion>,
        cx: &mut Context<Self>,
    ) {
        if self.open.as_ref() == Some(thread) {
            self.suggestion = suggestion;
            cx.notify();
        }
    }

    /// The suggestion to offer now: only while the composer is empty.
    pub(super) fn offered_suggestion(&self, cx: &App) -> Option<&PromptSuggestion> {
        let empty = self.composer.read(cx).value().is_empty() && self.attachments.is_empty();
        if !empty {
            return None;
        }
        self.thread
            .suggested_prompt(self.suggestion.as_ref(), self.dismissed_suggestion.as_ref())
    }

    /// Takes the suggestion with Right Arrow, or puts it away with Escape,
    /// before the composer sees the key. Tab stays for moving focus.
    pub(super) fn suggestion_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keystroke = &event.keystroke;
        if keystroke.modifiers.modified() {
            return;
        }
        let Some(suggestion) = self.offered_suggestion(cx).cloned() else {
            return;
        };
        match keystroke.key.as_str() {
            "right" => {
                let end = suggestion.text.len();
                self.composer.update(cx, |composer, cx| {
                    composer.set_value(suggestion.text, window, cx);
                    composer.set_selected_range(end..end, cx);
                });
            }
            "escape" => self.dismissed_suggestion = Some(suggestion.run_id),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn render_composer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = self.composer.read(cx).value().trim().is_empty() && self.attachments.is_empty();
        let t = t(cx);
        let suggestion = self.offered_suggestion(cx).map(|suggestion| {
            let text = &suggestion.text;
            h_flex()
                .gap_2()
                .text_sm()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(cx.theme().muted_foreground)
                        .child(SharedString::from((t.suggested)(text))),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(t.suggestion_keys),
                )
        });
        v_flex()
            .flex_none()
            .gap_2()
            .px_4()
            .pb_4()
            .capture_key_down(cx.listener(Self::suggestion_key))
            .children(self.render_queued(cx))
            .children(suggestion)
            .when(!self.attachments.is_empty(), |this| {
                this.child(h_flex().flex_wrap().gap_1().children(
                    self.attachments.iter().enumerate().map(|(index, image)| {
                        h_flex()
                            .gap_1()
                            .pl_2()
                            .rounded_md()
                            .border_1()
                            .border_color(cx.theme().border)
                            .text_sm()
                            .child(SharedString::from(image.name().to_owned()))
                            .child(
                                Button::new(("remove-attachment", index))
                                    .ghost()
                                    .xsmall()
                                    .label("×")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if index < this.attachments.len() {
                                            this.attachments.remove(index);
                                        }
                                        cx.notify();
                                    })),
                            )
                    }),
                ))
            })
            .children(
                self.thread
                    .pending_approvals(self.locale)
                    .into_iter()
                    .enumerate()
                    .map(|(index, approval)| self.render_approval(index, approval, cx))
                    .collect::<Vec<_>>(),
            )
            .children(
                self.thread
                    .pending_questions()
                    .into_iter()
                    .enumerate()
                    .map(|(index, pending)| self.render_questions(index, pending, cx))
                    .collect::<Vec<_>>(),
            )
            .when_some(self.command_error.clone(), |this, reason| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child((t.could_not_send)(&reason)),
                )
            })
            .child(
                h_flex()
                    .items_end()
                    .gap_2()
                    .child(div().flex_1().min_w_0().child({
                        let composer = self.composer.clone();
                        Textarea::new(&self.composer).context_menu(move |menu, _, cx| {
                            let selected = !composer.read(cx).selected_range().is_empty();
                            menus::composer_menu(menu, selected, cx)
                        })
                    }))
                    .child(
                        Button::new("attach")
                            .ghost()
                            .label(t.attach)
                            .tooltip(t.attach_tooltip)
                            .disabled(self.open.is_none() && self.draft.is_none())
                            .on_click(cx.listener(|this, _, _, cx| this.pick_attachments(cx))),
                    )
                    .child(
                        Button::new("send")
                            .primary()
                            .label(t.send)
                            .disabled(empty || (self.open.is_none() && self.draft.is_none()))
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                    ),
            )
    }
}
