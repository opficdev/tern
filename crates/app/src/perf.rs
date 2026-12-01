//! Timing for performance checks, off unless `TERN_FRAME_LOG=1`.
//!
//! It prints to stderr, in milliseconds since launch, a line per frame the
//! workspace draws (`tern-frame <at> <cpu>`: the time from its render to the
//! end of its paint), a line per milestone (`tern-mark <at> <what>`) and a
//! line per stretch of work done between frames (`tern-span <at> <what>
//! <ms>`), such as applying a stream item.
//! GPUI's own `ZED_MEASUREMENTS=1` adds the whole draw and present of each
//! frame, without the time.

use std::sync::OnceLock;
use std::time::Instant;

use gpui_kit::*;

fn start() -> Option<Instant> {
    static START: OnceLock<Option<Instant>> = OnceLock::new();
    *START.get_or_init(|| {
        (std::env::var("TERN_FRAME_LOG").is_ok_and(|value| value == "1")).then(Instant::now)
    })
}

/// Starts the clock, if the log is on. Call first thing at launch.
pub fn init() {
    start();
}

fn since(start: Instant, at: Instant) -> f64 {
    at.duration_since(start).as_secs_f64() * 1000.
}

/// Notes a milestone, such as the first frame or the sidebar filling.
pub fn mark(what: &str) {
    if let Some(start) = start() {
        eprintln!("tern-mark {:.1} {what}", since(start, Instant::now()));
    }
}

/// Notes a milestone whose text takes work to build, only when the log is on.
pub fn mark_with(what: impl FnOnce() -> String) {
    if start().is_some() {
        mark(&what());
    }
}

/// Notes `what` the first time only.
pub fn mark_once(flag: &OnceLock<()>, what: &str) {
    if start().is_some() && flag.set(()).is_ok() {
        mark(what);
    }
}

/// Times work done between frames while the log is on, noting it when the
/// span drops.
pub struct Span(Option<(Instant, Instant, &'static str)>);

pub fn span(what: &'static str) -> Span {
    Span(start().map(|start| (start, Instant::now(), what)))
}

impl Drop for Span {
    fn drop(&mut self) {
        if let Some((start, began, what)) = self.0 {
            let now = Instant::now();
            eprintln!(
                "tern-span {:.1} {what} {:.2}",
                since(start, now),
                since(began, now)
            );
        }
    }
}

/// When the log is on, an empty element that notes the frame when it paints.
/// Put it last in the root view, so it paints after the rest.
pub fn frame_probe() -> Option<impl IntoElement> {
    let start = start()?;
    let rendered = Instant::now();
    Some(
        canvas(
            |_, _, _| {},
            move |_, _, _, _| {
                static FIRST: OnceLock<()> = OnceLock::new();
                mark_once(&FIRST, "first frame");
                let now = Instant::now();
                eprintln!(
                    "tern-frame {:.1} {:.2}",
                    since(start, now),
                    since(rendered, now)
                );
            },
        )
        .absolute()
        .size_0(),
    )
}
