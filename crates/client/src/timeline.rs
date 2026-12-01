//! The conversation as the UI draws it: messages, plans, and runs of work
//! between them.
//!
//! Ported from `deriveTimelineEntriesFromVisibleTurnItems` and
//! `projectedWorkEntry` in `upstream/apps/web/src/session-logic.ts`.

use std::collections::HashMap;

use tern_protocol::ids::{ProviderThreadId, ThreadId, TurnItemId};
use tern_protocol::thread::{
    NoticeLevel, PlanStepStatus, ProjectedTurnItem, TurnItem, TurnItemContent, TurnItemStatus,
    UserMessageInputIntent,
};

use crate::Locale;
use crate::thread::{Author, Message};
use crate::tool_output::{self, ToolInput};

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
    /// The MCP server of a tool call that names one, shown beside the tool.
    pub server: Option<&'a str>,
    /// For a notice that an MCP server needs the user to sign in, what to
    /// sign in to.
    pub sign_in: Option<SignInNotice<'a>>,
}

/// An MCP server a notice asks the user to sign in to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SignInNotice<'a> {
    pub thread: &'a ThreadId,
    pub provider_thread: &'a ProviderThreadId,
    pub server: &'a str,
    /// ISO 8601, the server's time: when the notice was raised.
    pub at: Option<&'a str>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// A tool call: what it was given and, once fetched, what it returned.
    Tool {
        input: ToolInput,
        output: Option<String>,
        /// Whether it returned an MCP app, an interactive page tern cannot
        /// show, so only its result shows.
        app: bool,
    },
    /// Results, one per line, such as the files a search found.
    Lines(String),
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

/// The status an answer shows when it did not complete, as upstream's
/// `AssistantStatusBadge` does. A status this client does not know shows
/// nothing.
fn unfinished(status: TurnItemStatus, locale: Locale) -> Option<&'static str> {
    let (english, korean) = match status {
        TurnItemStatus::Completed | TurnItemStatus::Unknown => return None,
        TurnItemStatus::Idle => ("idle", "유휴"),
        TurnItemStatus::Pending => ("pending", "대기 중"),
        TurnItemStatus::Running => ("running", "실행 중"),
        TurnItemStatus::Waiting => ("waiting", "기다리는 중"),
        TurnItemStatus::Failed => ("failed", "실패"),
        TurnItemStatus::Cancelled => ("cancelled", "취소됨"),
        TurnItemStatus::Interrupted => ("interrupted", "중단됨"),
    };
    Some(match locale {
        Locale::English => english,
        Locale::Korean => korean,
    })
}

/// The entries of the conversation in display order. `fetched` holds items
/// fetched whole, whose details replace what the stream sent. tern's own
/// labels are in `locale`.
pub fn entries<'a>(
    rows: &'a [ProjectedTurnItem],
    fetched: &'a HashMap<TurnItemId, TurnItem>,
    locale: Locale,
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
            TurnItemContent::UserMessage {
                text,
                attachments,
                scheduled_task_id,
                ..
            } => Entry::Message(Message {
                id: &item.id,
                author: Author::User,
                text,
                streaming: false,
                attachments: attachments
                    .iter()
                    .filter_map(|attachment| attachment.get("name")?.as_str())
                    .collect(),
                fork: None,
                unfinished: None,
                updated_at: item.updated_at.as_deref(),
                scheduled_task: scheduled_task_id.as_ref(),
            }),
            TurnItemContent::AssistantMessage {
                text, streaming, ..
            } => Entry::Message(Message {
                id: &item.id,
                author: Author::Assistant,
                text,
                streaming: *streaming,
                attachments: Vec::new(),
                // As `canForkProjectedAssistantItem` in
                // `upstream/packages/client-runtime/src/state/threadWorkflows.ts`,
                // short of provider capabilities, which tern does not follow:
                // the server refuses a fork its provider cannot make.
                fork: item
                    .run_id
                    .as_ref()
                    .filter(|_| item.status == TurnItemStatus::Completed && !*streaming)
                    .map(|run| (&row.source_thread_id, run)),
                unfinished: unfinished(item.status, locale),
                updated_at: item.updated_at.as_deref(),
                scheduled_task: None,
            }),
            TurnItemContent::ProposedPlan { markdown } => Entry::Plan {
                id: &item.id,
                markdown,
            },
            _ => {
                let work = work(item, fetched.get(&item.id), locale);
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
            TurnItemContent::DynamicTool {
                input,
                output_omitted,
                ..
            } => {
                *output_omitted == Some(true)
                    || input.as_ref().is_some_and(tool_output::is_summarized)
            }
            _ => false,
        }
}

