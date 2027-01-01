//! When something is due: cron times and intervals, on a wall clock that can
//! jump. A slot (a planned time) is local time as text, and later text is
//! later time, so a slot never comes back.

use super::{Clock, DAY, MIN};

const DAY_MIN: i64 = 24 * 60;
/// Search budget in days, skipping a missing leap-year cycle.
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
    let number = |t: &str| t.parse::<u32>().ok().filter(|n| t.len() <= 2 && t.bytes().all(|b| b.is_ascii_digit()) && (low..=high).contains(n)).ok_or_else(wrong);
    let mut bits = 0u64;
    for part in text.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((range, step)) => (range, step.parse::<u32>().ok().filter(|s| step.bytes().all(|b| b.is_ascii_digit()) && *s > 0 && *s <= high).ok_or_else(wrong)?),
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

    /// A February 29 schedule can have eight years between runs. Jump across
    /// the missing leap day of 2100 (and other non-leap centuries).
    fn matching_days(&self, today: i64, direction: i64) -> impl Iterator<Item = i64> + '_ {
        let leap_only = self.months == 1 << 2 && self.days == 1 << 29 && !self.either_day;
        let mut day = today;
        (0..=MAX_DAYS).map(move |_| {
            let current = day;
            day += direction;
            if leap_only {
                let (year, month, date) = civil(current);
                if year % 100 == 0 && year % 400 != 0 && (month, date) == (2, 28) {
                    day = current + direction * (4 * 365);
                }
            }
            current
        }).filter(|d| self.on_day(*d))
    }

    /// The newest planned minute that is not after `minute`.
    fn before(&self, minute: i64) -> Option<i64> {
        let today = minute.div_euclid(DAY_MIN);
        for day in self.matching_days(today, -1) {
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
        let minute = self.matching_days(today, 1).find_map(|day| (0..DAY_MIN).map(|m| day * DAY_MIN + m).find(|m| *m > now && self.hours >> (m.rem_euclid(DAY_MIN) / 60) & 1 == 1 && self.minutes >> (m.rem_euclid(60)) & 1 == 1))?;
        u64::try_from((minute - i64::from(clock.offset_min)).checked_mul(MIN as i64)?).ok()
    }
}

/// Now, when an interval is over: one run, however many were missed.
pub fn every_due(last_ms: Option<u64>, every_ms: u64, clock: &Clock) -> Option<u64> {
    let now = clock.wall_ms;
    match last_ms {
        None => Some(now),
        // A last run far in the future comes from a wrong clock.
        Some(last) if last > now.saturating_add(every_ms) => Some(now),
        Some(last) => (now >= last.checked_add(every_ms)?).then_some(now),
    }
}

