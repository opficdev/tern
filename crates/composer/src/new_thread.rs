//! Starting a thread from its first message.
//!
//! The web client asks the user for a model. Until tern has a model picker,
//! a new thread starts with the settings of the thread most like it.

use tern_protocol::command::{CreationSource, InitialMessage, LaunchThread, WorkspaceStrategy};
use tern_protocol::ids::{CommandId, MessageId, ProjectId, ThreadId};
use tern_protocol::server::ServerProvider;
use tern_protocol::shell::ModelSelection;
use uuid::Uuid;

use tern_core::Shell;
use tern_providers_interface::provider_status;

/// The modes a thread starts in when nothing suggests others, as on the web.
const DEFAULT_RUNTIME_MODE: &str = "full-access";
const DEFAULT_INTERACTION_MODE: &str = "default";

/// How long a title made from the first message may be, in characters.
const TITLE_LENGTH: usize = 50;

/// What a new thread in `project` starts with, or `None` when nothing on the
/// server names a model to use.
///
/// The model is the project's default, or else that of the project's most
/// recently updated thread, or else that of any most recently updated thread.
/// When `providers` says that model's provider cannot run, such as one signed
/// out, it is the default model of the first provider that can, as upstream's
/// `resolveDefaultProviderModelSelection` picks it. The modes come from that
/// same thread.
pub fn settings(
    shell: &Shell,
    project: &ProjectId,
    providers: &[ServerProvider],
) -> Option<(ModelSelection, String, String)> {
    let latest = |in_project: bool| {
        shell
            .threads
            .iter()
            .filter(|thread| thread.lineage.is_listed())
            .filter(|thread| !in_project || &thread.project_id == project)
            // The timestamps are UTC in one fixed-width format, so text order is time order.
            .max_by(|a, b| a.updated_at.cmp(&b.updated_at))
    };
    let thread = latest(true).or_else(|| latest(false));
    let default = shell
        .projects
        .iter()
        .find(|candidate| &candidate.id == project)
        .and_then(|project| project.default_model_selection.clone());
    let model = default.or_else(|| thread.map(|thread| thread.model_selection.clone()));
    let model = provider_status::usable_or_first(model, providers)?;
    let (runtime, interaction) = thread
        .map_or((DEFAULT_RUNTIME_MODE, DEFAULT_INTERACTION_MODE), |thread| {
            (&thread.runtime_mode, &thread.interaction_mode)
        });
    Some((model, runtime.to_owned(), interaction.to_owned()))
}

/// A title for the thread until the server names it: the first message on
/// one line, cut short.
///
/// Ported from `deriveThreadTitleSeed` in
/// `upstream/packages/client-runtime/src/operations/threadTitle.ts`, without
/// the parts for attachments and mentions tern does not have.
pub fn title(text: &str) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return "New thread".to_owned();
    }
    if line.chars().count() <= TITLE_LENGTH {
        return line;
    }
    let cut: String = line.chars().take(TITLE_LENGTH).collect();
    format!("{}...", cut.trim_end())
}

/// What the user chose for a new thread, over what it would take anyway.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Overrides {
    pub model: Option<ModelSelection>,
    pub runtime_mode: Option<String>,
    pub interaction_mode: Option<String>,
}

/// The model and modes a new thread in `project` starts with: what the user
/// chose, else what [`settings`] suggests, else the web's default modes.
/// `None` when nothing names a model.
pub fn resolve(
    shell: &Shell,
    project: &ProjectId,
    overrides: &Overrides,
    providers: &[ServerProvider],
) -> Option<(ModelSelection, String, String)> {
    let suggested = settings(shell, project, providers);
    let model = overrides
        .model
        .clone()
        .or_else(|| suggested.as_ref().map(|(model, _, _)| model.clone()))?;
    let runtime_mode = overrides
        .runtime_mode
        .clone()
        .or_else(|| suggested.as_ref().map(|(_, runtime, _)| runtime.clone()))
        .unwrap_or_else(|| DEFAULT_RUNTIME_MODE.to_owned());
    let interaction_mode = overrides
        .interaction_mode
        .clone()
        .or_else(|| {
            suggested
                .as_ref()
                .map(|(_, _, interaction)| interaction.clone())
        })
        .unwrap_or_else(|| DEFAULT_INTERACTION_MODE.to_owned());
    Some((model, runtime_mode, interaction_mode))
}

