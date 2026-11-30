//! The conversation of the open thread.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gpui_kit::component::bubble::{Bubble, BubbleVariant};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogClose, DialogFooter};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::label::Label;
use gpui_kit::component::message::{Message, MessageAlignment, MessageContent};
use gpui_kit::component::message_scroller::{MessageScroller, MessageScrollerState};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::text::TextView;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_client::attachments;
use tern_client::drafts::{self, Drafts};
use tern_client::questions::{self, Draft};
use tern_client::relocate;
use tern_client::terminal::CommandOutput;
use tern_client::timeline::{Detail, Entry, Tone, Work, WorkStatus};
use tern_client::timestamps;
use tern_client::{Author, PendingApproval, PendingQuestions, Thread, command};
use tern_protocol::attachments::ImageUpload;
use tern_protocol::command::Command;
use tern_protocol::ids::{RunId, RuntimeRequestId, ThreadId, TurnItemId};
use tern_protocol::thread::{
    ApprovalDecision, CommandOutputFrame, PromptSuggestion, RuntimeRequestKind, ThreadStreamItem,
    TurnItem, UserInputQuestion,
};

/// One entry of the conversation as the list draws it. Texts are shared
/// strings, so drawing a frame copies none, and a row that did not change is
/// reused as it was.
#[derive(Debug, Clone, PartialEq)]
enum Row {
    Message {
        id: SharedString,
        author: Author,
        text: SharedString,
        streaming: bool,
        /// The names of what came with it, such as images.
        attachments: Option<SharedString>,
        /// Where a fork from it starts, for a finished answer.
        fork: Option<(ThreadId, RunId)>,
        /// For an answer that did not complete, its status.
        unfinished: Option<&'static str>,
        /// When it last changed, once it stopped streaming.
        time: Option<SharedString>,
    },
    Plan {
        id: SharedString,
        markdown: SharedString,
    },
    /// Steps the agent took between two messages.
    Work(Rc<[Step]>),
}

#[derive(Debug, Clone, PartialEq)]
struct Step {
    id: SharedString,
    label: SharedString,
    detail: Option<StepDetail>,
    /// Whether the server holds more to show, fetched when the step opens.
    fetch: bool,
    status: WorkStatus,
    tone: Tone,
}

#[derive(Debug, Clone, PartialEq)]
enum StepDetail {
    Text(SharedString),
    Code(SharedString),
    Command {
        input: SharedString,
        output: Option<SharedString>,
    },
    Diff(SharedString),
    Tool {
        input: Option<SharedString>,
        output: Option<SharedString>,
    },
    Lines(SharedString),
}

impl Row {
    /// Identifies the row across updates, as the id of its first item.
    fn id(&self) -> &SharedString {
        match self {
            Self::Message { id, .. } | Self::Plan { id, .. } => id,
            Self::Work(steps) => &steps[0].id,
        }
    }
}

/// `text` as a shared string, reusing `old` when it already holds the same text.
fn share(old: Option<&SharedString>, text: &str) -> SharedString {
    match old {
        Some(old) if old.as_ref() == text => old.clone(),
        _ => SharedString::from(text.to_owned()),
    }
}

pub struct ThreadView {
    /// The thread on screen. Stream items of any other thread are stale.
    open: Option<ThreadId>,
    /// With no thread open, the project a new thread would start in.
    draft: Option<SharedString>,
    thread: Thread,
    /// Why the thread's stream ended, if it did.
    closed: Option<SharedString>,
    rows: Rc<[Row]>,
    /// The steps opened to show their detail.
    expanded: Rc<HashSet<SharedString>>,
    /// Turn items fetched whole, and those asked for.
    fetched: HashMap<TurnItemId, TurnItem>,
    requested: HashSet<TurnItemId>,
    /// The output of running commands opened to show it, as it streams.
    live_output: HashMap<TurnItemId, CommandOutput>,
    scroller: Entity<MessageScrollerState>,
    composer: Entity<TextareaState>,
    /// Why the last command failed, until the next one goes out.
    command_error: Option<SharedString>,
    /// Images to send with the next message.
    images: Vec<ImageUpload>,
    /// The drafts of the threads, and new threads, not on screen.
    drafts: Drafts<Place, ImageUpload>,
    /// Where the composer's draft belongs.
    place: Option<Place>,
    /// The provider's guess at the next prompt for the open thread.
    suggestion: Option<PromptSuggestion>,
    /// The run whose suggestion the user put away.
    dismissed_suggestion: Option<RunId>,
    /// Text to put in the composer at the next render, which has the window
    /// setting it needs.
    restore: Option<String>,
    /// Approvals answered and not yet resolved. Their buttons stay disabled,
    /// so a second click does not send a second answer.
    responding: HashSet<RuntimeRequestId>,
    /// Whether a stop went out and the run has not ended yet.
    stopping: bool,
    /// The answers given so far to each pending request's questions, by
    /// question id.
    question_drafts: HashMap<RuntimeRequestId, HashMap<String, Draft>>,
    /// The text field of each question that takes typed answers.
    question_inputs: HashMap<(RuntimeRequestId, String), QuestionInput>,
    _composer_events: Subscription,
}

