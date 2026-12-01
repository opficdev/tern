//! Scheduled tasks: their schedules in plain words, when they run next, and
//! the schedule a form describes.
//!
//! Ported from `scheduleLabel`, `scheduleDraftErrors` and `scheduleFromDraft`
//! in `upstream/apps/web/src/components/settings/scheduledTasksSettings.logic.ts`
//! and `nextScheduledRunAt` in `upstream/apps/server/src/scheduledTasks/Schedule.ts`.
//! Upstream has no cron expressions: a schedule is an interval, a time of
//! day on some weekdays, one time, or a webhook.

use std::collections::BTreeSet;

use jiff::civil::{self, Weekday};
use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::{Span, Timestamp, ToSpan as _, ZonedDateTime};
use tern_protocol::ids::ThreadId;
use tern_protocol::scheduled_task::{MIN_INTERVAL_MS, Schedule, ScheduledTask, ThreadMode};
use tern_protocol::shell::ThreadShell;

use tern_core::timestamps::clock;
use tern_text::Locale;

const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 60 * MINUTE_MS;

/// Weekdays Monday to Friday, as the wire numbers them (0 is Sunday).
const WEEKDAYS: [u8; 5] = [1, 2, 3, 4, 5];

/// The days a fixed-time schedule runs on, without repeats or numbers out of
/// range. Empty means every day.
fn run_days(weekdays: Option<&[u8]>) -> BTreeSet<u8> {
    let days: BTreeSet<u8> = weekdays
        .unwrap_or_default()
        .iter()
        .copied()
        .filter(|day| *day <= 6)
        .collect();
    if days.len() == 7 {
        BTreeSet::new()
    } else {
        days
    }
}

/// `HH:MM` or `H:MM` on a 24-hour clock.
pub fn parse_time_of_day(text: &str) -> Option<civil::Time> {
    let (hour, minute) = text.trim().split_once(':')?;
    if hour.is_empty() || hour.len() > 2 || minute.len() != 2 {
        return None;
    }
    let hour: i8 = hour.parse().ok()?;
    let minute: i8 = minute.parse().ok()?;
    ((0..24).contains(&hour) && (0..60).contains(&minute))
        .then(|| civil::Time::constant(hour, minute, 0, 0))
}

/// A weekday as the wire numbers it, 0 for Sunday.
fn wire_day(day: Weekday) -> u8 {
    day.to_sunday_zero_offset() as u8
}

/// A short name for a weekday numbered from Sunday.
pub fn weekday_name(day: u8, locale: Locale) -> &'static str {
    const EN: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const KO: [&str; 7] = ["일", "월", "화", "수", "목", "금", "토"];
    let names = match locale {
        Locale::English => EN,
        Locale::Korean => KO,
    };
    names[usize::from(day % 7)]
}

/// A time of day as a schedule says it: "9:00 AM", or "오전 9시" and
/// "오후 6시 30분".
fn time_words(time: civil::Time, locale: Locale) -> String {
    match locale {
        Locale::English => {
            let at = civil::date(2000, 1, 1).to_datetime(time);
            at.strftime("%-I:%M %p").to_string()
        }
        Locale::Korean => {
            let half = if time.hour() < 12 { "오전" } else { "오후" };
            let hour = match time.hour() % 12 {
                0 => 12,
                hour => hour,
            };
            match time.minute() {
                0 => format!("{half} {hour}시"),
                minute => format!("{half} {hour}시 {minute}분"),
            }
        }
    }
}

