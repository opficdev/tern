//! The work board on fake threads and a fake queue, without a server:
//! `cargo run -p tern-work-board-view --example board`. A click on the heading
//! folds it; a click on a thread selects its row.

use std::rc::Rc;

use gpui_kit::component::{ActiveTheme as _, Theme, v_flex};
use gpui_kit::*;
use jiff::Timestamp;
use tern_protocol::ids::{ProjectId, ThreadId};
use tern_ui::text;
use tern_work_board::queue::Queue;
use tern_work_board::testing;
use tern_work_board::work::{self, WorkRow};
use tern_work_board_view::board::{self, Board};

struct Example {
    rows: Vec<WorkRow>,
    queue: Queue,
    open: bool,
    selected: Option<ThreadId>,
}

impl Render for Example {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.weak_entity();
        let on_open = Rc::new(move |id: &ThreadId, _: &mut Window, cx: &mut App| {
            let id = id.clone();
            let _ = this.update(cx, |this, cx| {
                this.selected = Some(id);
                cx.notify();
            });
        });
        let this = cx.weak_entity();
        let on_toggle = Rc::new(move |_: &mut Window, cx: &mut App| {
            let _ = this.update(cx, |this, cx| {
                this.open = !this.open;
                cx.notify();
            });
        });
        let theme = cx.theme();
        v_flex()
            .size_full()
            .p_2()
            .bg(theme.sidebar)
            .text_color(theme.sidebar_foreground)
            .children(board::board(
                Board {
                    rows: &self.rows,
                    queue: &self.queue,
                    open: self.open,
                    selected: self.selected.as_ref(),
                    on_open,
                    on_toggle,
                    // The board's own card: the example has no sidebar.
                    thread_card: &|_, _| None,
                },
                cx,
            ))
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(tern_ui::assets::AppAssets)
        .run(|cx| {
            gpui_kit::init(cx);
            cx.set_global(text::SystemLocale(text::system_locale()));
            cx.set_global(text::ChosenLocale(None));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(300.), px(760.)),
                    cx,
                ))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, |window, cx| {
                tern_ui::theme::install(cx);
                Theme::sync_system_appearance(Some(window), cx);
                let threads = testing::threads(Timestamp::now());
                cx.new(|_| Example {
                    rows: work::rows(&threads, &ProjectId(testing::PROJECT.into()), <[_]>::first),
                    queue: testing::queue(),
                    open: true,
                    selected: None,
                })
            })
            .expect("failed to open the example window");
            cx.activate(true);
        });
}
