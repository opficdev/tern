//! The notice over the composer while a usage limit holds the open
//! thread's run: upstream's `UsageLimitRecoveryBanner`, with its buttons to
//! resume the run at the reset and to snooze the thread until then.

use jiff::Timestamp;
use tern_conversation::limit_recovery::{self, Description, ResumeAction, SnoozeAction};
use tern_protocol::shell::ThreadShell;

use super::*;

impl ThreadView {
    /// Takes in the open thread as the shell has it, and redraws the notice
    /// when its reset or resume time comes.
    pub fn set_shell_thread(&mut self, thread: Option<ThreadShell>, cx: &mut Context<Self>) {
        if self.shell_thread == thread {
            return;
        }
        self.shell_thread = thread;
        self.schedule_limit_tick(cx);
        cx.notify();
    }

    fn schedule_limit_tick(&mut self, cx: &mut Context<Self>) {
        let next = self
            .shell_thread
            .as_ref()
            .and_then(limit_recovery::recovery)
            .and_then(|recovery| recovery.next_change(Timestamp::now()));
        self._limit_tick = next.map(|at| {
            let wait = at.duration_since(Timestamp::now()).unsigned_abs();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| {
                    this.schedule_limit_tick(cx);
                    cx.notify();
                });
            })
        });
    }

    fn send_limit_recovery(&mut self, command: Option<Command>, cx: &mut Context<Self>) {
        if let Some(command) = command {
            self.command_error = None;
            cx.emit(ThreadViewEvent::Dispatch(command));
            cx.notify();
        }
    }

    /// The notice, as a banner attached above the composer, while a usage
    /// limit holds the open thread's run.
    pub(super) fn render_limit_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let thread = self.shell_thread.as_ref()?;
        if self.open.as_ref() != Some(&thread.id) {
            return None;
        }
        let recovery = limit_recovery::recovery(thread)?;
        let now = Timestamp::now();
        let theme = cx.theme();
        let t = t(cx);
        let locale = self.locale;
        let description = match recovery.description(now, |at| timestamps::upcoming_now(at, locale))
        {
            Description::Resumes(time) => (t.limit_resumes)(&time),
            Description::Reset(time) => (t.limit_reset)(&time),
            Description::Resets(time) => (t.limit_resets)(&time),
            Description::Unknown => t.limit_reset_unknown.to_owned(),
        };
        let inline = |id: &'static str, label: &'static str, disabled: bool| {
            let foreground = theme.foreground;
            div()
                .id(id)
                .flex_none()
                .font_medium()
                .text_color(foreground)
                .when(disabled, |this| this.opacity(0.64))
                .when(!disabled, |this| {
                    this.cursor_pointer().hover(|style| style.underline())
                })
                .child(label)
        };
        let actions = recovery.can_schedule.then(|| {
            let resume = match recovery.resume_action(now) {
                ResumeAction::ResumeAtReset => t.limit_resume_at_reset,
                ResumeAction::CancelAutoResume => t.limit_cancel_auto_resume,
                ResumeAction::ResumeNow => t.limit_resume_now,
            };
            let snooze = match recovery.snooze_action(now) {
                SnoozeAction::SnoozeUntilReset => t.limit_snooze_until_reset,
                SnoozeAction::WakeNow => t.limit_wake_now,
            };
            let snooze_disabled = recovery.snooze_disabled(now);
            let (on_resume, on_snooze) = (recovery.clone(), recovery.clone());
            h_flex()
                .flex_none()
                .flex_wrap()
                .gap_x_3()
                .gap_y_1()
                .px_1()
                .child(inline("limit-resume", resume, false).on_click(cx.listener(
                    move |this, _, _, cx| this.send_limit_recovery(on_resume.toggle_resume(), cx),
                )))
                .child(inline("limit-snooze", snooze, snooze_disabled).when(
                    !snooze_disabled,
                    |this| {
                        this.on_click(cx.listener(move |this, _, _, cx| {
                            let command = on_snooze.toggle_snooze(Timestamp::now());
                            this.send_limit_recovery(command, cx)
                        }))
                    },
                ))
        });
        // The composer card's own surface, tinted with the warning color as
        // upstream's warning banner: an 8% tint inside a 28% outline.
        let surface = if theme.is_dark() {
            theme.popover
        } else {
            theme.background
        };
        Some(
            h_flex()
                .id("limit-banner")
                .mx(px(BANNER_INSET))
                .mb(px(-BANNER_TUCK))
                .pl_1()
                .pr_1()
                .pt(px(5.))
                .pb(px(BANNER_TUCK + 5.))
                .rounded_t(px(look::RADIUS_COMPOSER))
                .border_1()
                .border_color(theme.warning.opacity(0.28))
                .bg(surface.blend(theme.warning.opacity(0.08)))
                .overflow_hidden()
                .flex_wrap()
                .gap_x_1()
                .text_xs()
                .child(
                    h_flex()
                        .flex_none()
                        .w(px(24.))
                        .h(px(24.))
                        .justify_center()
                        .text_color(theme.muted_foreground)
                        .child(Icon::new(Lucide::Gauge).size_3()),
                )
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .whitespace_nowrap()
                        .child(
                            div()
                                .flex_none()
                                .font_medium()
                                .line_height(px(24.))
                                .child(t.limit_reached),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(theme.muted_foreground)
                                .child(description),
                        ),
                )
                .children(actions)
                .into_any_element(),
        )
    }
}

/// How far the notice reaches under the composer card, as the question
/// banner does.
const BANNER_TUCK: f32 = 17.;

/// How far in from the composer card's sides the notice sits, upstream's
/// `--chat-composer-drawer-inset`.
const BANNER_INSET: f32 = 22.;
