use serde_json::{Value, json};

use super::*;

fn zone(name: &str) -> TimeZone {
    TimeZone::get(name).unwrap()
}

fn at(iso: &str) -> Timestamp {
    iso.parse().unwrap()
}

fn fixed(time: &str, weekdays: Option<Vec<u8>>) -> Schedule {
    Schedule::FixedTime {
        time_of_day: time.into(),
        weekdays,
    }
}

fn seoul_words(schedule: &Schedule, locale: Locale) -> String {
    let seoul = zone("Asia/Seoul");
    describe(
        schedule,
        Some(&seoul),
        &seoul,
        at("2026-12-01T00:00:00Z"),
        locale,
    )
}

#[test]
fn a_time_of_day_reads_as_its_days_and_time() {
    let weekdays = fixed("09:00", Some(vec![5, 1, 2, 3, 4]));
    assert_eq!(
        seoul_words(&weekdays, Locale::English),
        "Weekdays at 9:00 AM"
    );
    assert_eq!(seoul_words(&weekdays, Locale::Korean), "평일 오전 9시");

    let daily = fixed("9:05", None);
    assert_eq!(seoul_words(&daily, Locale::English), "Daily at 9:05 AM");
    assert_eq!(seoul_words(&daily, Locale::Korean), "매일 오전 9시 5분");

    // All seven days is every day.
    let all = fixed("18:30", Some((0..7).collect()));
    assert_eq!(seoul_words(&all, Locale::Korean), "매일 오후 6시 30분");

    let weekend = fixed("00:00", Some(vec![6, 0]));
    assert_eq!(
        seoul_words(&weekend, Locale::English),
        "Weekends at 12:00 AM"
    );
    assert_eq!(seoul_words(&weekend, Locale::Korean), "주말 오전 12시");
}

#[test]
fn other_days_list_from_monday() {
    let days = fixed("14:00", Some(vec![0, 3, 1]));
    assert_eq!(
        seoul_words(&days, Locale::English),
        "Mon, Wed, Sun at 2:00 PM"
    );
    assert_eq!(seoul_words(&days, Locale::Korean), "월, 수, 일 오후 2시");
}

#[test]
fn intervals_read_in_the_largest_whole_unit() {
    let every = |ms| Schedule::Interval { every_ms: ms };
    assert_eq!(
        seoul_words(&every(3_600_000), Locale::English),
        "Every hour"
    );
    assert_eq!(seoul_words(&every(3_600_000), Locale::Korean), "매시간");
    assert_eq!(seoul_words(&every(7_200_000), Locale::Korean), "2시간마다");
    assert_eq!(
        seoul_words(&every(900_000), Locale::English),
        "Every 15 minutes"
    );
    assert_eq!(seoul_words(&every(900_000), Locale::Korean), "15분마다");
    assert_eq!(seoul_words(&every(60_000), Locale::Korean), "매분");
    // 90 minutes is not a whole number of hours.
    assert_eq!(seoul_words(&every(5_400_000), Locale::Korean), "90분마다");
    // An old interval under a minute.
    assert_eq!(
        seoul_words(&every(30_000), Locale::English),
        "Every 30 seconds"
    );
}

#[test]
fn one_time_shows_in_the_users_zone_with_the_year_only_when_another() {
    let once = |iso: &str| Schedule::Once { run_at: iso.into() };
    // 05:00 UTC is 14:00 in Seoul.
    assert_eq!(
        seoul_words(&once("2026-12-03T05:00:00Z"), Locale::Korean),
        "12월 3일 오후 2시 한 번"
    );
    assert_eq!(
        seoul_words(&once("2026-12-03T05:00:00Z"), Locale::English),
        "Once on Dec 3 at 2:00 PM"
    );
    assert_eq!(
        seoul_words(&once("2027-01-05T00:30:00Z"), Locale::Korean),
        "2027년 1월 5일 오전 9시 30분 한 번"
    );
    assert_eq!(
        seoul_words(&once("2027-01-05T00:30:00Z"), Locale::English),
        "Once on Jan 5, 2027 at 9:30 AM"
    );
}

