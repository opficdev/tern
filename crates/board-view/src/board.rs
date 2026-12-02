//! The work board: a section at the top of the sidebar, under the search,
//! that folds to its heading. It lists where each thread of the project on
//! screen stands, then the queue of work to come. With nothing in either it
//! does not show.

use std::rc::Rc;

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_board::queue::{Item, Problem, Queue};
use tern_board::work::{PullRequestMark, WorkRow, WorkState};
use tern_protocol::ids::ThreadId;
use tern_protocol::pull_request::{ChecksState, PullRequestState};
use tern_ui::look::{self, Spinner};

use crate::text::{Text, t};

/// Where a row's content starts, as the sidebar's rows (`ROW_INSET`).
const INSET: f32 = 10.;
/// The slot of a row's icon, and the room after it, so the second line
/// starts under the title.
const ICON_SLOT: f32 = 14.;
const ICON_GAP: f32 = 8.;

/// Opens a thread.
pub type OnOpen = Rc<dyn Fn(&ThreadId, &mut Window, &mut App)>;
/// Opens or folds the board.
pub type OnToggle = Rc<dyn Fn(&mut Window, &mut App)>;

/// What the board shows, read when the sidebar draws.
pub struct Board<'a> {
    pub rows: &'a [WorkRow],
    pub queue: &'a Queue,
    /// Whether it shows its rows, or only its heading.
    pub open: bool,
    /// The thread on screen, whose row shows selected.
    pub selected: Option<&'a ThreadId>,
    /// The most the rows take before they scroll.
    pub max_height: Pixels,
    pub on_open: OnOpen,
    pub on_toggle: OnToggle,
}

/// Whether `board` has anything to show.
pub fn shows(rows: &[WorkRow], queue: &Queue) -> bool {
    !rows.is_empty() || !matches!(queue, Queue::Empty)
}