/// The request that starts a thread in `project` with `text`, working where
/// `workspace` says, or `None` when there is nothing to send or no model to
/// start with.
pub fn launch(
    shell: &Shell,
    project: ProjectId,
    overrides: &Overrides,
    providers: &[ServerProvider],
    workspace: WorkspaceStrategy,
    text: &str,
    images: bool,
) -> Option<LaunchThread> {
    if text.trim().is_empty() && !images {
        return None;
    }
    let (model_selection, runtime_mode, interaction_mode) =
        resolve(shell, &project, overrides, providers)?;
    Some(LaunchThread {
        command_id: CommandId(Uuid::new_v4().to_string()),
        creation_source: CreationSource::Web,
        thread_id: ThreadId(Uuid::new_v4().to_string()),
        project_id: project,
        title: title(text),
        generate_title: true,
        model_selection,
        runtime_mode,
        interaction_mode,
        workspace_strategy: workspace,
        initial_message: InitialMessage {
            message_id: MessageId(Uuid::new_v4().to_string()),
            text: text.to_owned(),
            attachments: Vec::new(),
            context: None,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tern_protocol::rpc::{ServerMessage, decode_frame};
    use tern_protocol::shell::{RelationshipToParent, ShellStreamItem};

    /// A project with two threads, as recorded from an upstream server.
    fn shell() -> Shell {
        let mut shell = Shell::default();
        let frame = include_str!("../../protocol/tests/fixtures/shell-stream.jsonl")
            .lines()
            .next()
            .unwrap();
        let messages = decode_frame(frame).unwrap();
        let [ServerMessage::Chunk { values, .. }] = messages.as_slice() else {
            panic!("expected one chunk");
        };
        shell.apply(serde_json::from_value::<ShellStreamItem>(values[0].clone()).unwrap());
        shell.threads[0].updated_at = "2026-11-30T01:00:00.000Z".into();
        shell.threads[1].updated_at = "2026-11-30T02:00:00.000Z".into();
        shell.threads[0].model_selection = model("old");
        shell.threads[1].model_selection = model("new");
        shell.threads[1].runtime_mode = "approval-required".into();
        shell
    }

    fn root() -> WorkspaceStrategy {
        WorkspaceStrategy::Root { branch: None }
    }

    fn model(name: &str) -> ModelSelection {
        ModelSelection(json!({ "instanceId": "codex", "model": name }))
    }

    #[test]
    fn follows_the_projects_latest_thread() {
        let shell = shell();
        let project = shell.projects[0].id.clone();
        let (model_selection, runtime, interaction) = settings(&shell, &project, &[]).unwrap();
        assert_eq!(model_selection, model("new"));
        assert_eq!(runtime, "approval-required");
        assert_eq!(interaction, "default");
    }

    #[test]
    fn the_projects_default_model_wins() {
        let mut shell = shell();
        shell.projects[0].default_model_selection = Some(model("default"));
        let project = shell.projects[0].id.clone();
        let (model_selection, runtime, _) = settings(&shell, &project, &[]).unwrap();
        assert_eq!(model_selection, model("default"));
        // The modes still come from the latest thread.
        assert_eq!(runtime, "approval-required");
    }

    #[test]
    fn a_project_without_threads_borrows_from_any_thread() {
        let shell = shell();
        let empty = ProjectId("empty".into());
        assert_eq!(settings(&shell, &empty, &[]).unwrap().0, model("new"));
    }

    #[test]
    fn subagents_are_not_threads_to_follow() {
        let mut shell = shell();
        shell.threads[1].lineage.relationship_to_parent = Some(RelationshipToParent::Subagent);
        let project = shell.projects[0].id.clone();
        assert_eq!(settings(&shell, &project, &[]).unwrap().0, model("old"));
    }

    #[test]
    fn nothing_to_follow_means_no_launch() {
        let mut shell = shell();
        shell.threads.clear();
        let project = shell.projects[0].id.clone();
        assert_eq!(settings(&shell, &project, &[]), None);
        assert_eq!(
            launch(
                &shell,
                project.clone(),
                &Overrides::default(),
                &[],
                root(),
                "hi",
                false
            ),
            None
        );

        // A model the user chose is enough, in the default modes.
        let chosen = Overrides {
            model: Some(model("chosen")),
            ..Default::default()
        };
        let launch = launch(&shell, project, &chosen, &[], root(), "hi", false).unwrap();
        assert_eq!(launch.model_selection, model("chosen"));
        assert_eq!(launch.runtime_mode, "full-access");
    }

    #[test]
    fn a_chosen_model_keeps_the_latest_threads_modes() {
        let shell = shell();
        let project = shell.projects[0].id.clone();
        let chosen = Overrides {
            model: Some(model("chosen")),
            ..Default::default()
        };
        let launch = launch(&shell, project, &chosen, &[], root(), "hi", false).unwrap();
        assert_eq!(launch.model_selection, model("chosen"));
        assert_eq!(launch.runtime_mode, "approval-required");
    }

    #[test]
    fn chosen_modes_win() {
        let shell = shell();
        let project = shell.projects[0].id.clone();
        let chosen = Overrides {
            runtime_mode: Some("auto".into()),
            interaction_mode: Some("plan".into()),
            ..Default::default()
        };
        let (model_selection, runtime, interaction) =
            resolve(&shell, &project, &chosen, &[]).unwrap();
        assert_eq!(model_selection, model("new"));
        assert_eq!((runtime.as_str(), interaction.as_str()), ("auto", "plan"));
    }

    #[test]
    fn the_launch_works_where_the_user_chose() {
        let shell = shell();
        let project = shell.projects[0].id.clone();
        let worktree = WorkspaceStrategy::Worktree {
            base_ref: "main".into(),
            branch: None,
        };
        let launch = launch(
            &shell,
            project,
            &Overrides::default(),
            &[],
            worktree.clone(),
            "hi",
            false,
        )
        .unwrap();
        assert_eq!(launch.workspace_strategy, worktree);
    }

    #[test]
    fn blank_text_is_not_sent() {
        let shell = shell();
        let project = shell.projects[0].id.clone();
        assert_eq!(
            launch(
                &shell,
                project,
                &Overrides::default(),
                &[],
                root(),
                " \n ",
                false
            ),
            None
        );
    }

    fn providers(codex: &str) -> Vec<ServerProvider> {
        let provider = |instance: &str, status: &str, auth: &str| {
            serde_json::from_value(json!({
                "instanceId": instance, "enabled": true, "installed": true,
                "status": status, "auth": { "status": auth },
                "models": [
                    { "slug": "small", "name": "Small" },
                    { "slug": "big", "name": "Big", "isDefault": true },
                ],
            }))
            .unwrap()
        };
        let codex = match codex {
            "ready" => provider("codex", "ready", "authenticated"),
            _ => provider("codex", "error", "unauthenticated"),
        };
        vec![codex, provider("claude", "ready", "authenticated")]
    }

    fn claude(name: &str) -> ModelSelection {
        ModelSelection(json!({ "instanceId": "claude", "model": name }))
    }

    #[test]
    fn a_ready_provider_keeps_the_usual_order() {
        let mut shell = shell();
        let project = shell.projects[0].id.clone();
        let ready = providers("ready");
        assert_eq!(settings(&shell, &project, &ready).unwrap().0, model("new"));
        shell.projects[0].default_model_selection = Some(model("default"));
        assert_eq!(
            settings(&shell, &project, &ready).unwrap().0,
            model("default")
        );
    }

    #[test]
    fn a_signed_out_provider_falls_back_to_the_first_ready_ones_default() {
        let mut shell = shell();
        let project = shell.projects[0].id.clone();
        let signed_out = providers("signed out");
        // The latest thread's provider is signed out.
        let (model_selection, runtime, _) = settings(&shell, &project, &signed_out).unwrap();
        assert_eq!(model_selection, claude("big"));
        // The modes still come from that thread.
        assert_eq!(runtime, "approval-required");

        // So is the project's default.
        shell.projects[0].default_model_selection = Some(model("default"));
        assert_eq!(
            settings(&shell, &project, &signed_out).unwrap().0,
            claude("big")
        );

        // A default on a ready provider wins as before.
        shell.projects[0].default_model_selection = Some(claude("small"));
        assert_eq!(
            settings(&shell, &project, &signed_out).unwrap().0,
            claude("small")
        );
    }

    #[test]
    fn with_nothing_to_follow_the_first_ready_provider_starts_it() {
        let mut shell = shell();
        shell.threads.clear();
        let project = shell.projects[0].id.clone();
        let (model_selection, runtime, _) =
            settings(&shell, &project, &providers("signed out")).unwrap();
        assert_eq!(model_selection, claude("big"));
        assert_eq!(runtime, "full-access");
    }

    #[test]
    fn a_model_the_user_chose_is_kept() {
        let shell = shell();
        let project = shell.projects[0].id.clone();
        let chosen = Overrides {
            model: Some(model("chosen")),
            ..Default::default()
        };
        let (model_selection, _, _) =
            resolve(&shell, &project, &chosen, &providers("signed out")).unwrap();
        assert_eq!(model_selection, model("chosen"));
    }

    #[test]
    fn the_title_is_the_first_message_on_one_line() {
        assert_eq!(title("  fix the\n\n  build  "), "fix the build");
        assert_eq!(title(""), "New thread");
        let long = "word ".repeat(20);
        let cut = title(&long);
        assert!(cut.ends_with("..."));
        assert_eq!(cut.chars().count(), 49 + 3);
    }
}