/// `schedule` in plain words, such as "Weekdays at 9:00 AM" or "평일 오전
/// 9시". `zone`, the server's zone, is named after a time of day when the
/// user is elsewhere. A one-time run shows in `local`, the user's zone.
pub fn describe(
    schedule: &Schedule,
    zone: Option<&TimeZone>,
    local: &TimeZone,
    now: Timestamp,
    locale: Locale,
) -> String {
    let ko = locale == Locale::Korean;
    match schedule {
        Schedule::Interval { every_ms } => interval_words(*every_ms, locale),
        Schedule::FixedTime {
            time_of_day,
            weekdays,
        } => {
            let Some(time) = parse_time_of_day(time_of_day) else {
                return time_of_day.clone();
            };
            let days = run_days(weekdays.as_deref());
            let time = time_words(time, locale);
            let days = if days.is_empty() {
                if ko { "매일" } else { "Daily" }.to_owned()
            } else if days.iter().copied().eq(WEEKDAYS) {
                if ko { "평일" } else { "Weekdays" }.to_owned()
            } else if days.iter().copied().eq([0, 6]) {
                if ko { "주말" } else { "Weekends" }.to_owned()
            } else {
                // Monday first, as a week reads.
                let mut days: Vec<u8> = days.into_iter().collect();
                days.sort_by_key(|day| (day + 6) % 7);
                days.into_iter()
                    .map(|day| weekday_name(day, locale))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let zone = zone
                .filter(|zone| !same_zone(zone, local, now))
                .map(|zone| zone_name(zone, now));
            match (ko, zone) {
                (false, None) => format!("{days} at {time}"),
                (false, Some(zone)) => format!("{days} at {time} {zone}"),
                (true, None) => format!("{days} {time}"),
                (true, Some(zone)) => format!("{days} {time} ({zone})"),
            }
        }
        Schedule::Once { run_at } => {
            let Ok(at) = run_at.parse::<Timestamp>() else {
                return if ko { "한 번" } else { "Once" }.to_owned();
            };
            let at = at.to_zoned_datetime(local.clone());
            let this_year = now.to_zoned_datetime(local.clone()).year() == at.year();
            let time = time_words(at.time(), locale);
            match (ko, this_year) {
                (false, true) => format!("Once on {} at {time}", at.strftime("%b %-d")),
                (false, false) => format!("Once on {} at {time}", at.strftime("%b %-d, %Y")),
                (true, true) => format!("{}월 {}일 {time} 한 번", at.month(), at.day()),
                (true, false) => format!(
                    "{}년 {}월 {}일 {time} 한 번",
                    at.year(),
                    at.month(),
                    at.day()
                ),
            }
        }
        Schedule::Webhook => if ko {
            "웹훅 요청마다"
        } else {
            "On webhook"
        }
        .to_owned(),
        Schedule::Other => if ko {
            "알 수 없는 일정"
        } else {
            "Unknown schedule"
        }
        .to_owned(),
    }
}

fn interval_words(every_ms: u64, locale: Locale) -> String {
    let ko = locale == Locale::Korean;
    if every_ms.is_multiple_of(HOUR_MS) {
        return match (every_ms / HOUR_MS, ko) {
            (1, false) => "Every hour".into(),
            (1, true) => "매시간".into(),
            (hours, false) => format!("Every {hours} hours"),
            (hours, true) => format!("{hours}시간마다"),
        };
    }
    if every_ms.is_multiple_of(MINUTE_MS) {
        return match (every_ms / MINUTE_MS, ko) {
            (1, false) => "Every minute".into(),
            (1, true) => "매분".into(),
            (minutes, false) => format!("Every {minutes} minutes"),
            (minutes, true) => format!("{minutes}분마다"),
        };
    }
    // Older servers kept intervals under a minute.
    let seconds = (every_ms as f64 / 1000.).round() as u64;
    if ko {
        format!("{seconds}초마다")
    } else {
        format!("Every {seconds} seconds")
    }
}

/// Whether two zones keep the same clock now, so naming one adds nothing.
fn same_zone(a: &TimeZone, b: &TimeZone, now: Timestamp) -> bool {
    a.iana_name().is_some() && a.iana_name() == b.iana_name()
        || a.to_offset(now) == b.to_offset(now)
}

/// A zone's short name now, such as "PST" or "KST", else its offset.
pub fn zone_name(zone: &TimeZone, now: Timestamp) -> String {
    let at = now.to_zoned_datetime(zone.clone());
    let name = at.strftime("%Z").to_string();
    if name.is_empty() || name.starts_with(['+', '-']) {
        at.strftime("UTC%:z").to_string()
    } else {
        name
    }
}

/// When a fixed-time schedule next runs after `from`, in `zone`. A time that
/// a daylight saving change skips runs as late as the gap; a time that
/// repeats runs the first time.
pub fn next_fixed_time(
    time: civil::Time,
    weekdays: Option<&[u8]>,
    zone: &TimeZone,
    from: Timestamp,
) -> Option<ZonedDateTime> {
    let days = run_days(weekdays);
    let today = from.to_zoned_datetime(zone.clone()).date();
    (0..=7).find_map(|offset| {
        let date = today.checked_add(offset.days()).ok()?;
        let candidate = date
            .to_datetime(time)
            .to_zoned_datetime(zone.clone())
            .ok()?;
        let on_day = days.is_empty() || days.contains(&wire_day(candidate.weekday()));
        (candidate.timestamp() > from && on_day).then_some(candidate)
    })
}

/// The next `count` times `schedule` runs after `from`, in `zone`. An
/// interval counts from `from`, as from a run that just ended; a webhook has
/// no times.
pub fn next_runs(
    schedule: &Schedule,
    zone: &TimeZone,
    from: Timestamp,
    count: usize,
) -> Vec<ZonedDateTime> {
    let mut runs = Vec::with_capacity(count);
    match schedule {
        Schedule::Interval { every_ms } => {
            let every = Span::new().milliseconds((*every_ms).max(MIN_INTERVAL_MS) as i64);
            let mut at = from;
            while runs.len() < count {
                let Ok(next) = at.checked_add(every) else {
                    break;
                };
                runs.push(next.to_zoned_datetime(zone.clone()));
                at = next;
            }
        }
        Schedule::FixedTime {
            time_of_day,
            weekdays,
        } => {
            let Some(time) = parse_time_of_day(time_of_day) else {
                return runs;
            };
            let mut at = from;
            while runs.len() < count {
                let Some(next) = next_fixed_time(time, weekdays.as_deref(), zone, at) else {
                    break;
                };
                at = next.timestamp();
                runs.push(next);
            }
        }
        Schedule::Once { run_at } => {
            if let Ok(at) = run_at.parse::<Timestamp>()
                && at > from
                && count > 0
            {
                runs.push(at.to_zoned_datetime(zone.clone()));
            }
        }
        Schedule::Webhook | Schedule::Other => {}
    }
    runs
}

/// A run time as a preview lists it: "Wed, Dec 2, 9:00 AM" or
/// "12월 2일 (수) 오전 9:00", with the year when it is not this year's.
pub fn run_time(at: &ZonedDateTime, now: Timestamp, locale: Locale) -> String {
    let this_year = now.to_zoned_datetime(at.time_zone().clone()).year() == at.year();
    let time = clock(at, locale);
    let day = weekday_name(wire_day(at.weekday()), locale);
    match (locale, this_year) {
        (Locale::English, true) => format!("{day}, {}, {time}", at.strftime("%b %-d")),
        (Locale::English, false) => format!("{day}, {}, {time}", at.strftime("%b %-d, %Y")),
        (Locale::Korean, true) => format!("{}월 {}일 ({day}) {time}", at.month(), at.day()),
        (Locale::Korean, false) => format!(
            "{}년 {}월 {}일 ({day}) {time}",
            at.year(),
            at.month(),
            at.day()
        ),
    }
}

/// How far off a next run is: "in 5m", "in 3h", "in 2d", or "5분 후".
/// `None` once it is due.
pub fn time_until(at: Timestamp, now: Timestamp, locale: Locale) -> Option<String> {
    let ms = at.duration_since(now).as_millis();
    if ms <= 0 {
        return None;
    }
    let minutes = (ms + 59_999) / 60_000;
    let ko = locale == Locale::Korean;
    Some(if minutes < 2 {
        if ko { "곧" } else { "in under a minute" }.to_owned()
    } else if minutes < 60 {
        if ko {
            format!("{minutes}분 후")
        } else {
            format!("in {minutes}m")
        }
    } else {
        let hours = (minutes + 30) / 60;
        match (hours < 24, ko) {
            (true, false) => format!("in {hours}h"),
            (true, true) => format!("{hours}시간 후"),
            (false, false) => format!("in {}d", (hours + 12) / 24),
            (false, true) => format!("{}일 후", (hours + 12) / 24),
        }
    })
}

/// The tasks as the list shows them: the newest first, as upstream lists
/// them, so a row stays put while it is switched on or run.
pub fn sorted(tasks: &[ScheduledTask]) -> Vec<&ScheduledTask> {
    let mut tasks: Vec<&ScheduledTask> = tasks.iter().collect();
    tasks.sort_by(|a, b| {
        let created = |task: &ScheduledTask| task.created_at.parse::<Timestamp>().ok();
        created(b).cmp(&created(a)).then_with(|| a.id.cmp(&b.id))
    });
    tasks
}

/// The thread the task's latest run went to: the thread it is bound to, or
/// for a task that starts a thread each run, the newest thread of its project
/// with its title, since a run's thread takes the task's title.
pub fn latest_run_thread<'a>(
    task: &'a ScheduledTask,
    threads: &'a [ThreadShell],
) -> Option<&'a ThreadId> {
    if task.thread_mode() != ThreadMode::NewThread {
        return task.thread_id.as_ref();
    }
    task.last_run_at.as_ref()?;
    let since = task.created_at.parse::<Timestamp>().ok();
    threads
        .iter()
        .filter(|thread| {
            thread.project_id == task.project_id
                && thread.title == task.title
                && thread.deleted_at.is_none()
        })
        .filter_map(|thread| Some((thread.created_at.parse::<Timestamp>().ok()?, &thread.id)))
        .filter(|(created, _)| since.is_none_or(|since| *created >= since))
        .max_by_key(|(created, _)| *created)
        .map(|(_, id)| id)
}