/// The board, or `None` with nothing to show.
pub fn board(board: Board<'_>, cx: &App) -> Option<AnyElement> {
    if !shows(board.rows, board.queue) {
        return None;
    }
    let theme = cx.theme();
    let text = t(cx);
    let toggle = board.on_toggle.clone();
    let header = h_flex()
        .id("work-board-header")
        .w_full()
        .h(px(28.))
        .px(px(INSET))
        .gap_2()
        .rounded(px(look::RADIUS_MD))
        .cursor_pointer()
        .text_xs()
        .font_medium()
        .text_color(theme.sidebar_foreground.opacity(0.7))
        .hover(|this| this.bg(theme.sidebar_accent.opacity(0.5)))
        .child(
            Icon::empty()
                .path("icons/list-todo.svg")
                .size_3p5()
                .text_color(theme.muted_foreground),
        )
        .child(div().flex_1().min_w_0().truncate().child(text.title))
        .when(!board.open, |this| this.children(summary(board.rows, cx)))
        .child(
            Icon::new(if board.open {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .size_3()
            .text_color(theme.muted_foreground),
        )
        .on_click(move |_, window, cx| toggle(window, cx));
    let body = board.open.then(|| {
        let mut body = v_flex()
            .id("work-board-rows")
            .w_full()
            .max_h(board.max_height)
            .overflow_y_scroll()
            .pb_1();
        if !board.rows.is_empty() {
            body = body
                .child(heading(text.threads, Some(board.rows.len()), cx))
                .children(board.rows.iter().map(|row| {
                    thread_row(
                        row,
                        board.selected == Some(&row.id),
                        board.on_open.clone(),
                        text,
                        cx,
                    )
                }));
        }
        body.children(queue(board.queue, text, cx))
    });
    Some(
        v_flex()
            .w_full()
            .flex_none()
            .px_2()
            .pb_1()
            .border_b_1()
            .border_color(theme.sidebar_border)
            .child(header)
            .children(body)
            .into_any_element(),
    )
}

/// The folded heading's tally: how many threads need the user, and how many
/// are at work.
fn summary(rows: &[WorkRow], cx: &App) -> Vec<AnyElement> {
    let theme = cx.theme();
    let count = |states: &[WorkState]| {
        rows.iter()
            .filter(|row| states.contains(&row.state))
            .count()
    };
    let attention = count(&[
        WorkState::NeedsInput,
        WorkState::Failed,
        WorkState::UsageLimit,
        WorkState::WaitingForReview,
    ]);
    let working = count(&[WorkState::Working, WorkState::WaitingOnCi]);
    let tally = |n: usize, color: Hsla| {
        (n > 0).then(|| {
            h_flex()
                .flex_none()
                .gap_1()
                .text_color(color)
                .child(div().size_1p5().rounded_full().bg(color))
                .child(n.to_string())
                .into_any_element()
        })
    };
    [tally(attention, theme.warning), tally(working, theme.info)]
        .into_iter()
        .flatten()
        .collect()
}

/// A heading inside the board, as the sidebar's shelf headings.
fn heading(label: &str, count: Option<usize>, cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .w_full()
        .h(px(22.))
        .mt_1()
        .px(px(INSET))
        .gap_2()
        .text_size(px(11.))
        .font_medium()
        .text_color(theme.muted_foreground)
        .child(label.to_owned())
        .children(count.map(|count| div().opacity(0.7).child(count.to_string())))
}

/// The icon a state shows, in its color.
fn state_icon(state: WorkState, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let icon = |path: &'static str, color: Hsla| {
        Icon::empty()
            .path(path)
            .size_3()
            .text_color(color)
            .into_any_element()
    };
    match state {
        WorkState::NeedsInput => icon("icons/message-circle-question-mark.svg", theme.warning),
        WorkState::Failed => icon("icons/circle-alert.svg", theme.danger),
        WorkState::UsageLimit => icon("icons/gauge.svg", theme.warning),
        WorkState::WaitingForReview => icon("icons/eye.svg", theme.info),
        WorkState::Working => Spinner::new().xsmall().color(theme.info).into_any_element(),
        WorkState::WaitingOnCi => icon("icons/circle-dashed.svg", theme.muted_foreground),
        WorkState::Done => Icon::new(IconName::Check)
            .size_3()
            .text_color(theme.success)
            .into_any_element(),
    }
}

fn state_color(state: WorkState, cx: &App) -> Hsla {
    let theme = cx.theme();
    match state {
        WorkState::NeedsInput | WorkState::UsageLimit => theme.warning,
        WorkState::Failed => theme.danger,
        WorkState::WaitingForReview | WorkState::Working => theme.info,
        WorkState::WaitingOnCi => theme.muted_foreground,
        WorkState::Done => theme.success,
    }
}

/// A thread's row: its state's icon and title, then under the title its
/// state and its pull request with the checks' state. A click opens it.
fn thread_row(
    row: &WorkRow,
    selected: bool,
    on_open: OnOpen,
    text: &'static Text,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let id = row.id.clone();
    v_flex()
        .id(SharedString::from(format!("work-board-thread-{}", row.id)))
        .w_full()
        .py(px(4.))
        .px(px(INSET - 1.))
        .gap_0p5()
        .rounded(px(look::RADIUS_MD))
        .border_1()
        .border_color(transparent_black())
        .cursor_pointer()
        .when(selected, |this| {
            this.bg(theme.sidebar_accent)
                .text_color(theme.sidebar_accent_foreground)
                .when(!theme.is_dark(), |this| {
                    this.border_color(theme.sidebar_border.opacity(0.7))
                })
        })
        .when(!selected, |this| {
            this.hover(|this| this.bg(theme.sidebar_accent.opacity(0.5)))
        })
        .child(
            h_flex()
                .w_full()
                .h(px(20.))
                .gap(px(ICON_GAP))
                .child(
                    h_flex()
                        .flex_none()
                        .w(px(ICON_SLOT))
                        .justify_center()
                        .child(state_icon(row.state, cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .font_medium()
                        .child(row.title.clone()),
                ),
        )
        .child(
            h_flex()
                .w_full()
                .h(px(16.))
                .pl(px(ICON_SLOT + ICON_GAP))
                .gap_2()
                .text_xs()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(state_color(row.state, cx))
                        .child(text.state(row.state)),
                )
                .children(
                    row.pull_request
                        .as_ref()
                        .map(|mark| pull_request(&row.id, mark, text, cx)),
                ),
        )
        .on_click(move |_, window, cx| on_open(&id, window, cx))
        .into_any_element()
}

/// A pull request's number and its checks' state, which its tooltip names.
fn pull_request(
    thread: &ThreadId,
    mark: &PullRequestMark,
    text: &'static Text,
    cx: &App,
) -> AnyElement {
    let theme = cx.theme();
    let (icon, color, words): (&'static str, Hsla, &'static str) = match mark.state {
        PullRequestState::Merged => ("icons/git-merge.svg", theme.muted_foreground, text.merged),
        PullRequestState::Closed => (
            "icons/git-pull-request-closed.svg",
            theme.muted_foreground,
            text.closed,
        ),
        PullRequestState::Open | PullRequestState::Unknown => match mark.checks {
            Some(ChecksState::Pending) | None => (
                "icons/circle-dashed.svg",
                theme.warning,
                text.checks_pending,
            ),
            Some(ChecksState::Passing) => ("icons/check.svg", theme.success, text.checks_passing),
            Some(ChecksState::Failing) => ("icons/x.svg", theme.danger, text.checks_failing),
            Some(ChecksState::Unknown) => (
                "icons/circle-dashed.svg",
                theme.muted_foreground,
                text.no_checks,
            ),
        },
    };
    let tooltip = SharedString::from(format!("#{} {words}", mark.number));
    h_flex()
        .id(SharedString::from(format!("work-board-pr-{thread}")))
        .flex_none()
        .gap_1()
        .text_color(theme.muted_foreground)
        .child(Icon::empty().path("icons/git-pull-request.svg").size_3())
        .child(format!("#{}", mark.number))
        .child(Icon::empty().path(icon).size_3().text_color(color))
        .tooltip(move |window, cx| Tooltip::new(tooltip.clone()).build(window, cx))
        .into_any_element()
}

/// The queue: its heading, then its items by slot, numbered in the order
/// they show; or why the file cannot be read.
fn queue(queue: &Queue, text: &'static Text, cx: &App) -> Vec<AnyElement> {
    let theme = cx.theme();
    match queue {
        Queue::Empty => Vec::new(),
        Queue::Unreadable(problem) => {
            let words = match problem {
                Problem::Invalid => text.queue_unreadable.to_owned(),
                Problem::Newer(version) => (text.queue_newer)(*version),
            };
            vec![
                heading(text.queue, None, cx).into_any_element(),
                h_flex()
                    .w_full()
                    .px(px(INSET))
                    .py_1()
                    .gap(px(ICON_GAP))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(
                        h_flex()
                            .flex_none()
                            .w(px(ICON_SLOT))
                            .justify_center()
                            .child(
                                Icon::empty()
                                    .path("icons/circle-alert.svg")
                                    .size_3()
                                    .text_color(theme.warning),
                            ),
                    )
                    .child(div().flex_1().min_w_0().child(words))
                    .into_any_element(),
            ]
        }
        Queue::Items(items) => {
            let slots = queue.slots();
            let named = slots.iter().any(|slot| slot.name.is_some());
            let mut elements = vec![heading(text.queue, Some(items.len()), cx).into_any_element()];
            let mut place = 0;
            for slot in slots {
                if named {
                    let name = slot.name.unwrap_or(text.no_slot);
                    elements.push(slot_heading(name, cx));
                }
                for item in slot.items {
                    place += 1;
                    elements.push(queue_row(place, item, text, cx));
                }
            }
            elements
        }
    }
}

/// A slot's name over its items.
fn slot_heading(name: &str, cx: &App) -> AnyElement {
    div()
        .w_full()
        .pt_1()
        .pl(px(INSET + ICON_SLOT + ICON_GAP))
        .pr(px(INSET))
        .truncate()
        .text_size(px(11.))
        .text_color(cx.theme().muted_foreground.opacity(0.8))
        .child(name.to_owned())
        .into_any_element()
}

/// A queued item: its place, its title and kind, and its note under them.
fn queue_row(place: usize, item: &Item, text: &'static Text, cx: &App) -> AnyElement {
    let theme = cx.theme();
    v_flex()
        .w_full()
        .py(px(3.))
        .px(px(INSET))
        .child(
            h_flex()
                .w_full()
                .h(px(20.))
                .gap(px(ICON_GAP))
                .child(
                    div()
                        .flex_none()
                        .w(px(ICON_SLOT))
                        .text_xs()
                        .text_center()
                        .text_color(theme.muted_foreground)
                        .child(place.to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .text_color(theme.sidebar_foreground.opacity(0.9))
                        .child(item.title.clone()),
                )
                .children(item.kind.as_deref().map(|kind| {
                    div()
                        .flex_none()
                        .px_1()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(theme.border)
                        .text_size(px(11.))
                        .text_color(theme.muted_foreground)
                        .child(text.kind(kind).to_owned())
                })),
        )
        .children(item.note.as_deref().map(|note| {
            div()
                .w_full()
                .pl(px(ICON_SLOT + ICON_GAP))
                .truncate()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(note.to_owned())
        }))
        .into_any_element()
}
