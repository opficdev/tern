//! Snoozing a thread: hiding it until a time, or until it needs the user.
//!
//! Ported from `effectiveSnoozed`, `canSnooze` and `resolveSnoozePresets` in
//! `upstream/packages/client-runtime/src/state/threadSettled.ts`, with the
//! default presets of `DEFAULT_SNOOZE_PRESETS` and labels in English or
//! Korean.

use jiff::civil::{Date, Weekday};
use jiff::{Timestamp, ZonedDateTime};
use tern_protocol::shell::{ShellThreadStatus, ThreadShell};

use crate::timestamps::clock;
use tern_text::Locale;

/// A wake so far out it never comes: the thread stays snoozed until woken by
/// hand.
pub const INDEFINITE: &str = "9999-12-31T23:59:59.000Z";

/// A choice in the Snooze menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Preset {
    pub label: String,
    /// When it wakes, as the menu shows it. Empty for a snooze without end.
    pub when: String,
    /// ISO 8601, for `thread.snooze`.
    pub until: String,
}

/// The default presets: a duration in minutes, or a day and an hour.
enum Setting {
    After(i64),
    At(Day, i8),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Day {
    Today,
    Tomorrow,
    Monday,
}

const DEFAULTS: [Setting; 5] = [
    Setting::After(60),
    Setting::After(180),
    Setting::At(Day::Today, 18),
    Setting::At(Day::Tomorrow, 9),
    Setting::At(Day::Monday, 9),
];

/// The Snooze menu at `now`: soonest first, one choice per wake minute, then
/// one without end. A time today that has passed is left out.
pub fn presets(now: &ZonedDateTime, locale: Locale) -> Vec<Preset> {
    let mut timed: Vec<(i64, Preset)> = DEFAULTS
        .iter()
        .filter_map(|setting| preset(setting, now, locale))
        .collect();
    timed.sort_by_key(|(minute, _)| *minute);
    timed.dedup_by_key(|(minute, _)| *minute);
    timed
        .into_iter()
        .map(|(_, preset)| preset)
        .chain([Preset {
            label: match locale {
                Locale::English => "Indefinitely",
                Locale::Korean => "무기한",
            }
            .into(),
            when: String::new(),
            until: INDEFINITE.into(),
        }])
        .collect()
}

fn preset(setting: &Setting, now: &ZonedDateTime, locale: Locale) -> Option<(i64, Preset)> {
    let (wake, label, names_day) = match *setting {
        Setting::After(minutes) => {
            let wake = now.checked_add(jiff::Span::new().minutes(minutes)).ok()?;
            (wake, duration_label(minutes, locale), false)
        }
        Setting::At(day, hour) => {
            let ahead = days_ahead(day, now.date());
            // A calendar-day step, not 24 hours, so a DST change keeps the day.
            let date = now.date().checked_add(jiff::Span::new().days(ahead)).ok()?;
            let wake = date
                .at(hour, 0, 0, 0)
                .to_zoned_datetime(now.time_zone().clone())
                .ok()?;
            if wake.timestamp() <= now.timestamp() {
                return None;
            }
            let label = match (locale, ahead) {
                (Locale::English, 0) if hour < 12 => "This morning",
                (Locale::English, 0) if hour < 17 => "This afternoon",
                (Locale::English, 0) => "This evening",
                (Locale::English, 1) => "Tomorrow",
                (Locale::English, _) => "Next week",
                (Locale::Korean, 0) if hour < 12 => "오늘 오전",
                (Locale::Korean, 0) if hour < 17 => "오늘 오후",
                (Locale::Korean, 0) => "오늘 저녁",
                (Locale::Korean, 1) => "내일",
                (Locale::Korean, _) => "다음 주",
            };
            // "Next week" does not name the day it wakes on.
            (wake, label.to_owned(), !(ahead > 1 && day == Day::Monday))
        }
    };
    let time = clock(&wake, locale);
    let when = if names_day || wake.date() == now.date() {
        time
    } else {
        match locale {
            Locale::English => format!("{} {time}", wake.strftime("%a")),
            Locale::Korean => format!("{} {time}", korean_weekday(wake.weekday())),
        }
    };
    let minute = wake.timestamp().as_second().div_euclid(60);
    let until = wake.timestamp().to_string();
    Some((minute, Preset { label, when, until }))
}

fn days_ahead(day: Day, today: Date) -> i64 {
    match day {
        Day::Today => 0,
        Day::Tomorrow => 1,
        Day::Monday => {
            let gap = (Weekday::Monday.to_sunday_zero_offset()
                - today.weekday().to_sunday_zero_offset()
                + 7)
                % 7;
            if gap == 0 { 7 } else { i64::from(gap) }
        }
    }
}

fn korean_weekday(day: Weekday) -> &'static str {
    match day {
        Weekday::Monday => "월요일",
        Weekday::Tuesday => "화요일",
        Weekday::Wednesday => "수요일",
        Weekday::Thursday => "목요일",
        Weekday::Friday => "금요일",
        Weekday::Saturday => "토요일",
        Weekday::Sunday => "일요일",
    }
}

