//! Moving a thread to another project, and so another folder.
//!
//! No server moves a running provider session to a new folder. A thread that
//! already works in the target project's folder joins it with
//! `thread.project.adopt-folder`. Any other thread continues in a new thread
//! of the target project, whose first message attaches the old one as a
//! thread reference, which the agent reads with `t3_thread_read`, as
//! upstream's thread chips do (`threadContextRecord` in
//! `upstream/packages/shared/src/composerContextReferences.ts`).

use tern_protocol::command::{
    Command, ContextRecord, CreationSource, InitialMessage, LaunchThread, MessageContext,
    WorkspaceStrategy,
};
use tern_protocol::ids::{CommandId, MessageId, ProjectId, ThreadId};
use tern_protocol::shell::ThreadShell;
use uuid::Uuid;

use tern_core::Shell;

/// How a thread gets to another project.
#[derive(Debug, Clone, PartialEq)]
pub enum Move {
    /// The thread already works in the project's folder: it joins as it is.
    Adopt(Command),
    /// A new thread in the project carries the work on, reading the old one.
    ContinueIn(Box<LaunchThread>),
}

/// The longest label a context link takes.
const LABEL_MAX_CHARS: usize = 200;

/// How `thread` moves to `project`, or `None` when it is there already, or
/// when either is gone. `environment` names the server's machine, which a
/// thread reference needs; without it only an adoption can be made.
pub fn move_thread(
    shell: &Shell,
    thread: &ThreadId,
    project: &ProjectId,
    environment: Option<&str>,
) -> Option<Move> {
    let thread = shell.threads.iter().find(|row| &row.id == thread)?;
    let target = shell.projects.iter().find(|row| &row.id == project)?;
    if &thread.project_id == project {
        return None;
    }
    let folder = thread.worktree_path.clone().or_else(|| {
        shell
            .projects
            .iter()
            .find(|row| row.id == thread.project_id)
            .map(|row| row.workspace_root.clone())
    })?;
    if same_folder(&folder, &target.workspace_root) {
        return Some(Move::Adopt(Command::ThreadAdoptFolder {
            command_id: CommandId(Uuid::new_v4().to_string()),
            thread_id: thread.id.clone(),
            project_id: project.clone(),
        }));
    }
    let environment = environment?;
    Some(Move::ContinueIn(Box::new(continue_in(
        thread,
        project,
        environment,
    ))))
}

fn same_folder(a: &str, b: &str) -> bool {
    a.trim_end_matches('/') == b.trim_end_matches('/')
}

fn continue_in(thread: &ThreadShell, project: &ProjectId, environment: &str) -> LaunchThread {
    let label = context_label(&thread.title, "thread");
    let context_id = format!("thread_{}", thread.id.as_str());
    let text = format!(
        "Continue the work of [{label}](t3-context://v1/thread/{context_id}) here, in this project's folder."
    );
    LaunchThread {
        command_id: CommandId(Uuid::new_v4().to_string()),
        creation_source: CreationSource::Web,
        thread_id: ThreadId(Uuid::new_v4().to_string()),
        project_id: project.clone(),
        title: thread.title.clone(),
        generate_title: false,
        model_selection: thread.model_selection.clone(),
        runtime_mode: thread.runtime_mode.clone(),
        interaction_mode: thread.interaction_mode.clone(),
        workspace_strategy: WorkspaceStrategy::Root { branch: None },
        initial_message: InitialMessage {
            message_id: MessageId(Uuid::new_v4().to_string()),
            text,
            attachments: Vec::new(),
            context: Some(MessageContext {
                version: 1,
                records: vec![ContextRecord::Thread {
                    version: 1,
                    context_id,
                    label: label.clone(),
                    environment_id: environment.to_owned(),
                    thread_id: thread.id.clone(),
                    title: label,
                }],
            }),
        },
    }
}

