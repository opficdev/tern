//! Times as upstream writes and reads them.

use jiff::Timestamp;

/// Upstream's `DateTime.formatIso`: UTC with milliseconds.
pub fn format_iso(time: Timestamp) -> String {
    time.strftime("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// `DateTime.make(text)` as milliseconds: an ISO 8601 time. Upstream also takes what
/// `new Date(text)` takes; tern sends ISO times only.
pub fn parse_millis(text: &str) -> Option<i64> {
    text.parse::<Timestamp>()
        .ok()
        .map(|time| time.as_millisecond())
}

/// A time as `toISOString` writes it.
pub fn iso(millis: i64) -> String {
    let time = Timestamp::from_millisecond(millis).unwrap_or(Timestamp::UNIX_EPOCH);
    format_iso(time)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_are_utc_with_milliseconds() {
        let time: Timestamp = "2026-12-02T01:02:03.4567Z".parse().unwrap();
        assert_eq!(format_iso(time), "2026-12-02T01:02:03.456Z");
    }
}
