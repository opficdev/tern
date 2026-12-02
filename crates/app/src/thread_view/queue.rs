//! Messages waiting for the run under way: resume, edit, send now, and cancel.

use super::*;
use tern_composer::command;
use tern_composer_view::text::t;

impl ThreadView {
    pub(super) fn resume_queue(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        self.command_error = None;
        cx.emit(ThreadViewEvent::Dispatch(command::resume_queue(thread)));
        cx.notify();
    }

    /// Opens a dialog to change the text of the queued message that starts `run`.
    pub(super) fn edit_queued(&mut self, run: RunId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self
            .thread
            .queued_messages()
            .into_iter()
            .find(|message| *message.run == run)
            .map(|message| message.text.to_owned())
        else {
            return;
        };
        let field = cx.new(|cx| {
            let mut field = TextareaState::new(window, cx).auto_grow(3, 12);
            let end = text.len();
            field.set_value(text, window, cx);
            // Editing usually adds to the end.
            field.set_selected_range(end..end, cx);
            field
        });
        let view = cx.entity().downgrade();
        let focus = std::cell::Cell::new(true);
        window.open_dialog(cx, move |dialog, window, cx| {
            if focus.replace(false) {
                field.focus_handle(cx).focus(window, cx);
            }
            let (view, field, run) = (view.clone(), field.clone(), run.clone());
            let t = t(cx);
            tern_ui::surfaces::dialog(dialog, cx)
                .title(t.edit_queued_message)
                .child(Textarea::new(&field))
                .footer(
                    DialogFooter::new()
                        .child(tern_ui::surfaces::dialog_cancel(t.cancel))
                        .child(Button::new("save-queued").primary().label(t.save).on_click(
                            move |_, window, cx| {
                                let text = field.read(cx).value();
                                // The view outlives its dialogs.
                                let _ =
                                    view.update(cx, |view, cx| view.save_queued(&run, &text, cx));
                                window.close_dialog(cx);
                            },
                        )),
                )
        });
    }

    pub(super) fn save_queued(&mut self, run: &RunId, text: &str, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        // The message may have started while the dialog was open; then there is
        // nothing left to change.
        let queued = self.thread.queued_messages();
        let Some(message) = queued.iter().find(|message| message.run == run) else {
            return;
        };
        if let Some(edit) = command::edit_queued(thread, message, text) {
            self.command_error = None;
            cx.emit(ThreadViewEvent::Dispatch(edit));
            cx.notify();
        }
    }

    /// Sends the first queued message into the run under way, as upstream's
    /// `thread.steerQueuedMessage` does, when the run can take it.
    pub fn steer_next(&mut self, cx: &mut Context<Self>) {
        let first = self
            .thread
            .queued_messages()
            .first()
            .map(|message| message.run.clone());
        if let Some(run) = first {
            self.steer_queued(&run, cx);
        }
    }

    pub(super) fn steer_queued(&mut self, run: &RunId, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        let queued = self.thread.queued_messages();
        let Some(message) = queued.iter().find(|message| message.run == run) else {
            return;
        };
        if let Some(steer) = command::steer_queued(thread, message) {
            self.command_error = None;
            cx.emit(ThreadViewEvent::Dispatch(steer));
            cx.notify();
        }
    }

    pub(super) fn cancel_queued(&mut self, run: RunId, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        self.command_error = None;
        cx.emit(ThreadViewEvent::Dispatch(command::cancel_queued(
            thread, run,
        )));
        cx.notify();
    }

