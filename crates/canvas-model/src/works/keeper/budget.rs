//! The budget of each agent program: modes, limits of use, sign-in.
//!
//! The Keeper never buys use. A share stays for the person, and one small run
//! (the probe) shows that a program works again before the others start.

use serde::{Deserialize, Serialize};

use crate::works::{BudgetMode, BudgetSpec};

use super::spec::{BudgetMore, ModeSpec};
use super::when::{local_day, local_minute, parse_local, slot};
use super::{Clock, DAY, HOUR, MIN};

/// Why an agent program refused to work. Never the step's fault.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fault {
    /// Its limit of use is reached.
    Limit { resets_ms: Option<u64> },
    /// It is not signed in.
    Login,
    /// The provider or the network cannot be reached.
    Offline,
}

/// A sample says nothing after this time.
pub const SAMPLE_OLD_MS: u64 = 15 * MIN;
/// A reset later than this is not believed (the longest known window is a week).
const MAX_RESET_MS: u64 = 8 * DAY;
/// How often a program that is not signed in is tried.
const LOGIN_PROBE_MS: u64 = 15 * MIN;
/// The longest wait before the next probe, whatever time a message named: a
/// message that was understood wrongly must not stop a program for days.
const PROBE_MAX_MS: u64 = 5 * HOUR;
/// So much less use than the sample before it: the limit was reset.
const FALL: f32 = 0.05;
/// The waits after limits that name no time.
const BACK_OFF_MS: [u64; 5] = [30 * MIN, HOUR, 2 * HOUR, 4 * HOUR, 5 * HOUR];
/// How far the use may be before its line, as a share of the window: this much
/// at the start, and nothing at the end, so that the last hours have their
/// budget too. A small sample after a reset is below it.
const AHEAD: f64 = 0.07;
/// The slow mode ends below this part of it.
const CALM: f64 = 0.5;
/// The use of the last time that tells how soon the cap comes.
const RECENT_MS: u64 = HOUR;
/// Calm samples in a row before the slow mode ends.
const CALM_SAMPLES: u32 = 2;
/// Without a meter this much is added to the speed that was measured.
const MARGIN: f64 = 1.1;
/// So often the estimate of a silent meter goes on.
const GUESS_MS: u64 = 5 * MIN;
/// A meter that is silent for so long is told to the person.
pub const SILENT_MS: u64 = 12 * HOUR;
/// A run whose price nobody measured, in parts of the even use of the window:
/// the expensive ones of real weeks.
const UNKNOWN: f64 = 1.75;
/// So much measured time of runs is enough: older use counts less.
const PRICE_MS: u64 = 200 * HOUR;
/// All of a budget, in the parts that an estimate counts.
const ALL: f64 = 1e9;
/// The windows that agent programs count their use in.
const WINDOWS_MS: [u64; 4] = [5 * HOUR, DAY, 7 * DAY, 31 * DAY];
const MAX_SAMPLES: usize = 50;
/// A message about a limit is one of the last lines of the output.
const TAIL_LINES: usize = 3;

data! {
    /// What a meter said.
    pub struct Sample {
        pub at_ms: u64,
        /// 0 to 1.
        #[serde(with = "crate::works::finite::share")]
        pub used: f32,
        pub resets_ms: Option<u64>,
    }

    /// What runs cost: how much was used (in parts of a billion) while one run
    /// worked for this time, or more runs for less.
    pub struct Price {
        pub used: u64,
        pub ms: u64,
    }

    /// What is used by now, as far as anybody can say without a new sample.
    pub struct Guess {
        /// In parts of a billion.
        pub used: u64,
        pub at_ms: u64,
        pub reset_ms: u64,
        /// The part of [`ProgramBudget::worked`] that is in it.
        pub worked: u64,
    }

    /// A person's choice over the pace.
    pub struct Override {
        pub mode: BudgetMode,
        pub until_ms: Option<u64>,
        pub until_reset: bool,
        /// The reset that ends it, when it was known.
        pub reset_ms: Option<u64>,
        pub cap: Option<f32>,
        pub by: String,
    }

    /// The program does not work now.
    pub struct HoldRec {
        pub why: HoldWhy,
        /// Then the probe may run. (For a sign-in: the next try, not an end.)
        pub until_ms: Option<u64>,
    }
}

