//! Guards: a floor for free space, memory or any number. At the early level a
//! loop can start to help; below the floor no new work starts.

use super::MIN;
use super::spec::GuardSpec;

/// Above the early level for this long before it is good again.
const GOOD_AFTER_MS: u64 = 2 * MIN;
/// The speed of the last minutes, and how far ahead it is believed.
const LOOK_BACK_MS: u64 = 5 * MIN;
const LOOK_AHEAD_MS: u64 = 10 * MIN;
/// Still below the floor: its loop starts again after this time.
const START_AGAIN_MS: u64 = 60 * MIN;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GuardLevel {
    #[default]
    Good,
    Early,
    Floor,
}

data! {
    pub struct GuardRec {
        pub level: GuardLevel,
        /// Active time since which the value is above the early level.
        pub good_since_active: Option<u64>,
        /// (active time, value), oldest first, the last minutes.
        #[serde(with = "crate::works::finite::pairs")]
        pub history: Vec<(u64, f64)>,
        /// Its loop was started for this trouble.
        pub started: bool,
        pub started_active: Option<u64>,
        /// Nobody can say the value.
        pub unknown: bool,
    }
}

fn early(spec: &GuardSpec) -> f64 {
    spec.early.unwrap_or(spec.floor * 1.5)
}

/// Whether the floor is near at the speed of the last minutes.
fn falls_fast(rec: &GuardRec, spec: &GuardSpec) -> bool {
    // From the highest value: an older low one would hide the fall.
    let (Some((from, before)), Some((to, now))) = (rec.history.iter().max_by(|a, b| a.1.total_cmp(&b.1)), rec.history.last()) else { return false };
    // Two values close together say nothing about a speed.
    let took = to.saturating_sub(*from);
    // A value under this one after the highest: it rises again.
    if took < MIN || now >= before || rec.history.iter().any(|(at, value)| at > from && value < now) {
        return false;
    }
    let left = (now - spec.floor) / ((before - now) / took as f64);
    left <= LOOK_AHEAD_MS as f64
}

/// Takes a value over; `Some`: the level changed. A value that nobody knows
/// changes nothing and holds nothing.
pub fn step(rec: &mut GuardRec, spec: &GuardSpec, value: Option<f64>, active_ms: u64) -> Option<GuardLevel> {
    rec.unknown = value.is_none_or(|v| !v.is_finite());
    let value = value.filter(|v| v.is_finite())?;
    if rec.history.last().is_none_or(|(at, _)| active_ms > *at) {
        rec.history.push((active_ms, value));
    }
    // One value from before the window stays: it is where the speed starts.
    while rec.history.len() > 2 && active_ms.saturating_sub(rec.history[1].0) >= LOOK_BACK_MS {
        rec.history.remove(0);
    }
    let over = rec.history.len().saturating_sub(400);
    rec.history.drain(..over);
    let now = if value < spec.floor {
        GuardLevel::Floor
    } else if value < early(spec) || falls_fast(rec, spec) {
        GuardLevel::Early
    } else {
        GuardLevel::Good
    };
    let before = rec.level;
    if now != GuardLevel::Good {
        rec.good_since_active = None;
        // From the floor to the early level only when it is really better.
        rec.level = if before == GuardLevel::Floor && now == GuardLevel::Early && value < (spec.floor + early(spec)) / 2.0 { before } else { now };
    } else if before != GuardLevel::Good {
        let since = *rec.good_since_active.get_or_insert(active_ms);
        if active_ms.saturating_sub(since) >= GOOD_AFTER_MS {
            *rec = GuardRec { history: std::mem::take(&mut rec.history), ..GuardRec::default() };
        }
    }
    (rec.level != before).then_some(rec.level)
}

/// Whether to start the guard's loop now: once for one trouble, and again
/// each hour while the value stays below the floor.
pub fn start_now(rec: &mut GuardRec, active_ms: u64) -> bool {
    let again = rec.level == GuardLevel::Floor && rec.started_active.is_some_and(|at| active_ms.saturating_sub(at) >= START_AGAIN_MS);
    if rec.level == GuardLevel::Good || (rec.started && !again) {
        return false;
    }
    (rec.started, rec.started_active) = (true, Some(active_ms));
    true
}

