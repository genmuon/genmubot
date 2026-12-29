/// Days from 1970 to a civil date.
pub(crate) fn days(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// Seconds since 1970 from an RFC 3339 time; the fraction is dropped.
pub fn unix(text: &str) -> Option<i64> {
    Some(chrono::DateTime::parse_from_rfc3339(text).ok()?.timestamp())
}

/// Whole seconds in UTC, which is also how Go writes them in RFC3339Nano.
pub fn rfc3339(at: i64) -> String {
    chrono::DateTime::from_timestamp(at, 0)
        .unwrap_or_default()
        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
}

/// Current Unix timestamp in whole seconds.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn now_matches_rfc3339_round_trip() {
        let ts = now();
        assert!(ts > 1_700_000_000);
        assert_eq!(unix(&rfc3339(ts)), Some(ts));
        assert!((crate::time_util::now() - ts).abs() <= 1);
    }

    #[test]
    fn a_time_loses_its_fraction_and_its_offset() {
        let noon = "2024-02-29T12:00:00Z";
        assert_eq!(rfc3339(1_709_208_000), noon);
        for text in [
            noon,
            "2024-02-29T12:00:00.987654321Z",
            "2024-02-29T21:00:00+09:00",
        ] {
            assert_eq!(unix(text), Some(1_709_208_000), "{text}");
        }
        assert_eq!(unix("2024-02-29 12:00:00"), None);
    }
}