words! {
    pub enum HoldWhy { Limit, Login, Offline, }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProgramBudget {
    /// The mode of the pace: normal or slow.
    pub mode: BudgetMode,
    pub over: Option<Override>,
    /// Oldest first.
    pub samples: Vec<Sample>,
    pub hold: Option<HoldRec>,
    /// The run that tries whether it works again.
    pub probe: Option<String>,
    pub backoff: u32,
    /// Holds so far: a sender is told once for each.
    pub holds: u32,
    /// Runs that ended well.
    pub good: u64,
    /// The longest time to a reset that was seen: it tells the window.
    pub longest_ms: u64,
    /// Calm samples in a row, and the sample that was counted last.
    pub calm: u32,
    pub paced_ms: u64,
    pub price: Price,
    /// How many runs work since when, and the time that runs worked from the
    /// last sample until then (two runs in one hour: 2 hours). Nothing here
    /// moves with the time alone: the state on the disk rests ([`Self::work`]).
    pub runs: u32,
    pub looked_ms: u64,
    pub worked: u64,
    pub guess: Option<Guess>,
}

impl Default for ProgramBudget {
    fn default() -> Self {
        ProgramBudget { mode: BudgetMode::Normal, over: None, samples: Vec::new(), hold: None, probe: None, backoff: 0, holds: 0, good: 0, longest_ms: 0, calm: 0, paced_ms: 0, price: Price::default(), runs: 0, looked_ms: 0, worked: 0, guess: None }
    }
}

/// For whom a place is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Who {
    /// Work of the person: the reserve is for it.
    Owner,
    Planner,
    Other,
    /// A person took the slow mode away for this step.
    Exempt,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Places {
    /// Runs of this program at the same time.
    Up(u32),
    /// First one small run must show that it works.
    ProbeFirst,
    None { why: String, until_ms: Option<u64> },
}

impl Sample {
    /// The time of its reset, when it can be true.
    fn reset(&self) -> Option<u64> {
        self.resets_ms.filter(|r| *r > self.at_ms && r - self.at_ms <= 32 * DAY)
    }

    /// Its window is over: it says nothing about the new one.
    fn over(&self, clock: &Clock) -> bool {
        self.reset().is_some_and(|r| r <= clock.wall_ms)
    }
}

/// How far a use is before its line, in parts of what is allowed now (above 1:
/// too fast). `used`: the share of the cap; `passed`: of the window.
fn ahead(used: f64, passed: f64) -> f64 {
    (used - passed) / (AHEAD * (1.0 - passed)).max(0.001)
}

impl Price {
    fn add(&mut self, used: f32, ms: u64) {
        self.used += (f64::from(used) * ALL) as u64;
        self.ms += ms;
        if self.ms > PRICE_MS {
            (self.used, self.ms) = (self.used / 2, self.ms / 2);
        }
    }

    /// Of one run in a millisecond, with a margin. What is missing at `least`
    /// time counts with [`UNKNOWN`]. The meter can hide one percent (it may round down): runs
    /// are not cheap before the measured time is long enough to say it.
    fn of_one(&self, least: u64, window: u64) -> f64 {
        let unknown = UNKNOWN * ALL / window as f64;
        let used = self.used as f64;
        let known = (used + unknown * least.saturating_sub(self.ms) as f64) / self.ms.max(least).max(1) as f64;
        let most = (used + 0.01 * ALL) / self.ms.max(1) as f64;
        (known * MARGIN).max(most.min(unknown * MARGIN))
    }
}

impl ProgramBudget {
    /// Keeps a sample (a meter that repeats its answer adds nothing).
    pub fn sample(&mut self, sample: Sample) {
        if !sample.used.is_finite() || self.samples.last().is_some_and(|l| l.at_ms == sample.at_ms) {
            return;
        }
        // After a clock that went back, samples "from the future" are dropped.
        self.samples.retain(|s| s.at_ms < sample.at_ms);
        // A use never goes back by itself: the program was reset, also before
        // its named time. One small run shows whether it works again. The meter
        // has one window and the limit can be of another, so only the fall
        // counts, one time, and not a low use.
        if let Some(before) = self.samples.last().map(|s| s.used).filter(|used| used - sample.used >= FALL) {
            if self.hold.as_ref().is_some_and(|h| h.why == HoldWhy::Limit) {
                self.try_now();
            }
            if sample.used < before / 2.0 && self.over.as_ref().is_some_and(|o| o.until_reset) {
                self.over = None;
            }
        }
        self.samples.push(sample);
        let over = self.samples.len().saturating_sub(MAX_SAMPLES);
        self.samples.drain(..over);
    }

    fn fresh(&self, clock: &Clock) -> Option<&Sample> {
        self.samples.last().filter(|s| clock.wall_ms.abs_diff(s.at_ms) <= SAMPLE_OLD_MS && !s.over(clock))
    }

    /// The last sample when it says that the share is used up: that stays true
    /// until the reset, also when the meter does not answer any more.
    fn full(&self, cap: f32, clock: &Clock) -> Option<&Sample> {
        let last = self.samples.last().filter(|s| s.used >= cap && !s.over(clock))?;
        let until = last.reset().unwrap_or(last.at_ms.saturating_add(WINDOWS_MS[0]));
        // An end that is far away comes from a wrong clock.
        (until > clock.wall_ms && until - clock.wall_ms <= 32 * DAY).then_some(last)
    }

    /// The share that is used, when it is known.
    pub fn used(&self, clock: &Clock) -> Option<f32> {
        self.fresh(clock).map(|s| s.used)
    }

    /// Samples → mode. The line of an even use goes from nothing at the start
    /// of the window to the cap at its reset. Slow is for a use that is too far
    /// before it ([`AHEAD`]), or that comes to the cap before the next samples.
    /// Without new samples an estimate takes their place ([`Self::blind`]).
    /// `runs`: that work now.
    pub fn pace(&mut self, runs: u32, spec: &BudgetSpec, more: &BudgetMore, clock: &Clock) {
        self.end_override(spec, more, clock);
        if runs != self.runs || self.looked_ms > clock.wall_ms {
            (self.worked, self.looked_ms, self.runs) = (self.work(clock.wall_ms), clock.wall_ms, runs);
        }
        let cap = f64::from(self.cap(spec, more)).max(0.01);
        let Some(sample) = self.fresh(clock).cloned() else { return self.blind(cap, clock) };
        if sample.at_ms == self.paced_ms {
            return;
        }
        self.paced_ms = sample.at_ms;
        let Some(left) = sample.reset().map(|r| r - sample.at_ms) else { return };
        let before = self.samples.iter().rev().nth(1).cloned();
        let previous = before.as_ref().and_then(|s| s.resets_ms);
        // The price, from two samples of one window.
        let worked = self.work(clock.wall_ms);
        (self.worked, self.looked_ms) = (0, if self.runs > 0 { clock.wall_ms } else { 0 });
        if worked > 0 && let Some(before) = before.filter(|b| b.resets_ms.zip(sample.resets_ms).is_some_and(|(a, b)| a.abs_diff(b) <= HOUR)) {
            self.price.add((sample.used - before.used).max(0.0), worked);
        }
        self.guess = Some(Guess { used: (f64::from(sample.used) * ALL) as u64, at_ms: sample.at_ms, reset_ms: sample.at_ms + left, worked: 0 });
        if previous.is_some_and(|p| sample.resets_ms.is_some_and(|r| r > p + HOUR)) {
            // A new window.
            (self.mode, self.calm) = (BudgetMode::Normal, 0);
        }
        self.longest_ms = self.longest_ms.max(left);
        let used = f64::from(sample.used);
        let ahead = ahead(used / cap, self.part(left));
        // Of the same window, a short time ago.
        let recent = self.samples.iter().find(|s| s.at_ms < sample.at_ms && sample.at_ms - s.at_ms <= RECENT_MS && s.used <= sample.used);
        let soon = recent.map_or(0.0, |s| f64::from(sample.used - s.used) / (sample.at_ms - s.at_ms).max(SAMPLE_OLD_MS) as f64 * SAMPLE_OLD_MS as f64);
        let near = used < cap && used + soon >= cap;
        if ahead > 1.0 || near {
            (self.mode, self.calm) = (BudgetMode::Slow, 0);
        } else if ahead < CALM {
            self.calm += 1;
            if self.calm >= CALM_SAMPLES {
                self.mode = BudgetMode::Normal;
            }
        } else {
            self.calm = 0;
        }
    }

    /// The time that runs worked since the last sample.
    fn work(&self, now_ms: u64) -> u64 {
        self.worked + u64::from(self.runs) * now_ms.saturating_sub(self.looked_ms)
    }

    fn window(&self) -> u64 {
        WINDOWS_MS.into_iter().find(|w| self.longest_ms <= w + w / 50).unwrap_or(WINDOWS_MS[3])
    }

    /// The part of the window that passed, with this time left.
    fn part(&self, left_ms: u64) -> f64 {
        (1.0 - left_ms as f64 / self.window() as f64).clamp(0.002, 1.0)
    }

    /// Without a new sample: the last one, the runs that worked since then and
    /// what runs cost say how much is used, with a margin. The slow mode begins and ends by the
    /// same line, so that it ends when the time has come up to the use.
    fn blind(&mut self, cap: f64, clock: &Clock) {
        let now = clock.wall_ms;
        let known = |s: &Sample| s.reset().filter(|r| *r > now).map(|reset_ms| Guess { used: (f64::from(s.used) * ALL) as u64, at_ms: s.at_ms, reset_ms, worked: 0 });
        let Some(mut guess) = self.guess.clone().or_else(|| self.samples.last().and_then(known)) else {
            (self.mode, self.calm) = (BudgetMode::Normal, 0);
            return;
        };
        if guess.reset_ms > now && now.saturating_sub(guess.at_ms) < GUESS_MS && guess.at_ms <= now {
            return;
        }
        let window = self.window();
        let all = self.work(now);
        let mut worked = all.saturating_sub(guess.worked) as f64;
        if guess.reset_ms <= now {
            (self.mode, self.calm) = (BudgetMode::Normal, 0);
            if window < DAY {
                // Such a window begins with its first use.
                self.guess = None;
                return;
            }
            let passed = (now - guess.reset_ms) / window * window;
            let start = guess.reset_ms + passed;
            // Only the work in the new window is in its use.
            worked *= (now - start) as f64 / now.saturating_sub(guess.at_ms).max(1) as f64;
            guess = Guess { used: 0, at_ms: start, reset_ms: start + window, worked: 0 };
        }
        let last = self.samples.last().map_or(0, |s| s.at_ms);
        // A small sample says little: soon after it, a short time of work does
        // not make each run expensive.
        let least = if now.saturating_sub(last) < window / 56 { window / 28 } else { window / 168 };
        let used = worked * self.price.of_one(least, window);
        guess.used = (guess.used as f64 + used).min(ALL) as u64;
        guess.worked = all;
        guess.at_ms = guess.at_ms.max(now);
        let ahead = ahead(guess.used as f64 / ALL / cap, self.part(guess.reset_ms - now));
        if ahead > 1.0 {
            (self.mode, self.calm) = (BudgetMode::Slow, 0);
        } else if ahead < CALM {
            self.mode = BudgetMode::Normal;
        }
        self.guess = Some(guess);
    }

    /// The meter said something once, and is silent now for this long.
    pub fn silent_ms(&self, clock: &Clock) -> Option<u64> {
        let last = self.samples.last().filter(|s| s.reset().is_some())?;
        Some(clock.wall_ms.saturating_sub(last.at_ms)).filter(|ms| *ms >= SILENT_MS)
    }

    /// The share that is used by the estimate, when no sample says it.
    fn guessed(&self, clock: &Clock) -> Option<(f64, u64)> {
        let guess = self.guess.as_ref().filter(|g| g.reset_ms > clock.wall_ms && self.fresh(clock).is_none())?;
        Some((guess.used as f64 / ALL, guess.reset_ms))
    }

    /// The slow mode gives no places: a pause for the even use of the window.
    pub fn rests(&self, spec: &BudgetSpec, more: &BudgetMore, clock: &Clock) -> bool {
        self.hold.is_none() && self.mode(spec, clock) == BudgetMode::Slow && self.mode_spec(spec, more, clock).places == Some(0)
    }

    /// Why such a pause is there, and about when it ends: when the line has
    /// come up to the use of now.
    fn pause(&self, cap: f32, clock: &Clock) -> Places {
        if let Some(over) = &self.over {
            return Places::None { why: "you chose the slow mode, which has no places".into(), until_ms: over.until_ms };
        }
        let window = self.window();
        let of = match window {
            w if w == WINDOWS_MS[0] => "its 5 hours",
            w if w == WINDOWS_MS[1] => "the day",
            w if w == WINDOWS_MS[2] => "the week",
            _ => "the month",
        };
        let sample = self.fresh(clock).and_then(|s| Some((f64::from(s.used), s.reset()?)));
        let Some((used, reset)) = sample.or_else(|| self.guessed(clock)) else {
            return Places::None { why: format!("it waits for the even use of {of}"), until_ms: None };
        };
        let ahead = CALM * AHEAD;
        let part = ((used / f64::from(cap.max(0.01)) - ahead) / (1.0 - ahead)).clamp(0.0, 1.0);
        // The samples that must be calm come after that; whole 5 minutes.
        let at = reset.saturating_sub(((1.0 - part) * window as f64) as u64).max(clock.wall_ms) + 5 * MIN;
        let at = at.div_ceil(5 * MIN) * (5 * MIN);
        let then = slot(local_minute(&Clock { wall_ms: at, ..*clock }));
        let (day, time) = then.split_once('T').unwrap_or(("", &then));
        let day = if day == local_day(clock) { String::new() } else { format!("{day}, ") };
        Places::None { why: format!("it waits for the even use of {of}, and goes on at about {day}{time}"), until_ms: Some(at) }
    }

    fn end_override(&mut self, spec: &BudgetSpec, more: &BudgetMore, clock: &Clock) {
        let (now, resets) = (clock.wall_ms, self.fresh(clock).and_then(|s| s.resets_ms));
        let cap = self.cap(spec, more);
        let used = self.used(clock);
        let Some(over) = &mut self.over else { return };
        if over.until_reset && over.reset_ms.is_none() {
            over.reset_ms = resets.filter(|r| *r > now);
        }
        let timed = over.until_ms.is_some_and(|until| until <= now) || (over.until_reset && over.reset_ms.is_some_and(|r| r <= now));
        if timed || (over.cap.is_some() && used.is_some_and(|used| used >= cap)) {
            self.over = None;
        }
    }

    /// The mode that counts now.
    pub fn mode(&self, spec: &BudgetSpec, clock: &Clock) -> BudgetMode {
        if let Some(over) = &self.over {
            return over.mode;
        }
        if spec.turbo_until.as_deref().and_then(parse_local).is_some_and(|until| clock.local_ms() < until) {
            return BudgetMode::Turbo;
        }
        if self.mode == BudgetMode::Slow { BudgetMode::Slow } else { BudgetMode::Normal }
    }

    /// The settings of the mode that counts now.
    pub fn mode_spec(&self, spec: &BudgetSpec, more: &BudgetMore, clock: &Clock) -> ModeSpec {
        let mode = self.mode(spec, clock);
        more.modes.iter().find(|(m, _)| *m == mode).map(|(_, s)| s.clone()).unwrap_or_default()
    }

    /// No work of the factory above this share. The reserve is safe from all
    /// settings.
    fn cap(&self, spec: &BudgetSpec, more: &BudgetMore) -> f32 {
        let chosen = self.over.as_ref().and_then(|o| o.cap.or((o.mode == BudgetMode::Turbo).then_some(1.0)));
        chosen.or(more.cap).unwrap_or(1.0).min(1.0 - spec.reserve)
    }

    /// `max`: the places of all stages and loops that use the program.
    pub fn places(&self, max: u32, who: Who, spec: &BudgetSpec, more: &BudgetMore, clock: &Clock) -> Places {
        let now = clock.wall_ms;
        if let Some(hold) = &self.hold {
            // An end that is far away comes from a wrong clock.
            let until = hold.until_ms.filter(|until| *until > now && until - now <= MAX_RESET_MS);
            return match (hold.why, until) {
                (_, None) => Places::ProbeFirst,
                (HoldWhy::Login, Some(_)) => Places::None { why: "it is not signed in".into(), until_ms: None },
                (HoldWhy::Offline, until_ms) => Places::None { why: "offline: waiting to retry the API".into(), until_ms },
                (_, until_ms) => Places::None { why: "its limit of use is reached".into(), until_ms },
            };
        }
        let mode = self.mode(spec, clock);
        if mode == BudgetMode::Hold {
            return Places::None { why: "you hold it".into(), until_ms: self.over.as_ref().and_then(|o| o.until_ms) };
        }
        let cap = self.cap(spec, more);
        if who != Who::Owner
            && let Some(sample) = self.full(cap, clock)
        {
            return Places::None { why: format!("{:.0} % is used, and the rest stays for you", sample.used * 100.0), until_ms: sample.resets_ms.filter(|r| *r > now) };
        }
        if who != Who::Owner
            && let Some((used, reset)) = self.guessed(clock).filter(|(used, _)| *used >= f64::from(cap))
        {
            return Places::None { why: format!("its meter says nothing; by an estimate {:.0} % is used, and the rest stays for you", used * 100.0), until_ms: Some(reset) };
        }
        let places = self.mode_spec(spec, more, clock).places.unwrap_or(if mode == BudgetMode::Slow { 1 } else { max }).min(max);
        match who {
            Who::Exempt => Places::Up(max),
            // The person never waits behind the factory's own work.
            Who::Owner => Places::Up(places.saturating_add(1).min(max.max(1))),
            // The Planner is one run beside the places.
            Who::Planner => Places::Up(max.max(1)),
            Who::Other if places == 0 && mode == BudgetMode::Slow => self.pause(cap, clock),
            Who::Other if places == 0 => Places::None { why: "no places in this mode".into(), until_ms: None },
            Who::Other => Places::Up(places),
        }
    }

    /// A run ended because of the program.
    pub fn hit(&mut self, fault: &Fault, clock: &Clock) {
        let now = clock.wall_ms;
        // Other runs that end for the same reason are not a new trouble.
        let running = self.hold.as_ref().is_some_and(|h| h.until_ms.is_some_and(|until| until > now));
        let hold = match fault {
            Fault::Offline => {
                if running { return; }
                if self.hold.as_ref().is_none_or(|h| h.why != HoldWhy::Offline) { self.backoff = 0; }
                let wait = (30_000u64 << self.backoff.min(4)).min(5 * MIN);
                self.backoff = self.backoff.saturating_add(1);
                HoldRec { why: HoldWhy::Offline, until_ms: Some(now.saturating_add(wait)) }
            }
            Fault::Login => HoldRec { why: HoldWhy::Login, until_ms: Some(now + LOGIN_PROBE_MS) },
            Fault::Limit { resets_ms } => {
                let known = resets_ms.filter(|r| *r > now && r - now <= MAX_RESET_MS);
                if running && known.is_none() {
                    return;
                }
                // The computer slept past it: the probe is due now. The program
                // named it when it was still to come ([`reset_time`]), so a
                // probe that starts after it never says the same one again.
                let over = resets_ms.filter(|r| *r <= now && now - r <= MAX_RESET_MS);
                let until = known.or(over).unwrap_or_else(|| {
                    let wait = BACK_OFF_MS[(self.backoff as usize).min(BACK_OFF_MS.len() - 1)];
                    self.backoff = self.backoff.saturating_add(1);
                    now + wait
                });
                HoldRec { why: HoldWhy::Limit, until_ms: Some(until.min(now + PROBE_MAX_MS)) }
            }
        };
        if self.hold.is_none() {
            self.holds = self.holds.saturating_add(1);
        }
        self.hold = Some(hold);
    }

    /// A person says "try again", or a new sign-in was seen.
    pub fn try_now(&mut self) {
        if let Some(hold) = &mut self.hold {
            hold.until_ms = None;
        }
    }

    /// The probe answered.
    pub fn worked(&mut self) {
        // Limits that end are resets.
        if self.hold.as_ref().is_some_and(|h| h.why == HoldWhy::Limit) && self.over.as_ref().is_some_and(|o| o.until_reset) {
            self.over = None;
        }
        (self.hold, self.probe, self.backoff) = (None, None, 0);
    }
}

/// How the lines begin with which a program refuses to work, in lower case and
/// without a word such as `Error:` before it. Another text of a program costs
/// one try of a step, not more, so the lists are short.
struct Words {
    program: &'static str,
    limit: &'static [&'static str],
    login: &'static [&'static str],
}