#[test]
fn the_servers_zone_is_named_only_when_the_user_is_elsewhere() {
    let schedule = fixed("09:00", Some(WEEKDAYS.to_vec()));
    let server = zone("America/Los_Angeles");
    let words = |local: &TimeZone, locale| {
        describe(
            &schedule,
            Some(&server),
            local,
            at("2026-12-01T00:00:00Z"),
            locale,
        )
    };
    assert_eq!(
        words(&zone("Asia/Seoul"), Locale::English),
        "Weekdays at 9:00 AM PST"
    );
    assert_eq!(
        words(&zone("Asia/Seoul"), Locale::Korean),
        "평일 오전 9시 (PST)"
    );
    assert_eq!(
        words(&zone("America/Los_Angeles"), Locale::English),
        "Weekdays at 9:00 AM"
    );
}

#[test]
fn a_fixed_time_runs_next_on_its_days_in_the_servers_zone() {
    let seoul = zone("Asia/Seoul");
    // Friday 2026-12-04 at 10:00 in Seoul: today's 9:00 has passed, and the
    // weekend is skipped.
    let runs = next_runs(
        &fixed("09:00", Some(WEEKDAYS.to_vec())),
        &seoul,
        at("2026-12-04T01:00:00Z"),
        2,
    );
    let shown: Vec<String> = runs.iter().map(|run| run.timestamp().to_string()).collect();
    assert_eq!(shown, ["2026-12-07T00:00:00Z", "2026-12-08T00:00:00Z"]);

    // Before 9:00 it runs today.
    let runs = next_runs(&fixed("09:00", None), &seoul, at("2026-12-03T23:59:00Z"), 1);
    assert_eq!(runs[0].timestamp(), at("2026-12-04T00:00:00Z"));

    // The same schedule on a server in New York runs at 9:00 there.
    let runs = next_runs(
        &fixed("09:00", None),
        &zone("America/New_York"),
        at("2026-12-04T01:00:00Z"),
        1,
    );
    assert_eq!(runs[0].timestamp(), at("2026-12-04T14:00:00Z"));
}

#[test]
fn a_time_skipped_by_daylight_saving_runs_after_the_gap() {
    // New York skips 2:00 to 3:00 on 2026-03-08, so 2:30 runs at 3:30 EDT.
    let runs = next_runs(
        &fixed("02:30", None),
        &zone("America/New_York"),
        at("2026-03-07T12:00:00Z"),
        2,
    );
    let shown: Vec<String> = runs.iter().map(|run| run.timestamp().to_string()).collect();
    assert_eq!(shown, ["2026-03-08T07:30:00Z", "2026-03-09T06:30:00Z"]);
}

#[test]
fn a_time_that_repeats_runs_once_the_first_time() {
    // New York repeats 1:00 to 2:00 on 2026-11-01.
    let runs = next_runs(
        &fixed("01:30", None),
        &zone("America/New_York"),
        at("2026-10-31T12:00:00Z"),
        3,
    );
    let shown: Vec<String> = runs.iter().map(|run| run.timestamp().to_string()).collect();
    assert_eq!(
        shown,
        [
            // EDT, not the second 1:30 an hour later in EST.
            "2026-11-01T05:30:00Z",
            "2026-11-02T06:30:00Z",
            "2026-11-03T06:30:00Z",
        ]
    );
}

#[test]
fn an_interval_counts_elapsed_time_across_daylight_saving() {
    let runs = next_runs(
        &Schedule::Interval {
            every_ms: 24 * 3_600_000,
        },
        &zone("America/New_York"),
        at("2026-03-07T14:00:00Z"),
        2,
    );
    // 9:00 EST, then 10:00 EDT: a day of hours, not of clock time.
    let clock: Vec<String> = runs
        .iter()
        .map(|run| run.strftime("%H:%M %Z").to_string())
        .collect();
    assert_eq!(clock, ["10:00 EDT", "10:00 EDT"]);
    assert_eq!(runs[0].timestamp(), at("2026-03-08T14:00:00Z"));
}