/// "In 3 hours", "In 90 minutes", "In 2 days": the largest unit that
/// divides the duration evenly.
fn duration_label(minutes: i64, locale: Locale) -> String {
    let (count, unit) = if minutes % (24 * 60) == 0 {
        (minutes / (24 * 60), ("day", "일"))
    } else if minutes % 60 == 0 {
        (minutes / 60, ("hour", "시간"))
    } else {
        (minutes, ("minute", "분"))
    };
    match locale {
        Locale::English => {
            format!("In {count} {}{}", unit.0, if count == 1 { "" } else { "s" })
        }
        Locale::Korean => format!("{count}{} 후", unit.1),
    }
}

fn parse(at: &str) -> Option<Timestamp> {
    at.parse().ok()
}

/// Whether the thread asked for the user since it was snoozed, which wakes it
/// early: an approval at any time, a question or a failure that came after.
fn raised_hand(thread: &ThreadShell) -> bool {
    let snoozed_at = thread.snoozed_at.as_deref().and_then(parse);
    let after_snooze = |at: Option<&str>| match (snoozed_at, at.and_then(parse)) {
        (Some(snoozed), Some(at)) => at > snoozed,
        // Without times to compare, the request stays in view.
        _ => true,
    };
    if let Some(request) = &thread.pending_runtime_request
        && (request.kind != "user_input" || after_snooze(Some(&request.created_at)))
    {
        return true;
    }
    thread.status == ShellThreadStatus::Failed
        && after_snooze(thread.latest_run_completed_at.as_deref())
}

/// Whether the thread is snoozed at `now`: its wake time is ahead and it has
/// not asked for the user since.
pub fn is_snoozed(thread: &ThreadShell, now: Timestamp) -> bool {
    let Some(until) = thread.snoozed_until.as_deref() else {
        return false;
    };
    // The wake without end lies past what a timestamp here can hold.
    let ahead = until.starts_with("9999-") || parse(until).is_some_and(|until| until > now);
    ahead && !raised_hand(thread)
}

