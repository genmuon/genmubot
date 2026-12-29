//! How Excel shows a number under a format code, and the colours it names.
// Known limit: the common codes only (decimals, thousands, %, scientific, dates and times, quoted
// text, a negative section); fractions and conditional sections like [>100] show as General, a date
// under conditions as it is typed, and an era's years as the calendar's.

/// The format a built-in id stands for.
pub(crate) fn builtin(id: u32) -> Option<&'static str> {
    Some(match id {
        0 => "General",
        1 => "0",
        2 => "0.00",
        3 => "#,##0",
        4 => "#,##0.00",
        9 => "0%",
        10 => "0.00%",
        11 => "0.00E+00",
        12 | 13 => "General",
        14 => "yyyy/m/d",
        15 => "d-mmm-yy",
        16 => "d-mmm",
        17 => "mmm-yy",
        18 => "h:mm AM/PM",
        19 => "h:mm:ss AM/PM",
        20 => "h:mm",
        21 => "h:mm:ss",
        22 => "yyyy/m/d h:mm",
        37 => "#,##0 ;(#,##0)",
        38 => "#,##0 ;[Red](#,##0)",
        39 => "#,##0.00;(#,##0.00)",
        40 => "#,##0.00;[Red](#,##0.00)",
        45 => "mm:ss",
        46 => "[h]:mm:ss",
        47 => "mm:ss.0",
        48 => "##0.0E+0",
        49 => "@",
        // East Asian dates Excel writes for Japanese and Chinese systems.
        27..=31 | 50..=58 => "yyyy/m/d",
        _ => return None,
    })
}

/// The code without quoted text, escapes and [colour] or [$-411] brackets. Of a count such as `[h]`
/// its `[` stays.
pub(super) fn bare(code: &str) -> String {
    let mut out = String::new();
    let mut chars = code.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                for c in chars.by_ref() {
                    if c == '"' {
                        break;
                    }
                }
            }
            '\\' | '_' | '*' => {
                chars.next();
            }
            '[' => {
                let inside: String = chars.by_ref().take_while(|&c| c != ']').collect();
                if elapsed(&inside).is_some() {
                    out.push('[');
                }
            }
            c => out.push(c),
        }
    }
    out
}

/// The seconds in what `[h]`, `[mm]` or `[s]` counts, whatever was in its brackets.
fn elapsed(inside: &str) -> Option<i64> {
    match inside.to_lowercase().as_str() {
        "h" | "hh" => Some(3600),
        "m" | "mm" => Some(60),
        "s" | "ss" => Some(1),
        _ => None,
    }
}

pub(super) fn is_date(code: &str) -> bool {
    let bare = bare(code.split(';').next().unwrap_or_default()).to_lowercase();
    bare.contains(['y', 'd', 'h', 's'])
        || bare.contains("aaa")
        || bare.contains("gg")
        || (bare.contains('m') && !bare.contains('0') && !bare.contains('#'))
}

/// A cell's value as text Excel would show it with this code.
pub fn show(value: f64, code: &str) -> String {
    if !value.is_finite() {
        return "#NUM!".into();
    }
    let conditional = ["[<", "[>", "[="].iter().any(|start| code.contains(start));
    let sections: Vec<&str> = code.split(';').collect();
    let (code, negative) = if value < 0.0 && sections.len() > 1 {
        (sections[1], true)
    } else if value == 0.0 && sections.len() > 2 {
        (sections[2], false)
    } else {
        (sections[0], false)
    };
    if code.eq_ignore_ascii_case("general") || code.is_empty() {
        return general(value);
    }
    if code == "@" {
        return general(value);
    }
    // `[h]` alone is no date, and edits as its number, but shows a count of hours.
    if is_date(code) || bare(code).contains('[') {
        return if conditional {
            editable(value, code)
        } else {
            date(value, code)
        };
    }
    // A slash with a unit after it, as in 0" km"/"h", makes no fraction.
    let fraction = bare(code).split_once('/').is_some_and(|(_, below)| {
        below
            .trim_start()
            .starts_with(|c: char| c.is_ascii_digit() || matches!(c, '#' | '?'))
    });
    if conditional || fraction {
        return general(value);
    }
    let shown = number(if negative { -value } else { value }, code);
    shown.unwrap_or_else(|| general(value))
}

