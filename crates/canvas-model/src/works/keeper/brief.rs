//! When the daily brief is due, and which finished work the weekly check
//! shows. The text itself is `works::calm`'s.

use sha2::{Digest, Sha256};

use super::Clock;
use super::queue::WorkItem;
use super::state::{Engine, KeeperState};
use super::when::{local_day, local_minute};

/// Finished work that the owner looks at each week.
const SAMPLES: usize = 2;

/// The local day whose brief goes out now. The caller puts it into
/// `brief_day` in the same write as the effect, so a day has one.
pub fn due(state: &KeeperState, at_minutes: u32, clock: &Clock) -> Option<String> {
    if !state.approved || matches!(state.engine, Engine::HandedOver { .. }) {
        return None;
    }
    let day = local_day(clock);
    let minutes = local_minute(clock).rem_euclid(24 * 60);
    // A brief day in the far future comes from a wrong clock.
    let tomorrow = local_day(&Clock { wall_ms: clock.wall_ms.checked_add(super::DAY)?, ..*clock });
    let sent = !state.brief_day.is_empty() && state.brief_day <= tomorrow && day <= state.brief_day;
    (minutes >= i64::from(at_minutes) && !sent).then_some(day)
}

/// Two of the todos that were done without the person: the same two all week.
pub fn samples(done: &[WorkItem], week: u32, key: &str) -> Vec<String> {
    let mut all: Vec<(Vec<u8>, &str)> = done.iter().map(|i| (Sha256::new().chain_update(key).chain_update([0]).chain_update(week.to_le_bytes()).chain_update(&i.id).finalize().to_vec(), i.id.as_str())).collect();
    all.sort();
    all.into_iter().take(SAMPLES).map(|(_, id)| id.to_owned()).collect()
}

#[cfg(test)]
mod tests {
    use super::super::{DAY, HOUR, MIN};
    use super::*;

    /// 2027-01-15 07:59 UTC.
    const NOW: u64 = 1_800_000_000_000 - MIN;

    fn at(wall_ms: u64) -> Clock {
        Clock { wall_ms, ..Clock::default() }
    }

    fn state() -> KeeperState {
        KeeperState { approved: true, brief_day: "2027-01-14".into(), ..KeeperState::default() }
    }

    #[test]
    fn a_clock_beyond_the_supported_calendar_never_sends_a_brief() {
        assert_eq!(due(&state(), 0, &at(u64::MAX)), None);
    }

    #[test]
    fn one_brief_a_day_also_after_a_clock_change() {
        let mut s = state();
        assert_eq!(due(&s, 8 * 60, &at(NOW)), None);
        assert_eq!(due(&s, 8 * 60, &at(NOW + MIN)).as_deref(), Some("2027-01-15"));
        s.brief_day = "2027-01-15".into();
        for wall in [NOW + MIN, NOW + 5 * HOUR, NOW + 5 * MIN - DAY] {
            assert_eq!(due(&s, 8 * 60, &at(wall)), None);
        }
        assert_eq!(due(&s, 8 * 60, &at(NOW + 2 * MIN + DAY)).as_deref(), Some("2027-01-16"));
        s.brief_day = "2031-01-01".into();
        assert!(due(&s, 8 * 60, &at(NOW + MIN)).is_some(), "a day from a wrong clock does not stop the briefs for years");
    }

    #[test]
    fn a_machine_that_was_off_at_eight_gets_it_once_at_start() {
        let s = KeeperState { brief_day: "2027-01-09".into(), ..state() };
        assert_eq!(due(&s, 8 * 60, &at(NOW + 9 * HOUR)).as_deref(), Some("2027-01-15"), "one, not six");
    }

    #[test]
    fn no_brief_before_the_first_approval() {
        assert_eq!(due(&KeeperState { approved: false, ..state() }, 0, &at(NOW)), None);
    }

    #[test]
    fn a_paused_factory_still_sends_its_brief() {
        let paused = Engine::Paused { by: "you".into(), why: String::new(), since_ms: 1 };
        assert!(due(&KeeperState { engine: paused, ..state() }, 0, &at(NOW)).is_some());
    }

    #[test]
    fn two_samples_once_a_week_and_stable() {
        let done: Vec<WorkItem> = (0..9).map(|n| WorkItem { id: format!("APP-{n}"), ..WorkItem::default() }).collect();
        let mut other = done.clone();
        other.reverse();
        assert_eq!((samples(&done, 3, "k").len(), samples(&done, 3, "k")), (2, samples(&other, 3, "k")));
        assert!((4..12).any(|week| samples(&done, week, "k") != samples(&done, 3, "k")));
        assert_eq!(samples(&done[..1], 3, "k"), ["APP-0"]);
    }
}