struct QuestionInput {
    state: Entity<InputState>,
    _changes: Subscription,
}

/// Where a draft belongs: a thread, or the new thread a project is about to
/// start.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Place {
    Thread(ThreadId),
    New(SharedString),
}

/// What the view asks of the workspace.
pub enum ThreadViewEvent {
    /// A command for the backend to send.
    Dispatch(Command),
    /// A message to send with images, stored first.
    Send(Command, Vec<ImageUpload>),
    /// The first message of a new thread.
    StartThread(String, Vec<ImageUpload>),
    /// A turn item to fetch whole, for what the stream left out.
    FetchItem(ThreadId, TurnItemId),
    /// A running command whose output to stream.
    FollowOutput(ThreadId, TurnItemId),
    /// A new thread to fork from a thread at the end of a run.
    Fork(ThreadId, RunId),
}

/// What opening a step asks of the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Need {
    Nothing,
    /// The item whole, for what the stream left out.
    Fetch,
    /// The output of the running command, as it streams.
    Follow,
}

impl EventEmitter<ThreadViewEvent> for ThreadView {}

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
            draft: None,
            drafts: Drafts::default(),
            place: None,
            suggestion: None,
            dismissed_suggestion: None,
            restore: None,
            thread: Thread::default(),
            closed: None,
            rows: Rc::from([]),
            expanded: Rc::default(),
            fetched: HashMap::new(),
            requested: HashSet::new(),
            live_output: HashMap::new(),
            scroller: cx.new(|cx| MessageScrollerState::new(0, cx)),
            composer,
            command_error: None,
            images: Vec::new(),
            responding: HashSet::new(),
            stopping: false,
            question_drafts: HashMap::new(),
            question_inputs: HashMap::new(),
            _composer_events: composer_events,
        }
    }

    /// Sends what the composer holds and empties it. The message shows once
    /// the server echoes it back, which is a moment later.
    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value();
        let has_images = !self.images.is_empty();
        let event = match &self.open {
            Some(thread) => match command::send_message(thread.clone(), &text, has_images) {
                Some(command) => ThreadViewEvent::Send(command, std::mem::take(&mut self.images)),
                None => return,
            },
            None if self.draft.is_some() && (!text.trim().is_empty() || has_images) => {
                ThreadViewEvent::StartThread(text.to_string(), std::mem::take(&mut self.images))
            }
            None => return,
        };
        self.composer
            .update(cx, |composer, cx| composer.set_value("", window, cx));
        self.command_error = None;
        cx.emit(event);
        cx.notify();
    }

    /// Shows an empty conversation whose first message starts a thread in
    /// `project`.
    pub fn start_draft(&mut self, project: SharedString, cx: &mut Context<Self>) {
        self.open(None, cx);
        self.draft = Some(project);
        self.move_draft(cx);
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
        cx.emit(ThreadViewEvent::Dispatch(command::respond_to_approval(
            thread, request, decision,
        )));
        cx.notify();
    }

    /// The pending question with this id, with the request it belongs to.
    fn pending_question(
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

    fn toggle_option(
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

    fn set_typed_answer(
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

    fn answer(&mut self, request: RuntimeRequestId, cx: &mut Context<Self>) {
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
    fn prepare_questions(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
    fn render_questions(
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

    fn resume_queue(&mut self, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        self.command_error = None;
        cx.emit(ThreadViewEvent::Dispatch(command::resume_queue(thread)));
        cx.notify();
    }

    /// Opens a dialog to change the text of the queued message that starts `run`.
    fn edit_queued(&mut self, run: RunId, window: &mut Window, cx: &mut Context<Self>) {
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

    fn save_queued(&mut self, run: &RunId, text: &str, cx: &mut Context<Self>) {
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

    fn steer_queued(&mut self, run: &RunId, cx: &mut Context<Self>) {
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

    fn cancel_queued(&mut self, run: RunId, cx: &mut Context<Self>) {
        let Some(thread) = self.open.clone() else {
            return;
        };
        self.command_error = None;
        cx.emit(ThreadViewEvent::Dispatch(command::cancel_queued(
            thread, run,
        )));
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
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
    fn pick_images(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach".into()),
        });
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
                                .map_err(|error| format!("{name}: {error}"))
                                .and_then(|bytes| {
                                    attachments::image(&name, &bytes)
                                        .map_err(|error| error.to_string())
                                })
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.command_error = None;
                for image in read {
                    let checked = image.and_then(|image| {
                        attachments::check_more(&this.images, &image)
                            .map(|()| image)
                            .map_err(|error| error.to_string())
                    });
                    match checked {
                        Ok(image) => this.images.push(image),
                        Err(error) => this.command_error = Some(error.into()),
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Shows why the server refused the last command.
    pub fn command_failed(&mut self, reason: String, cx: &mut Context<Self>) {
        self.command_error = Some(reason.into());
        self.stopping = false;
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
        self.draft = None;
        self.command_error = None;
        self.suggestion = None;
        self.dismissed_suggestion = None;
        self.move_draft(cx);
        self.reset(cx);
    }

    /// Keeps the composer's draft for where it was, and brings back the one
    /// kept for where it is now.
    fn move_draft(&mut self, cx: &mut Context<Self>) {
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
            attachments: std::mem::take(&mut self.images),
        };
        let kept = self
            .drafts
            .switch(self.place.take(), current, place.as_ref());
        self.place = place;
        self.images = kept.attachments;
        self.restore = Some(kept.text);
        cx.notify();
    }

    /// Forgets what the thread held. After a reconnect the server sends a new
    /// snapshot, and until then the old conversation may be out of date.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.thread = Thread::default();
        self.closed = None;
        self.responding.clear();
        self.stopping = false;
        self.question_drafts.clear();
        self.question_inputs.clear();
        self.expanded = Rc::default();
        self.fetched.clear();
        self.requested.clear();
        self.live_output.clear();
        self.set_rows(cx);
        cx.notify();
    }

    pub fn apply(&mut self, thread: &ThreadId, item: ThreadStreamItem, cx: &mut Context<Self>) {
        if self.open.as_ref() != Some(thread) {
            return;
        }
        self.thread.apply(item);
        if !self.thread.is_working() {
            self.stopping = false;
        }
        // What was given for a request that no longer waits is of no more use.
        let pending: HashSet<RuntimeRequestId> = self
            .thread
            .pending_approvals()
            .into_iter()
            .map(|approval| approval.request_id.clone())
            .chain(
                self.thread
                    .pending_questions()
                    .into_iter()
                    .map(|pending| pending.request_id.clone()),
            )
            .collect();
        self.responding.retain(|request| pending.contains(request));
        self.question_drafts
            .retain(|request, _| pending.contains(request));
        self.question_inputs
            .retain(|(request, _), _| pending.contains(request));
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
            .timeline_with(&self.fetched)
            .into_iter()
            .enumerate()
            .map(|(index, entry)| row(self.rows.get(index), entry))
            .map(|row| with_live_output(row, &self.live_output))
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
                .all(|(old, new)| old.id() == new.id());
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

    /// The messages sent during the run, which wait for it to end.
    fn render_queued(&self, cx: &mut Context<Self>) -> Option<impl IntoElement + use<>> {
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
    fn offered_suggestion(&self, cx: &App) -> Option<&PromptSuggestion> {
        let empty = self.composer.read(cx).value().is_empty() && self.images.is_empty();
        if !empty {
            return None;
        }
        self.thread
            .suggested_prompt(self.suggestion.as_ref(), self.dismissed_suggestion.as_ref())
    }

    /// Takes the suggestion with Right Arrow, or puts it away with Escape,
    /// before the composer sees the key. Tab stays for moving focus.
    fn suggestion_key(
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

    fn render_composer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let empty = self.composer.read(cx).value().trim().is_empty() && self.images.is_empty();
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
                        .child(SharedString::from(format!("Suggested: {text}"))),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child("→ to use, Esc to dismiss"),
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
            .when(!self.images.is_empty(), |this| {
                this.child(h_flex().flex_wrap().gap_1().children(
                    self.images.iter().enumerate().map(|(index, image)| {
                        h_flex()
                            .gap_1()
                            .pl_2()
                            .rounded_md()
                            .border_1()
                            .border_color(cx.theme().border)
                            .text_sm()
                            .child(image.name.clone())
                            .child(
                                Button::new(("remove-image", index))
                                    .ghost()
                                    .xsmall()
                                    .label("×")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if index < this.images.len() {
                                            this.images.remove(index);
                                        }
                                        cx.notify();
                                    })),
                            )
                    }),
                ))
            })
            .children(
                self.thread
                    .pending_approvals()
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
                        Button::new("attach")
                            .ghost()
                            .label("Image")
                            .tooltip("Attach images")
                            .disabled(self.open.is_none() && self.draft.is_none())
                            .on_click(cx.listener(|this, _, _, cx| this.pick_images(cx))),
                    )
                    .child(
                        Button::new("send")
                            .primary()
                            .label("Send")
                            .disabled(empty || (self.open.is_none() && self.draft.is_none()))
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

    /// Adds a frame of a running command's output.
    pub fn command_output(
        &mut self,
        thread: &ThreadId,
        item: TurnItemId,
        frame: &CommandOutputFrame,
        cx: &mut Context<Self>,
    ) {
        if self.open.as_ref() != Some(thread) {
            return;
        }
        self.live_output.entry(item).or_default().apply(frame);
        self.set_rows(cx);
        cx.notify();
    }

    /// Keeps an item fetched whole and shows what it adds.
    pub fn fetched(&mut self, thread: &ThreadId, item: TurnItem, cx: &mut Context<Self>) {
        if self.open.as_ref() != Some(thread) {
            return;
        }
        self.fetched.insert(item.id.clone(), item);
        self.set_rows(cx);
        cx.notify();
    }

    /// Opens or closes a step's detail, fetching what the stream left out the
    /// first time. Its row changes height.
    fn toggle_step(&mut self, step: SharedString, need: Need, row: usize, cx: &mut Context<Self>) {
        let expanded = Rc::make_mut(&mut self.expanded);
        if !expanded.remove(&step) {
            expanded.insert(step.clone());
            let item = TurnItemId(step.to_string());
            if need != Need::Nothing
                && let Some(thread) = self.open.clone()
                && self.requested.insert(item.clone())
            {
                cx.emit(match need {
                    Need::Fetch => ThreadViewEvent::FetchItem(thread, item),
                    _ => ThreadViewEvent::FollowOutput(thread, item),
                });
            }
        }
        self.scroller.update(cx, |scroller, cx| {
            scroller.remeasure_items(row..row + 1, cx)
        });
        cx.notify();
    }

    fn render_conversation(&self, cx: &mut Context<Self>) -> AnyElement {
        let rows = self.rows.clone();
        let expanded = self.expanded.clone();
        let view = cx.weak_entity();
        // The list asks only for rows it was told about, and `set_rows` tells it
        // in the same update that replaces `rows`.
        MessageScroller::new(
            "conversation",
            self.scroller.clone(),
            move |index, _, cx| render_row(index, &rows[index], &expanded, &view, cx),
        )
        .size_full()
        .into_any_element()
    }
}

/// `row` with the streamed output of its running commands. A finished command
/// shows what the server keeps instead, once fetched.
fn with_live_output(row: Row, live: &HashMap<TurnItemId, CommandOutput>) -> Row {
    let Row::Work(steps) = &row else {
        return row;
    };
    let streamed = |step: &Step| live.get(&TurnItemId(step.id.to_string()));
    if !steps.iter().any(|step| {
        matches!(step.detail, Some(StepDetail::Command { output: None, .. }))
            && streamed(step).is_some()
    }) {
        return row;
    }
    Row::Work(
        steps
            .iter()
            .map(|step| match (&step.detail, streamed(step)) {
                (
                    Some(StepDetail::Command {
                        input,
                        output: None,
                    }),
                    Some(output),
                ) if !output.text.is_empty() => Step {
                    detail: Some(StepDetail::Command {
                        input: input.clone(),
                        output: Some(output.text.trim_end().to_owned().into()),
                    }),
                    ..step.clone()
                },
                _ => step.clone(),
            })
            .collect(),
    )
}

/// The row for `entry`, reusing what `old` already holds of it.
fn row(old: Option<&Row>, entry: Entry<'_>) -> Row {
    match entry {
        Entry::Message(message) => {
            let old_text = match old {
                Some(Row::Message { id, text, .. }) if id.as_ref() == message.id.as_str() => {
                    Some(text)
                }
                _ => None,
            };
            Row::Message {
                id: share(old.map(Row::id), message.id.as_str()),
                author: message.author,
                text: share(old_text, &relocate::display_text(message.text)),
                streaming: message.streaming,
                attachments: (!message.attachments.is_empty())
                    .then(|| format!("Attached {}", message.attachments.join(", ")).into()),
                fork: message
                    .fork
                    .map(|(thread, run)| (thread.clone(), run.clone())),
                unfinished: message.unfinished,
                time: message
                    .updated_at
                    .filter(|_| !message.streaming)
                    .and_then(timestamps::day_aware_now)
                    .map(SharedString::from),
            }
        }
        Entry::Plan { id, markdown } => {
            let old_markdown = match old {
                Some(Row::Plan { markdown, .. }) => Some(markdown),
                _ => None,
            };
            Row::Plan {
                id: share(old.map(Row::id), id.as_str()),
                markdown: share(old_markdown, markdown),
            }
        }
        Entry::Work(work) => {
            let old_steps = match old {
                Some(Row::Work(steps)) => &steps[..],
                _ => &[],
            };
            let steps: Rc<[Step]> = work
                .iter()
                .enumerate()
                .map(|(index, work)| step(old_steps.get(index), work))
                .collect();
            match old {
                Some(Row::Work(old)) if *old == steps => Row::Work(old.clone()),
                _ => Row::Work(steps),
            }
        }
    }
}

fn step(old: Option<&Step>, work: &Work<'_>) -> Step {
    let old = old.filter(|old| old.id.as_ref() == work.id.as_str());
    let old_detail = old.and_then(|old| match &old.detail {
        Some(
            StepDetail::Text(text)
            | StepDetail::Code(text)
            | StepDetail::Diff(text)
            | StepDetail::Lines(text)
            | StepDetail::Command { input: text, .. },
        ) => Some(text),
        Some(StepDetail::Tool { .. }) | None => None,
    });
    let old_output = old.and_then(|old| match &old.detail {
        Some(StepDetail::Command { output, .. }) => output.as_ref(),
        _ => None,
    });
    Step {
        id: share(old.map(|old| &old.id), work.id.as_str()),
        label: share(old.map(|old| &old.label), &work.label),
        detail: work.detail.clone().map(|detail| match detail {
            Detail::Text(text) => StepDetail::Text(share(old_detail, text)),
            Detail::Code(text) => StepDetail::Code(share(old_detail, text)),
            Detail::Diff(text) => StepDetail::Diff(share(old_detail, text)),
            Detail::Command { input, output } => StepDetail::Command {
                input: share(old_detail, input),
                output: output.map(|output| share(old_output, output)),
            },
            Detail::Tool { input, output } => StepDetail::Tool {
                input: input.map(SharedString::from),
                output: output.map(SharedString::from),
            },
            Detail::Lines(lines) => StepDetail::Lines(share(old_detail, &lines)),
        }),
        fetch: work.fetch,
        status: work.status,
        tone: work.tone,
    }
}

fn render_row(
    index: usize,
    row: &Row,
    expanded: &HashSet<SharedString>,
    view: &WeakEntity<ThreadView>,
    cx: &App,
) -> AnyElement {
    match row {
        Row::Message {
            id,
            author,
            text,
            streaming,
            attachments,
            fork,
            unfinished,
            time,
        } => {
            let message = Message::new().id(id.clone());
            match author {
                // The user's words are shown as typed, not read as Markdown.
                Author::User => message.alignment(MessageAlignment::End).content(
                    MessageContent::new().bubble(
                        Bubble::new()
                            .with_variant(BubbleVariant::Secondary)
                            .when(!text.is_empty(), |this| {
                                this.child(div().whitespace_normal().child(text.clone()))
                            })
                            .when_some(attachments.clone(), |this, attachments| {
                                this.child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(attachments),
                                )
                            }),
                    ),
                ),
                Author::Assistant => message.content(
                    MessageContent::new().bubble(
                        Bubble::new()
                            .with_variant(BubbleVariant::Ghost)
                            .child(
                                TextView::markdown(id.clone(), text.clone())
                                    .on_link_click(|href, _, _, cx| {
                                        crate::workspace::open_link(href, cx)
                                    })
                                    .selectable(true)
                                    .stream_fade(*streaming),
                            )
                            .child({
                                let copy = (!*streaming && !text.is_empty()).then(|| {
                                    let copied = text.clone();
                                    Button::new(SharedString::from(format!("copy-{id}")))
                                        .ghost()
                                        .xsmall()
                                        .label("Copy")
                                        .tooltip("Copy this answer as Markdown")
                                        .on_click(move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                copied.to_string(),
                                            ))
                                        })
                                });
                                let fork = fork.clone().map(|(thread, run)| {
                                    let view = view.clone();
                                    Button::new(SharedString::from(format!("fork-{id}")))
                                        .ghost()
                                        .xsmall()
                                        .label("Fork")
                                        .tooltip("Start a new thread from this answer")
                                        .on_click(move |_, _, cx| {
                                            let (thread, run) = (thread.clone(), run.clone());
                                            // The view outlives its list, so the update only fails while it closes.
                                            let _ = view.update(cx, |_, cx| {
                                                cx.emit(ThreadViewEvent::Fork(thread, run))
                                            });
                                        })
                                });
                                let muted = cx.theme().muted_foreground;
                                h_flex()
                                    .gap_1()
                                    .text_xs()
                                    .text_color(muted)
                                    .children(unfinished.map(|status| {
                                        div()
                                            .px_1p5()
                                            .rounded_full()
                                            .border_1()
                                            .border_color(cx.theme().border)
                                            .child(status)
                                    }))
                                    .children(copy)
                                    .children(fork)
                                    .children(time.clone().map(|time| div().px_1().child(time)))
                            }),
                    ),
                ),
            }
            .into_any_element()
        }
        Row::Plan { id, markdown } => v_flex()
            .gap_2()
            .p_3()
            .rounded_md()
            .border_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("Plan"),
            )
            .child(TextView::markdown(id.clone(), markdown.clone()).selectable(true))
            .into_any_element(),
        Row::Work(steps) => v_flex()
            .gap_1()
            .children(
                steps
                    .iter()
                    .map(|step| render_step(index, step, expanded.contains(&step.id), view, cx)),
            )
            .into_any_element(),
    }
}

/// Ported from `WorkLogRow` in `upstream/apps/web`, as one line per step.
fn render_step(
    row: usize,
    step: &Step,
    expanded: bool,
    view: &WeakEntity<ThreadView>,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let (marker, color) = match step.status {
        WorkStatus::InProgress => ("◌", theme.muted_foreground),
        WorkStatus::Completed | WorkStatus::Idle => ("✓", theme.muted_foreground),
        WorkStatus::Failed => ("✕", theme.danger),
        WorkStatus::Declined | WorkStatus::Stopped => ("–", theme.warning),
    };
    let label_color = match step.tone {
        Tone::Error => theme.danger,
        Tone::Warning => theme.warning,
        _ => theme.muted_foreground,
    };
    let line = h_flex()
        .id(step.id.clone())
        .gap_2()
        .min_w_0()
        .text_sm()
        .child(div().flex_none().w_4().text_color(color).child(
            if step.status == WorkStatus::InProgress {
                Spinner::new().into_any_element()
            } else {
                marker.into_any_element()
            },
        ))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(label_color)
                .when(step.tone == Tone::Thinking, |this| this.italic())
                .child(step.label.clone()),
        )
        .when(step.detail.is_some() || step.fetch, |this| {
            let need = if step.fetch {
                Need::Fetch
            } else if step.status == WorkStatus::InProgress
                && matches!(step.detail, Some(StepDetail::Command { .. }))
            {
                Need::Follow
            } else {
                Need::Nothing
            };
            let (view, id) = (view.clone(), step.id.clone());
            this.cursor_pointer()
                .hover(|style| style.text_color(theme.foreground))
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(theme.muted_foreground)
                        .child(if expanded { "▾" } else { "▸" }),
                )
                .on_click(move |_, _, cx| {
                    let id = id.clone();
                    // The view outlives its list, so the update only fails while it closes.
                    let _ = view.update(cx, |view, cx| view.toggle_step(id, need, row, cx));
                })
        });
    let mono = theme.mono_font_family.clone();
    let detail = step.detail.as_ref().filter(|_| expanded).map(|detail| {
        let body = div()
            .ml_6()
            .px_3()
            .py_2()
            .rounded_md()
            .bg(theme.secondary)
            .text_sm()
            .whitespace_normal();
        match detail {
            StepDetail::Code(text) => body
                .font_family(mono.clone())
                .child(text.clone())
                .into_any_element(),
            StepDetail::Command { input, output } => body
                .font_family(mono.clone())
                .child(div().child(format!("$ {input}")))
                .when_some(output.clone(), |this, output| {
                    this.child(
                        div()
                            .mt_2()
                            .text_color(theme.muted_foreground)
                            .child(output),
                    )
                })
                .when(output.is_none() && step.fetch, |this| {
                    this.child(
                        div()
                            .mt_2()
                            .text_color(theme.muted_foreground)
                            .child("Loading output…"),
                    )
                })
                .into_any_element(),
            StepDetail::Lines(text) => body
                .font_family(mono.clone())
                .child(text.clone())
                .into_any_element(),
            StepDetail::Tool { input, output } => body
                .font_family(mono.clone())
                .when_some(input.clone(), |this, input| this.child(div().child(input)))
                .when_some(output.clone(), |this, output| {
                    this.child(
                        div()
                            .mt_2()
                            .text_color(theme.muted_foreground)
                            .child(output),
                    )
                })
                .when(output.is_none() && step.fetch, |this| {
                    this.child(
                        div()
                            .mt_2()
                            .text_color(theme.muted_foreground)
                            .child("Loading output…"),
                    )
                })
                .into_any_element(),
            StepDetail::Diff(text) => body
                .font_family(mono.clone())
                .children(text.lines().map(|line| {
                    let color = if line.starts_with("+++") || line.starts_with("---") {
                        theme.muted_foreground
                    } else if line.starts_with('+') {
                        theme.success
                    } else if line.starts_with('-') {
                        theme.danger
                    } else if line.starts_with("@@") {
                        theme.info
                    } else {
                        theme.foreground
                    };
                    div()
                        .text_color(color)
                        .child(SharedString::from(line.to_owned()))
                }))
                .into_any_element(),
            StepDetail::Text(text) => body
                .text_color(theme.muted_foreground)
                .child(
                    TextView::markdown(
                        SharedString::from(format!("{}-detail", step.id)),
                        text.clone(),
                    )
                    .selectable(true),
                )
                .into_any_element(),
        }
    });
    // A diff the stream left out has nothing to show until it arrives.
    let loading = (expanded && step.fetch && step.detail.is_none()).then(|| {
        div()
            .ml_6()
            .text_sm()
            .text_color(theme.muted_foreground)
            .child("Loading…")
    });
    v_flex()
        .gap_1()
        .child(line)
        .children(detail)
        .children(loading)
}

impl Render for ThreadView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(text) = self.restore.take() {
            self.composer
                .update(cx, |composer, cx| composer.set_value(text, window, cx));
        }
        self.prepare_questions(window, cx);
        let body = if let (None, Some(project)) = (&self.open, &self.draft) {
            v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .child(
                    Label::new(format!("Send a message to start a thread in {project}."))
                        .text_color(cx.theme().muted_foreground),
                )
                .into_any_element()
        } else if self.thread.projection.is_none() {
            // The stream's first item is the snapshot, so this lasts a moment.
            match &self.closed {
                Some(_) => self.render_placeholder("This thread could not be loaded.", cx),
                None => self.render_placeholder("", cx),
            }
        } else if self.rows.is_empty() {
            self.render_placeholder("No messages yet.", cx)
        } else {
            self.render_conversation(cx)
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
                        .child(div().flex_1().child(if self.stopping {
                            "Stopping…"
                        } else {
                            "Working…"
                        }))
                        .child(
                            Button::new("stop")
                                .small()
                                .outline()
                                .label("Stop")
                                .disabled(self.stopping)
                                .on_click(cx.listener(|this, _, _, cx| this.stop(cx))),
                        ),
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