const WORDS: [Words; 3] = [
    // The installed Claude Code (its own texts, December 2026).
    Words {
        program: "claude",
        limit: &["you've hit your", "claude ai usage limit reached", "claude usage limit reached", "usage limit reached", "spend limit reached", "credit balance is too low", "your credit balance is too low", "you're out of usage credits", "out of usage credits"],
        login: &["please run /login", "failed to authenticate", "not logged in", "oauth session expired", "oauth token expired", "oauth token revoked", "oauth token has expired", "invalid api key", "login expired"],
    },
    // GitHub's documentation of Copilot CLI's sign-in and of rate limits.
    Words {
        program: "copilot",
        limit: &["you have exceeded your", "you've exceeded your", "you have no quota", "quota exceeded", "you've hit a rate limit", "you have hit a rate limit", "sorry, you've hit a rate limit", "you've hit your"],
        login: &["no authentication information found", "start copilot and run the /login command", "not logged in"],
    },
    // The installed OpenCode (its own texts, December 2026).
    Words { program: "opencode", limit: &["usage limit reached", "free usage exceeded", "insufficient_quota", "usage_limit_reached"], login: &["providerautherror", "loadapikeyerror"] },
];

/// The message of `line` without `Error:`, a status number (`429`) or a length
/// of time (`5 hour`) before it. A list mark or a quote stays: then the line
/// is a text about the message.
fn message(line: &str) -> &str {
    let mut rest = line.trim();
    while let Some(after) = ["error:", "api error:"].iter().find_map(|word| rest.strip_prefix(word)) {
        rest = after.trim_start();
    }
    let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(0);
    if digits > 0 {
        rest = rest[digits..].trim_start_matches([' ', '-']);
        rest = ["hour ", "day ", "week "].iter().find_map(|unit| rest.strip_prefix(unit)).unwrap_or(rest);
    }
    rest
}