fn work<'a>(item: &'a TurnItem, fetched: Option<&'a TurnItem>, locale: Locale) -> Work<'a> {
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
        TurnItemContent::DynamicTool {
            tool_name,
            input,
            output,
            ..
        } => match skill_invocation(tool_name.as_deref(), input.as_ref()) {
            // A skill shows what it was asked, as upstream shows it.
            Some((_, args)) => args.map(|args| Detail::Tool {
                input: ToolInput::None,
                output: Some(args.to_owned()),
                app: false,
            }),
            None => {
                let (input, output, app) = (
                    tool_output::input(input.as_ref()),
                    // A trailing newline would only draw an empty line.
                    tool_output::output(output.as_ref()).map(|text| text.trim_end().to_owned()),
                    tool_output::mcp_app(tool_name.as_deref(), output.as_ref()).is_some(),
                );
                (input != ToolInput::None || output.is_some() || app).then_some(Detail::Tool {
                    input,
                    output,
                    app,
                })
            }
        },
        TurnItemContent::FileSearch {
            pattern, results, ..
        } => match results.as_deref() {
            Some(results) if !results.is_empty() => Some(Detail::Lines(
                results
                    .iter()
                    .map(|result| match (&result.line, &result.preview) {
                        (Some(line), Some(preview)) => {
                            format!("{}:{line}  {}", result.file_name, preview.trim())
                        }
                        (Some(line), None) => format!("{}:{line}", result.file_name),
                        _ => result.file_name.clone(),
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            )),
            _ => pattern.as_deref().map(Detail::Code),
        },
        TurnItemContent::WebSearch { results, .. } => results
            .as_deref()
            .filter(|results| !results.is_empty())
            .map(|results| {
                Detail::Lines(
                    results
                        .iter()
                        .filter_map(|result| match (&result.title, &result.url) {
                            (Some(title), Some(url)) => Some(format!("{title}  {url}")),
                            (Some(text), None) | (None, Some(text)) => Some(text.clone()),
                            (None, None) => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
            }),
        _ => None,
    };
    let title = item
        .title
        .as_deref()
        .map(str::trim)
        .filter(|title| !title.is_empty());
    let named = |fallback: String| title.map_or(fallback, str::to_owned);
    let korean = locale == Locale::Korean;
    let say =
        |english: &str, korean_text: &str| if korean { korean_text } else { english }.to_owned();
    let (label, detail, tone) = match &item.content {
        TurnItemContent::Reasoning { text } => (
            named(say("Thinking", "생각")),
            (!text.is_empty()).then_some(Detail::Text(text)),
            Tone::Thinking,
        ),
        TurnItemContent::CommandExecution { .. } => {
            (named(say("Ran command", "명령 실행")), detail, Tone::Tool)
        }
        TurnItemContent::FileChange {
            file_name, changes, ..
        } => {
            let label = match changes {
                Some(changes) if changes.len() > 1 && korean => {
                    format!("파일 {}개 변경", changes.len())
                }
                Some(changes) if changes.len() > 1 => format!("Changed {} files", changes.len()),
                _ if korean => format!("{file_name} 변경"),
                _ => format!("Changed {file_name}"),
            };
            (named(label), detail, Tone::Tool)
        }
        TurnItemContent::FileSearch { .. } => (
            named(say("Searched files", "파일 검색")),
            detail,
            Tone::Tool,
        ),
        TurnItemContent::WebSearch { patterns, .. } => {
            // What it searched for follows the label.
            let label = match patterns.as_deref() {
                Some(patterns) if !patterns.is_empty() => {
                    format!(
                        "{}: {}",
                        say("Searched the web", "웹 검색"),
                        patterns.join(", ")
                    )
                }
                _ => say("Searched the web", "웹 검색"),
            };
            (named(label), detail, Tone::Tool)
        }
        TurnItemContent::DynamicTool {
            tool_name, input, ..
        } => {
            let name = tool_name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty());
            let label = match (
                skill_invocation(name, input.as_ref()),
                name.and_then(crate::mcp::tool),
            ) {
                (Some((skill, _)), _) if korean => format!("스킬: {skill}"),
                (Some((skill, _)), _) => format!("Skill: {skill}"),
                (None, Some(mcp)) => mcp.tool.to_owned(),
                (None, None) => name.map_or_else(|| say("Tool call", "도구 호출"), str::to_owned),
            };
            (named(label), detail, Tone::Tool)
        }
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
            let tasks = if korean { "작업" } else { "Tasks" };
            let label = match current {
                Some(current) => format!("{tasks} {done}/{} · {}", steps.len(), current.text),
                None => format!("{tasks} {done}/{}", steps.len()),
            };
            (label, None, Tone::Info)
        }
        TurnItemContent::SystemNotice { message, level, .. } => (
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
                        say("Usage limit reached", "사용량 한도 도달")
                    } else {
                        say("Provider error", "AI 서비스 오류")
                    }
                },
                str::to_owned,
            ),
            Some(Detail::Text(&failure.message)),
            Tone::Error,
        ),
        TurnItemContent::Notification { summary } => (summary.clone(), None, Tone::Info),
        TurnItemContent::Compaction { summary, .. } => (
            named(say("Compacted context", "컨텍스트 압축")),
            summary.as_deref().map(Detail::Text),
            Tone::Info,
        ),
        TurnItemContent::ThreadCreated => (
            named(say("Created thread", "스레드 생성")),
            None,
            Tone::Tool,
        ),
        TurnItemContent::ApprovalRequest { prompt, .. } => (
            named(say("Approval requested", "승인 요청")),
            prompt.as_deref().map(Detail::Code),
            Tone::Tool,
        ),
        TurnItemContent::UserInputRequest { .. } => {
            (named(say("Input requested", "입력 요청")), None, Tone::Tool)
        }
        _ => (named(say("Step", "단계")), None, Tone::Info),
    };
    let server = match &item.content {
        TurnItemContent::DynamicTool {
            tool_name: Some(name),
            input,
            ..
        } if title.is_none() && skill_invocation(Some(name), input.as_ref()).is_none() => {
            crate::mcp::tool(name).map(|mcp| mcp.server)
        }
        _ => None,
    };
    let sign_in = match (&item.content, &item.provider_thread_id) {
        (
            TurnItemContent::SystemNotice {
                mcp_sign_in: Some(notice),
                ..
            },
            Some(provider_thread),
        ) => Some(SignInNotice {
            thread: &item.thread_id,
            provider_thread,
            server: &notice.server,
            at: item.updated_at.as_deref(),
        }),
        _ => None,
    };
    Work {
        id: &item.id,
        label,
        detail,
        fetch: fetched.is_none() && needs_fetch(item),
        status: status(item),
        tone,
        server,
        sign_in,
    }
}

