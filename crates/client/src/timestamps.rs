//! Times as the conversation shows them.
//!
//! Ported from `formatDayAwareTimestamp` in
//! `upstream/apps/web/src/timestampFormat.ts`, in its en-US form.

use jiff::Timestamp;
use jiff::tz::TimeZone;

/// `at`, an ISO 8601 time, as the time of day when it is today in `zone`,
/// "yesterday at" that time, or the date and time before that. The year shows
/// only when it is not this year's. `None` when `at` does not parse.
pub fn day_aware(at: &str, now: Timestamp, zone: &TimeZone) -> Option<String> {
    let at = at
        .parse::<Timestamp>()
        .ok()?
        .to_zoned_datetime(zone.clone());
    let now = now.to_zoned_datetime(zone.clone());
    let time = at.strftime("%-I:%M %p").to_string();
    let days = (now.date() - at.date()).get_days();
    Some(if days <= 0 {
        time
    } else if days == 1 {
        format!("yesterday at {time}")
    } else if at.year() == now.year() {
        format!("{}/{} {time}", at.month(), at.day())
    } else {
        format!("{}/{}/{} {time}", at.month(), at.day(), at.year())
    })
}

/// [`day_aware`] for now, in the system's time zone.
pub fn day_aware_now(at: &str) -> Option<String> {
    day_aware(at, Timestamp::now(), &TimeZone::system())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(at: &str, now: &str) -> Option<String> {
        let zone = TimeZone::get("Asia/Seoul").unwrap();
        day_aware(at, now.parse().unwrap(), &zone)
    }

    #[test]
    fn today_shows_the_time_in_the_local_zone() {
        // 23:30 UTC on the 29th is 08:30 on the 30th in Seoul.
        assert_eq!(
            shown("2026-11-29T23:30:00Z", "2026-11-30T03:00:00Z"),
            Some("8:30 AM".into())
        );
    }

    #[test]
    fn the_day_before_is_yesterday() {
        assert_eq!(
            shown("2026-11-29T05:04:00Z", "2026-11-30T03:00:00Z"),
            Some("yesterday at 2:04 PM".into())
        );
    }

    #[test]
    fn older_days_show_the_date_and_other_years_the_year() {
        assert_eq!(
            shown("2026-11-20T05:04:00Z", "2026-11-30T03:00:00Z"),
            Some("11/20 2:04 PM".into())
        );
        assert_eq!(
            shown("2025-12-31T05:04:00Z", "2026-11-30T03:00:00Z"),
            Some("12/31/2025 2:04 PM".into())
        );
    }

    #[test]
    fn an_unreadable_time_shows_nothing() {
        assert_eq!(shown("soon", "2026-11-30T03:00:00Z"), None);
    }
}