#[test]
fn an_interval_under_a_minute_runs_each_minute_as_the_server_does() {
    let runs = next_runs(
        &Schedule::Interval { every_ms: 30_000 },
        &TimeZone::UTC,
        at("2026-12-01T00:00:00Z"),
        1,
    );
    assert_eq!(runs[0].timestamp(), at("2026-12-01T00:01:00Z"));
}

#[test]
fn one_time_runs_only_while_it_is_ahead() {
    let once = Schedule::Once {
        run_at: "2026-12-03T05:00:00+00:00".into(),
    };
    assert_eq!(
        next_runs(&once, &TimeZone::UTC, at("2026-12-01T00:00:00Z"), 3).len(),
        1
    );
    assert!(next_runs(&once, &TimeZone::UTC, at("2026-12-03T05:00:00Z"), 3).is_empty());
    assert!(
        next_runs(
            &Schedule::Webhook,
            &TimeZone::UTC,
            at("2026-12-01T00:00:00Z"),
            3
        )
        .is_empty()
    );
}

#[test]
fn time_of_day_takes_a_24_hour_clock() {
    assert_eq!(parse_time_of_day("9:05"), Some(civil::time(9, 5, 0, 0)));
    assert_eq!(
        parse_time_of_day(" 23:59 "),
        Some(civil::time(23, 59, 0, 0))
    );
    for bad in ["24:00", "9", "9:5", "12:60", "123:00", "ab:cd", ""] {
        assert_eq!(parse_time_of_day(bad), None, "{bad}");
    }
}

fn draft(kind: Kind) -> Draft {
    let mut draft = Draft::new(at("2026-12-01T00:00:00Z"), &zone("Asia/Seoul"));
    draft.kind = kind;
    draft
}

#[test]
fn the_form_makes_a_fixed_time_schedule() {
    let seoul = zone("Asia/Seoul");
    let now = at("2026-12-01T00:00:00Z");
    let mut form = draft(Kind::Fixed);
    form.time = "9:30".into();
    assert_eq!(
        form.schedule(now, &seoul),
        Ok(fixed("09:30", Some(WEEKDAYS.to_vec())))
    );
    // Every day, or none picked, sends no days.
    form.weekdays = (0..7).collect();
    assert_eq!(form.schedule(now, &seoul), Ok(fixed("09:30", None)));
    form.weekdays.clear();
    assert_eq!(form.schedule(now, &seoul), Ok(fixed("09:30", None)));
    form.time = "25:00".into();
    assert_eq!(form.schedule(now, &seoul), Err(ScheduleError::Time));
}

#[test]
fn the_form_makes_an_interval_of_whole_minutes_or_hours() {
    let seoul = zone("Asia/Seoul");
    let now = at("2026-12-01T00:00:00Z");
    let mut form = draft(Kind::Interval);
    form.every = "2".into();
    form.unit = Unit::Hours;
    assert_eq!(
        form.schedule(now, &seoul),
        Ok(Schedule::Interval {
            every_ms: 7_200_000
        })
    );
    for bad in ["0", "-5", "1.5", "soon", ""] {
        form.every = bad.into();
        assert_eq!(
            form.schedule(now, &seoul),
            Err(ScheduleError::Interval),
            "{bad}"
        );
    }
}

#[test]
fn the_form_makes_a_one_time_run_in_the_users_zone() {
    let seoul = zone("Asia/Seoul");
    let now = at("2026-12-01T00:00:00Z");
    let mut form = draft(Kind::Once);
    form.date = "2026-12-03".into();
    form.date_time = "14:00".into();
    assert_eq!(
        form.schedule(now, &seoul),
        Ok(Schedule::Once {
            run_at: "2026-12-03T05:00:00Z".into()
        })
    );
    form.date = "2026-11-30".into();
    assert_eq!(form.schedule(now, &seoul), Err(ScheduleError::Past));
    form.date = "2026-02-30".into();
    assert_eq!(form.schedule(now, &seoul), Err(ScheduleError::Date));
    form.date = "12/03".into();
    assert_eq!(form.schedule(now, &seoul), Err(ScheduleError::Date));
}

