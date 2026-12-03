//! When a scheduled task runs next, ported from `scheduledTasks/Schedule.ts` and the helpers of
//! `ScheduledTaskService.ts` around it (`nextRunAt`, `nextRunAfterRun`).
//!
//! Times are in the server's own time zone, as upstream's `DateTime.nowInCurrentZone`: a
//! fixed-time schedule names a wall-clock time there.

use jiff::{Timestamp, ToSpan, ZonedDateTime as Zoned};
use serde_json::{Map, Value, json};

use crate::own::projects::format_iso;

/// `MIN_SCHEDULED_TASK_INTERVAL_MS`.
pub const MIN_INTERVAL_MS: i64 = 60_000;

/// `MISSED_FIXED_TIME_GRACE_MS`: a fixed-time run later than this is skipped, not run.
const MISSED_FIXED_TIME_GRACE_MS: i64 = 10 * 60_000;

/// A time as upstream stores it: UTC with milliseconds.
pub fn iso(time: Timestamp) -> String {
    format_iso(time)
}

/// `parseTimeOfDay`: `HH:MM`, the hour with one digit or two.
pub fn parse_time_of_day(value: &str) -> Option<(i8, i8)> {
    let (hour, minute) = crate::orchestration::schema::js_trim(value).split_once(':')?;
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    if !digits(hour) || hour.len() > 2 || minute.len() != 2 || !digits(minute) {
        return None;
    }
    let (hour, minute): (i8, i8) = (hour.parse().ok()?, minute.parse().ok()?);
    (hour <= 23 && minute <= 59).then_some((hour, minute))
}

/// `isIsoWithOffset`: a date and time with an offset (`Z` or `±HH:MM`), a real calendar day,
/// in years 0 to 9999. The time parsed, when it is one.
pub fn parse_iso_with_offset(value: &str) -> Option<Timestamp> {
    let bytes = value.as_bytes();
    let digit = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_digit);
    let at = |at: usize, byte: u8| bytes.get(at) == Some(&byte);
    if !((0..4).all(digit) && at(4, b'-') && digit(5) && digit(6) && at(7, b'-') && digit(8))
        || !(digit(9) && at(10, b'T') && digit(11) && digit(12) && at(13, b':'))
        || !(digit(14) && digit(15))
    {
        return None;
    }
    let number = |range: std::ops::Range<usize>| value[range].parse::<i32>().ok();
    let (year, month, day, hour, minute) = (
        number(0..4)?,
        number(5..7)?,
        number(8..10)?,
        number(11..13)?,
        number(14..16)?,
    );
    if hour > 23 || minute > 59 {
        return None;
    }
    // Optional seconds with an optional fraction, then the offset.
    let mut rest = &value[16..];
    if let Some(seconds) = rest.strip_prefix(':') {
        let digits = seconds.bytes().take_while(u8::is_ascii_digit).count();
        if digits != 2 || seconds[..2].parse::<i32>().ok()? > 59 {
            return None;
        }
        rest = &seconds[2..];
        if let Some(fraction) = rest.strip_prefix('.') {
            let digits = fraction.bytes().take_while(u8::is_ascii_digit).count();
            if digits == 0 {
                return None;
            }
            rest = &fraction[digits..];
        }
    }
    let offset_ok = rest == "Z" || {
        let offset = rest.as_bytes();
        offset.len() == 6
            && matches!(offset[0], b'+' | b'-')
            && offset[1..3].iter().all(u8::is_ascii_digit)
            && offset[3] == b':'
            && offset[4..6].iter().all(u8::is_ascii_digit)
    };
    if !offset_ok {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    let in_month = usize::try_from(month - 1)
        .ok()
        .and_then(|index| days.get(index))?;
    if day < 1 || day > *in_month {
        return None;
    }
    // jiff wants the seconds; `Date.parse`'s low end is checked on the instant, and an instant
    // past jiff's last year does not parse, as upstream's past year 9999 does not decode.
    let time: Timestamp = if value.as_bytes().get(16) == Some(&b':') {
        value.parse().ok()?
    } else {
        format!("{}:00{}", &value[..16], &value[16..])
            .parse()
            .ok()?
    };
    let low: Timestamp = "0000-01-01T00:00:00Z".parse().ok()?;
    (time >= low).then_some(time)
}

fn schedule_type(schedule: &Value) -> Option<&str> {
    schedule.get("type").and_then(Value::as_str)
}

