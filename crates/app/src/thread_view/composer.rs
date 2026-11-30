//! The composer: sending, stopping, images, drafts, the suggested prompt,
//! and the context meter.

use std::time::Duration;

use gpui_kit::component::hover_card::HoverCard;
use gpui_kit::component::progress::ProgressCircle;
use tern_client::context::{self, ContextUsage, Part};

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
                    .children(self.render_context_meter(cx))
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

    /// The ring that shows how full the model's context is, with the parts
    /// it is made of on hover. Hidden while the provider reports nothing.
    fn render_context_meter(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let usage = self.context_usage()?;
        let t = t(cx);
        let theme = cx.theme();
        let color = if usage.is_critical() {
            theme.warning
        } else {
            theme.muted_foreground
        };
        let used = context::format_tokens(usage.used);
        let window = context::format_tokens(usage.window);
        let label = (t.context_label)(&used, &window, usage.rounded_percent());
        let ring = div().p_1().child(
            ProgressCircle::new("context-ring")
                .color(color)
                .value(usage.percent() as f32)
                .accessibility_label(label)
                .size_4(),
        );
        Some(
            HoverCard::new("context-usage")
                .anchor(Anchor::BottomRight)
                .open_delay(Duration::from_millis(150))
                .trigger(ring)
                .content(move |_, _, cx| {
                    context_details(&usage, &used, &window, cx).into_any_element()
                }),
        )
    }

    /// The thread's context usage, or in a debug build the one
    /// `TERN_CONTEXT_PERCENT` asks for, such as `75`, so the meter can be
    /// seen without spending a provider's tokens. The figure goes through
    /// the same reading as a real provider report.
    fn context_usage(&self) -> Option<ContextUsage> {
        #[cfg(debug_assertions)]
        if self.open.is_some()
            && let Some(percent) = std::env::var("TERN_CONTEXT_PERCENT")
                .ok()
                .and_then(|percent| percent.parse::<u64>().ok())
        {
            let window = 200_000;
            let used = window * percent / 100;
            let expires = jiff::Timestamp::now() + jiff::SignedDuration::from_mins(3);
            return ContextUsage::from_report(&tern_protocol::thread::TokenUsage {
                used_tokens: used,
                max_tokens: Some(window),
                input_tokens: Some(used * 97 / 100),
                cached_input_tokens: Some(used * 80 / 100),
                output_tokens: Some(used * 3 / 100),
                reasoning_output_tokens: Some(used / 100),
                auto_compact_threshold: Some(window * 4 / 5),
                prompt_cache_expires_at: Some(expires.to_string()),
                updated_at: jiff::Timestamp::now().to_string(),
            });
        }
        self.thread.context_usage()
    }
}

/// The card the context ring opens: the total, a bar, the parts, and what
/// the provider said about compaction and its cache.
fn context_details(usage: &ContextUsage, used: &str, window: &str, cx: &App) -> impl IntoElement {
    let t = t(cx);
    let theme = cx.theme();
    let color = if usage.is_critical() {
        theme.warning
    } else {
        theme.foreground
    };
    let percent = usage.percent() as f32 / 100.;
    let bar = div()
        .relative()
        .h(px(6.))
        .w_full()
        .rounded_full()
        .bg(color.opacity(0.2))
        .child(
            div()
                .absolute()
                .left_0()
                .top_0()
                .h_full()
                .w(relative(percent))
                .rounded_full()
                .bg(color),
        )
        .when_some(usage.auto_compact_at, |bar, at| {
            bar.child(
                div()
                    .absolute()
                    .top_0()
                    .h_full()
                    .w(px(2.))
                    .left(relative(usage.share(at) as f32 / 100.))
                    .bg(theme.muted_foreground),
            )
        });
    let row = |name: &'static str, value: String| {
        h_flex()
            .justify_between()
            .gap_2()
            .text_xs()
            .child(name)
            .child(div().text_color(theme.muted_foreground).child(value))
    };
    let note = |text: String| {
        div()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(text)
    };
    let parts = usage.parts.iter().map(|(part, tokens)| {
        let name = match part {
            Part::Input => t.context_input,
            Part::CachedInput => t.context_cached_input,
            Part::Output => t.context_output,
            Part::Reasoning => t.context_reasoning,
        };
        row(name, format_share(usage.share(*tokens)))
    });
    let cache = usage
        .cache_minutes_left(jiff::Timestamp::now())
        .map(|minutes| match minutes {
            0 => t.context_cache_expired.to_owned(),
            minutes => (t.context_cache_expires)(minutes),
        });
    let notes: Vec<String> = [
        usage
            .auto_compact_at
            .map(|at| (t.context_auto_compacts)(usage.share(at).round() as u32)),
        cache,
        usage
            .compacted
            .then(|| t.context_after_compaction.to_owned()),
    ]
    .into_iter()
    .flatten()
    .collect();
    v_flex()
        .w(px(288.))
        .gap_3()
        .child(
            h_flex()
                .justify_between()
                .gap_2()
                .text_sm()
                .child(div().font_medium().child(t.context))
                .child(
                    div()
                        .text_color(theme.muted_foreground)
                        .child(format!("{used} / {window}")),
                ),
        )
        .child(bar)
        .when(!usage.parts.is_empty(), |card| {
            card.child(v_flex().gap_1().children(parts))
        })
        .when(!notes.is_empty(), |card| {
            card.child(v_flex().gap_1().children(notes.into_iter().map(note)))
        })
}

/// A share of the window: "22.5%", or "40%" when whole.
fn format_share(percent: f64) -> String {
    let shown = format!("{percent:.1}");
    format!("{}%", shown.strip_suffix(".0").unwrap_or(&shown))
}