    /// The messages sent during the run, which wait for it to end.
    pub(super) fn render_queued(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
        let queued = self.thread.queued_messages();
        // Those just sent show at once, without their actions until the
        // server has them, as upstream's pending queued rows.
        let sending: Vec<_> = self.outbox.queued(self.shown_thread()).collect();
        if queued.is_empty() && sending.is_empty() {
            return None;
        }
        let held = self.thread.queue_held();
        let (theme, t) = (cx.theme(), t(cx));
        Some(
            v_flex()
                .gap_1()
                .px_3()
                .py_2()
                .rounded_md()
                .border_1()
                .border_color(theme.border)
                .text_sm()
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(if held {
                                    t.queued_paused
                                } else {
                                    t.queued_waiting
                                }),
                        )
                        .when(held, |this| {
                            this.child(
                                Button::new("resume-queue")
                                    .xsmall()
                                    .outline()
                                    .label(t.resume)
                                    .tooltip(t.resume_tooltip)
                                    .on_click(cx.listener(|this, _, _, cx| this.resume_queue(cx))),
                            )
                        }),
                )
                .children(queued.into_iter().map(|message| {
                    let run = message.run.clone();
                    let thumbnails =
                        self.render_queued_images(run.as_str(), &message.attachments, cx);
                    h_flex()
                        .gap_2()
                        .children(thumbnails)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(one_line(message.text)),
                        )
                        .when(message.steer_into.is_some(), |this| {
                            let run = run.clone();
                            this.child(
                                Button::new(SharedString::from(format!("steer-{}", run.as_str())))
                                    .ghost()
                                    .xsmall()
                                    .label(t.send_now)
                                    .tooltip(t.send_now_tooltip)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.steer_queued(&run, cx)
                                    })),
                            )
                        })
                        .child({
                            let run = run.clone();
                            Button::new(SharedString::from(format!("edit-{}", run.as_str())))
                                .ghost()
                                .xsmall()
                                .label(t.edit)
                                .tooltip(t.edit_tooltip)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.edit_queued(run.clone(), window, cx)
                                }))
                        })
                        .child(
                            Button::new(SharedString::from(format!("cancel-{}", run.as_str())))
                                .ghost()
                                .xsmall()
                                .label(t.cancel)
                                .tooltip(t.cancel_queued_tooltip)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.cancel_queued(run.clone(), cx)
                                })),
                        )
                }))
                .children(sending.into_iter().map(|sent| {
                    let attachments = sent.sent_attachments();
                    h_flex()
                        .gap_2()
                        .children(self.render_queued_images(&sent.message.0, &attachments, cx))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(one_line(&sent.text)),
                        )
                })),
        )
    }

    /// A queued message's images, as upstream's `QueuedRunsControl`: 32px
    /// squares that open in the viewer, among the message's images.
    fn render_queued_images(
        &self,
        key: &str,
        attachments: &[tern_conversation::SentAttachment<'_>],
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let refs: Vec<attach::SentImageRef> = attachments
            .iter()
            .filter(|sent| sent.image)
            .map(|sent| attach::SentImageRef {
                id: sent.id.to_owned().into(),
                name: sent.name.to_owned().into(),
            })
            .collect();
        if refs.is_empty() {
            return None;
        }
        let theme = cx.theme();
        let (border, background, muted) = (theme.border, theme.background, theme.muted);
        let view = cx.weak_entity();
        let cache = self.sent_images.borrow();
        let ready: Vec<usize> = (0..refs.len())
            .filter(|&index| {
                matches!(
                    cache.get(&refs[index].id),
                    Some(attach::SentImage::Ready(..))
                )
            })
            .collect();
        let gallery: images::Items = ready
            .iter()
            .map(|&index| images::ViewerItem::sent(&refs[index].id, &refs[index].name))
            .collect();
        let run = key.to_owned();
        Some(
            h_flex()
                .flex_none()
                .gap_1()
                .children(refs.iter().enumerate().map(|(index, image)| {
                    let tile = div()
                        .id(SharedString::from(format!("queued-image-{run}-{index}")))
                        .flex_none()
                        .size_8()
                        .overflow_hidden()
                        .rounded_md()
                        .border_1()
                        .border_color(border.opacity(0.7))
                        .bg(background);
                    let tooltip = image.name.clone();
                    match (
                        cache.get(&image.id),
                        ready.iter().position(|&at| at == index),
                    ) {
                        (Some(attach::SentImage::Ready(preview, _)), Some(at)) => {
                            let tile = tile
                                .child(
                                    img(preview.clone())
                                        .size_full()
                                        .object_fit(ObjectFit::Cover),
                                )
                                .tooltip(move |window, cx| {
                                    gpui_kit::component::tooltip::Tooltip::new(tooltip.clone())
                                        .build(window, cx)
                                });
                            images::viewable(tile, &gallery, at, &view).into_any_element()
                        }
                        _ => tile.bg(muted.opacity(0.6)).into_any_element(),
                    }
                })),
        )
    }
}

/// A message's text on one line, as the queue shows it.
fn one_line(text: &str) -> SharedString {
    text.split_whitespace().collect::<Vec<_>>().join(" ").into()
}