/// `nextScheduledRunAt`: the first occurrence after `from`, if any.
pub fn next_scheduled_run_at(schedule: &Value, from: &Zoned) -> Option<Timestamp> {
    match schedule_type(schedule)? {
        "once" => {
            let run_at: Timestamp = schedule.get("runAt")?.as_str()?.parse().ok()?;
            (run_at > from.timestamp()).then_some(run_at)
        }
        "interval" => {
            // Intervals advance elapsed time, including across daylight-saving changes.
            let every = schedule.get("everyMs")?.as_i64()?.max(MIN_INTERVAL_MS);
            from.timestamp().checked_add(every.milliseconds()).ok()
        }
        "fixed_time" => {
            let (hour, minute) = parse_time_of_day(schedule.get("timeOfDay")?.as_str()?)?;
            let weekdays: Vec<i64> = schedule
                .get("weekdays")
                .and_then(Value::as_array)
                .map(|days| days.iter().filter_map(Value::as_i64).collect())
                .unwrap_or_default();
            for offset in 0..=7 {
                let Ok(day) = from.checked_add(offset.days()) else {
                    continue;
                };
                let Ok(candidate) = day
                    .with()
                    .hour(hour)
                    .minute(minute)
                    .second(0)
                    .subsec_nanosecond(0)
                    .build()
                else {
                    continue;
                };
                if candidate.timestamp() <= from.timestamp() {
                    continue;
                }
                let weekday = i64::from(candidate.weekday().to_sunday_zero_offset());
                if !weekdays.is_empty() && !weekdays.contains(&weekday) {
                    continue;
                }
                return Some(candidate.timestamp());
            }
            None
        }
        _ => None,
    }
}

/// `nextRunAt`: a disabled task has no next run.
pub fn next_run_at(enabled: bool, schedule: &Value, from: &Zoned) -> Option<String> {
    if !enabled {
        return None;
    }
    next_scheduled_run_at(schedule, from).map(iso)
}

/// `nextRunAfterRun`: a one-time task counts from the run's start, so a manual run that began
/// before its time does not use it up.
pub fn next_run_after_run(
    enabled: bool,
    schedule: &Value,
    last_run_at: Option<&str>,
    now: &Zoned,
) -> Option<String> {
    let started = (schedule_type(schedule) == Some("once"))
        .then_some(last_run_at)
        .flatten()
        .and_then(|at| at.parse::<Timestamp>().ok())
        .map(|at| at.to_zoned_datetime(now.time_zone().clone()));
    next_run_at(enabled, schedule, started.as_ref().unwrap_or(now))
}