/// Whether the guard holds new work of a stage. A loop has no stage: "".
pub fn holds(spec: &GuardSpec, level: GuardLevel, stage: &str) -> bool {
    level == GuardLevel::Floor && (spec.stages.is_empty() || spec.stages.iter().any(|s| s == stage)) && !spec.except.iter().any(|s| s == stage)
}

#[cfg(test)]
mod tests {
    use super::super::spec::Watch;
    use super::*;

    struct Sim {
        spec: GuardSpec,
        rec: GuardRec,
        active: u64,
    }

    impl Sim {
        fn see(&mut self, value: f64) -> Option<GuardLevel> {
            self.active += 1_000;
            step(&mut self.rec, &self.spec, Some(value), self.active)
        }

        fn wait(&mut self, ms: u64) {
            self.active += ms;
        }

        fn level(&self) -> GuardLevel {
            self.rec.level
        }
    }

    fn disk_guard(floor: f64) -> Sim {
        Sim { spec: GuardSpec { id: "disk".into(), watch: Watch::Disk(String::new()), floor, ..GuardSpec::default() }, rec: GuardRec::default(), active: 0 }
    }

    #[test]
    fn a_guard_has_an_early_level_a_fast_fall_and_no_flicker() {
        let mut g = disk_guard(10.0); // early 15
        assert_eq!(g.see(40.0), None);
        assert_eq!(g.see(14.0), Some(GuardLevel::Early));
        assert_eq!(g.see(9.0), Some(GuardLevel::Floor));
        assert_eq!(g.see(16.0), None, "above the early level for 2 minutes first");
        g.wait(2 * MIN);
        assert_eq!(g.see(16.0), Some(GuardLevel::Good));
        for n in 0..5 {
            g.wait(MIN);
            g.see(60.0 - 9.0 * f64::from(n));
        }
        assert_eq!(g.level(), GuardLevel::Early, "24 GB, but it falls 9 GB each minute");
    }

    #[test]
    fn a_value_around_the_floor_does_not_flicker() {
        let mut g = disk_guard(10.0);
        let changes = (0..200).filter(|n| g.see(if n % 2 == 0 { 9.9 } else { 10.1 }).is_some()).count();
        assert_eq!((changes, g.level()), (1, GuardLevel::Floor));
        assert_eq!(g.see(13.0), Some(GuardLevel::Early));
    }

    #[test]
    fn early_starts_the_loop_of_the_guard_once() {
        let mut g = disk_guard(10.0);
        g.see(40.0);
        assert!(!start_now(&mut g.rec, g.active));
        g.see(14.0);
        assert_eq!((0..100).filter(|n| start_now(&mut g.rec, g.active + n * MIN)).count(), 1);
        g.see(9.0);
        assert!(start_now(&mut g.rec, g.active + 2 * 60 * MIN), "still below the floor after an hour");
    }

    #[test]
    fn floor_holds_only_its_stages_and_not_its_exceptions() {
        let spec = |stages: &[&str], except: &[&str]| GuardSpec { stages: stages.iter().map(|s| (*s).to_owned()).collect(), except: except.iter().map(|s| (*s).to_owned()).collect(), ..GuardSpec::default() };
        assert!(holds(&spec(&[], &[]), GuardLevel::Floor, "build"));
        assert!(!holds(&spec(&[], &[]), GuardLevel::Early, "build"), "early holds nothing");
        assert!(!holds(&spec(&["build"], &[]), GuardLevel::Floor, "check"));
        assert!(!holds(&spec(&[], &["check"]), GuardLevel::Floor, "check"));
    }

    #[test]
    fn an_unknown_value_holds_nothing_and_says_so() {
        let mut g = disk_guard(10.0);
        for value in [None, Some(f64::NAN)] {
            assert_eq!(step(&mut g.rec, &g.spec, value, 5), None);
            assert!(g.rec.unknown && !holds(&g.spec, g.rec.level, "build"));
        }
    }

    #[test]
    fn each_drive_has_its_own_floor() {
        let (mut c, mut d) = (disk_guard(10.0), disk_guard(50.0));
        assert_eq!((c.see(30.0), d.see(30.0)), (None, Some(GuardLevel::Floor)));
    }
}
