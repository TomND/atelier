//! What is true after a restart: the same decision as always, without new
//! starts. Before it, the caller tried to void each run that no runner has
//! ([`super::state::RunFact::Void`]); one that could not be made void has a
//! runner.

use super::Clock;
use super::decide::Core;
use super::state::{Action, Facts, KeeperState};

/// The state after a restart. Doing it twice is doing it once.
pub fn repair(state: &KeeperState, facts: &Facts, clock: &Clock) -> (KeeperState, Vec<Action>) {
    // The clock of this process has nothing to do with the last one's.
    let state = KeeperState { last_mono_ms: clock.mono_ms, ..state.clone() };
    Core::new(&state, facts, clock).run(false)
}
