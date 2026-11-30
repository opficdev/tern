//! The conversation of the open thread.

use std::collections::HashSet;
use std::rc::Rc;

use gpui_kit::component::bubble::{Bubble, BubbleVariant};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{InputEvent, Textarea, TextareaState};
use gpui_kit::component::label::Label;
use gpui_kit::component::message::{Message, MessageAlignment, MessageContent};
use gpui_kit::component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::text::TextView;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_client::{Author, PendingApproval, Thread, command};
use tern_protocol::command::Command;
use tern_protocol::ids::{RuntimeRequestId, ThreadId};
use tern_protocol::thread::{ApprovalDecision, RuntimeRequestKind, ThreadStreamItem};

/// One message as the list draws it. The texts are shared strings, so a frame
/// that draws them copies no text.
#[derive(Debug, Clone, PartialEq)]
struct Row {
    id: SharedString,
    author: Author,
    text: SharedString,
    streaming: bool,
}

pub struct ThreadView {
    /// The thread on screen. Stream items of any other thread are stale.
    open: Option<ThreadId>,
    thread: Thread,
    /// Why the thread's stream ended, if it did.
    closed: Option<SharedString>,
    rows: Rc<[Row]>,
    scroller: Entity<MessageScrollerState>,
    composer: Entity<TextareaState>,
    /// Why the last command failed, until the next one goes out.
    command_error: Option<SharedString>,
    /// Approvals answered and not yet resolved. Their buttons stay disabled,
    /// so a second click does not send a second answer.
    responding: HashSet<RuntimeRequestId>,
    _composer_events: Subscription,
}

/// A command for the backend to send.
pub struct Dispatch(pub Command);

impl EventEmitter<Dispatch> for ThreadView {}

impl ThreadView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(1, 8)
                .submit_on_enter(true)
                .placeholder("Ask anything. Shift+Enter adds a line.")
        });
        // Enter sends and Shift+Enter adds a line, as in other chat clients.
        let composer_events =
            cx.subscribe_in(
                &composer,
                window,
                |this, _, event, window, cx| match event {
                    InputEvent::PressEnter { shift: false, .. } => this.send(window, cx),
                    // The send button follows whether there is anything to send.
                    InputEvent::Change => cx.notify(),
                    _ => {}
                },
            );
        Self {
            open: None,
            thread: Thread::default(),
            closed: None,
            rows: Rc::from([]),
            scroller: cx.new(|cx| MessageScrollerState::new(0, cx)),
            composer,
            command_error: None,
            responding: HashSet::new(),
            _composer_events: composer_events,
        }
    }

    /// Sends what the composer holds and empties it. The message shows once
    /// the server echoes it back, which is a moment later.
    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        let text = self.composer.read(cx).value();
        let Some(command) = command::send_message(thread, &text) else {
            return;
        };
        self.composer
            .update(cx, |composer, cx| composer.set_value("", window, cx));
        self.command_error = None;
        cx.emit(Dispatch(command));
        cx.notify();
    }

    fn respond(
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
        cx.emit(Dispatch(command::respond_to_approval(
            thread, request, decision,
        )));
        cx.notify();
    }

    /// Shows why the server refused the last command.
    pub fn command_failed(&mut self, reason: String, cx: &mut Context<Self>) {
        self.command_error = Some(reason.into());
        // The failed command may be an answer, so let the user answer again.
        self.responding.clear();
        cx.notify();
    }

    /// Shows `thread`, empty until its first snapshot lands.
    pub fn open(&mut self, thread: Option<ThreadId>, cx: &mut Context<Self>) {
        if self.open == thread {
            return;
        }
        self.open = thread;
        self.command_error = None;
        self.reset(cx);
    }

    /// Forgets what the thread held. After a reconnect the server sends a new
    /// snapshot, and until then the old conversation may be out of date.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.thread = Thread::default();
        self.closed = None;
        self.responding.clear();
        self.set_rows(cx);
        cx.notify();
    }

    pub fn apply(&mut self, thread: &ThreadId, item: ThreadStreamItem, cx: &mut Context<Self>) {
        if self.open.as_ref() != Some(thread) {
            return;
        }
        self.thread.apply(item);
        let pending: HashSet<&RuntimeRequestId> = self
            .thread
            .pending_approvals()
            .into_iter()
            .map(|approval| approval.request_id)
            .collect();
        self.responding.retain(|request| pending.contains(request));
        self.set_rows(cx);
        cx.notify();
    }

    pub fn close(&mut self, thread: &ThreadId, reason: String, cx: &mut Context<Self>) {
        if self.open.as_ref() == Some(thread) {
            self.closed = Some(reason.into());
            cx.notify();
        }
    }

    /// Rebuilds the rows from the thread and tells the list which ones changed.
    fn set_rows(&mut self, cx: &mut Context<Self>) {
        let rows: Rc<[Row]> = self
            .thread
            .messages()
            .enumerate()
            .map(|(index, message)| {
                // A streamed message changes every few frames. Every other row is
                // reused, so its text is not copied again.
                match self.rows.get(index) {
                    Some(row)
                        if row.id.as_ref() == message.id.as_str()
                            && row.text.as_ref() == message.text
                            && row.streaming == message.streaming =>
                    {
                        row.clone()
                    }
                    _ => Row {
                        id: message.id.as_str().to_owned().into(),
                        author: message.author,
                        text: message.text.to_owned().into(),
                        streaming: message.streaming,
                    },
                }
            })
            .collect();

        let unchanged = self
            .rows
            .iter()
            .zip(rows.iter())
            .take_while(|(old, new)| old == new)
            .count();
        let (old, new) = (self.rows.len(), rows.len());
        let same_rows = old == new
            && self.rows[unchanged..]
                .iter()
                .zip(&rows[unchanged..])
                .all(|(old, new)| old.id == new.id);
        self.rows = rows;
        self.scroller.update(cx, |scroller, cx| {
            if same_rows {
                // Only texts changed: the rows keep their place and get a new height.
                scroller.remeasure_items(unchanged..new, cx);
            } else {
                scroller.splice(unchanged..old, new - unchanged, cx);
            }
        });
    }

    /// Ported from `TimelinePendingApprovalRow` and
    /// `ComposerPendingApprovalActions` in `upstream/apps/web`.
    fn render_approval(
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

    fn render_composer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = self.composer.read(cx).value().trim().is_empty();
        v_flex()
            .flex_none()
            .gap_2()
            .px_4()
            .pb_4()
            .children(
                self.thread
                    .pending_approvals()
                    .into_iter()
                    .enumerate()
                    .map(|(index, approval)| self.render_approval(index, approval, cx))
                    .collect::<Vec<_>>(),
            )
            .when_some(self.command_error.clone(), |this, reason| {
                this.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(format!("Could not send: {reason}")),
                )
            })
            .child(
                h_flex()
                    .items_end()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Textarea::new(&self.composer)),
                    )
                    .child(
                        Button::new("send")
                            .primary()
                            .label("Send")
                            .disabled(empty || self.open.is_none())
                            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx))),
                    ),
            )
    }

    fn render_placeholder(&self, text: &'static str, cx: &mut Context<Self>) -> AnyElement {
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .child(Label::new(text).text_color(cx.theme().muted_foreground))
            .into_any_element()
    }

    fn render_conversation(&self) -> AnyElement {
        let rows = self.rows.clone();
        // The list asks only for rows it was told about, and `set_rows` tells it
        // in the same update that replaces `rows`.
        MessageScroller::new("conversation", self.scroller.clone(), move |index, _, _| {
            render_row(&rows[index])
        })
        .size_full()
        .into_any_element()
    }
}