/// Whether the thread can be snoozed: not while it waits on an approval,
/// which would wake it at once, nor while a run is about to start.
pub fn can_snooze(thread: &ThreadShell) -> bool {
    let waits_on_approval = thread
        .pending_runtime_request
        .as_ref()
        .is_some_and(|request| request.kind != "user_input");
    let starting = matches!(
        thread.status,
        ShellThreadStatus::Preparing | ShellThreadStatus::Queued | ShellThreadStatus::Starting
    );
    !waits_on_approval && !starting
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::tz::TimeZone;
    use tern_protocol::shell::PendingRuntimeRequestSummary;

    fn at(local: &str) -> ZonedDateTime {
        local
            .parse::<jiff::civil::DateTime>()
            .unwrap()
            .to_zoned_datetime(TimeZone::get("Asia/Seoul").unwrap())
            .unwrap()
    }

    fn menu(now: &str) -> Vec<(String, String)> {
        presets(&at(now), Locale::English)
            .into_iter()
            .map(|preset| (preset.label, preset.when))
            .collect()
    }

    fn pairs(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(label, when)| (label.to_string(), when.to_string()))
            .collect()
    }

    #[test]
    fn a_weekday_afternoon_offers_every_default_soonest_first() {
        // 2026-11-30 is a Monday.
        assert_eq!(
            menu("2026-11-30T14:10"),
            pairs(&[
                ("In 1 hour", "3:10 PM"),
                ("In 3 hours", "5:10 PM"),
                ("This evening", "6:00 PM"),
                ("Tomorrow", "9:00 AM"),
                ("Next week", "Mon 9:00 AM"),
                ("Indefinitely", ""),
            ])
        );
    }

    #[test]
    fn a_passed_time_today_is_left_out_and_a_wake_on_another_day_names_it() {
        assert_eq!(
            menu("2026-11-30T22:30"),
            pairs(&[
                ("In 1 hour", "11:30 PM"),
                ("In 3 hours", "Tue 1:30 AM"),
                ("Tomorrow", "9:00 AM"),
                ("Next week", "Mon 9:00 AM"),
                ("Indefinitely", ""),
            ])
        );
    }

    #[test]
    fn monday_from_a_sunday_is_tomorrow_once() {
        // 2026-12-06 is a Sunday: tomorrow at nine and Monday at nine are one wake.
        assert_eq!(
            menu("2026-12-06T20:00"),
            pairs(&[
                ("In 1 hour", "9:00 PM"),
                ("In 3 hours", "11:00 PM"),
                ("Tomorrow", "9:00 AM"),
                ("Indefinitely", ""),
            ])
        );
    }

    #[test]
    fn korean_names_the_same_wakes_in_korean() {
        let menu: Vec<(String, String)> = presets(&at("2026-11-30T22:30"), Locale::Korean)
            .into_iter()
            .map(|preset| (preset.label, preset.when))
            .collect();
        assert_eq!(
            menu,
            pairs(&[
                ("1시간 후", "오후 11:30"),
                ("3시간 후", "화요일 오전 1:30"),
                ("내일", "오전 9:00"),
                ("다음 주", "월요일 오전 9:00"),
                ("무기한", ""),
            ])
        );
    }

    fn thread() -> ThreadShell {
        let mut shell = crate::Shell::default();
        include_str!("../../protocol/tests/fixtures/shell-stream.jsonl")
            .lines()
            .flat_map(|frame| tern_protocol::rpc::decode_frame(frame).unwrap())
            .flat_map(|message| match message {
                tern_protocol::rpc::ServerMessage::Chunk { values, .. } => values,
                other => panic!("expected only chunks, got {other:?}"),
            })
            .take(1)
            .for_each(|value| {
                shell.apply(serde_json::from_value(value).unwrap());
            });
        let mut thread = shell.threads.remove(0);
        thread.status = ShellThreadStatus::Completed;
        thread.pending_runtime_request = None;
        thread.snoozed_at = Some("2026-11-30T05:00:00Z".into());
        thread.snoozed_until = Some("2026-11-30T09:00:00Z".into());
        thread
    }

    fn now(at: &str) -> Timestamp {
        at.parse().unwrap()
    }

    fn request(kind: &str, created_at: &str) -> Option<PendingRuntimeRequestSummary> {
        Some(PendingRuntimeRequestSummary {
            id: tern_protocol::ids::RuntimeRequestId("request".into()),
            kind: kind.into(),
            created_at: created_at.into(),
        })
    }

    #[test]
    fn a_snooze_lasts_until_its_wake_time() {
        let thread = thread();
        assert!(is_snoozed(&thread, now("2026-11-30T08:59:00Z")));
        assert!(!is_snoozed(&thread, now("2026-11-30T09:00:00Z")));
        let mut forever = thread.clone();
        forever.snoozed_until = Some(INDEFINITE.into());
        assert!(is_snoozed(&forever, now("2030-01-01T00:00:00Z")));
    }

    #[test]
    fn an_approval_or_a_new_question_or_failure_wakes_it_early() {
        let during = now("2026-11-30T06:00:00Z");
        let mut approval = thread();
        approval.pending_runtime_request = request("command_approval", "2026-11-30T04:00:00Z");
        assert!(!is_snoozed(&approval, during));

        // A question asked before the snooze is what the user put off.
        let mut question = thread();
        question.pending_runtime_request = request("user_input", "2026-11-30T04:00:00Z");
        assert!(is_snoozed(&question, during));
        question.pending_runtime_request = request("user_input", "2026-11-30T05:30:00Z");
        assert!(!is_snoozed(&question, during));

        let mut failed = thread();
        failed.status = ShellThreadStatus::Failed;
        failed.latest_run_completed_at = Some("2026-11-30T04:00:00Z".into());
        assert!(is_snoozed(&failed, during));
        failed.latest_run_completed_at = Some("2026-11-30T05:30:00Z".into());
        assert!(!is_snoozed(&failed, during));
    }

    #[test]
    fn an_approval_or_a_starting_run_cannot_be_snoozed() {
        let mut waiting = thread();
        assert!(can_snooze(&waiting));
        waiting.pending_runtime_request = request("command_approval", "2026-11-30T04:00:00Z");
        assert!(!can_snooze(&waiting));
        waiting.pending_runtime_request = request("user_input", "2026-11-30T04:00:00Z");
        assert!(can_snooze(&waiting));
        let mut starting = thread();
        starting.status = ShellThreadStatus::Starting;
        assert!(!can_snooze(&starting));
        starting.status = ShellThreadStatus::Running;
        assert!(can_snooze(&starting));
    }

    #[test]
    fn the_wake_goes_out_in_utc() {
        let tomorrow = presets(&at("2026-11-30T14:10"), Locale::English)
            .into_iter()
            .find(|preset| preset.label == "Tomorrow")
            .unwrap();
        // 9:00 in Seoul is midnight UTC.
        assert_eq!(tomorrow.until, "2026-12-01T00:00:00Z");
    }
}