#[test]
fn a_one_time_run_cannot_be_at_a_skipped_time() {
    let new_york = zone("America/New_York");
    let mut form = draft(Kind::Once);
    form.date = "2026-03-08".into();
    form.date_time = "02:30".into();
    assert_eq!(
        form.schedule(at("2026-03-01T00:00:00Z"), &new_york),
        Err(ScheduleError::SkippedTime)
    );
}

#[test]
fn a_saved_run_in_a_repeated_hour_keeps_its_offset() {
    let new_york = zone("America/New_York");
    let now = at("2026-10-01T00:00:00Z");
    // The second 1:30 on 2026-11-01, in EST.
    let saved = Schedule::Once {
        run_at: "2026-11-01T06:30:00Z".into(),
    };
    let form = Draft::from_schedule(&saved, &new_york);
    assert_eq!(
        (form.date.as_str(), form.date_time.as_str()),
        ("2026-11-01", "01:30")
    );
    assert_eq!(form.schedule(now, &new_york), Ok(saved));

    // A new run at that time takes the first.
    let mut new = draft(Kind::Once);
    new.date = "2026-11-01".into();
    new.date_time = "01:30".into();
    assert_eq!(
        new.schedule(now, &new_york),
        Ok(Schedule::Once {
            run_at: "2026-11-01T05:30:00Z".into()
        })
    );
}

#[test]
fn a_new_form_runs_on_weekday_mornings_and_offers_the_next_hour_once() {
    let form = Draft::new(at("2026-12-01T00:20:00Z"), &zone("Asia/Seoul"));
    assert_eq!(form.kind, Kind::Fixed);
    assert_eq!(form.time, "09:00");
    assert_eq!(form.weekdays, WEEKDAYS.into_iter().collect());
    assert_eq!(
        (form.date.as_str(), form.date_time.as_str()),
        ("2026-12-01", "10:00")
    );
}

#[test]
fn a_preset_fills_the_form_and_keeps_the_rest() {
    let seoul = zone("Asia/Seoul");
    let mut form = draft(Kind::Once);
    form.date = "2026-12-24".into();
    form.apply(Preset::Hourly, &seoul);
    assert_eq!(
        (form.kind, form.every.as_str(), form.unit),
        (Kind::Interval, "1", Unit::Hours)
    );
    form.apply(Preset::MondayMorning, &seoul);
    assert_eq!(form.kind, Kind::Fixed);
    assert_eq!(form.weekdays, [1].into_iter().collect());
    assert_eq!(form.date, "2026-12-24");
}

#[test]
fn a_saved_schedule_opens_in_the_form_as_it_was() {
    let seoul = zone("Asia/Seoul");
    let now = at("2026-12-01T00:00:00Z");
    for schedule in [
        fixed("09:00", Some(vec![1, 3])),
        fixed("18:30", None),
        Schedule::Interval { every_ms: 900_000 },
        Schedule::Interval {
            every_ms: 10_800_000,
        },
    ] {
        let form = Draft::from_schedule(&schedule, &seoul);
        assert_eq!(form.schedule(now, &seoul), Ok(schedule));
    }
    // An unpadded hour opens padded.
    assert_eq!(
        Draft::from_schedule(&fixed("9:05", None), &seoul).time,
        "09:05"
    );
}