fn render_row(row: &Row) -> impl IntoElement + use<> {
    let message = Message::new().id(row.id.clone());
    match row.author {
        // The user's words are shown as typed, not read as Markdown.
        Author::User => message.alignment(MessageAlignment::End).content(
            MessageContent::new().bubble(
                Bubble::new()
                    .with_variant(BubbleVariant::Secondary)
                    .child(div().whitespace_normal().child(row.text.clone())),
            ),
        ),
        Author::Assistant => message.content(
            MessageContent::new().bubble(
                Bubble::new().with_variant(BubbleVariant::Ghost).child(
                    TextView::markdown(row.id.clone(), row.text.clone())
                        .selectable(true)
                        .stream_fade(row.streaming),
                ),
            ),
        ),
    }
}

impl Render for ThreadView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = if self.thread.projection.is_none() {
            // The stream's first item is the snapshot, so this lasts a moment.
            match &self.closed {
                Some(_) => self.render_placeholder("This thread could not be loaded.", cx),
                None => self.render_placeholder("", cx),
            }
        } else if self.rows.is_empty() {
            self.render_placeholder("No messages yet.", cx)
        } else {
            self.render_conversation()
        };

        v_flex()
            .size_full()
            .min_h_0()
            .child(div().flex_1().min_h_0().child(body))
            .when(self.thread.is_working(), |this| {
                this.child(
                    h_flex()
                        .flex_none()
                        .gap_2()
                        .px_4()
                        .py_2()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(Spinner::new())
                        .child("Working…"),
                )
            })
            .when_some(self.closed.clone(), |this, reason| {
                this.child(
                    div()
                        .flex_none()
                        .px_4()
                        .py_2()
                        .text_xs()
                        .text_color(cx.theme().danger)
                        .child(reason),
                )
            })
            .child(self.render_composer(cx))
    }
}

/// What an approval of each kind is called, and what its prompt names.
fn approval_labels(kind: RuntimeRequestKind) -> (&'static str, &'static str) {
    match kind {
        RuntimeRequestKind::Command => ("Command approval", "Command"),
        RuntimeRequestKind::FileChange => ("File change approval", "File change"),
        RuntimeRequestKind::FileRead => ("File read approval", "File to read"),
        RuntimeRequestKind::Permission => ("App permission approval", "Permission request"),
        RuntimeRequestKind::McpElicitation => ("App access approval", "App access request"),
        _ => ("Approval", "Request"),
    }
}