/// The skill Claude's `Skill` tool ran, and what it was asked, as
/// upstream's `claudeSkillInvocation` reads them.
fn skill_invocation<'a>(
    tool_name: Option<&str>,
    input: Option<&'a serde_json::Value>,
) -> Option<(&'a str, Option<&'a str>)> {
    if tool_name != Some("Skill") {
        return None;
    }
    let field = |key: &str| {
        input?
            .get(key)?
            .as_str()
            .map(str::trim)
            .filter(|text| !text.is_empty())
    };
    Some((field("skill")?, field("args")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Thread;
    use tern_protocol::ids::{MessageId, RunId, ThreadId};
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

    fn fork_of(row: &ProjectedTurnItem) -> Option<(&ThreadId, &RunId)> {
        match entries(std::slice::from_ref(row), none(), Locale::English).as_slice() {
            [Entry::Message(message)] => message.fork,
            other => panic!("expected one message, got {other:?}"),
        }
    }

    #[test]
    fn a_finished_answer_forks_from_its_run_in_its_own_thread() {
        let mut answer = row(TurnItemContent::AssistantMessage {
            message_id: MessageId("m".into()),
            text: "done".into(),
            streaming: false,
        });
        answer.source_thread_id = ThreadId("parent".into());
        let run = answer.item.run_id.clone().expect("a run");
        assert_eq!(fork_of(&answer), Some((&ThreadId("parent".into()), &run)));
    }

    #[test]
    fn only_a_finished_answer_in_a_run_forks() {
        let answer = || {
            row(TurnItemContent::AssistantMessage {
                message_id: MessageId("m".into()),
                text: "done".into(),
                streaming: false,
            })
        };
        let mut streaming = row(TurnItemContent::AssistantMessage {
            message_id: MessageId("m".into()),
            text: "do".into(),
            streaming: true,
        });
        streaming.item.status = TurnItemStatus::Running;
        assert_eq!(fork_of(&streaming), None);
        let mut failed = answer();
        failed.item.status = TurnItemStatus::Failed;
        assert_eq!(fork_of(&failed), None);
        let mut outside_a_run = answer();
        outside_a_run.item.run_id = None;
        assert_eq!(fork_of(&outside_a_run), None);
        let user = row(TurnItemContent::UserMessage {
            message_id: MessageId("u".into()),
            text: "hi".into(),
            input_intent: UserMessageInputIntent::TurnStart,
            attachments: Vec::new(),
            scheduled_task_id: None,
        });
        assert_eq!(fork_of(&user), None);
    }

    fn only_work(rows: &[ProjectedTurnItem]) -> Work<'_> {
        match entries(rows, none(), Locale::English).as_slice() {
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
            results: None,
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
        let entries = entries(&rows, &fetched, Locale::English);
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
    fn a_tool_call_shows_its_input_and_fetches_its_output() {
        let tool = |output: Option<serde_json::Value>, omitted: Option<bool>| {
            row(TurnItemContent::DynamicTool {
                tool_name: Some("Read".into()),
                viewed_image_path: None,
                input: Some(serde_json::json!({ "path": "a.rs" })),
                output,
                output_omitted: omitted,
            })
        };
        let rows = [tool(None, Some(true))];
        let work = only_work(&rows);
        assert!(work.fetch);
        assert_eq!(
            work.detail,
            Some(Detail::Tool {
                input: ToolInput::Fields(vec![("path".into(), "a.rs".into())]),
                output: None,
                app: false,
            })
        );

        // A string comes out as it is.
        let rows = [tool(Some(serde_json::json!("fn main() {}\n")), None)];
        let Some(Detail::Tool { output, .. }) = only_work(&rows).detail else {
            panic!("expected a tool call");
        };
        assert_eq!(output.as_deref(), Some("fn main() {}"));
    }

    fn tool_call(
        name: &str,
        input: serde_json::Value,
        output: Option<serde_json::Value>,
    ) -> ProjectedTurnItem {
        row(TurnItemContent::DynamicTool {
            tool_name: Some(name.into()),
            viewed_image_path: None,
            input: Some(input),
            output,
            output_omitted: None,
        })
    }

    #[test]
    fn an_mcp_tool_call_names_its_tool_and_server_and_reads_its_text() {
        let rows = [tool_call(
            "mcp__notion__search",
            serde_json::json!({ "query": "roadmap" }),
            Some(serde_json::json!({
                "content": [{ "type": "text", "text": "Found 2 pages" }],
            })),
        )];
        let work = only_work(&rows);
        assert_eq!(work.label, "search");
        assert_eq!(work.server, Some("notion"));
        assert_eq!(
            work.detail,
            Some(Detail::Tool {
                input: ToolInput::Fields(vec![("query".into(), "roadmap".into())]),
                output: Some("Found 2 pages".into()),
                app: false,
            })
        );

        // A provider's title for the step wins, with no server beside it.
        let mut titled = tool_call("mcp__notion__search", serde_json::json!({}), None);
        titled.item.title = Some("Search Notion".into());
        let rows = [titled];
        let work = only_work(&rows);
        assert_eq!((work.label.as_str(), work.server), ("Search Notion", None));
    }

    #[test]
    fn a_skill_names_the_skill_and_shows_what_it_was_asked() {
        let rows = [tool_call(
            "Skill",
            serde_json::json!({ "skill": "review", "args": "the last commit" }),
            None,
        )];
        let work = only_work(&rows);
        assert_eq!(work.label, "Skill: review");
        assert_eq!(work.server, None);
        assert_eq!(
            work.detail,
            Some(Detail::Tool {
                input: ToolInput::None,
                output: Some("the last commit".into()),
                app: false,
            })
        );
        let fetched = HashMap::new();
        let Entry::Work(work) = &entries(&rows, &fetched, Locale::Korean)[0] else {
            panic!("expected work");
        };
        assert_eq!(work[0].label, "스킬: review");
    }

    #[test]
    fn an_mcp_app_shows_its_result_and_says_it_has_a_view() {
        let rows = [tool_call(
            "mcp__charts__show_chart",
            serde_json::json!({ "series": [1, 2] }),
            Some(serde_json::json!({
                "t3McpApp": {
                    "attachmentId": "a1",
                    "server": "charts",
                    "tool": "show_chart",
                    "resourceUri": "ui://charts/view.html",
                },
                "result": {
                    "content": [{ "type": "text", "text": "Drew a chart of 2 points" }],
                },
            })),
        )];
        assert_eq!(
            only_work(&rows).detail,
            Some(Detail::Tool {
                input: ToolInput::Fields(vec![("series".into(), "[1,2]".into())]),
                output: Some("Drew a chart of 2 points".into()),
                app: true,
            })
        );
    }

    #[test]
    fn a_sign_in_notice_names_what_to_sign_in_to() {
        let mut notice = row(TurnItemContent::SystemNotice {
            message: "notion needs you to sign in".into(),
            level: None,
            mcp_sign_in: Some(tern_protocol::thread::McpSignInNotice {
                server: "notion".into(),
            }),
        });
        notice.item.updated_at = Some("2026-12-01T09:00:00Z".into());
        notice.item.provider_thread_id = None;
        // Without the provider thread there is nothing to sign in through.
        let rows = [notice.clone()];
        assert_eq!(only_work(&rows).sign_in, None);

        let provider_thread = tern_protocol::ids::ProviderThreadId("p1".into());
        notice.item.provider_thread_id = Some(provider_thread.clone());
        let rows = [notice];
        let work = only_work(&rows);
        assert_eq!(work.tone, Tone::Warning);
        assert_eq!(
            work.sign_in,
            Some(SignInNotice {
                thread: &rows[0].item.thread_id,
                provider_thread: &provider_thread,
                server: "notion",
                at: Some("2026-12-01T09:00:00Z"),
            })
        );
    }

    #[test]
    fn a_search_lists_what_it_found() {
        use tern_protocol::thread::{FileSearchResult, WebSearchResult};
        let rows = [row(TurnItemContent::FileSearch {
            pattern: Some("clamp".into()),
            results: Some(vec![
                FileSearchResult {
                    file_name: "src/math.ts".into(),
                    line: Some(5),
                    preview: Some("  export function clamp(".into()),
                },
                FileSearchResult {
                    file_name: "README.md".into(),
                    line: None,
                    preview: None,
                },
            ]),
        })];
        assert_eq!(
            only_work(&rows).detail,
            Some(Detail::Lines(
                "src/math.ts:5  export function clamp(\nREADME.md".into()
            ))
        );

        let rows = [row(TurnItemContent::WebSearch {
            patterns: None,
            results: Some(vec![WebSearchResult {
                title: Some("GPUI".into()),
                url: Some("https://gpui.rs".into()),
            }]),
        })];
        assert_eq!(
            only_work(&rows).detail,
            Some(Detail::Lines("GPUI  https://gpui.rs".into()))
        );
    }

    #[test]
    fn checkpoints_are_not_shown() {
        let rows = [row(TurnItemContent::Checkpoint)];
        assert!(entries(&rows, none(), Locale::English).is_empty());
    }
}