/// The kinds of schedule the form offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// At a time of day, on some weekdays.
    Fixed,
    Once,
    Interval,
}

/// What an interval counts in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Minutes,
    Hours,
}

/// A schedule as the form holds it, typed but not checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Draft {
    pub kind: Kind,
    /// `HH:MM` for a fixed time.
    pub time: String,
    /// The days a fixed time runs on, 0 for Sunday. Empty or all seven is
    /// every day.
    pub weekdays: BTreeSet<u8>,
    pub every: String,
    pub unit: Unit,
    /// `YYYY-MM-DD` and `HH:MM` for one time, in the user's zone.
    pub date: String,
    pub date_time: String,
    /// The one-time run as saved, sent back as it was while the date and
    /// time still show it, so an hour that repeats keeps its offset.
    pub saved_run_at: Option<String>,
}

/// One schedule the form fills in with a click.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Preset {
    Hourly,
    DailyMorning,
    WeekdayMorning,
    MondayMorning,
}

impl Preset {
    pub const ALL: [Preset; 4] = [
        Preset::Hourly,
        Preset::DailyMorning,
        Preset::WeekdayMorning,
        Preset::MondayMorning,
    ];

    pub fn schedule(self) -> Schedule {
        let at_nine = |weekdays: Option<Vec<u8>>| Schedule::FixedTime {
            time_of_day: "09:00".into(),
            weekdays,
        };
        match self {
            Preset::Hourly => Schedule::Interval { every_ms: HOUR_MS },
            Preset::DailyMorning => at_nine(None),
            Preset::WeekdayMorning => at_nine(Some(WEEKDAYS.to_vec())),
            Preset::MondayMorning => at_nine(Some(vec![1])),
        }
    }
}