fn weekday_key(weekdays: Option<&Value>) -> String {
    let mut unique: Vec<i64> = weekdays
        .and_then(Value::as_array)
        .map(|days| days.iter().filter_map(Value::as_i64).collect())
        .unwrap_or_default();
    unique.sort_unstable();
    unique.dedup();
    if unique.is_empty() || unique.len() == 7 {
        return "daily".to_owned();
    }
    unique
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

/// `isSameSchedule`: whether an edit leaves the schedule as it was, so its next run stays.
pub fn is_same_schedule(a: &Value, b: &Value) -> bool {
    let millis = |schedule: &Value| {
        schedule
            .get("runAt")
            .and_then(Value::as_str)
            .and_then(|at| at.parse::<Timestamp>().ok())
    };
    match (schedule_type(a), schedule_type(b)) {
        (Some("interval"), other) => {
            other == Some("interval") && a.get("everyMs") == b.get("everyMs")
        }
        (Some("webhook"), other) => other == Some("webhook"),
        (Some("once"), other) => {
            other == Some("once") && millis(a).is_some() && millis(a) == millis(b)
        }
        (Some("fixed_time"), Some("fixed_time")) => {
            let time = |schedule: &Value| {
                schedule
                    .get("timeOfDay")
                    .and_then(Value::as_str)
                    .and_then(parse_time_of_day)
            };
            time(a).is_some()
                && time(a) == time(b)
                && weekday_key(a.get("weekdays")) == weekday_key(b.get("weekdays"))
        }
        _ => false,
    }
}

/// `isMissedFixedTimeRun`: a fixed-time run found more than ten minutes late is skipped.
pub fn is_missed_fixed_time_run(schedule: &Value, due_at: Timestamp, now: Timestamp) -> bool {
    schedule_type(schedule) == Some("fixed_time")
        && now.as_millisecond() - due_at.as_millisecond() > MISSED_FIXED_TIME_GRACE_MS
}

/// A schedule a save takes (`ScheduledTaskUpsertSchedule`), as the schema writes it: `None` when
/// the schema refuses it. A one-time run is stored in UTC.
pub fn decode_upsert(value: &Value) -> Option<Value> {
    let object = value.as_object()?;
    let mut out = Map::new();
    match schedule_type(value)? {
        "interval" => {
            let every = object.get("everyMs")?;
            let every = every
                .as_i64()
                .filter(|_| every.is_i64() || every.is_u64())?;
            if every < MIN_INTERVAL_MS {
                return None;
            }
            out.insert("type".into(), json!("interval"));
            out.insert("everyMs".into(), json!(every));
        }
        "fixed_time" => {
            let time = object.get("timeOfDay")?.as_str()?;
            let trimmed = crate::orchestration::schema::js_trim(time);
            parse_time_of_day(trimmed).filter(|_| !trimmed.is_empty())?;
            out.insert("type".into(), json!("fixed_time"));
            out.insert("timeOfDay".into(), json!(trimmed));
            if let Some(days) = object.get("weekdays") {
                let days = days.as_array()?;
                if !days.iter().all(|day| {
                    day.as_i64().is_some_and(|day| (0..=6).contains(&day)) && !day.is_f64()
                }) {
                    return None;
                }
                out.insert("weekdays".into(), json!(days));
            }
        }
        "once" => {
            let run_at = crate::orchestration::schema::js_trim(object.get("runAt")?.as_str()?);
            let time = parse_iso_with_offset(run_at)?;
            out.insert("type".into(), json!("once"));
            out.insert("runAt".into(), json!(iso(time)));
        }
        "webhook" => {
            out.insert("type".into(), json!("webhook"));
        }
        _ => return None,
    }
    Some(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::tz::TimeZone;

    fn at(text: &str, zone: &str) -> Zoned {
        text.parse::<Timestamp>()
            .unwrap()
            .to_zoned_datetime(TimeZone::get(zone).unwrap())
    }

    #[test]
    fn a_fixed_time_runs_at_the_next_wall_clock_time_on_an_allowed_weekday() {
        let schedule = json!({ "type": "fixed_time", "timeOfDay": "9:30" });
        // 2026-12-03 is a Thursday; 10:00 in Seoul is past 9:30, so the next is Friday's.
        let from = at("2026-12-03T01:00:00Z", "Asia/Seoul");
        assert_eq!(
            next_run_at(true, &schedule, &from).as_deref(),
            Some("2026-12-04T00:30:00.000Z")
        );
        let weekdays = json!({ "type": "fixed_time", "timeOfDay": "09:30", "weekdays": [1] });
        assert_eq!(
            next_run_at(true, &weekdays, &from).as_deref(),
            Some("2026-12-07T00:30:00.000Z")
        );
        assert_eq!(next_run_at(false, &schedule, &from), None);
    }

    #[test]
    fn intervals_and_one_time_runs_count_from_their_start() {
        let from = at("2026-12-03T01:00:00Z", "UTC");
        let legacy = json!({ "type": "interval", "everyMs": 1000 });
        assert_eq!(
            next_run_at(true, &legacy, &from).as_deref(),
            Some("2026-12-03T01:01:00.000Z")
        );
        let once = json!({ "type": "once", "runAt": "2026-12-03T02:00:00.000Z" });
        assert_eq!(
            next_run_at(true, &once, &from).as_deref(),
            Some("2026-12-03T02:00:00.000Z")
        );
        let late = at("2026-12-03T03:00:00Z", "UTC");
        assert_eq!(next_run_at(true, &once, &late), None);
        // A manual run that began before the time leaves the one-time run.
        assert_eq!(
            next_run_after_run(true, &once, Some("2026-12-03T01:30:00.000Z"), &late).as_deref(),
            Some("2026-12-03T02:00:00.000Z")
        );
    }

    #[test]
    fn edits_that_keep_the_schedule_are_the_same_schedule() {
        let fixed = |time: &str, days: Value| json!({ "type": "fixed_time", "timeOfDay": time, "weekdays": days });
        assert!(is_same_schedule(
            &fixed("9:05", json!([])),
            &fixed("09:05", json!([0, 1, 2, 3, 4, 5, 6]))
        ));
        assert!(!is_same_schedule(
            &fixed("09:05", json!([1])),
            &fixed("09:05", json!([2]))
        ));
        assert!(is_same_schedule(
            &json!({ "type": "once", "runAt": "2026-12-03T10:00:00+09:00" }),
            &json!({ "type": "once", "runAt": "2026-12-03T01:00:00.000Z" })
        ));
    }

    #[test]
    fn a_fixed_time_run_found_late_is_missed() {
        let due: Timestamp = "2026-12-03T01:00:00Z".parse().unwrap();
        let fixed = json!({ "type": "fixed_time", "timeOfDay": "10:00" });
        let interval = json!({ "type": "interval", "everyMs": 60_000 });
        let late = due.checked_add(11.minutes()).unwrap();
        assert!(is_missed_fixed_time_run(&fixed, due, late));
        assert!(!is_missed_fixed_time_run(
            &fixed,
            due,
            due.checked_add(5.minutes()).unwrap()
        ));
        assert!(!is_missed_fixed_time_run(&interval, due, late));
    }

    #[test]
    fn a_save_takes_only_real_times_with_offsets() {
        assert_eq!(
            decode_upsert(&json!({ "type": "once", "runAt": " 2026-12-03T10:00+09:00 " })),
            Some(json!({ "type": "once", "runAt": "2026-12-03T01:00:00.000Z" }))
        );
        for run_at in ["2026-02-30T10:00Z", "2026-12-03T10:00", "2026-12-03 10:00Z"] {
            assert_eq!(
                decode_upsert(&json!({ "type": "once", "runAt": run_at })),
                None
            );
        }
        assert_eq!(
            decode_upsert(&json!({ "type": "interval", "everyMs": 30_000 })),
            None
        );
        assert_eq!(
            decode_upsert(&json!({ "type": "fixed_time", "timeOfDay": "24:00" })),
            None
        );
    }
}
