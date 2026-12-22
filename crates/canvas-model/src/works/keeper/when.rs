//! When something is due: cron times and intervals, on a wall clock that can
//! jump. A slot (a planned time) is local time as text, and later text is
//! later time, so a slot never comes back.

use super::{Clock, DAY, MIN};

const DAY_MIN: i64 = 24 * 60;
/// How far back [`Cron::due`] looks: a leap day is at most this far.
const MAX_DAYS: i64 = 4 * 366;

/// (year, month, day) of a day number since 1970 (Howard Hinnant's civil_from_days).
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month as u32, (doy - (153 * mp + 2) / 5 + 1) as u32)
}

/// A local minute (since 1970) as `2026-10-25T02:30`.
pub fn slot(minute: i64) -> String {
    let (days, rest) = (minute.div_euclid(DAY_MIN), minute.rem_euclid(DAY_MIN));
    let (y, m, d) = civil(days);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}", rest / 60, rest % 60)
}

/// The local minute of this moment.
pub fn local_minute(clock: &Clock) -> i64 {
    clock.local_ms().div_euclid(MIN as i64)
}

/// The local day of this moment, `2026-10-25`.
pub fn local_day(clock: &Clock) -> String {
    slot(local_minute(clock))[..10].to_owned()
}

/// `2026-10-25T02:30` or with seconds, as local milliseconds since 1970.
pub fn parse_local(text: &str) -> Option<i64> {
    let text = text.trim();
    if !matches!(text.len(), 16 | 19) || !text.is_ascii() || text.as_bytes()[10] != b'T' {
        return None;
    }
    let whole = if text.len() == 16 { format!("{text}:00Z") } else { format!("{text}Z") };
    let ms = canvas_common::paths::parse_rfc3339_ms(&whole)? as i64;
    // The day exists (no 31 February).
    (slot(ms.div_euclid(MIN as i64)) == text[..16]).then_some(ms)
}

/// Five fields in local time: minute, hour, day, month, day of the week.
/// Each is `*`, a number, a range, a list, with an optional `/step`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cron {
    minutes: u64,
    hours: u64,
    days: u64,
    months: u64,
    weekdays: u64,
    /// With both days restricted, one of them is enough (as everywhere).
    either_day: bool,
}

fn field(text: &str, low: u32, high: u32, what: &str) -> Result<u64, String> {
    let wrong = || format!("cron: `{}` is not a {what} ({low} to {high})", super::cut(text, 40));
    let number = |t: &str| t.parse::<u32>().ok().filter(|n| t.len() <= 2 && (low..=high).contains(n)).ok_or_else(wrong);
    let mut bits = 0u64;
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => (range, step.parse::<u32>().ok().filter(|s| *s > 0 && *s <= high).ok_or_else(wrong)?),
            None => (part, 1),
        };
        let (from, to) = match range.split_once('-') {
            _ if range == "*" => (low, high),
            Some((from, to)) => (number(from)?, number(to)?),
            None if part.contains('/') => (number(range)?, high),
            None => (number(range)?, number(range)?),
        };
        if from > to {
            return Err(wrong());
        }
        bits |= (from..=to).step_by(step as usize).fold(0, |b, n| b | 1 << n);
    }
    Ok(bits)
}

impl Cron {
    pub fn parse(text: &str) -> Result<Cron, String> {
        let parts: Vec<&str> = text.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = parts[..] else {
            return Err(format!("cron has 5 fields (minute hour day month weekday), not `{}`", super::cut(text, 60)));
        };
        let weekdays = field(weekday, 0, 7, "day of the week")?;
        Ok(Cron {
            minutes: field(minute, 0, 59, "minute")?,
            hours: field(hour, 0, 23, "hour")?,
            days: field(day, 1, 31, "day")?,
            months: field(month, 1, 12, "month")?,
            // 0 and 7 are Sunday.
            weekdays: (weekdays | weekdays >> 7) & 0x7f,
            either_day: !day.starts_with('*') && !weekday.starts_with('*'),
        })
    }

    fn on_day(&self, day: i64) -> bool {
        let (_, month, date) = civil(day);
        let (date, weekday) = (self.days >> date & 1 == 1, self.weekdays >> (day + 4).rem_euclid(7) & 1 == 1);
        self.months >> month & 1 == 1 && if self.either_day { date || weekday } else { date && weekday }
    }

    /// The newest planned minute that is not after `minute`.
    fn before(&self, minute: i64) -> Option<i64> {
        let today = minute.div_euclid(DAY_MIN);
        for day in (today - MAX_DAYS..=today).rev().filter(|d| self.on_day(*d)) {
            let end = if day == today { minute.rem_euclid(DAY_MIN) } else { DAY_MIN - 1 };
            let time = (0..=end / 60).rev().filter(|h| self.hours >> h & 1 == 1).find_map(|h| {
                let last = if h == end / 60 { end % 60 } else { 59 };
                (0..=last).rev().find(|m| self.minutes >> m & 1 == 1).map(|m| h * 60 + m)
            });
            if let Some(time) = time {
                return Some(day * DAY_MIN + time);
            }
        }
        None
    }

    /// The slot that is due and did not run: one, however many were missed.
    /// `last` is the slot of the last run.
    pub fn due(&self, last: Option<&str>, clock: &Clock) -> Option<String> {
        let now = local_minute(clock);
        let due = slot(self.before(now)?);
        // A last run more than a day ahead comes from a wrong clock.
        let last = last.filter(|l| **l <= *slot(now + DAY_MIN));
        last.is_none_or(|last| due.as_str() > last).then_some(due)
    }

    /// The next planned time after this moment, as Unix milliseconds (for people).
    pub fn next_ms(&self, clock: &Clock) -> Option<u64> {
        let now = local_minute(clock);
        let today = now.div_euclid(DAY_MIN);
        let minute = (today..=today + MAX_DAYS).filter(|d| self.on_day(*d)).find_map(|day| (0..DAY_MIN).map(|m| day * DAY_MIN + m).find(|m| *m > now && self.hours >> (m.rem_euclid(DAY_MIN) / 60) & 1 == 1 && self.minutes >> (m.rem_euclid(60)) & 1 == 1))?;
        u64::try_from((minute - i64::from(clock.offset_min)) * MIN as i64).ok()
    }
}

/// Now, when an interval is over: one run, however many were missed.
pub fn every_due(last_ms: Option<u64>, every_ms: u64, clock: &Clock) -> Option<u64> {
    let now = clock.wall_ms;
    match last_ms {
        None => Some(now),
        // A last run far in the future comes from a wrong clock.
        Some(last) if last > now.saturating_add(every_ms) => Some(now),
        Some(last) => (now >= last.saturating_add(every_ms)).then_some(now),
    }
}

/// `later - earlier`, 0 when the clock went back.
pub(crate) fn since(now_ms: u64, then_ms: u64) -> u64 {
    now_ms.saturating_sub(then_ms).min(400 * DAY)
}