/// Why the form's schedule cannot be saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScheduleError {
    /// The time of day is not `HH:MM`.
    Time,
    /// The interval is not a whole number of at least one minute.
    Interval,
    /// The date is not `YYYY-MM-DD`, or no such day.
    Date,
    /// A daylight saving change skips that time in the user's zone.
    SkippedTime,
    /// That time has passed.
    Past,
}

impl ScheduleError {
    pub fn message(self, locale: Locale) -> &'static str {
        let ko = locale == Locale::Korean;
        match self {
            ScheduleError::Time if ko => "시각을 09:30처럼 입력하세요.",
            ScheduleError::Time => "Enter a time such as 09:30.",
            ScheduleError::Interval if ko => "1분 이상의 정수로 입력하세요.",
            ScheduleError::Interval => "Enter a whole number of at least one minute.",
            ScheduleError::Date if ko => "날짜를 2026-12-03처럼 입력하세요.",
            ScheduleError::Date => "Enter a date such as 2026-12-03.",
            ScheduleError::SkippedTime if ko => "서머타임 전환으로 이 시각은 없어요.",
            ScheduleError::SkippedTime => "That time does not exist in your time zone.",
            ScheduleError::Past if ko => "이미 지난 시각이에요.",
            ScheduleError::Past => "That time has already passed.",
        }
    }
}

impl Draft {
    /// A new task's schedule: weekdays at 9:00, as upstream starts one.
    pub fn new(now: Timestamp, local: &TimeZone) -> Self {
        let mut draft = Self::from_schedule(&Preset::WeekdayMorning.schedule(), local);
        draft.set_once_default(now, local);
        draft
    }

    /// The form for a saved schedule. A webhook or unknown schedule gives
    /// the default form; tern does not edit those.
    pub fn from_schedule(schedule: &Schedule, local: &TimeZone) -> Self {
        let mut draft = Self {
            kind: Kind::Fixed,
            time: "09:00".into(),
            weekdays: WEEKDAYS.into_iter().collect(),
            every: "15".into(),
            unit: Unit::Minutes,
            date: String::new(),
            date_time: String::new(),
            saved_run_at: None,
        };
        match schedule {
            Schedule::Interval { every_ms } => {
                draft.kind = Kind::Interval;
                let minutes = (every_ms / MINUTE_MS).max(1);
                (draft.every, draft.unit) = if minutes.is_multiple_of(60) {
                    ((minutes / 60).to_string(), Unit::Hours)
                } else {
                    (minutes.to_string(), Unit::Minutes)
                };
            }
            Schedule::FixedTime {
                time_of_day,
                weekdays,
            } => {
                draft.kind = Kind::Fixed;
                draft.time = parse_time_of_day(time_of_day)
                    .map(|time| time.strftime("%H:%M").to_string())
                    .unwrap_or_else(|| time_of_day.clone());
                let days = run_days(weekdays.as_deref());
                draft.weekdays = if days.is_empty() {
                    (0..7).collect()
                } else {
                    days
                };
            }
            Schedule::Once { run_at } => {
                draft.kind = Kind::Once;
                if let Ok(at) = run_at.parse::<Timestamp>() {
                    let at = at.to_zoned_datetime(local.clone());
                    draft.date = at.strftime("%Y-%m-%d").to_string();
                    draft.date_time = at.strftime("%H:%M").to_string();
                    draft.saved_run_at = Some(run_at.clone());
                }
            }
            Schedule::Webhook | Schedule::Other => {}
        }
        draft
    }