/// Excel's General: up to eleven significant digits, no trailing zeros.
pub fn general(value: f64) -> String {
    if value == 0.0 {
        return "0".into();
    }
    let magnitude = value.abs().log10().floor() as i32;
    if !(-10..11).contains(&magnitude) {
        let text = format!("{value:.5E}");
        let (mantissa, exponent) = text.split_once('E').unwrap_or((&text, "0"));
        let mantissa = mantissa.trim_end_matches('0').trim_end_matches('.');
        let exponent: i32 = exponent.parse().unwrap_or(0);
        return format!(
            "{mantissa}E{}{:02}",
            if exponent < 0 { '-' } else { '+' },
            exponent.abs()
        );
    }
    let decimals = (10 - magnitude).clamp(0, 10) as usize;
    let text = format!("{:.decimals$}", rounded(value, decimals));
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    }
}

/// Halves away from zero, as Excel rounds; `format!` rounds them to even.
fn rounded(value: f64, decimals: usize) -> f64 {
    let scale = 10f64.powi(decimals as i32);
    // Of the digits Excel goes by: 1.005 is a half there and not in binary.
    let scaled = super::formula::fifteen(value * scale);
    if scaled.is_finite() && scaled.abs() < 1e15 {
        scaled.round() / scale
    } else {
        value
    }
}

