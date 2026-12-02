//! A thread's hover card, as upstream's `SidebarThreadTooltip`: the title,
//! then the project, the machine, the branch and worktree, the agent and
//! the model, the terminals at work and the latest failure, and under a
//! divider the pull requests. `tern_sidebar::hover_card` decides what it
//! lists. The sidebar's rows and the work board's thread rows both show it.

use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::pull_request::{PullRequestState, ThreadPullRequestLink};
use tern_protocol::shell::{ProjectShell, ThreadShell};
use tern_sidebar::hover_card::{self as facts, Failure};
use tern_ui::hover_card::{HoverCard, line, note};

use crate::card::project_badge_sized;
use crate::text::t;

/// What a thread's card shows beyond the thread, read when it opens.
pub struct ThreadHover<'a> {
    pub thread: &'a ThreadShell,
    pub project: Option<&'a ProjectShell>,
    /// The name of the machine the thread runs on.
    pub machine: Option<String>,
    /// The branch the project's folder has checked out, when it was read.
    pub checked_out: Option<&'a str>,
    /// The mark of the agent that runs the thread, and the model's name;
    /// `None` when the server does not list its agent.
    pub agent: Option<(AnyElement, String)>,
    /// The agent's instance, shown beside the model when another instance
    /// runs on the same driver.
    pub instance: Option<String>,
    /// The agents that ran it before, by name.
    pub handed_off_from: Vec<String>,
    /// How many of its terminals run a process.
    pub terminals: usize,
}

/// The card of a thread, which the work board adds its own section to.
pub fn thread_hover_card(hover: ThreadHover<'_>, cx: &App) -> HoverCard {
    let ThreadHover {
        thread,
        project,
        machine,
        checked_out,
        agent,
        instance,
        handed_off_from,
        terminals,
    } = hover;
    let theme = cx.theme();
    let text = t(cx);
    let muted = theme.muted_foreground;
    let icon = |path: &'static str| Icon::empty().path(path).text_color(muted);
    let mut card = HoverCard::new(thread.title.clone());
    if let Some(project) = project {
        card = card.line(
            h_flex()
                .min_w_0()
                .gap_2()
                .child(project_badge_sized(&project.title, 14., cx))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.foreground.opacity(0.75))
                        .child(project.title.clone()),
                ),
        );
    }
    if let Some(machine) = machine.filter(|machine| !machine.is_empty()) {
        card = card.line(line(icon("icons/laptop.svg"), machine, cx));
    }
    if let Some(branch) = &thread.branch {
        card = card.line(line(icon("icons/git-branch.svg"), branch.clone(), cx));
    }
    if let Some(worktree) = thread
        .worktree_path
        .as_deref()
        .and_then(facts::worktree_name)
    {
        card = card.line(line(
            icon("icons/folder-git-2.svg"),
            worktree.to_owned(),
            cx,
        ));
    }
    if facts::branch_mismatch(thread, checked_out) {
        card = card.line(note(
            Icon::empty().path("icons/circle-alert.svg"),
            text.hover_branch_mismatch,
            theme.warning,
        ));
    }
    if let Some((mark, model)) = agent {
        card = card.line(
            h_flex()
                .min_w_0()
                .gap_2()
                .child(div().flex_none().opacity(0.6).child(mark))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(theme.foreground.opacity(0.75))
                        .child(model),
                )
                .children(
                    instance.map(|instance| div().flex_none().text_color(muted).child(instance)),
                ),
        );
    }
    if !handed_off_from.is_empty() {
        card = card.line(line(
            icon("icons/arrow-right-left.svg"),
            (text.hover_handed_off_from)(&handed_off_from.join(", ")),
            cx,
        ));
    }
    if terminals > 0 {
        card = card.line(line(
            Icon::empty()
                .path("icons/terminal.svg")
                .text_color(theme.cyan),
            (text.hover_terminals)(terminals),
            cx,
        ));
    }
    if let Some(failure) = facts::failure(thread) {
        let (color, words) = match failure {
            Failure::UsageLimit => (theme.warning, text.hover_usage_limit),
            Failure::Error => (theme.danger, text.hover_error),
        };
        card = card.line(
            h_flex()
                .min_w_0()
                .gap_2()
                .text_color(color)
                .child(
                    Icon::empty()
                        .path("icons/circle-alert.svg")
                        .size_3()
                        .flex_none()
                        .text_color(color),
                )
                .child(div().min_w_0().truncate().child(words)),
        );
    }
    let list = facts::pull_requests(&thread.pull_requests);
    if !list.shown.is_empty() {
        card = card.section(
            v_flex()
                .min_w_0()
                .gap_1()
                .children(list.shown.iter().map(|link| pull_request_line(link, cx)))
                .when(list.more > 0, |this| {
                    this.child(
                        div()
                            .px_1()
                            .pt_1()
                            .text_color(muted)
                            .child((text.hover_more)(list.more)),
                    )
                }),
        );
    }
    card
}

/// A pull request's line: its state's icon, its number and its title.
fn pull_request_line(link: &ThreadPullRequestLink, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (path, color) = match &link.snapshot {
        None => ("icons/git-pull-request.svg", theme.muted_foreground),
        Some(snapshot) => match snapshot.state {
            PullRequestState::Merged => ("icons/git-merge.svg", theme.magenta),
            PullRequestState::Closed => ("icons/git-pull-request-closed.svg", theme.danger),
            PullRequestState::Open | PullRequestState::Unknown if snapshot.is_draft => {
                ("icons/git-pull-request-draft.svg", theme.muted_foreground)
            }
            PullRequestState::Open | PullRequestState::Unknown => {
                ("icons/git-pull-request.svg", theme.success)
            }
        },
    };
    let title = link.snapshot.as_ref().map_or_else(
        || link.repository.clone(),
        |snapshot| snapshot.title.clone(),
    );
    h_flex()
        .min_w_0()
        .gap_2()
        .child(
            Icon::empty()
                .path(path)
                .size_3()
                .flex_none()
                .text_color(color),
        )
        .child(
            div()
                .flex_none()
                .font_family(theme.mono_font_family.clone())
                .child(format!("#{}", link.number)),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(theme.foreground.opacity(0.75))
                .child(title),
        )
        .into_any_element()
}