/// A title as a context link's label: on one line, without the brackets
/// that would end the link, and not too long. An empty one is `kind`, such
/// as `thread`.
///
/// Ported from `sanitizeComposerContextLabel`.
pub(crate) fn context_label(title: &str, kind: &str) -> String {
    let flat: String = title
        .chars()
        .map(|c| {
            if matches!(c, '[' | ']' | '\\' | '\r' | '\n') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let label: String = flat
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(LABEL_MAX_CHARS)
        .collect();
    if label.is_empty() { kind.into() } else { label }
}

/// A message's text as people read it: each context link, such as an
/// attached thread, shows as its label.
pub fn display_text(text: &str) -> std::borrow::Cow<'_, str> {
    const PREFIX: &str = "](t3-context://v1/";
    if !text.contains(PREFIX) {
        return text.into();
    }
    let mut shown = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(link) = rest.find(PREFIX) {
        let Some(open) = rest[..link].rfind('[') else {
            break;
        };
        let Some(close) = rest[link..].find(')') else {
            break;
        };
        let label = &rest[open + 1..link];
        // An image chip starts with `!`, which stays out of the label.
        let start = if open > 0 && rest[..open].ends_with('!') {
            open - 1
        } else {
            open
        };
        shown.push_str(&rest[..start]);
        shown.push_str(label);
        rest = &rest[link + close + 1..];
    }
    shown.push_str(rest);
    shown.into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tern_protocol::rpc::{ServerMessage, decode_frame};

    /// The recorded project and its two threads, and a second project.
    fn shell() -> Shell {
        let mut shell = Shell::default();
        include_str!("../../protocol/tests/fixtures/shell-stream.jsonl")
            .lines()
            .flat_map(|frame| decode_frame(frame).unwrap())
            .flat_map(|message| match message {
                ServerMessage::Chunk { values, .. } => values,
                other => panic!("expected only chunks, got {other:?}"),
            })
            .take(1)
            .for_each(|value| {
                shell.apply(serde_json::from_value(value).unwrap());
            });
        let mut other = shell.projects[0].clone();
        other.id = ProjectId("other".into());
        other.workspace_root = "/elsewhere".into();
        shell.projects.push(other);
        shell
    }

    #[test]
    fn a_thread_in_the_target_folder_joins_as_it_is() {
        let mut shell = shell();
        let thread = shell.threads[0].id.clone();
        shell.threads[0].worktree_path = Some("/elsewhere/".into());
        let moved = move_thread(&shell, &thread, &ProjectId("other".into()), None);
        let Some(Move::Adopt(Command::ThreadAdoptFolder {
            thread_id,
            project_id,
            ..
        })) = moved
        else {
            panic!("expected an adoption, got {moved:?}");
        };
        assert_eq!((thread_id, project_id.0.as_str()), (thread, "other"));
    }

    #[test]
    fn a_thread_elsewhere_continues_in_a_new_thread_that_reads_it() {
        let mut shell = shell();
        shell.threads[0].title = "Fix [the] build\nnow".into();
        let thread = shell.threads[0].clone();
        let other = ProjectId("other".into());
        // Without the machine's id there is no reference to make.
        assert_eq!(move_thread(&shell, &thread.id, &other, None), None);
        let Some(Move::ContinueIn(launch)) = move_thread(&shell, &thread.id, &other, Some("env"))
        else {
            panic!("expected a new thread");
        };
        assert_eq!(launch.project_id, other);
        assert_eq!(launch.model_selection, thread.model_selection);
        assert_eq!(launch.runtime_mode, thread.runtime_mode);
        let context_id = format!("thread_{}", thread.id.as_str());
        assert!(launch.initial_message.text.contains(&format!(
            "[Fix the build now](t3-context://v1/thread/{context_id})"
        )));
        let records = &launch.initial_message.context.as_ref().unwrap().records;
        assert_eq!(
            records,
            &[ContextRecord::Thread {
                version: 1,
                context_id,
                label: "Fix the build now".into(),
                environment_id: "env".into(),
                thread_id: thread.id.clone(),
                title: "Fix the build now".into(),
            }]
        );
    }

    #[test]
    fn context_links_read_as_their_labels() {
        assert_eq!(display_text("plain"), "plain");
        assert_eq!(
            display_text(
                "Continue [Fix build](t3-context://v1/thread/thread_1) and see ![shot](t3-context://v1/image/a)."
            ),
            "Continue Fix build and see shot."
        );
        // A link to anything else stays as written.
        assert_eq!(
            display_text("[docs](https://example.com)"),
            "[docs](https://example.com)"
        );
    }

    #[test]
    fn a_thread_already_in_the_project_does_not_move() {
        let shell = shell();
        let thread = &shell.threads[0];
        assert_eq!(
            move_thread(&shell, &thread.id, &thread.project_id, Some("env")),
            None
        );
    }
}
