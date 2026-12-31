//! Live mode: the owner is here and waits. It starts with a request of the
//! owner, holds long work, gives the owner's steps one more place, and ends by
//! time or by a word, with one clean-up step.

use super::Clock;
use super::state::{Facts, KeeperState, Live};
use super::talk::PlannedStep;

/// The key of a clean-up step begins with it. Its words are fixed here and are
/// no agent's, so the owner need not accept it, whatever became of its request.
pub const CLEAN_UP: &str = "live:";

/// Starts or ends the live time. `Some`: it ended now; the one clean-up step
/// and the key of its effect.
pub fn update(state: &mut KeeperState, facts: &Facts, clock: &Clock) -> Option<(String, PlannedStep)> {
    let wanted = facts.live_request.as_ref().filter(|id| **id != state.live_last && facts.items.iter().any(|i| i.id == **id && i.owner));
    if let Some(id) = wanted {
        let until_active = state.active_ms + facts.file.more.live.for_ms;
        state.live_last = id.clone();
        match &mut state.live {
            // Another request goes on with the same live time.
            Some(live) => (live.until_active, live.request) = (until_active, id.clone()),
            None => state.live = Some(Live { until_active, since_ms: clock.wall_ms, request: id.clone() }),
        }
    }
    if state.live.as_ref().is_some_and(|l| state.active_ms >= l.until_active) { end(state, facts) } else { None }
}

/// Ends it now.
pub fn end(state: &mut KeeperState, facts: &Facts) -> Option<(String, PlannedStep)> {
    let live = state.live.take()?;
    let parent = if facts.items.iter().any(|i| i.id == live.request) { live.request.clone() } else { String::new() };
    let step = PlannedStep { title: "Clean up after the live work".into(), text: "The owner worked along and is gone. Look for what the quick work left open: files that do not belong here, tests that were not run, notes that nobody wrote down. Put it in order; change nothing else.".into(), kind: "clean-up".into(), parent, ..PlannedStep::default() };
    Some((format!("{CLEAN_UP}{}:{}", live.request, live.since_ms), step))
}