fn grouped(digits: &str) -> String {
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A code made of 0 # , . % E and literal text around them.
fn number(value: f64, code: &str) -> Option<String> {
    // Goes before the literal text in front of the number.
    let minus = if value < 0.0 { "-" } else { "" };
    let mut prefix = String::new();
    let mut suffix = String::new();
    let mut pattern = String::new();
    let mut chars = code.chars().peekable();
    let mut in_pattern = false;
    let mut after = false;
    while let Some(c) = chars.next() {
        let literal = match c {
            '0' | '#' | '?' | ',' | '.' | 'E' | 'e' | '+' | '-'
                if !after && (in_pattern || matches!(c, '0' | '#' | '?' | '.')) =>
            {
                in_pattern = true;
                pattern.push(c);
                continue;
            }
            '%' => {
                if in_pattern {
                    after = true;
                }
                Some("%".to_owned())
            }
            '"' => {
                let mut text = String::new();
                for c in chars.by_ref() {
                    if c == '"' {
                        break;
                    }
                    text.push(c);
                }
                Some(text)
            }
            '\\' => chars.next().map(String::from),
            '_' => {
                chars.next();
                Some(" ".into())
            }
            '*' => {
                chars.next();
                None
            }
            '[' => {
                let mut inside = String::new();
                for c in chars.by_ref() {
                    if c == ']' {
                        break;
                    }
                    inside.push(c);
                }
                // [$¥-411] is a currency sign; [Red] and [>100] say nothing to show.
                inside
                    .strip_prefix('$')
                    .map(|sign| sign.split('-').next().unwrap_or_default().to_owned())
            }
            'G' | 'g'
                if chars
                    .clone()
                    .take(6)
                    .collect::<String>()
                    .eq_ignore_ascii_case("eneral") =>
            {
                chars.nth(5);
                prefix.insert_str(0, minus);
                Some(general(value.abs()))
            }
            c => Some(c.to_string()),
        };
        if let Some(text) = literal {
            if in_pattern {
                after = true;
            }
            if after {
                suffix.push_str(&text);
            } else {
                prefix.push_str(&text);
            }
        }
    }
    if pattern.is_empty() {
        return Some(format!("{prefix}{suffix}"));
    }
    let percent = code.contains('%') && !code.contains("\"%\"");
    let value = if percent { value * 100.0 } else { value };
    let upper = pattern.to_uppercase();
    if let Some(at) = upper.find('E') {
        let decimals = pattern[..at].split('.').nth(1).map_or(0, |d| d.len());
        let text = format!("{:.decimals$E}", value.abs());
        let (mantissa, exponent) = text.split_once('E')?;
        let exponent: i32 = exponent.parse().ok()?;
        return Some(format!(
            "{minus}{prefix}{mantissa}E{}{:02}{suffix}",
            if exponent < 0 { '-' } else { '+' },
            exponent.abs()
        ));
    }
    // Trailing commas scale by thousands.
    let mut scale = 0;
    let mut body = pattern.as_str();
    while let Some(rest) = body.strip_suffix(',') {
        scale += 1;
        body = rest;
    }
    let value = value / 1000f64.powi(scale);
    let (whole, fraction) = body.split_once('.').unwrap_or((body, ""));
    let decimals = fraction
        .chars()
        .filter(|c| matches!(c, '0' | '#' | '?'))
        .count();
    let required = fraction.chars().filter(|&c| c == '0').count();
    let text = format!("{:.decimals$}", rounded(value.abs(), decimals));
    let (int, mut frac) = text
        .split_once('.')
        .map_or((text.as_str(), String::new()), |(a, b)| (a, b.to_owned()));
    while frac.len() > required && frac.ends_with('0') {
        frac.pop();
    }
    let min_int = whole.chars().filter(|&c| c == '0').count();
    let mut int = int.trim_start_matches('0').to_owned();
    while int.len() < min_int {
        int.insert(0, '0');
    }
    if whole.contains(',') {
        int = grouped(&int);
    }
    let mut out = format!("{minus}{prefix}{int}");
    if !frac.is_empty() {
        out.push('.');
        out.push_str(&frac);
    } else if body.ends_with('.') {
        out.push('.');
    }
    out.push_str(&suffix);
    Some(out)
}

/// A serial as the date and time Excel shows: its 1900 begins with a day 0 and has a 29 February.
pub fn civil(serial: f64) -> (i64, u32, u32, u32, u32, u32) {
    let mut days = serial.floor() as i64;
    let mut seconds = ((serial - serial.floor()) * 86400.0).round() as i64;
    if seconds >= 86400 {
        days += 1;
        seconds -= 86400;
    }
    // From 1970-01-01, then Howard Hinnant's days-to-civil. The days before that 29 February are
    // one off the calendar's.
    let z = days + i64::from(days < 60) - 25569 + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    let (year, month, day) = match days {
        0 => (1900, 1, 0),
        60 => (1900, 2, 29),
        _ => (year, month, day),
    };
    (
        year,
        month,
        day,
        (seconds / 3600) as u32,
        (seconds / 60 % 60) as u32,
        (seconds % 60) as u32,
    )
}

/// A workbook on the 1904 date system (`date1904`) counts its days from 1904-01-01, which is
/// day 1462 of the 1900 system the rest of this module counts in.
pub const DAYS_1904: f64 = 1462.0;

/// A date cell as someone types it back, whatever it shows: `2023/3/15`, `2023/3/15 18:00`, or
/// `18:00` for a time of day alone. [`typed`] reads it. A time is said even when the format leaves
/// it out, or typing the cell again would lose it.
pub fn editable(value: f64, code: &str) -> String {
    let lower = bare(code).to_lowercase();
    let time = lower.contains('h') || lower.contains('s') || value.fract() != 0.0;
    let (year, month, day, hour, minute, second) = civil(value);
    let clock = if second > 0 {
        format!("{hour}:{minute:02}:{second:02}")
    } else {
        format!("{hour}:{minute:02}")
    };
    match (time, value.abs() < 1.0) {
        (true, true) => clock,
        (true, false) => format!("{year}/{month}/{day} {clock}"),
        (false, _) => format!("{year}/{month}/{day}"),
    }
}

/// A date or time typed into a date cell, as a serial in the 1900 system: `2026/11/24`,
/// `2026-11-24`, the same date written with CJK year, month and day marks, any of them with a
/// time after (`18:00`, `18:00:30`), or a time alone.
pub fn typed(value: &str) -> Option<f64> {
    let value = value.trim();
    let (date, clock) = match value.split_once(char::is_whitespace) {
        Some((date, clock)) => (Some(date), Some(clock.trim())),
        None if value.contains(':') => (None, Some(value)),
        None => (Some(value), None),
    };
    let mut serial = 0.0;
    if let Some(date) = date {
        let date = date.replace(['年', '月'], "/").replace('日', "");
        let mut parts = date.split(['/', '-', '.']);
        let year: i64 = parts.next()?.parse().ok()?;
        let month: u32 = parts.next()?.parse().ok()?;
        let day: u32 = parts.next()?.parse().ok()?;
        if parts.next().is_some() || !(1900..=9999).contains(&year) {
            return None;
        }
        serial = self::serial(year, month, day);
        // 31 June would count on into July.
        let (y, m, d, ..) = civil(serial);
        if (y, m, d) != (year, month, day) {
            return None;
        }
    }
    if let Some(clock) = clock {
        let mut parts = clock.split(':');
        let hour: u32 = parts.next()?.parse().ok()?;
        let minute: u32 = parts.next()?.parse().ok()?;
        let second: u32 = parts.next().map_or(Some(0), |s| s.parse().ok())?;
        if parts.next().is_some() || hour > 23 || minute > 59 || second > 59 {
            return None;
        }
        serial += f64::from(hour * 3600 + minute * 60 + second) / 86400.0;
    }
    Some(serial)
}

/// The serial of a calendar date: the inverse of [`civil`] for whole days.
pub fn serial(year: i64, month: u32, day: u32) -> f64 {
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (i64::from(month) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468 + 25569;
    (days - i64::from((year, month) < (1900, 3))) as f64
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];

fn date(value: f64, code: &str) -> String {
    let (year, month, day, hour, minute, second) = civil(value);
    let weekday = ((value.floor() as i64 + 6).rem_euclid(7)) as usize;
    let lower = bare(code).to_lowercase();
    let twelve = lower.contains("am/pm") || lower.contains("a/p");
    let mut out = String::new();
    let chars: Vec<char> = code.chars().collect();
    let mut i = 0;
    // An m right after an h, or right before an s, is minutes.
    let mut last_was_hour = false;
    while i < chars.len() {
        let c = chars[i];
        let run = chars[i..]
            .iter()
            .take_while(|&&x| x.eq_ignore_ascii_case(&c))
            .count();
        match c.to_ascii_lowercase() {
            'g' => {}
            letter @ ('y' | 'e') => {
                out.push_str(&if letter == 'y' && run <= 2 {
                    format!("{:02}", year % 100)
                } else {
                    year.to_string()
                });
                last_was_hour = false;
            }
            'm' => {
                let ahead: String = chars[i + run..]
                    .iter()
                    .filter(|c| c.is_alphabetic())
                    .take(1)
                    .collect();
                if run <= 2 && (last_was_hour || ahead.eq_ignore_ascii_case("s")) {
                    out.push_str(&if run == 2 {
                        format!("{minute:02}")
                    } else {
                        minute.to_string()
                    });
                } else {
                    let name = MONTHS[(month as usize).saturating_sub(1).min(11)];
                    out.push_str(&match run {
                        1 => month.to_string(),
                        2 => format!("{month:02}"),
                        3 => name[..3].to_owned(),
                        5 => name[..1].to_owned(),
                        _ => name.to_owned(),
                    });
                }
                last_was_hour = false;
            }
            // `aaa` is the weekday in East Asian Excel.
            letter @ ('d' | 'a') if letter == 'd' || run >= 3 => {
                out.push_str(&match run {
                    1 => day.to_string(),
                    2 => format!("{day:02}"),
                    3 => DAYS[weekday][..3].to_owned(),
                    _ => DAYS[weekday].to_owned(),
                });
                last_was_hour = false;
            }
            'h' => {
                let hour = if twelve { (hour + 11) % 12 + 1 } else { hour };
                out.push_str(&if run >= 2 {
                    format!("{hour:02}")
                } else {
                    hour.to_string()
                });
                last_was_hour = true;
            }
            's' => {
                out.push_str(&if run >= 2 {
                    format!("{second:02}")
                } else {
                    second.to_string()
                });
                last_was_hour = false;
            }
            'a' if code[code.char_indices().nth(i).map_or(0, |(b, _)| b)..]
                .to_lowercase()
                .starts_with("am/pm") =>
            {
                out.push_str(if hour < 12 { "AM" } else { "PM" });
                i += 5;
                continue;
            }
            '"' => {
                let end = chars[i + 1..]
                    .iter()
                    .position(|&c| c == '"')
                    .map_or(chars.len(), |p| i + 1 + p);
                out.extend(&chars[i + 1..end]);
                i = end + 1;
                continue;
            }
            '\\' => {
                if let Some(&next) = chars.get(i + 1) {
                    out.push(next);
                }
                i += 2;
                continue;
            }
            '[' => {
                let end = chars[i..]
                    .iter()
                    .position(|&c| c == ']')
                    .map_or(chars.len(), |p| i + p);
                let inside: String = chars[i + 1..end].iter().collect();
                if let Some(unit) = elapsed(&inside) {
                    // From whole seconds, as the minutes beside it: 14 hours is a little less in
                    // binary.
                    let count = ((value * 86400.0).round() as i64).div_euclid(unit);
                    out.push_str(&format!("{count:0width$}", width = inside.len()));
                    last_was_hour = unit == 3600;
                }
                i = end + 1;
                continue;
            }
            '_' | '*' => {
                i += 2;
                continue;
            }
            ';' => break,
            _ => {
                out.push(c);
                i += 1;
                continue;
            }
        }
        i += run;
    }
    out
}

/// Excel's 64 indexed colours, by index.
const INDEXED: [u32; 64] = [
    0x000000, 0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, 0x000000,
    0xFFFFFF, 0xFF0000, 0x00FF00, 0x0000FF, 0xFFFF00, 0xFF00FF, 0x00FFFF, 0x800000, 0x008000,
    0x000080, 0x808000, 0x800080, 0x008080, 0xC0C0C0, 0x808080, 0x9999FF, 0x993366, 0xFFFFCC,
    0xCCFFFF, 0x660066, 0xFF8080, 0x0066CC, 0xCCCCFF, 0x000080, 0xFF00FF, 0xFFFF00, 0x00FFFF,
    0x800080, 0x800000, 0x008080, 0x0000FF, 0x00CCFF, 0xCCFFFF, 0xCCFFCC, 0xFFFF99, 0x99CCFF,
    0xFF99CC, 0xCC99FF, 0xFFCC99, 0x3366FF, 0x33CCCC, 0x99CC00, 0xFFCC00, 0xFF9900, 0xFF6600,
    0x666699, 0x969696, 0x003366, 0x339966, 0x003300, 0x333300, 0x993300, 0x993366, 0x333399,
    0x333333,
];

/// A `<color>` element's colour as 0xRRGGBB: `rgb`, `indexed` or `theme` with its `tint`.
pub(crate) fn color(node: roxmltree::Node, theme: &[u32]) -> Option<u32> {
    let base = if let Some(rgb) = node.attribute("rgb") {
        let hex = rgb.get(rgb.len().saturating_sub(6)..)?;
        u32::from_str_radix(hex, 16).ok()?
    } else if let Some(index) = node.attribute("indexed") {
        *INDEXED.get(index.parse::<usize>().ok()?)?
    } else {
        let index = node.attribute("theme")?;
        // Excel swaps the first two pairs: 0 is lt1 (background), 1 is dk1 (text).
        let index: usize = index.parse().ok()?;
        let index = match index {
            0 => 1,
            1 => 0,
            2 => 3,
            3 => 2,
            i => i,
        };
        *theme.get(index)?
    };
    let tint: f64 = node
        .attribute("tint")
        .and_then(|t| t.parse().ok())
        .unwrap_or(0.0);
    Some(if tint == 0.0 {
        base
    } else {
        tinted(base, tint)
    })
}

fn tinted(rgb: u32, tint: f64) -> u32 {
    let [r, g, b] = [(rgb >> 16) & 255, (rgb >> 8) & 255, rgb & 255].map(|c| c as f64 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let mut l = (max + min) / 2.0;
    let d = max - min;
    let s = if d == 0.0 {
        0.0
    } else {
        d / (1.0 - (2.0 * l - 1.0).abs())
    };
    let h = if d == 0.0 {
        0.0
    } else if max == r {
        ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    } * 60.0;
    l = if tint < 0.0 {
        l * (1.0 + tint)
    } else {
        l * (1.0 - tint) + tint
    };
    let c = (1.0 - (2.0 * l - 1.0).abs()) * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = l - c / 2.0;
    let (r, g, b) = match (h / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let byte = |v: f64| (((v + m) * 255.0).round().clamp(0.0, 255.0)) as u32;
    (byte(r) << 16) | (byte(g) << 8) | byte(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_show_as_excel_shows_them() {
        assert_eq!(show(1234.5, "General"), "1234.5");
        assert_eq!(show(0.1 + 0.2, "General"), "0.3");
        assert_eq!(show(1234.5, "#,##0.00"), "1,234.50");
        assert_eq!(show(-1234.5, "#,##0"), "-1,235");
        assert_eq!(show(0.256, "0.0%"), "25.6%");
        assert_eq!(show(1234.0, "\"¥\"#,##0"), "¥1,234");
        assert_eq!(show(1234.0, "[$¥-411]#,##0"), "¥1,234");
        assert_eq!(show(-5.0, "0;(0)"), "(5)");
        assert_eq!(show(12345.0, "0.00E+00"), "1.23E+04");
        assert_eq!(show(3.0, "0\"件\""), "3件");
        assert_eq!(show(3.0, "General\"件\""), "3件");
        assert_eq!(show(-2.5, "General\"件\""), "-2.5件");
        assert_eq!(show(-5.0, "General;[Red](General)"), "(5)");
        // The minus goes before the words in front, whatever shape the number has.
        assert_eq!(
            [
                show(-5.0, "\"¥\"0.00"),
                show(-2.5, "\"¥\"General"),
                show(-12345.0, "\"¥\"0.00E+00")
            ],
            ["-¥5.00", "-¥2.5", "-¥1.23E+04"]
        );
        // As General: a section under a condition, and a fraction.
        let thousands = "[>=1000000]0.0,,\"M\";[>=1000]0.0,\"K\";0";
        assert_eq!(show(1500.0, thousands), "1500");
        assert_eq!(show(500.0, thousands), "500");
        assert_eq!(show(0.0, "[=1]\"有\";[=0]\"无\""), "0");
        assert_eq!(show(2.25, "# ?/4"), "2.25");
        assert_eq!(show(0.5, "# ??/??"), "0.5");
        assert_eq!(show(5.0, "0\"元\"/\"件\""), "5元/件");
        // Halves that binary has a little below.
        assert_eq!(show(1.005, "0.00"), "1.01");
        assert_eq!(show(-1.015, "#,##0.00"), "-1.02");
        assert_eq!(show(0.285, "0%"), "29%");
        assert_eq!(show(1.0049, "0.00"), "1.00");
    }

    #[test]
    fn dates_and_times_read_the_serial() {
        assert_eq!(civil(45000.0).0..=civil(45000.0).0, 2023..=2023);
        assert_eq!(show(45000.0, "yyyy/m/d"), "2023/3/15");
        assert_eq!(show(45000.0, "yyyy\"年\"m\"月\"d\"日\""), "2023年3月15日");
        assert_eq!(show(45000.75, "yyyy-mm-dd hh:mm"), "2023-03-15 18:00");
        assert_eq!(show(0.5, "h:mm AM/PM"), "12:00 PM");
        assert_eq!(show(45000.0, "d-mmm-yy"), "15-Mar-23");
        assert_eq!(serial(2023, 3, 15), 45000.0);
        let hours = |n: f64| n / 24.0;
        for (value, code, shown) in [
            (hours(8.0) + hours(6.0), "[h]:mm", "14:00"),
            (hours(30.5), "[h]:mm:ss", "30:30:00"),
            (hours(5.0), "[hh]:mm", "05:00"),
            (hours(1.5) + 30.0 / 86400.0, "[mm]:ss", "90:30"),
            (hours(0.5), "[ss]", "1800"),
            (hours(30.0), "[h]", "30"),
            (3.0, "[Red]0", "3"),
            // A unit in brackets, as words, is no count.
            (5.0, "0.00\" [m]\"", "5.00 [m]"),
            (5.0, "0.0\\ \\[m]", "5.0 [m]"),
            // The years of an era as the calendar's, and the weekday East Asian Excel writes.
            (45000.0, "[$-411]ge.m.d", "2023.3.15"),
            (45000.0, "[$-411]ggge\"年\"m\"月\"d\"日\"", "2023年3月15日"),
            (45000.0, "[$-411]ggge\"年\"", "2023年"),
            (
                45000.0,
                "[<43831]\"令和元年\"m\"月\";ggge\"年\"m\"月\"",
                "2023/3/15",
            ),
            (0.5, "[<0.0416667]m\"分\";h\"小时\"", "12:00"),
            (45000.0, "aaa", "Wed"),
            (45000.0, "yyyy/m/d(aaaa)", "2023/3/15(Wednesday)"),
            // Excel's 1900 begins with a day 0 and has a 29 February.
            (0.75, "d h:mm", "0 18:00"),
            (1.5, "d\"天\"h\"小时\"", "1天12小时"),
            (2.25, "d h:mm", "2 6:00"),
            (0.999_999_9, "d h:mm", "1 0:00"),
            (59.0, "yyyy/m/d", "1900/2/28"),
            (60.0, "yyyy/m/d", "1900/2/29"),
            (61.0, "yyyy/m/d", "1900/3/1"),
        ] {
            assert_eq!(show(value, code), shown, "{code}");
        }
        // What a date cell gives to edit is what a save reads back.
        for (value, code, shown) in [
            (45000.0, "yyyy\"年\"m\"月\"d\"日\"", "2023/3/15"),
            (45000.75, "yyyy-mm-dd hh:mm", "2023/3/15 18:00"),
            (0.5, "h:mm AM/PM", "12:00"),
            (45000.75, "yyyy/m/d", "2023/3/15 18:00"),
            (
                45000.0 + 30.0 / 86400.0,
                "yyyy/m/d h:mm:ss",
                "2023/3/15 0:00:30",
            ),
            (1.5, "[h]:mm", "1900/1/1 12:00"),
            (0.0, "yyyy/m/d", "1900/1/0"),
            (59.0, "yyyy/m/d", "1900/2/28"),
            (60.0, "yyyy/m/d", "1900/2/29"),
            (61.0, "yyyy/m/d", "1900/3/1"),
        ] {
            assert_eq!(editable(value, code), shown);
            assert!((typed(shown).unwrap() - value).abs() < 1e-9, "{shown}");
        }
        assert_eq!(typed("2023年3月16日"), Some(45001.0));
        assert_eq!(typed("2023-3-16 25:00"), None);
        assert_eq!(typed("2024/2/29"), Some(45351.0));
        // No such day: words, as in Excel.
        for day in [
            "2023/2/29",
            "2023/2/30",
            "2023/6/31",
            "2023/1/32",
            "2023/1/0",
            "2023/13/1",
            "2023/0/1",
        ] {
            assert_eq!(typed(day), None, "{day}");
        }
        assert!(is_date("yyyy/m/d"));
        assert!(is_date("[$-411]ge.m.d"));
        assert!(!is_date("#,##0"));
        assert!(!is_date("0.00\"m\""));
        assert!(!is_date("General"));
    }
}