/// `later - earlier`, 0 when the clock went back.
pub(crate) fn since(now_ms: u64, then_ms: u64) -> u64 {
    now_ms.saturating_sub(then_ms).min(400 * DAY)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str, offset_min: i32) -> Clock {
        Clock { wall_ms: (parse_local(text).unwrap() - i64::from(offset_min) * MIN as i64) as u64, mono_ms: 0, offset_min }
    }

    #[test]
    fn leap_day_across_a_non_leap_century_and_clock_extremes() {
        let leap = Cron::parse("0 7 29 2 *").unwrap();
        let previous = at("2096-02-29T07:00", 0);
        let next = at("2104-02-29T07:00", 0);
        assert_eq!(leap.next_ms(&previous), Some(next.wall_ms));
        assert_eq!(leap.due(None, &at("2103-02-28T07:00", 0)).as_deref(), Some("2096-02-29T07:00"));
        assert!(Cron::parse("*/+2 * * * *").is_err());
        let edge = Clock { wall_ms: u64::MAX, offset_min: 60, ..Default::default() };
        assert!(edge.local_ms() > 0);
        assert_eq!(leap.next_ms(&edge), None);
        assert_eq!(every_due(Some(u64::MAX), MIN, &edge), None);
    }

    #[test]
    fn a_clock_change_never_repeats_a_slot() {
        // The hour from 2 to 3 comes two times on 25 October 2026.
        let cron = Cron::parse("30 2 * * *").unwrap();
        let first = cron.due(Some("2026-10-24T02:30"), &at("2026-10-25T02:30", 120)).unwrap();
        assert_eq!(first, "2026-10-25T02:30");
        assert_eq!(cron.due(Some(&first), &at("2026-10-25T02:30", 60)), None, "the same local time an hour later");
        assert_eq!(cron.due(Some(&first), &at("2026-10-26T02:30", 60)).as_deref(), Some("2026-10-26T02:30"));
        // It does not come at all on 29 March 2026: the run is late, not lost.
        assert_eq!(cron.due(Some("2026-03-28T02:30"), &at("2026-03-29T03:00", 120)).as_deref(), Some("2026-03-29T02:30"));
    }

    #[test]
    fn a_week_away_is_one_run() {
        let cron = Cron::parse("0 3 * * *").unwrap();
        let slot = cron.due(Some("2026-12-01T03:00"), &at("2026-12-08T12:00", 60)).unwrap();
        assert_eq!(slot, "2026-12-08T03:00");
        assert_eq!(cron.due(Some(&slot), &at("2026-12-08T12:01", 60)), None);
        let clock = at("2026-12-08T12:00", 0);
        assert_eq!(every_due(Some(clock.wall_ms - 7 * DAY), DAY, &clock), Some(clock.wall_ms));
        assert_eq!(every_due(Some(clock.wall_ms), DAY, &clock), None);
    }

    #[test]
    fn a_wrong_clock_does_not_stop_it_for_ever() {
        let clock = at("2026-12-08T12:00", 0);
        assert!(every_due(Some(clock.wall_ms + 300 * DAY), DAY, &clock).is_some());
        assert_eq!(every_due(Some(clock.wall_ms + MIN), DAY, &clock), None);
        assert!(Cron::parse("0 3 * * *").unwrap().due(Some("2031-01-01T03:00"), &clock).is_some());
    }

    #[test]
    fn cron_refuses_what_it_does_not_know() {
        for bad in ["", "* * * *", "60 * * * *", "* 24 * * *", "* * 0 * *", "* * * 13 *", "* * * * 8", "*/0 * * * *", "5-2 * * * *", "@daily", "a * * * *", "-1 * * * *", "1,, * * * *", "+1 * * * *"] {
            assert!(Cron::parse(bad).is_err(), "{bad}");
        }
        for good in ["* * * * *", "*/5 0-6 1,15 * 1-5", "0 0 29 2 *", "0 9 * * 7"] {
            assert!(Cron::parse(good).is_ok(), "{good}");
        }
    }

    #[test]
    fn a_cron_that_never_occurs_ends() {
        let never = Cron::parse("0 0 31 2 *").unwrap();
        let clock = at("2026-12-08T12:00", 0);
        assert_eq!((never.due(None, &clock), never.next_ms(&clock)), (None, None));
    }

    #[test]
    fn days_of_the_month_and_of_the_week() {
        // 8 December 2026 is a Tuesday.
        let due = |cron: &str| Cron::parse(cron).unwrap().due(None, &at("2026-12-08T12:00", 0)).unwrap();
        assert_eq!(due("0 3 * * 1"), "2026-12-07T03:00");
        assert_eq!(due("0 3 * * 7"), "2026-12-06T03:00");
        assert_eq!(due("0 3 * * 0"), "2026-12-06T03:00");
        assert_eq!(due("0 3 1 * 1"), "2026-12-07T03:00", "one of the two days is enough");
        assert_eq!(due("*/20 * * * *"), "2026-12-08T12:00");
        assert_eq!(due("0 0 29 2 *"), "2024-02-29T00:00");
        let next = Cron::parse("0 3 * * 1").unwrap().next_ms(&at("2026-12-08T12:00", 60)).unwrap();
        assert_eq!(next, at("2026-12-14T03:00", 60).wall_ms);
    }

    #[test]
    fn local_times_are_checked() {
        assert_eq!(parse_local("1970-01-02T00:00"), Some(DAY as i64));
        for bad in ["2026-02-31T00:00", "2026-12-08 12:00", "2026-12-08", "", "2026-12-08T25:00"] {
            assert_eq!(parse_local(bad), None, "{bad}");
        }
        assert_eq!(slot(parse_local("2026-12-08T12:34").unwrap() / MIN as i64), "2026-12-08T12:34");
        assert_eq!(local_day(&at("2026-12-08T00:10", 60)), "2026-12-08");
    }
}