/// Only diagnostics, not prose about networking or arbitrary three-digit numbers.
fn offline(line: &str) -> bool {
    let line = line.trim_start();
    let api = line.starts_with("api error:") || line.starts_with("api request failed") || line.starts_with("http ") || line.starts_with("http error");
    let body = message(line);
    let diagnostic = api || line.starts_with("error:") || body.starts_with("getaddrinfo ") || body.starts_with("read ") || body.starts_with("connect ");
    let codes = ["enotfound", "econnreset", "eai_again", "enetunreach", "ehostunreach"];
    if body.starts_with("dns lookup failed") || body.starts_with("dns resolution failed") || body.starts_with("could not resolve host")
        || body.starts_with("temporary failure in name resolution") || body.starts_with("can't reach the api server") { return true; }
    if codes.iter().any(|code| body.starts_with(code)) || diagnostic && line.split(|c: char| !c.is_ascii_alphanumeric() && c != '_').any(|word| codes.contains(&word)) { return true; }
    api && line.split(|c: char| !c.is_ascii_digit()).find(|s| s.len() == 3).is_some_and(|s| s.starts_with('5'))
}

/// Whether a run without a report ended because of its program's limit or
/// sign-in. `tail` is the end of its output: only a message of the program
/// itself in the last lines counts, because a step can be about limits. The
/// exit code says nothing: a program can end well after such a message.
pub fn fault(program: &str, tail: &str, clock: &Clock) -> Option<Fault> {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program).to_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    let words = WORDS.iter().find(|w| w.program == name)?;
    let lines: Vec<String> = tail.lines().rev().filter(|l| !l.trim().is_empty()).take(TAIL_LINES).map(|l| l.to_lowercase().replace('’', "'")).collect();
    let find = |list: &[&str]| lines.iter().position(|line| list.iter().any(|w| message(line).starts_with(w)));
    if let Some(at) = lines.iter().position(|line| offline(line))
        && [find(words.limit), find(words.login)].into_iter().flatten().all(|other| at < other)
    { return Some(Fault::Offline); }
    match (find(words.limit), find(words.login)) {
        // The later message is the reason; the lines are from the end.
        (Some(limit), login) if login.is_none_or(|login| limit <= login) => {
            // The time stands in the same line or in the next two.
            let resets_ms = (0..=limit.min(2)).find_map(|n| reset_time(&lines[limit - n], clock));
            Some(Fault::Limit { resets_ms })
        }
        (_, Some(_)) => Some(Fault::Login),
        _ => None,
    }
}

/// `…|1800003600`, `resets 3pm`, `resets Dec 24, 3:30pm`, `reset in 2 hours 5
/// minutes` → Unix milliseconds.
fn reset_time(line: &str, clock: &Clock) -> Option<u64> {
    let believed = |ms: u64| Some(ms).filter(|ms| *ms > clock.wall_ms && ms - clock.wall_ms <= MAX_RESET_MS);
    if let Some(seconds) = line.split('|').skip(1).find_map(|p| p.trim().split(|c: char| !c.is_ascii_digit()).next().filter(|d| d.len() == 10)?.parse::<u64>().ok()) {
        return believed(seconds * 1_000);
    }
    let rest = line.split_once("resets").or_else(|| line.split_once("reset "))?.1;
    let words: Vec<&str> = rest.split(|c: char| c.is_whitespace() || matches!(c, ',' | '(' | ')')).map(|w| w.trim_matches(|c: char| !c.is_ascii_alphanumeric())).filter(|w| !w.is_empty()).take(12).collect();
    let mut words = words.into_iter().skip_while(|w| matches!(*w, "at" | "on" | "it" | "will")).peekable();
    if words.next_if_eq(&"in").is_some() {
        let mut wait = 0u64;
        let mut number: Option<u64> = None;
        for word in words {
            let digits = word.find(|c: char| !c.is_ascii_digit()).unwrap_or(word.len());
            if digits > 0 {
                number = word[..digits].parse().ok().filter(|n| *n < 10_000);
            }
            let unit = match word.as_bytes().get(digits) {
                None => continue,
                Some(b'd') => DAY,
                Some(b'h') => HOUR,
                Some(b'm') => MIN,
                Some(b's') => 1_000,
                Some(_) => break,
            };
            wait += number.take().unwrap_or(0) * unit;
        }
        return Some(wait).filter(|w| *w > 0).and_then(|w| believed(clock.wall_ms + w));
    }
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let today = local_day(clock);
    let (mut year, mut date) = (today[..4].parse::<i64>().ok()?, today[5..].to_owned());
    let mut dated = false;
    if let Some(month) = words.peek().and_then(|w| MONTHS.iter().position(|m| w.starts_with(m) && w.is_ascii())) {
        words.next();
        let day: u32 = words.next()?.trim_end_matches(|c: char| c.is_ascii_alphabetic()).parse().ok()?;
        date = format!("{:02}-{day:02}", month + 1);
        dated = true;
    }
    let words = &mut words.skip_while(|w| *w == "at");
    let minutes = match words.next() {
        Some(word) => time_of_day(word, words.next()),
        None => None,
    };
    if minutes.is_none() && !dated {
        return None;
    }
    let minutes = minutes.unwrap_or(0);
    let at = |year: i64| parse_local(&format!("{year}-{date}T{:02}:{:02}", minutes / 60, minutes % 60)).and_then(|local| u64::try_from(local - i64::from(clock.offset_min) * MIN as i64).ok());
    let mut ms = at(year)?;
    if ms <= clock.wall_ms {
        ms = if dated {
            year += 1;
            at(year)?
        } else {
            ms + DAY
        };
    }
    believed(ms)
}

