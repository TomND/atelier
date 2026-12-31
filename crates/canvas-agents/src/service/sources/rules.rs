//! What a ticket and its request do to each other, and when a source is
//! asked again: pure functions of states and times.

use canvas_model::works::sources::TicketState;

const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 60 * MINUTE_MS;

/// What follows from the states of both sides.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sync {
    /// Both sides have it: it is the new base.
    Agree(TicketState),
    /// Only our side moved: the source may hear it.
    Send(TicketState),
    /// Only their side moved: the person is offered to follow.
    Offer(TicketState),
    /// Both sides moved, not to the same state: a person decides.
    Ask { ours: TicketState, theirs: TicketState },
}

/// `base`: the last state both sides had. A state this version does not
/// know (`Unknown`) counts as no change.
pub fn decide(base: TicketState, ours: TicketState, theirs: TicketState) -> Sync {
    let known = |state, or| if state == TicketState::Unknown { or } else { state };
    let base = known(base, TicketState::Open);
    let (ours, theirs) = (known(ours, base), known(theirs, base));
    if ours == theirs {
        Sync::Agree(ours)
    } else if theirs == base {
        Sync::Send(ours)
    } else if ours == base {
        Sync::Offer(theirs)
    } else {
        Sync::Ask { ours, theirs }
    }
}

/// How long to wait after `failures` failures in a row (0: none): the
/// interval, doubled each time, at most an hour (or the interval itself).
pub fn wait_ms(failures: u32, interval_ms: u64) -> u64 {
    let doubled = interval_ms.saturating_mul(1 << failures.saturating_sub(1).min(20));
    doubled.min(HOUR_MS.max(interval_ms))
}

/// Until when a rate limit holds: what the source says (the time of its
/// reset, the seconds to wait; the later one), at least a minute from now
/// and at most an hour.
pub fn limit_until(now_ms: u64, reset_s: Option<u64>, retry_after_s: Option<u64>) -> u64 {
    let reset = reset_s.map_or(0, |s| s.saturating_mul(1_000));
    let retry = retry_after_s.map_or(0, |s| now_ms.saturating_add(s.saturating_mul(1_000)));
    reset.max(retry).clamp(now_ms + MINUTE_MS, now_ms + HOUR_MS)
}

/// Where the reading of changes goes on: `page` (from 1) of what changed
/// since `since_ms`.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Cursor {
    pub since_ms: u64,
    pub page: u32,
}

/// The cursor after a page whose newest change is `newest_ms`. Never goes
/// back: older changes (the overlap) count as the same time, and a full page
/// of one time goes on with the next page.
pub fn advance(cursor: Cursor, newest_ms: u64, full: bool) -> Cursor {
    if newest_ms > cursor.since_ms {
        Cursor { since_ms: newest_ms, page: 1 }
    } else {
        Cursor { since_ms: cursor.since_ms, page: if full { cursor.page + 1 } else { 1 } }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use TicketState::{Declined, Done, Open, Unknown};

    #[test]
    fn every_combination_of_states_has_one_result() {
        let all = [Open, Done, Declined];
        for base in all {
            for ours in all {
                for theirs in all {
                    let expected = match (ours == base, theirs == base) {
                        _ if ours == theirs => Sync::Agree(ours),
                        (false, true) => Sync::Send(ours),
                        (true, false) => Sync::Offer(theirs),
                        _ => Sync::Ask { ours, theirs },
                    };
                    assert_eq!(decide(base, ours, theirs), expected, "{base:?} {ours:?} {theirs:?}");
                }
            }
        }
        assert_eq!(decide(Open, Done, Open), Sync::Send(Done));
        assert_eq!(decide(Open, Open, Done), Sync::Offer(Done));
        assert_eq!(decide(Open, Done, Done), Sync::Agree(Done));
        assert_eq!(decide(Open, Done, Declined), Sync::Ask { ours: Done, theirs: Declined });
        assert_eq!(decide(Done, Open, Done), Sync::Send(Open));
    }

    #[test]
    fn a_state_of_a_newer_version_changes_nothing() {
        assert_eq!(decide(Open, Open, Unknown), Sync::Agree(Open));
        assert_eq!(decide(Done, Done, Unknown), Sync::Agree(Done));
        assert_eq!(decide(Unknown, Open, Open), Sync::Agree(Open));
    }

    #[test]
    fn failures_wait_longer_up_to_an_hour() {
        assert_eq!([1, 2, 3, 4, 5, 6].map(|f| wait_ms(f, 300_000)), [300_000, 600_000, 1_200_000, 2_400_000, 3_600_000, 3_600_000]);
        assert_eq!((wait_ms(0, 300_000), wait_ms(u32::MAX, 300_000)), (300_000, 3_600_000));
        assert_eq!(wait_ms(3, 7_200_000), 7_200_000, "never sooner than the interval");
    }

    #[test]
    fn a_rate_limit_waits_for_the_reset() {
        let now = 1_000_000;
        assert_eq!(limit_until(now, Some(1_300), None), 1_300_000);
        assert_eq!(limit_until(now, Some(900), None), 1_060_000, "a reset in the past");
        assert_eq!(limit_until(now, Some(1_000 + 5 * 3_600), None), now + 3_600_000);
        assert_eq!(limit_until(now, None, Some(90)), now + 90_000);
        assert_eq!(limit_until(now, Some(1_300), Some(400)), now + 400_000, "the later one");
        assert_eq!(limit_until(now, None, None), now + 60_000);
        assert_eq!(limit_until(now, Some(u64::MAX), Some(u64::MAX)), now + 3_600_000);
    }

    #[test]
    fn a_full_page_with_one_time_goes_to_the_next_page() {
        let at = |since_ms, page| Cursor { since_ms, page };
        assert_eq!(advance(at(5_000, 1), 5_000, true), at(5_000, 2));
        assert_eq!(advance(at(5_000, 2), 5_000, false), at(5_000, 1));
        assert_eq!(advance(at(5_000, 1), 9_000, true), at(9_000, 1));
        assert_eq!(advance(at(5_000, 1), 4_900, true), at(5_000, 2), "the overlap is the same time");
        assert_eq!(advance(at(5_000, 3), 0, false), at(5_000, 1), "an empty page");
    }
}
