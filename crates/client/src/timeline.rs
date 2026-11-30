//! The conversation as the UI draws it: messages, plans, and runs of work
//! between them.
//!
//! Ported from `deriveTimelineEntriesFromVisibleTurnItems` and
//! `projectedWorkEntry` in `upstream/apps/web/src/session-logic.ts`.

use std::collections::HashMap;

use tern_protocol::ids::TurnItemId;
use tern_protocol::thread::{
    NoticeLevel, PlanStepStatus, ProjectedTurnItem, TurnItem, TurnItemContent, TurnItemStatus,
    UserMessageInputIntent,
};

use crate::thread::{Author, Message};

#[derive(Debug, Clone, PartialEq)]
pub enum Entry<'a> {
    Message(Message<'a>),
    /// A plan the agent proposes, in Markdown.
    Plan {
        id: &'a TurnItemId,
        markdown: &'a str,
    },
    /// Steps the agent took one after another, such as tool calls and
    /// thinking, drawn together.
    Work(Vec<Work<'a>>),
}

/// One step of work, in one line, with more to show on request.
#[derive(Debug, Clone, PartialEq)]
pub struct Work<'a> {
    pub id: &'a TurnItemId,
    pub label: String,
    pub detail: Option<Detail<'a>>,
    /// Whether the server holds more of it than the stream sent, such as a
    /// command's output. Fetch the item with `orchestration.getTurnItem` and
    /// pass it to [`entries`] to show it.
    pub fetch: bool,
    pub status: WorkStatus,
    pub tone: Tone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detail<'a> {
    /// Prose, such as the model's thinking.
    Text(&'a str),
    /// Something to show as typed, such as a search pattern.
    Code(&'a str),
    /// A command, and what it printed once that is fetched.
    Command {
        input: &'a str,
        output: Option<&'a str>,
    },
    /// A change as a unified diff.
    Diff(&'a str),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkStatus {
    InProgress,
    Completed,
    Idle,
    Failed,
    /// The user declined to let it run.
    Declined,
    Stopped,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Thinking,
    Tool,
    Info,
    Warning,
    Error,
}

/// The entries of the conversation in display order. `fetched` holds items
/// fetched whole, whose details replace what the stream sent.
pub fn entries<'a>(
    rows: &'a [ProjectedTurnItem],
    fetched: &'a HashMap<TurnItemId, TurnItem>,
) -> Vec<Entry<'a>> {
    let mut entries: Vec<Entry<'_>> = Vec::new();
    for row in rows {
        let item = &row.item;
        let entry = match &item.content {
            TurnItemContent::Checkpoint => continue,
            // Input queued behind a run joins the conversation once it is delivered.
            TurnItemContent::UserMessage {
                input_intent: UserMessageInputIntent::QueuedTurn,
                ..
            } if item.status == TurnItemStatus::Pending => continue,
            TurnItemContent::UserMessage { text, .. } => Entry::Message(Message {
                id: &item.id,
                author: Author::User,
                text,
                streaming: false,
            }),
            TurnItemContent::AssistantMessage {
                text, streaming, ..
            } => Entry::Message(Message {
                id: &item.id,
                author: Author::Assistant,
                text,
                streaming: *streaming,
            }),
            TurnItemContent::ProposedPlan { markdown } => Entry::Plan {
                id: &item.id,
                markdown,
            },
            _ => {
                let work = work(item, fetched.get(&item.id));
                match entries.last_mut() {
                    Some(Entry::Work(group)) => group.push(work),
                    _ => entries.push(Entry::Work(vec![work])),
                }
                continue;
            }
        };
        entries.push(entry);
    }
    entries
}

fn status(item: &TurnItem) -> WorkStatus {
    match item.status {
        TurnItemStatus::Pending | TurnItemStatus::Running | TurnItemStatus::Waiting => {
            WorkStatus::InProgress
        }
        TurnItemStatus::Completed => WorkStatus::Completed,
        TurnItemStatus::Idle => WorkStatus::Idle,
        TurnItemStatus::Failed => WorkStatus::Failed,
        TurnItemStatus::Cancelled | TurnItemStatus::Interrupted
            if item.tool_non_execution_kind.as_deref() == Some("declined") =>
        {
            WorkStatus::Declined
        }
        TurnItemStatus::Cancelled | TurnItemStatus::Interrupted | TurnItemStatus::Unknown => {
            WorkStatus::Stopped
        }
    }
}

/// Whether the stream left out a body of the item that fetching it brings.
fn needs_fetch(item: &TurnItem) -> bool {
    let finished = matches!(
        item.status,
        TurnItemStatus::Completed | TurnItemStatus::Failed
    );
    finished
        && match &item.content {
            TurnItemContent::CommandExecution { output_omitted, .. } => {
                *output_omitted == Some(true)
            }
            TurnItemContent::FileChange { diff_str, .. } => diff_str.is_none(),
            _ => false,
        }
}

fn work<'a>(item: &'a TurnItem, fetched: Option<&'a TurnItem>) -> Work<'a> {
    // The label and status follow the stream. The body comes from the fetched
    // item, which holds what the stream left out.
    let body = fetched.unwrap_or(item);
    let detail = match &body.content {
        TurnItemContent::CommandExecution { input, output, .. } => Some(Detail::Command {
            input,
            // A trailing newline would only draw an empty line.
            output: output
                .as_deref()
                .map(str::trim_end)
                .filter(|output| !output.is_empty()),
        }),
        TurnItemContent::FileChange { diff_str, .. } => diff_str.as_deref().map(Detail::Diff),
        _ => None,
    };
    let title = item
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty());
    let named = |fallback: String| title.map_or(fallback, str::to_owned);
    let (label, detail, tone) = match &item.content {
        TurnItemContent::Reasoning { text } => (
            named("Thinking".into()),
            (!text.is_empty()).then_some(Detail::Text(text)),
            Tone::Thinking,
        ),
        TurnItemContent::CommandExecution { .. } => {
            (named("Ran command".into()), detail, Tone::Tool)
        }
        TurnItemContent::FileChange {
            file_name, changes, ..
        } => {
            let label = match changes {
                Some(changes) if changes.len() > 1 => format!("Changed {} files", changes.len()),
                _ => format!("Changed {file_name}"),
            };
            (named(label), detail, Tone::Tool)
        }
        TurnItemContent::FileSearch { pattern } => (
            named("Searched files".into()),
            pattern.as_deref().map(Detail::Code),
            Tone::Tool,
        ),
        TurnItemContent::WebSearch { patterns } => {
            // What it searched for follows the label.
            let label = match patterns.as_deref() {
                Some(patterns) if !patterns.is_empty() => {
                    format!("Searched the web: {}", patterns.join(", "))
                }
                _ => "Searched the web".to_owned(),
            };
            (named(label), None, Tone::Tool)
        }
        TurnItemContent::DynamicTool { tool_name } => (
            named(tool_name.clone().unwrap_or_else(|| "Tool call".into())),
            None,
            Tone::Tool,
        ),
        TurnItemContent::TodoList { steps } => {
            let done = steps
                .iter()
                .filter(|step| step.status == PlanStepStatus::Completed)
                .count();
            let current = steps
                .iter()
                .find(|step| step.status == PlanStepStatus::Running)
                .or_else(|| {
                    steps
                        .iter()
                        .find(|step| step.status == PlanStepStatus::Pending)
                });
            let label = match current {
                Some(current) => format!("Tasks {done}/{} · {}", steps.len(), current.text),
                None => format!("Tasks {done}/{}", steps.len()),
            };
            (label, None, Tone::Info)
        }
        TurnItemContent::SystemNotice { message, level } => (
            message.clone(),
            None,
            match level {
                Some(NoticeLevel::Info) => Tone::Info,
                _ => Tone::Warning,
            },
        ),
        TurnItemContent::Error { failure } => (
            title.map_or_else(
                || {
                    if failure.class == "usage_limit" {
                        "Usage limit reached".to_owned()
                    } else {
                        "Provider error".to_owned()
                    }
                },
                str::to_owned,
            ),
            Some(Detail::Text(&failure.message)),
            Tone::Error,
        ),
        TurnItemContent::Notification { summary } => (summary.clone(), None, Tone::Info),
        TurnItemContent::Compaction { summary } => (
            named("Compacted context".into()),
            summary.as_deref().map(Detail::Text),
            Tone::Info,
        ),
        TurnItemContent::ThreadCreated => (named("Created thread".into()), None, Tone::Tool),
        TurnItemContent::ApprovalRequest { prompt, .. } => (
            named("Approval requested".into()),
            prompt.as_deref().map(Detail::Code),
            Tone::Tool,
        ),
        TurnItemContent::UserInputRequest { .. } => {
            (named("Input requested".into()), None, Tone::Tool)
        }
        _ => (named("Step".into()), None, Tone::Info),
    };
    Work {
        id: &item.id,
        label,
        detail,
        fetch: fetched.is_none() && needs_fetch(item),
        status: status(item),
        tone,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Thread;
    use tern_protocol::rpc::{ServerMessage, decode_frame};
    use tern_protocol::thread::{
        FileChangeDetail, PlanStep, ProviderFailure, ThreadStreamItem, TurnItemVisibility,
    };

    /// The recorded `showcase` turn after it ended: thinking, a plan, a file
    /// read, text, an approved file change, a command, and the answer.
    fn recorded_thread() -> Thread {
        let mut thread = Thread::default();
        include_str!("../../protocol/tests/fixtures/thread-stream.jsonl")
            .lines()
            .flat_map(|frame| decode_frame(frame).unwrap())
            .flat_map(|message| match message {
                ServerMessage::Chunk { values, .. } => values,
                other => panic!("expected only chunks, got {other:?}"),
            })
            .map(|value| serde_json::from_value::<ThreadStreamItem>(value).unwrap())
            .for_each(|item| {
                thread.apply(item);
            });
        thread
    }

    /// No item fetched whole. Leaked, so steps borrowed from it live as long as
    /// any test needs.
    fn none() -> &'static HashMap<TurnItemId, TurnItem> {
        Box::leak(Box::default())
    }

    fn row(content: TurnItemContent) -> ProjectedTurnItem {
        let thread = recorded_thread();
        let mut item = thread.projection.unwrap().turn_items[0].clone();
        item.content = content;
        item.title = None;
        item.status = TurnItemStatus::Completed;
        ProjectedTurnItem {
            position: 0,
            visibility: TurnItemVisibility::Local,
            source_thread_id: item.thread_id.clone(),
            source_item_id: item.id.clone(),
            item,
        }
    }

    fn only_work(rows: &[ProjectedTurnItem]) -> Work<'_> {
        match entries(rows, none()).as_slice() {
            [Entry::Work(group)] if group.len() == 1 => group[0].clone(),
            other => panic!("expected one step, got {other:?}"),
        }
    }

    #[test]
    fn groups_the_steps_between_messages() {
        let thread = recorded_thread();
        let shape: Vec<String> = thread
            .timeline()
            .iter()
            .map(|entry| match entry {
                Entry::Message(message) => format!("{:?}", message.author),
                Entry::Plan { .. } => "Plan".into(),
                Entry::Work(group) => format!("Work({})", group.len()),
            })
            .collect();
        // Thinking, the task list and the file read come before the first text.
        // The approval, the file change and the command come after it.
        assert_eq!(
            shape,
            ["User", "Work(3)", "Assistant", "Work(3)", "Assistant"]
        );
    }

    #[test]
    fn labels_the_recorded_steps() {
        let thread = recorded_thread();
        let timeline = thread.timeline();
        let Entry::Work(first) = &timeline[1] else {
            panic!("expected work, got {:?}", timeline[1]);
        };
        assert_eq!(first[0].tone, Tone::Thinking);
        assert!(matches!(first[0].detail, Some(Detail::Text(_))));
        assert!(
            first[1].label.starts_with("Tasks 3/3"),
            "{}",
            first[1].label
        );
        assert!(first[2].label.starts_with("Read "), "{}", first[2].label);
        assert!(
            first
                .iter()
                .all(|work| work.status == WorkStatus::Completed)
        );
    }

    #[test]
    fn a_running_task_list_names_the_current_task() {
        let step = |text: &str, status| PlanStep {
            text: text.into(),
            status,
        };
        let rows = [row(TurnItemContent::TodoList {
            steps: vec![
                step("Read", PlanStepStatus::Completed),
                step("Edit", PlanStepStatus::Pending),
                step("Test", PlanStepStatus::Running),
            ],
        })];
        assert_eq!(only_work(&rows).label, "Tasks 1/3 · Test");
    }

    #[test]
    fn a_change_to_several_files_counts_them() {
        let change = |path: &str| FileChangeDetail { path: path.into() };
        let rows = [row(TurnItemContent::FileChange {
            file_name: "a.rs".into(),
            changes: Some(vec![change("a.rs"), change("b.rs")]),
            diff_str: None,
        })];
        assert_eq!(only_work(&rows).label, "Changed 2 files");

        let rows = [row(TurnItemContent::FileChange {
            file_name: "a.rs".into(),
            changes: None,
            diff_str: None,
        })];
        assert_eq!(only_work(&rows).label, "Changed a.rs");
    }

    #[test]
    fn the_providers_title_wins() {
        let mut rows = [row(TurnItemContent::CommandExecution {
            input: "ls".into(),
            exit_code: None,
            output: None,
            output_omitted: None,
        })];
        assert_eq!(only_work(&rows).label, "Ran command");
        assert_eq!(
            only_work(&rows).detail,
            Some(Detail::Command {
                input: "ls",
                output: None
            })
        );
        rows[0].item.title = Some("  List files ".into());
        assert_eq!(only_work(&rows).label, "List files");
    }

    #[test]
    fn a_declined_tool_is_not_merely_stopped() {
        let mut rows = [row(TurnItemContent::CommandExecution {
            input: "rm -rf /".into(),
            exit_code: None,
            output: None,
            output_omitted: None,
        })];
        rows[0].item.status = TurnItemStatus::Cancelled;
        assert_eq!(only_work(&rows).status, WorkStatus::Stopped);
        rows[0].item.tool_non_execution_kind = Some("declined".into());
        assert_eq!(only_work(&rows).status, WorkStatus::Declined);
    }

    #[test]
    fn a_usage_limit_says_so() {
        let failure = |class: &str| ProviderFailure {
            class: class.into(),
            message: "try later".into(),
        };
        let rows = [row(TurnItemContent::Error {
            failure: failure("usage_limit"),
        })];
        let work = only_work(&rows);
        assert_eq!(work.label, "Usage limit reached");
        assert_eq!(work.tone, Tone::Error);
        assert_eq!(work.detail, Some(Detail::Text("try later")));

        let rows = [row(TurnItemContent::Error {
            failure: failure("provider_error"),
        })];
        assert_eq!(only_work(&rows).label, "Provider error");
    }

    #[test]
    fn a_web_search_shows_what_it_searched_for() {
        let rows = [row(TurnItemContent::WebSearch {
            patterns: Some(vec!["gpui".into(), "rust".into()]),
        })];
        assert_eq!(only_work(&rows).label, "Searched the web: gpui, rust");
    }

    #[test]
    fn a_finished_commands_output_is_fetched_and_shown() {
        let mut rows = [row(TurnItemContent::CommandExecution {
            input: "ls".into(),
            exit_code: Some(0),
            output: None,
            output_omitted: Some(true),
        })];
        assert!(only_work(&rows).fetch);

        // A running command has no output to fetch yet.
        rows[0].item.status = TurnItemStatus::Running;
        assert!(!only_work(&rows).fetch);
        rows[0].item.status = TurnItemStatus::Completed;

        let mut whole = rows[0].item.clone();
        whole.content = TurnItemContent::CommandExecution {
            input: "ls".into(),
            exit_code: Some(0),
            output: Some("a.rs\n".into()),
            output_omitted: None,
        };
        let fetched = HashMap::from([(whole.id.clone(), whole)]);
        let entries = entries(&rows, &fetched);
        let [Entry::Work(group)] = entries.as_slice() else {
            panic!("expected one step");
        };
        assert!(!group[0].fetch);
        assert_eq!(
            group[0].detail,
            Some(Detail::Command {
                input: "ls",
                output: Some("a.rs")
            })
        );
    }

    #[test]
    fn a_file_change_fetches_its_diff() {
        let rows = [row(TurnItemContent::FileChange {
            file_name: "a.rs".into(),
            changes: None,
            diff_str: None,
        })];
        let work = only_work(&rows);
        assert!(work.fetch);
        assert_eq!(work.detail, None);

        let rows = [row(TurnItemContent::FileChange {
            file_name: "a.rs".into(),
            changes: None,
            diff_str: Some("+x".into()),
        })];
        let work = only_work(&rows);
        assert!(!work.fetch);
        assert_eq!(work.detail, Some(Detail::Diff("+x")));
    }

    #[test]
    fn checkpoints_are_not_shown() {
        let rows = [row(TurnItemContent::Checkpoint)];
        assert!(entries(&rows, none()).is_empty());
    }
}