/// `3pm`, `3:30pm`, `3 pm`, `15:30` → minutes of the day.
fn time_of_day(word: &str, next: Option<&str>) -> Option<u32> {
    let half = |w: &str| if w.starts_with("am") { Some(0) } else if w.starts_with("pm") { Some(12) } else { None };
    let end = word.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(word.len());
    let (time, suffix) = word.split_at(end);
    let (hour, minute) = time.split_once(':').unwrap_or((time, "0"));
    let (hour, minute): (u32, u32) = (hour.parse().ok()?, minute.parse().ok()?);
    let hour = match half(suffix).or_else(|| suffix.is_empty().then(|| next.and_then(half)).flatten()) {
        Some(add) if (1..=12).contains(&hour) => hour % 12 + add,
        None if time.contains(':') && suffix.is_empty() => hour,
        _ => return None,
    };
    (hour < 24 && minute < 60).then_some(hour * 60 + minute)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2027-01-15 08:00 UTC, local time UTC+1.
    const NOW: u64 = 1_800_000_000_000;

    fn at(wall_ms: u64) -> Clock {
        Clock { wall_ms, mono_ms: 0, offset_min: 60 }
    }

    struct B {
        b: ProgramBudget,
        spec: BudgetSpec,
        more: BudgetMore,
        now: u64,
        resets: Option<u64>,
        runs: u32,
    }

    impl B {
        /// `after`: time since the start of the window.
        fn sample(&mut self, used: f32, after: u64) {
            self.now = NOW + after;
            self.b.sample(Sample { at_ms: self.now, used, resets_ms: self.resets });
        }

        fn pace_now(&mut self) {
            self.b.pace(self.runs, &self.spec, &self.more, &at(self.now));
        }

        fn places_for(&self, who: Who, now: u64) -> Places {
            self.b.places(4, who, &self.spec, &self.more, &at(now))
        }
    }

    fn budget() -> B {
        B { b: ProgramBudget::default(), spec: BudgetSpec::default(), more: BudgetMore::default(), now: NOW, resets: None, runs: 1 }
    }

    /// A window that began now and lasts so long.
    fn with_window(ms: u64) -> B {
        let mut b = B { resets: Some(NOW + ms), ..budget() };
        b.sample(0.0, 1);
        b.pace_now();
        b
    }

    /// What a week came to.
    #[derive(Debug)]
    struct Week {
        used: f64,
        /// Hours at the end in which work waited and nothing ran.
        empty_end: f64,
        slow_hours: f64,
        first_slow: Option<f64>,
        /// The longest time in which work waited and nothing ran.
        longest_pause: f64,
        /// How often the slow mode began.
        changes: u32,
    }

    /// A whole week: `wants` says how many places have work in an hour, and
    /// `meter` whether the meter answers then. One place uses `each` of the
    /// budget in an hour; the meter says whole percents.
    fn week(each: f64, wants: fn(u64) -> u32, meter: fn(u64) -> bool) -> Week {
        week_with(None, each, wants, meter)
    }

    /// The same with so many places in the slow mode.
    fn week_with(slow: Option<u32>, each: f64, wants: fn(u64) -> u32, meter: fn(u64) -> bool) -> Week {
        week_read(slow, each, wants, meter, f64::round)
    }

    /// `whole`: how the meter makes whole percents.
    fn week_read(slow: Option<u32>, each: f64, wants: fn(u64) -> u32, meter: fn(u64) -> bool, whole: fn(f64) -> f64) -> Week {
        const STEP: u64 = 5 * MIN;
        let mut b = with_window(7 * DAY);
        b.more.modes = slow.map(|places| (BudgetMode::Slow, ModeSpec { places: Some(places), ..ModeSpec::default() })).into_iter().collect();
        let (mut used, mut week) = (0.0f64, Week { used: 0.0, empty_end: 0.0, slow_hours: 0.0, first_slow: None, longest_pause: 0.0, changes: 0 });
        let mut was = BudgetMode::Normal;
        for n in 1..(7 * DAY / STEP) {
            let (after, hour) = (n * STEP, n * STEP / HOUR);
            if meter(hour) {
                b.sample(whole(used * 100.0) as f32 / 100.0, after);
            }
            b.now = NOW + after;
            b.pace_now();
            let places = match b.places_for(Who::Other, b.now) {
                Places::Up(n) => n,
                _ => 0,
            };
            let hours = STEP as f64 / HOUR as f64;
            if b.b.mode == BudgetMode::Slow {
                week.slow_hours += hours;
                week.first_slow.get_or_insert(after as f64 / HOUR as f64);
            }
            week.changes += u32::from(b.b.mode == BudgetMode::Slow && was != BudgetMode::Slow);
            was = b.b.mode;
            week.empty_end = if places == 0 && wants(hour) > 0 { week.empty_end + hours } else { 0.0 };
            week.longest_pause = week.longest_pause.max(week.empty_end);
            b.runs = places.min(wants(hour));
            used += f64::from(b.runs) * each * hours;
        }
        week.used = used;
        week
    }

    #[test]
    fn whole_weeks_use_their_budget_to_the_end_and_never_the_reserve() {
        let steady: fn(u64) -> u32 = |_| 4;
        let burst: fn(u64) -> u32 = |h| if h < 12 { 4 } else { 2 };
        let quiet: fn(u64) -> u32 = |h| if h < 72 { 0 } else { 4 };
        let pause: fn(u64) -> u32 = |h| if (60..84).contains(&h) { 0 } else { 4 };
        let always: fn(u64) -> bool = |_| true;
        let lost: fn(u64) -> bool = |h| !(90..114).contains(&h);
        let gaps: fn(u64) -> bool = |h| h % 5 != 0;
        let cap = 1.0 - f64::from(BudgetSpec::default().reserve);
        let table = [("steady", steady, always), ("a burst at the start", burst, always), ("a quiet start", quiet, always), ("a pause of a day", pause, always), ("no meter for a day", steady, lost), ("gaps of the meter", steady, gaps)];
        for (name, wants, meter) in table {
            // Four places use 1, 2, 3 or 7 times as much as the week has.
            for each in [0.0015, 0.003, 0.0045, 0.01] {
                let could: f64 = (0..7 * 24).map(|h| f64::from(wants(h)) * each).sum();
                let week = week(each, wants, meter);
                println!("{name}, {:.2} % an hour: {week:?}, could use {could:.2}", each * 400.0);
                assert!(week.used <= cap + 0.01, "{name}, {each}: it takes from the reserve: {week:?}");
                assert!(week.used >= could.min(cap) - 0.04, "{name}, {each}: budget is left: {week:?}");
                // One place alone can use more than a week has: no mode is slower.
                assert!(each > 0.005 || week.empty_end <= 3.0, "{name}, {each}: the last hours are empty: {week:?}");
            }
        }
    }

    #[test]
    fn expensive_runs_use_the_week_evenly_with_no_place_in_the_slow_mode() {
        let cap = 1.0 - f64::from(BudgetSpec::default().reserve);
        let one: fn(u64) -> u32 = |_| 1;
        let always: fn(u64) -> bool = |_| true;
        // One place alone uses more than the week has.
        for each in [0.0064, 0.0085, 0.011, 0.02] {
            let (with_one, with_none) = (week_with(Some(1), each, one, always), week_with(Some(0), each, one, always));
            println!("one place, {:.2} % an hour: slow 1: {with_one:?}, slow 0: {with_none:?}", each * 100.0);
            assert!(with_one.used <= cap + 0.01 && with_none.used <= cap + 0.01, "{each}: {with_one:?} {with_none:?}");
            assert!(with_none.used >= cap - 0.04 && with_none.empty_end <= 3.0, "{each}: {with_none:?}");
            assert!(with_none.longest_pause <= 8.0 && with_none.changes <= 60, "{each}: {with_none:?}");
        }
        assert!(week_with(Some(1), 0.011, one, always).empty_end > 24.0, "the reason to choose none");
    }

    #[test]
    fn a_silent_meter_neither_stops_the_week_nor_takes_the_reserve() {
        let cap = 1.0 - f64::from(BudgetSpec::default().reserve);
        // Silent after 2 hours, after 60, and between them.
        type When = fn(u64) -> bool;
        let table: [(&str, When); 3] = [("from 2 h", |h| h < 2), ("from 60 h", |h| h < 60), ("20 h to 110 h", |h| !(20..110).contains(&h))];
        for (name, meter) in table {
            for (slow, places, each) in [(0, 1, 0.011), (0, 4, 0.0045), (0, 4, 0.01), (1, 4, 0.0045), (1, 4, 0.003), (1, 2, 0.0025)] {
                let wants: fn(u64) -> u32 = match places { 1 => |_| 1, 2 => |_| 2, _ => |_| 4 };
                let week = week_with(Some(slow), each, wants, meter);
                println!("silent {name}, slow {slow}, {places} x {:.2} % an hour: {week:?}", each * 100.0);
                assert!(week.used <= cap + 0.03, "{name}, {slow}, {each}: it takes from the reserve: {week:?}");
                assert!(slow > 0 || week.longest_pause <= 24.0, "{name}, {slow}, {each}: it stops: {week:?}");
                assert!(slow > 0 || week.used >= (f64::from(places) * each * 168.0).min(cap) - 0.25, "{name}, {slow}, {each}: too little: {week:?}");
            }
        }
    }

    #[test]
    fn a_silence_after_a_quiet_start_does_not_take_the_reserve() {
        // From real weeks: almost nothing ran before the meter was silent.
        let wants: [fn(u64) -> u32; 2] = [|h| if h < 2 { 0 } else { 5 }, |h| if h < 2 { 0 } else { 5 * u32::from(h % 7 < 5) }];
        for each in [0.0042, 0.0064, 0.0109] {
            for wants in wants {
                let week = week_with(Some(0), each, wants, |h| h < 2);
                println!("quiet, then silent, 5 x {:.2} % an hour: {week:?}", each * 100.0);
                assert!(week.used <= 0.98 && week.used >= 0.3 && week.longest_pause <= 24.0, "{each}: {week:?}");
            }
        }
    }

    #[test]
    fn a_meter_that_rounds_down_does_not_make_runs_cheap() {
        // One run in the first hours, and the meter still says 0 %.
        for each in [0.0047, 0.0064] {
            let week = week_read(Some(0), each, |h| if h < 2 { 1 } else { 5 }, |h| h < 1, f64::floor);
            println!("rounded down, then silent, 5 x {:.2} % an hour: {week:?}", each * 100.0);
            assert!(week.used <= 0.98 && week.used >= 0.3 && week.longest_pause <= 24.0, "{each}: {week:?}");
        }
    }

    #[test]
    fn the_time_alone_does_not_change_the_state() {
        // The state is written when it changes: not in each look.
        let mut b = with_window(7 * DAY);
        b.runs = 2;
        b.sample(0.05, 5 * HOUR);
        b.pace_now();
        for silent in [MIN, 8 * HOUR] {
            b.now = NOW + 5 * HOUR + silent;
            b.pace_now();
            let before = b.b.clone();
            for _ in 0..10 {
                b.now += 2_000;
                b.pace_now();
            }
            assert_eq!(b.b, before, "{silent}");
        }
        assert_eq!(b.b.work(b.now), 2 * (8 * HOUR + 20_000), "and no work is lost");
    }

    #[test]
    fn a_small_sample_before_a_silence_is_not_stretched() {
        // From a real week.
        let mut b = with_window(7 * DAY);
        b.more.modes = vec![(BudgetMode::Slow, ModeSpec { places: Some(0), ..ModeSpec::default() })];
        for (used, minutes) in [(0.03, 60), (0.05, 75), (0.05, 80)] {
            b.sample(used, minutes * MIN);
            b.pace_now();
        }
        let mut stopped = 0;
        for n in (80..48 * 60).step_by(5) {
            b.now = NOW + n * MIN;
            b.pace_now();
            b.runs = u32::from(b.b.mode == BudgetMode::Normal);
            assert!(n > 3 * 60 || b.b.mode == BudgetMode::Normal, "slow after {n} minutes");
            stopped = if b.b.mode == BudgetMode::Slow { stopped + 5 } else { 0 };
            assert!(stopped < 24 * 60, "it stays slow without a sample");
        }
    }

    #[test]
    fn a_pause_says_when_it_goes_on() {
        let mut b = with_window(7 * DAY);
        b.more.modes = vec![(BudgetMode::Slow, ModeSpec { places: Some(0), ..ModeSpec::default() })];
        b.sample(0.3, 24 * HOUR);
        b.pace_now();
        let Places::None { why, until_ms: Some(until) } = b.places_for(Who::Other, b.now) else { panic!() };
        assert!(why.starts_with("it waits for the even use of the week, and goes on at about ") && !why.contains("no places"), "{why}");
        // It is true, a few samples later.
        let (mut end, mut at_ms) = (None, 24 * HOUR);
        while end.is_none() {
            at_ms += 5 * MIN;
            b.sample(0.3, at_ms);
            b.pace_now();
            end = (b.b.mode == BudgetMode::Normal).then_some(b.now);
        }
        assert!(end.unwrap().abs_diff(until) <= 15 * MIN, "{} minutes", end.unwrap().abs_diff(until) / MIN);
        // The person's work and what a person let through do not wait.
        b.b.mode = BudgetMode::Slow;
        assert!(matches!((b.places_for(Who::Owner, b.now), b.places_for(Who::Exempt, b.now)), (Places::Up(1), Places::Up(4))));
        // Somebody chose the slow mode: then no line ends it.
        b.b.over = Some(Override { mode: BudgetMode::Slow, by: "you".into(), ..Override::default() });
        assert!(matches!(b.places_for(Who::Other, b.now), Places::None { why, until_ms: None } if why.contains("you chose")));
    }

    #[test]
    fn a_small_sample_soon_after_the_reset_decides_nothing() {
        // Used, hours after the reset (the first is from a real week).
        for (used, hours) in [(0.03, 1.5), (0.05, 2.0), (0.08, 5.0), (0.10, 8.0)] {
            let mut b = with_window(7 * DAY);
            b.sample(used, (hours * HOUR as f64) as u64);
            b.pace_now();
            assert_eq!(b.b.mode, BudgetMode::Normal, "{used} after {hours} h");
        }
        let mut b = with_window(7 * DAY);
        b.sample(0.3, 12 * HOUR);
        b.pace_now();
        assert_eq!(b.b.mode, BudgetMode::Slow, "much too fast is seen on the first day");
    }

    #[test]
    fn a_meter_that_is_silent_does_not_hide_a_fast_pace() {
        let mut b = with_window(7 * DAY);
        b.sample(0.37, 60 * HOUR);
        b.pace_now();
        assert_eq!(b.b.mode, BudgetMode::Normal);
        b.now = NOW + 150 * HOUR;
        b.pace_now();
        assert_eq!(b.b.mode, BudgetMode::Slow, "as fast as before, it is above its line now");
    }

    #[test]
    fn speed_against_the_time_left_with_hysteresis() {
        let mut b = with_window(5 * HOUR); // the window resets in 5 h and lasts 5 h
        b.sample(0.10, HOUR);
        b.pace_now();
        assert_eq!(b.b.mode, BudgetMode::Normal, "10 % after 20 % of the time");
        b.sample(0.50, 2 * HOUR);
        b.pace_now();
        assert_eq!(b.b.mode, BudgetMode::Slow, "at this speed the end comes too early");
        b.sample(0.51, 3 * HOUR);
        b.pace_now();
        b.pace_now();
        assert_eq!(b.b.mode, BudgetMode::Slow, "not back at once");
        b.sample(0.52, 4 * HOUR);
        b.pace_now();
        assert_eq!(b.b.mode, BudgetMode::Normal);
    }

    #[test]
    fn offline_is_a_provider_error_not_a_test_about_networking() {
        for program in ["claude", "opencode", "copilot"] {
            for line in ["API Error: Can't reach the API server (ENOTFOUND)", "Error: read ECONNRESET", "getaddrinfo EAI_AGAIN api.example.org", "DNS lookup failed", "API Error: 529 overloaded", "HTTP 503 Service Unavailable", "API request failed with status code 502"] {
                assert_eq!(fault(program, line, &at(NOW)), Some(Fault::Offline), "{line}");
            }
            for line in ["Fixed ENOTFOUND in tests", "500 tests passed", "API Error: 403 forbidden", "HTTP 429", "Test: DNS lookup failed", "# API Error: 502"] {
                assert_eq!(fault(program, line, &at(NOW)), None, "{line}");
            }
        }
    }

    #[test]
    fn offline_backoff_is_shared_capped_and_reset_on_recovery() {
        let mut b = budget();
        let mut now = NOW;
        for seconds in [30, 60, 120, 240, 300, 300] {
            for _ in 0..4 { b.b.hit(&Fault::Offline, &at(now)); }
            let next = now + seconds * 1000;
            assert!(matches!(b.places_for(Who::Owner, now), Places::None { why, until_ms: Some(t) } if why.contains("offline") && t == next));
            assert_eq!(b.places_for(Who::Other, next), Places::ProbeFirst);
            now = next;
        }
        b.b.worked();
        b.b.hit(&Fault::Offline, &at(now));
        assert_eq!(b.b.hold.unwrap().until_ms, Some(now + 30_000));
    }

    #[test]
    fn one_small_test_before_all_start_again() {
        let mut b = budget();
        b.b.hit(&Fault::Limit { resets_ms: Some(NOW + HOUR) }, &at(NOW));
        assert!(matches!(b.places_for(Who::Other, NOW), Places::None { until_ms: Some(t), .. } if t == NOW + HOUR));
        assert_eq!(b.places_for(Who::Other, NOW + HOUR + MIN), Places::ProbeFirst);
        assert_eq!(b.places_for(Who::Owner, NOW + HOUR + MIN), Places::ProbeFirst);
        b.b.worked();
        assert_eq!(b.places_for(Who::Other, NOW + HOUR + MIN), Places::Up(4));
    }

    #[test]
    fn a_limit_message_is_found_for_each_program() {
        let limit = |program: &str, tail: &str| match fault(program, tail, &at(NOW)) {
            Some(Fault::Limit { resets_ms }) => resets_ms,
            other => panic!("{program}: {other:?}"),
        };
        // 3pm local is 14:00 UTC; it is 9:00 local now.
        assert_eq!(limit("claude", include_str!("testdata/limits/claude-reset.txt")), Some(NOW + 6 * HOUR));
        assert_eq!(limit("C:\\bin\\claude.exe", include_str!("testdata/limits/claude-epoch.txt")), Some(NOW + HOUR));
        assert_eq!(limit("claude", include_str!("testdata/limits/claude-none.txt")), None);
        assert_eq!(limit("opencode", include_str!("testdata/limits/opencode-reset.txt")), Some(NOW + 2 * HOUR + 5 * MIN));
        assert_eq!(limit("opencode", include_str!("testdata/limits/opencode-none.txt")), None);
        assert_eq!(limit("copilot", include_str!("testdata/limits/copilot-reset.txt")), Some(NOW + 15 * HOUR));
        assert_eq!(limit("copilot", include_str!("testdata/limits/copilot-none.txt")), None);
        for (program, tail) in [("claude", include_str!("testdata/limits/claude-login.txt")), ("claude", include_str!("testdata/limits/claude-login-ended.txt")), ("opencode", include_str!("testdata/limits/opencode-login.txt")), ("copilot", include_str!("testdata/limits/copilot-login.txt"))] {
            assert_eq!(fault(program, tail, &at(NOW)), Some(Fault::Login), "{program}");
        }
        assert_eq!(fault("my-tool", "usage limit reached", &at(NOW)), None, "a program whose words nobody knows");
    }

    #[test]
    fn reset_times() {
        let time = |text: &str| reset_time(text, &at(NOW)).map(|ms| (ms - NOW) / MIN);
        for (text, minutes) in [("resets 3:30pm (europe/berlin)", 390), ("resets at 10:15", 75), ("resets 8am", 23 * 60), ("resets 12am", 15 * 60), ("resets jan 16, 3pm", 30 * 60), ("resets jan 16 at 9am", 24 * 60), ("reset in 2h 5m", 125), ("resets in 45 minutes.", 45)] {
            assert_eq!(time(text), Some(minutes), "{text}");
        }
        for text in ["resets soon", "resets", "resets 25pm", "resets jan 14", "resets feb 31", "reset in a while", "resets jan 30, 3pm", "resets märz 3"] {
            assert_eq!(time(text), None, "{text}");
        }
    }

    #[test]
    fn text_about_limits_in_the_task_is_no_limit() {
        let tail = format!("usage limit reached\n{}", "a line of work\n".repeat(41));
        assert_eq!(fault("claude", &tail, &at(NOW)), None);
        for tail in [
            "Claude AI usage limit reached|1800003600\nI wrote this message in the notes.\nThe tests pass.\nOne step is left.\nIt stopped here.",
            "Now the page says \"You've hit your usage limit\".",
            "The step: show \"usage limit reached\" in red.",
            "- not logged in: show the sign-in page",
        ] {
            for program in ["claude", "copilot", "opencode"] {
                assert_eq!(fault(program, tail, &at(NOW)), None, "{program}: {tail}");
            }
        }
    }

    #[test]
    fn a_long_limit_is_tried_early() {
        let mut b = budget();
        b.b.hit(&Fault::Limit { resets_ms: Some(NOW + 7 * DAY) }, &at(NOW));
        assert!(matches!(b.places_for(Who::Other, NOW + 4 * HOUR), Places::None { until_ms: Some(t), .. } if t == NOW + 5 * HOUR));
        assert_eq!(b.places_for(Who::Other, NOW + 5 * HOUR + MIN), Places::ProbeFirst);
    }

    #[test]
    fn a_limit_that_is_reset_early_is_tried_at_once() {
        let resets = NOW + 3 * DAY;
        let see = |b: &mut ProgramBudget, minute: u64, used: f32| b.sample(Sample { at_ms: NOW + minute * MIN, used, resets_ms: Some(resets) });
        let places = |b: &ProgramBudget, minute: u64| b.places(4, Who::Other, &BudgetSpec::default(), &BudgetMore::default(), &at(NOW + minute * MIN));
        let held = || {
            let mut b = ProgramBudget::default();
            see(&mut b, 0, 1.0);
            b.hit(&Fault::Limit { resets_ms: Some(resets) }, &at(NOW + MIN));
            assert!(matches!(places(&b, 2), Places::None { .. }));
            b
        };
        // The same reset time, and much less use.
        let mut b = held();
        see(&mut b, 85, 0.0);
        assert_eq!(places(&b, 85), Places::ProbeFirst);
        // It still does not work: the next samples do not try it each minute.
        b.hit(&Fault::Limit { resets_ms: Some(resets) }, &at(NOW + 86 * MIN));
        for minute in 87..100 {
            see(&mut b, minute, 0.0);
            assert!(matches!(places(&b, minute), Places::None { .. }));
        }
        // The limit of another window: the use of the week stays as it was.
        let mut b = ProgramBudget::default();
        see(&mut b, 0, 0.40);
        b.hit(&Fault::Limit { resets_ms: Some(NOW + 4 * HOUR) }, &at(NOW + MIN));
        for (minute, used) in [(2, 0.41), (3, 0.40), (4, 0.42)] {
            see(&mut b, minute, used);
            assert!(matches!(places(&b, minute), Places::None { .. }), "{used}");
        }
        // Nobody signs in because of a meter.
        let mut b = ProgramBudget::default();
        see(&mut b, 0, 1.0);
        b.hit(&Fault::Login, &at(NOW + MIN));
        see(&mut b, 2, 0.0);
        assert!(matches!(places(&b, 2), Places::None { .. }));
        // "Until the reset" ends with it.
        let mut b = held();
        b.over = Some(Override { mode: BudgetMode::Hold, until_reset: true, reset_ms: Some(resets), ..Override::default() });
        see(&mut b, 80, 0.94);
        assert!(b.over.is_some());
        see(&mut b, 85, 0.0);
        assert!(b.over.is_none());
    }

    #[test]
    fn a_limit_without_a_time_backs_off() {
        let mut b = budget();
        let mut now = NOW;
        for wait in [30 * MIN, HOUR, 2 * HOUR, 4 * HOUR, 5 * HOUR, 5 * HOUR] {
            b.b.hit(&Fault::Limit { resets_ms: None }, &at(now));
            // A second run that ends for the same reason changes nothing.
            b.b.hit(&Fault::Limit { resets_ms: None }, &at(now + MIN));
            assert_eq!(b.b.hold.as_ref().unwrap().until_ms, Some(now + wait));
            now += wait;
            assert_eq!(b.places_for(Who::Other, now), Places::ProbeFirst);
        }
        assert_eq!(b.b.holds, 1, "one trouble");
    }

    #[test]
    fn a_sleep_past_the_reset_does_not_wait_again() {
        let mut b = budget();
        // Three runs hit it before the sleep, and all are read after it.
        for _ in 0..3 {
            b.b.hit(&Fault::Limit { resets_ms: Some(NOW - HOUR) }, &at(NOW));
            assert_eq!(b.places_for(Who::Other, NOW), Places::ProbeFirst, "one small run, and at once");
        }
        assert_eq!((b.b.holds, b.b.backoff), (1, 0));
        // The probe meets a limit without a time: now it waits.
        b.b.hit(&Fault::Limit { resets_ms: None }, &at(NOW));
        assert_eq!(b.b.hold.unwrap().until_ms, Some(NOW + 30 * MIN));
    }

    #[test]
    fn a_reset_time_over_8_days_away_is_not_believed() {
        for resets in [NOW - 9 * DAY, NOW + 9 * DAY] {
            let mut b = budget();
            b.b.hit(&Fault::Limit { resets_ms: Some(resets) }, &at(NOW));
            assert_eq!(b.b.hold.unwrap().until_ms, Some(NOW + 30 * MIN));
        }
        let mut b = budget();
        b.b.hit(&Fault::Limit { resets_ms: Some(NOW + HOUR) }, &at(NOW));
        assert_eq!(b.places_for(Who::Other, NOW - 30 * DAY), Places::ProbeFirst, "a clock that went back a month does not hold for a month");
    }

    #[test]
    fn a_login_fault_is_its_own_pause() {
        let mut b = budget();
        b.b.hit(&Fault::Login, &at(NOW));
        assert!(matches!(b.places_for(Who::Owner, NOW), Places::None { until_ms: None, .. }), "no end time");
        assert_eq!(b.places_for(Who::Other, NOW + 15 * MIN), Places::ProbeFirst);
        b.b.hit(&Fault::Login, &at(NOW + 15 * MIN));
        assert!(matches!(b.places_for(Who::Other, NOW + 16 * MIN), Places::None { .. }));
        b.b.try_now();
        assert_eq!(b.places_for(Who::Other, NOW + 16 * MIN), Places::ProbeFirst);
        assert_eq!(b.b.backoff, 0);
    }

    #[test]
    fn an_old_sample_is_unknown_and_not_low() {
        let mut b = with_window(5 * HOUR);
        b.sample(0.6, HOUR);
        b.pace_now();
        assert_eq!((b.b.mode, b.b.used(&at(b.now))), (BudgetMode::Slow, Some(0.6)));
        b.now += 16 * MIN;
        b.pace_now();
        assert_eq!((b.b.mode, b.b.used(&at(b.now))), (BudgetMode::Slow, None), "nobody knows that it is better");
        assert_eq!(b.places_for(Who::Other, b.now), Places::Up(1));
    }

    fn turbo() -> Override {
        Override { mode: BudgetMode::Turbo, by: "you".into(), ..Override::default() }
    }

    #[test]
    fn turbo_ends_at_its_time_or_after_a_reset() {
        let mut b = budget();
        b.b.over = Some(Override { until_ms: Some(NOW + HOUR), ..turbo() });
        b.pace_now();
        assert_eq!(b.b.mode(&b.spec, &at(b.now)), BudgetMode::Turbo);
        b.now += HOUR;
        b.pace_now();
        assert_eq!(b.b.over, None);
        let mut b = with_window(5 * HOUR);
        b.b.over = Some(Override { until_reset: true, ..turbo() });
        b.pace_now();
        assert!(b.b.over.is_some());
        b.now += 5 * HOUR;
        b.pace_now();
        assert_eq!(b.b.over, None);
        let mut b = budget();
        b.b.over = Some(Override { until_reset: true, ..turbo() });
        b.b.hit(&Fault::Limit { resets_ms: None }, &at(NOW));
        b.b.worked();
        assert_eq!(b.b.over, None, "with no meter, the end of a limit is the reset");
        b.spec.turbo_until = Some("2027-01-15T10:00:00".into());
        assert_eq!(b.b.mode(&b.spec, &at(NOW)), BudgetMode::Turbo, "it is 9:00 local");
        assert_eq!(b.b.mode(&b.spec, &at(NOW + HOUR)), BudgetMode::Normal);
    }

    #[test]
    fn an_override_ends_at_its_cap() {
        let mut b = with_window(5 * HOUR);
        b.b.over = Some(Override { cap: Some(0.5), ..turbo() });
        b.sample(0.4, HOUR);
        b.pace_now();
        assert!(b.b.over.is_some());
        b.sample(0.5, HOUR + MIN);
        b.pace_now();
        assert_eq!((b.b.over.is_none(), b.b.mode), (true, BudgetMode::Slow));
    }

    #[test]
    fn the_reserve_is_only_for_the_owner_in_each_mode() {
        for mode in [BudgetMode::Normal, BudgetMode::Turbo, BudgetMode::Slow] {
            let mut b = with_window(5 * HOUR);
            b.sample(0.96, 4 * HOUR);
            b.b.over = Some(Override { mode, cap: Some(1.0), ..turbo() });
            for who in [Who::Other, Who::Planner, Who::Exempt] {
                assert!(matches!(b.places_for(who, b.now), Places::None { until_ms: Some(_), .. }), "{mode:?} {who:?}");
            }
            assert!(matches!(b.places_for(Who::Owner, b.now), Places::Up(n) if n > 0), "{mode:?}");
        }
    }

    #[test]
    fn the_mode_gives_places_model_and_planner_interval() {
        let mut b = budget();
        let slow = ModeSpec { places: Some(2), planner_every_ms: Some(4 * HOUR), model: Some("small".into()) };
        b.more.modes = vec![(BudgetMode::Slow, slow.clone())];
        assert_eq!((b.places_for(Who::Other, NOW), b.b.mode_spec(&b.spec, &b.more, &at(NOW))), (Places::Up(4), ModeSpec::default()));
        b.b.mode = BudgetMode::Slow;
        assert_eq!((b.places_for(Who::Other, NOW), b.places_for(Who::Owner, NOW)), (Places::Up(2), Places::Up(3)));
        assert_eq!(b.b.mode_spec(&b.spec, &b.more, &at(NOW)), slow);
        b.more.modes.clear();
        assert_eq!(b.places_for(Who::Other, NOW), Places::Up(1), "one place when the file says nothing");
    }

    #[test]
    fn an_exempt_step_ignores_slow_but_never_a_limit() {
        let mut b = budget();
        b.b.mode = BudgetMode::Slow;
        assert_eq!(b.places_for(Who::Exempt, NOW), Places::Up(4));
        b.b.hit(&Fault::Limit { resets_ms: None }, &at(NOW));
        assert!(matches!(b.places_for(Who::Exempt, NOW), Places::None { .. }));
    }

    #[test]
    fn a_meter_that_stops_keeps_the_reserve_until_the_reset() {
        let (spec, more) = (BudgetSpec::default(), BudgetMore::default());
        let mut b = ProgramBudget::default();
        b.sample(Sample { at_ms: NOW, used: 0.96, resets_ms: Some(NOW + 3 * HOUR) });
        let places = |b: &ProgramBudget, after: u64| b.places(4, Who::Other, &spec, &more, &at(NOW + after));
        for after in [0, 16 * MIN, 2 * HOUR] {
            assert!(matches!(places(&b, after), Places::None { .. }), "{after}");
        }
        assert_eq!(places(&b, 3 * HOUR + 1), Places::Up(4), "after the reset");
        // Without a reset time the shortest window counts.
        b.samples = vec![Sample { at_ms: NOW, used: 0.96, resets_ms: None }];
        assert!(matches!(places(&b, 4 * HOUR), Places::None { .. }));
        assert_eq!(places(&b, 6 * HOUR), Places::Up(4));
    }

    #[test]
    fn slow_ends_at_the_reset_also_without_a_meter() {
        let (spec, more) = (BudgetSpec::default(), BudgetMore::default());
        let mut b = ProgramBudget::default();
        b.sample(Sample { at_ms: NOW, used: 0.6, resets_ms: Some(NOW + 4 * HOUR) });
        b.pace(1, &spec, &more, &at(NOW));
        assert_eq!(b.mode, BudgetMode::Slow);
        b.pace(1, &spec, &more, &at(NOW + 3 * HOUR));
        assert_eq!(b.mode, BudgetMode::Slow);
        b.pace(1, &spec, &more, &at(NOW + 4 * HOUR + 1));
        assert_eq!(b.mode, BudgetMode::Normal);
    }
}
