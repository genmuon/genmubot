//! Parse five-field cron schedules and find their next occurrence on a time zone's clock.
use jiff::{
    civil::DateTime,
    tz::{TimeZone, TimeZoneDatabase},
    Timestamp,
};

#[cfg(windows)]
unsafe extern "C" {
    fn _mktime64(time: *mut libc::tm) -> i64;
}
pub(super) struct Cron {
    minute: u64,
    hour: u64,
    day: u64,
    month: u64,
    weekday: u64,
    any_day: bool,
    any_weekday: bool,
    any_hour: bool,
}
fn field(text: &str, low: u32, high: u32) -> Result<u64, String> {
    let invalid = || format!("Invalid schedule field: {text}");
    let mut bits = 0u64;
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => (range, step.parse::<u32>().map_err(|_| invalid())?),
            None => (part, 1),
        };
        let (start, end) = if range == "*" {
            (low, high)
        } else if let Some((a, b)) = range.split_once('-') {
            (
                a.parse().map_err(|_| invalid())?,
                b.parse().map_err(|_| invalid())?,
            )
        } else {
            let single = range.parse().map_err(|_| invalid())?;
            (single, if part.contains('/') { high } else { single })
        };
        if step == 0 || start < low || end > high || start > end {
            return Err(invalid());
        }
        for value in (start..=end).step_by(step as usize) {
            bits |= 1 << value;
        }
    }
    Ok(bits)
}
pub(super) fn parse(schedule: &str) -> Result<Cron, String> {
    let parts: Vec<&str> = schedule.split_whitespace().collect();
    let [minute, hour, day, month, weekday] = parts[..] else {
        return Err("A schedule has five fields: minute hour day month weekday".into());
    };
    let mut weekdays = field(weekday, 0, 7)?;
    if weekdays & (1 << 7) != 0 {
        weekdays |= 1; // Cron accepts both 0 and 7 for Sunday.
    }
    Ok(Cron {
        minute: field(minute, 0, 59)?,
        hour: field(hour, 0, 23)?,
        day: field(day, 1, 31)?,
        month: field(month, 1, 12)?,
        weekday: weekdays,
        // As in crontab(5): a field starting with * doesn't restrict the other one.
        any_day: day.starts_with('*'),
        any_weekday: weekday.starts_with('*'),
        any_hour: hour.starts_with('*'),
    })
}
/// The time zone an IANA name stands for, by the rules of this system so that it agrees with the
/// machine's own clock. Those built in are for a name it has no rules for.
pub fn zone(name: &str) -> Option<TimeZone> {
    let zone = jiff::tz::db()
        .get(name)
        .or_else(|_| TimeZoneDatabase::bundled().get(name))
        .ok()?;
    (!zone.is_unknown()).then_some(zone)
}
/// What the clock says in `zone`, or on this machine without one.
fn local(epoch: i64, zone: Option<&TimeZone>) -> libc::tm {
    if let Some(zone) = zone {
        let at = Timestamp::from_second(epoch).unwrap_or_default();
        return utc(epoch + i64::from(zone.to_offset(at).seconds()));
    }
    // SAFETY: libc::tm is a plain C struct (a null tm_zone is fine), so zeroed is valid; both
    // pointers refer to live locals, and the reentrant _r/_s variants keep no shared state.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        let time = epoch as libc::time_t;
        #[cfg(unix)]
        libc::localtime_r(&time, &mut tm);
        #[cfg(windows)]
        libc::localtime_s(&mut tm, &time);
        tm
    }
}
pub(super) fn utc(epoch: i64) -> libc::tm {
    // SAFETY: as in `local`.
    unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        let time = epoch as libc::time_t;
        #[cfg(unix)]
        libc::gmtime_r(&time, &mut tm);
        #[cfg(windows)]
        libc::gmtime_s(&mut tm, &time);
        tm
    }
}
/// `YYYY-MM-DD HH:MM` in `zone`, or in this machine's own without one, as an epoch. Of a time the
/// clock repeats, the first.
pub fn at(text: &str, zone: Option<&TimeZone>) -> Result<i64, String> {
    let invalid = || {
        let zone = zone.and_then(TimeZone::iana_name);
        let zone = zone.unwrap_or("this computer's time zone");
        format!("Write the time as YYYY-MM-DD HH:MM, in {zone}")
    };
    let (date, time) = text.trim().split_once(' ').ok_or_else(invalid)?;
    let number = |part: Option<&str>| {
        part.and_then(|v| v.trim().parse::<i32>().ok())
            .ok_or_else(invalid)
    };
    let mut d = date.split('-');
    let mut t = time.split(':');
    let (year, month, day) = (number(d.next())?, number(d.next())?, number(d.next())?);
    let (hour, minute) = (number(t.next())?, number(t.next())?);
    if d.next().is_some()
        || t.next().is_some()
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
    {
        return Err(invalid());
    }
    let epoch = if let Some(zone) = zone {
        i16::try_from(year)
            .ok()
            .and_then(|year| {
                let [month, day, hour, minute] = [month, day, hour, minute].map(|part| part as i8);
                DateTime::new(year, month, day, hour, minute, 0, 0).ok()
            })
            .and_then(|time| zone.to_timestamp(time).ok())
            .ok_or_else(invalid)?
            .as_second()
    } else {
        // SAFETY: libc::tm is a plain C struct, so zeroed is valid; mktime only reads and
        // normalizes the local `tm` it is handed.
        unsafe {
            let mut tm: libc::tm = std::mem::zeroed();
            (
                tm.tm_year,
                tm.tm_mon,
                tm.tm_mday,
                tm.tm_hour,
                tm.tm_min,
                tm.tm_isdst,
            ) = (year - 1900, month - 1, day, hour, minute, -1);
            #[cfg(unix)]
            let epoch = libc::mktime(&mut tm) as i64;
            #[cfg(windows)]
            let epoch = _mktime64(&mut tm);
            epoch
        }
    };
    // Both move a time the clock skips to one it has, and mktime an invalid date too.
    let back = local(epoch, zone);
    if (
        back.tm_year,
        back.tm_mon,
        back.tm_mday,
        back.tm_hour,
        back.tm_min,
    ) != (year - 1900, month - 1, day, hour, minute)
    {
        return Err(invalid());
    }
    Ok(epoch)
}
pub(super) fn clock(epoch: i64, zone: Option<&TimeZone>) -> String {
    let t = local(epoch, zone);
    format!(
        "{}月{}日 {:02}:{:02}",
        t.tm_mon + 1,
        t.tm_mday,
        t.tm_hour,
        t.tm_min
    )
}
fn days_in_month(year: i32, month: i32) -> i32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 31,
    }
}
impl Cron {
    fn date_matches(&self, t: &libc::tm) -> bool {
        let has = |bits: u64, value: i32| bits & (1 << value) != 0;
        let day = has(self.day, t.tm_mday);
        let weekday = has(self.weekday, t.tm_wday);
        // Standard cron: when both are restricted, either one matching is enough.
        if self.any_day || self.any_weekday {
            day && weekday
        } else {
            day || weekday
        }
    }
    #[cfg(test)]
    pub(super) fn matches(&self, t: &libc::tm) -> bool {
        let has = |bits: u64, value: i32| bits & (1 << value) != 0;
        has(self.minute, t.tm_min)
            && has(self.hour, t.tm_hour)
            && has(self.month, t.tm_mon + 1)
            && self.date_matches(t)
    }
    /// Skips non-matching months, days, and hours with DST-safe margins and probes so even
    /// impossible schedules like `0 0 31 2 *` fail in a fraction of a millisecond.
    fn walk(&self, epoch: i64, local: impl Fn(i64) -> libc::tm) -> Option<i64> {
        let has = |bits: u64, value: i32| bits & (1 << value) != 0;
        let start = epoch - epoch.rem_euclid(60) + 60;
        let limit = start + 1500 * 24 * 60 * 60;
        let mut t = start;
        while t < limit {
            let tm = local(t);
            if !has(self.month, tm.tm_mon + 1) {
                let rem_days =
                    (days_in_month(tm.tm_year + 1900, tm.tm_mon + 1) - tm.tm_mday).max(0) as i64;
                let rem = rem_days * 86400
                    + (23 - tm.tm_hour as i64) * 3600
                    + (60 - tm.tm_min as i64) * 60;
                t += if rem > 7200 {
                    rem - 7200
                } else {
                    [3600, 600]
                        .into_iter()
                        .find(|&step| {
                            let next = local(t + step);
                            (next.tm_year, next.tm_mon) == (tm.tm_year, tm.tm_mon)
                        })
                        .unwrap_or(60)
                };
                continue;
            }
            if !self.date_matches(&tm) {
                let rem = (23 - tm.tm_hour as i64) * 3600 + (60 - tm.tm_min as i64) * 60;
                t += if rem > 7200 {
                    rem - 7200
                } else {
                    [3600, 600]
                        .into_iter()
                        .find(|&step| {
                            let next = local(t + step);
                            (next.tm_year, next.tm_mon, next.tm_mday)
                                == (tm.tm_year, tm.tm_mon, tm.tm_mday)
                        })
                        .unwrap_or(60)
                };
                continue;
            }
            if !has(self.hour, tm.tm_hour) {
                t += [1800, 600]
                    .into_iter()
                    .find(|&step| {
                        let next = local(t + step);
                        (next.tm_year, next.tm_mon, next.tm_mday, next.tm_hour)
                            == (tm.tm_year, tm.tm_mon, tm.tm_mday, tm.tm_hour)
                    })
                    .unwrap_or(60);
                continue;
            }
            if !has(self.minute, tm.tm_min) {
                t += 60;
                continue;
            }
            return Some(t);
        }
        None
    }
    /// A schedule that names its hours runs once for each slot on the wall clock: at the jump for
    /// a time the clock skips, and the first time for one it repeats. `*` hours follow real time.
    pub(super) fn next_after(&self, epoch: i64, local: impl Fn(i64) -> libc::tm) -> Option<i64> {
        if self.any_hour {
            return self.walk(epoch, local);
        }
        // The wall clock as an epoch of its own, on which no hour is skipped or repeated.
        let wall = |epoch| {
            let t = local(epoch);
            let day = crate::time_util::days(
                t.tm_year as i64 + 1900,
                t.tm_mon as i64 + 1,
                t.tm_mday as i64,
            );
            day * 86400 + t.tm_hour as i64 * 3600 + t.tm_min as i64 * 60
        };
        let mut slot = wall(epoch);
        loop {
            slot = self.walk(slot, utc)?;
            // The slot under the zone's offset a day before and a day after: apart only near a
            // clock change, and then the first moment that has reached the slot lies between.
            let [a, b] = [slot - 86400, slot + 86400].map(|near| slot - (wall(near) - near));
            let at = (a.min(b)..=a.max(b))
                .step_by(60)
                .find(|&t| wall(t) >= slot)?;
            if at > epoch {
                return Some(at);
            }
        }
    }
}
/// The next slot of `schedule` after `epoch` on the clock of `zone`, or this machine's without one.
pub fn next_after(schedule: &str, epoch: i64, zone: Option<&TimeZone>) -> Result<i64, String> {
    parse(schedule)?
        .next_after(epoch, |at| local(at, zone))
        .ok_or_else(|| "This schedule never fires".into())
}
