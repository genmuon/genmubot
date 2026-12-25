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
    let b = text.as_bytes();
    let n = |from: usize, to: usize| text.get(from..to)?.parse::<i64>().ok();
    if b.len() < 20 || b[4] != b'-' || b[7] != b'-' || !matches!(b[10], b'T' | b't') {
        return None;
    }
    let mut rest = 19;
    if b[rest] == b'.' {
        rest += 1;
        while b.get(rest).is_some_and(u8::is_ascii_digit) {
            rest += 1;
        }
    }
    let offset = match b.get(rest)? {
        b'Z' | b'z' if rest + 1 == b.len() => 0,
        sign @ (b'+' | b'-') if rest + 6 == b.len() => {
            let minutes = n(rest + 1, rest + 3)? * 60 + n(rest + 4, rest + 6)?;
            if *sign == b'+' {
                minutes * 60
            } else {
                -minutes * 60
            }
        }
        _ => return None,
    };
    let at = days(n(0, 4)?, n(5, 7)?, n(8, 10)?) * 86_400
        + n(11, 13)? * 3600
        + n(14, 16)? * 60
        + n(17, 19)?;
    Some(at - offset)
}

/// Whole seconds in UTC, which is also how Go writes them in RFC3339Nano.
pub fn rfc3339(at: i64) -> String {
    let z = at.div_euclid(86_400) + 719_468;
    let secs = at.rem_euclid(86_400);
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        secs / 3600,
        secs / 60 % 60,
        secs % 60
    )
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
}