    /// Fills the one-time date and time with the next whole hour, unless
    /// the form has them.
    pub fn set_once_default(&mut self, now: Timestamp, local: &TimeZone) {
        if !self.date.is_empty() {
            return;
        }
        let now = now.to_zoned_datetime(local.clone());
        let next = now.checked_add(1.hour()).ok().and_then(|at| {
            at.with()
                .minute(0)
                .second(0)
                .subsec_nanosecond(0)
                .build()
                .ok()
        });
        if let Some(next) = next {
            self.date = next.strftime("%Y-%m-%d").to_string();
            self.date_time = next.strftime("%H:%M").to_string();
        }
    }

    /// Takes a preset's schedule into the form.
    pub fn apply(&mut self, preset: Preset, local: &TimeZone) {
        let filled = Self::from_schedule(&preset.schedule(), local);
        self.kind = filled.kind;
        match filled.kind {
            Kind::Interval => (self.every, self.unit) = (filled.every, filled.unit),
            _ => (self.time, self.weekdays) = (filled.time, filled.weekdays),
        }
    }

    /// The schedule to save, checked as upstream checks it before saving.
    pub fn schedule(&self, now: Timestamp, local: &TimeZone) -> Result<Schedule, ScheduleError> {
        match self.kind {
            Kind::Fixed => {
                let time = parse_time_of_day(&self.time).ok_or(ScheduleError::Time)?;
                let days: BTreeSet<u8> =
                    self.weekdays.iter().copied().filter(|d| *d <= 6).collect();
                let every_day = days.is_empty() || days.len() == 7;
                Ok(Schedule::FixedTime {
                    time_of_day: time.strftime("%H:%M").to_string(),
                    weekdays: (!every_day).then(|| days.into_iter().collect()),
                })
            }
            Kind::Interval => {
                let every: u64 = self
                    .every
                    .trim()
                    .parse()
                    .ok()
                    .filter(|every| *every > 0)
                    .ok_or(ScheduleError::Interval)?;
                let unit = match self.unit {
                    Unit::Minutes => MINUTE_MS,
                    Unit::Hours => HOUR_MS,
                };
                let every_ms = every.checked_mul(unit).ok_or(ScheduleError::Interval)?;
                Ok(Schedule::Interval { every_ms })
            }
            Kind::Once => {
                let at = self.run_at(local)?;
                if at.timestamp() <= now {
                    return Err(ScheduleError::Past);
                }
                let saved = self
                    .saved_run_at
                    .as_ref()
                    .filter(|saved| saved.parse::<Timestamp>().ok() == Some(at.timestamp()));
                Ok(Schedule::Once {
                    run_at: saved.cloned().unwrap_or_else(|| at.timestamp().to_string()),
                })
            }
        }
    }

    /// The one-time run in the user's zone. In an hour that repeats, the
    /// saved run keeps its offset; else the first of the two.
    fn run_at(&self, local: &TimeZone) -> Result<ZonedDateTime, ScheduleError> {
        let date: civil::Date = self.date.trim().parse().map_err(|_| ScheduleError::Date)?;
        let time = parse_time_of_day(&self.date_time).ok_or(ScheduleError::Time)?;
        let wall = date.to_datetime(time);
        let ambiguous = local.to_ambiguous_zoned_datetime(wall);
        if matches!(ambiguous.offset(), AmbiguousOffset::Gap { .. }) {
            return Err(ScheduleError::SkippedTime);
        }
        if let Some(saved) = self
            .saved_run_at
            .as_deref()
            .and_then(|saved| saved.parse::<Timestamp>().ok())
            .map(|saved| saved.to_zoned_datetime(local.clone()))
            .filter(|saved| saved.datetime() == wall)
        {
            return Ok(saved);
        }
        ambiguous.earlier().map_err(|_| ScheduleError::Date)
    }
}

#[cfg(test)]
mod tests;