#[test]
fn the_time_until_a_run_rounds_as_upstream() {
    let now = at("2026-12-01T00:00:00Z");
    let until = |iso: &str, locale| time_until(at(iso), now, locale);
    assert_eq!(
        until("2026-12-01T00:00:30Z", Locale::English).as_deref(),
        Some("in under a minute")
    );
    assert_eq!(
        until("2026-12-01T00:05:00Z", Locale::English).as_deref(),
        Some("in 5m")
    );
    assert_eq!(
        until("2026-12-01T00:05:00Z", Locale::Korean).as_deref(),
        Some("5분 후")
    );
    assert_eq!(
        until("2026-12-01T03:10:00Z", Locale::English).as_deref(),
        Some("in 3h")
    );
    assert_eq!(
        until("2026-12-03T01:00:00Z", Locale::Korean).as_deref(),
        Some("2일 후")
    );
    assert_eq!(until("2026-11-30T23:00:00Z", Locale::English), None);
}

fn task(id: &str, extra: Value) -> ScheduledTask {
    let mut value = json!({
        "id": id, "title": "Nightly", "prompt": "Check", "enabled": true,
        "schedule": {"type": "interval", "everyMs": 3_600_000},
        "projectId": "p", "threadId": null,
        "workspaceStrategy": {"type": "root"},
        "modelSelection": {"instanceId": "replay", "model": "replay"},
        "runtimeMode": "full-access", "interactionMode": "default",
        "createdBy": "user", "creationSource": "web",
        "createdAt": "2026-11-01T00:00:00.000Z", "updatedAt": "2026-11-01T00:00:00.000Z",
        "nextRunAt": null, "lastRunAt": null, "lastRunStatus": "never",
        "lastRunError": null, "runCount": 0,
    });
    value
        .as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(value).unwrap()
}

#[test]
fn the_list_shows_the_newest_first_whatever_the_servers_order() {
    let tasks = [
        task("b", json!({"createdAt": "2026-11-01T00:00:00Z"})),
        task("c", json!({"createdAt": "2026-11-20T00:00:00Z"})),
        task("a", json!({"createdAt": "2026-11-01T00:00:00Z"})),
    ];
    let order: Vec<&str> = sorted(&tasks).iter().map(|task| task.id.as_str()).collect();
    assert_eq!(order, ["c", "a", "b"]);
}

fn thread(id: &str, project: &str, title: &str, created: &str) -> ThreadShell {
    serde_json::from_value(json!({
        "id": id, "projectId": project, "title": title,
        "modelSelection": {"instanceId": "replay", "model": "replay"},
        "runtimeMode": "full-access", "interactionMode": "default",
        "lineage": {"relationshipToParent": null}, "status": "idle",
        "pendingRuntimeRequest": null, "latestVisibleMessage": null,
        "createdAt": created, "updatedAt": created,
        "archivedAt": null, "deletedAt": null,
    }))
    .unwrap()
}

#[test]
fn the_latest_run_is_the_bound_thread_or_the_newest_with_the_tasks_title() {
    let threads = [
        thread("old-run", "p", "Nightly", "2026-11-02T00:00:00Z"),
        thread("new-run", "p", "Nightly", "2026-11-03T00:00:00Z"),
        thread("other-project", "q", "Nightly", "2026-11-04T00:00:00Z"),
        thread("renamed", "p", "Something else", "2026-11-05T00:00:00Z"),
        thread("before-the-task", "p", "Nightly", "2026-10-01T00:00:00Z"),
    ];
    let ran = task("t", json!({"lastRunAt": "2026-11-03T00:00:00Z"}));
    assert_eq!(
        latest_run_thread(&ran, &threads).map(ThreadId::as_str),
        Some("new-run")
    );

    // A task that never ran has no run thread, even if one shares its title.
    let never = task("t", json!({}));
    assert_eq!(latest_run_thread(&never, &threads), None);

    let only_older = task("t", json!({"lastRunAt": "2026-11-03T00:00:00Z"}));
    assert_eq!(latest_run_thread(&only_older, &threads[4..]), None);

    let bound = task(
        "t",
        json!({"threadId": "bound", "threadMode": "continue", "lastRunAt": "2026-11-03T00:00:00Z"}),
    );
    assert_eq!(
        latest_run_thread(&bound, &threads).map(ThreadId::as_str),
        Some("bound")
    );
}
