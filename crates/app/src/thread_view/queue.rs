//! Messages waiting for the run under way: resume, edit, send now, and cancel.

use super::*;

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
            dialog
                .title("Edit queued message")
                .child(Textarea::new(&field))
                .footer(
                    DialogFooter::new()
                        .child(DialogClose::new().trigger(|button| button.label("Cancel")))
                        .child(Button::new("save-queued").primary().label("Save").on_click(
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
        if queued.is_empty() {
            return None;
        }
        let held = self.thread.queue_held();
        let theme = cx.theme();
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
                                    "Queued, paused after the stop"
                                } else {
                                    "Queued, sent when the run ends"
                                }),
                        )
                        .when(held, |this| {
                            this.child(
                                Button::new("resume-queue")
                                    .xsmall()
                                    .outline()
                                    .label("Resume")
                                    .tooltip("Send the queued messages")
                                    .on_click(cx.listener(|this, _, _, cx| this.resume_queue(cx))),
                            )
                        }),
                )
                .children(queued.into_iter().map(|message| {
                    let run = message.run.clone();
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(SharedString::from(
                                    message
                                        .text
                                        .split_whitespace()
                                        .collect::<Vec<_>>()
                                        .join(" "),
                                )),
                        )
                        .when(message.steer_into.is_some(), |this| {
                            let run = run.clone();
                            this.child(
                                Button::new(SharedString::from(format!("steer-{}", run.as_str())))
                                    .ghost()
                                    .xsmall()
                                    .label("Send now")
                                    .tooltip("Send this message into the run under way")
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
                                .label("Edit")
                                .tooltip("Change this message before it is sent")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.edit_queued(run.clone(), window, cx)
                                }))
                        })
                        .child(
                            Button::new(SharedString::from(format!("cancel-{}", run.as_str())))
                                .ghost()
                                .xsmall()
                                .label("Cancel")
                                .tooltip("Drop this message before it is sent")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.cancel_queued(run.clone(), cx)
                                })),
                        )
                })),
        )
    }
}
