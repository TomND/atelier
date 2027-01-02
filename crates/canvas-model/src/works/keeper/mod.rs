//! The Keeper: fixed code, with no AI in it, that runs a factory.
//!
//! This module is its pure core: the factory's state, the facts of this moment
//! and a [`Clock`] go in, a new state and a list of actions come out
//! ([`decide::decide`]). Nothing here reads a file, a clock or a process, and
//! random values are arguments; `canvas-agents` (`works/`) saves the state
//! first and does the actions after that.

use serde::{Deserialize, Serialize};

mod acts;
pub mod always;
pub mod asks;
pub mod brief;
pub mod budget;
pub mod checklist;
pub mod decide;
mod ends;
pub mod fast;
pub mod file;
pub mod guards;
pub mod lanes;
pub mod live;
pub mod loops;
pub mod mix;
pub mod owners;
pub mod planner;
mod policy;
pub mod queue;
pub mod record;
pub mod repair;
pub mod resources;
pub mod rounds;
pub mod slow;
pub mod spec;
pub mod standing;
mod starts;
pub mod state;
pub mod talk;
pub mod told;
pub mod trust;
pub mod watched;
pub mod when;
pub mod yaml;

#[cfg(test)]
mod sim;
#[cfg(test)]
mod sim_noise;
#[cfg(test)]
mod sim_random;
#[cfg(test)]
mod sim_tests;

pub const SECOND: u64 = 1_000;
pub const MIN: u64 = 60 * SECOND;
pub const HOUR: u64 = 60 * MIN;
pub const DAY: u64 = 24 * HOUR;

/// Without progress for this long a run is stopped (a stage without `quiet`).
pub const QUIET_MS: u64 = 30 * MIN;
/// The time limits of a run: of a stage, of a loop, of the Planner.
pub const RUN_LIMIT_MS: u64 = 4 * HOUR;
pub const LOOP_LIMIT_MS: u64 = HOUR;
pub const PLANNER_LIMIT_MS: u64 = 10 * MIN;

/// The name with which the Keeper asks and answers: `Actor::bot(KEEPER)`.
pub const KEEPER: &str = "factory";
/// How the keys of its asks begin. Nobody else uses them.
pub const KEEPER_KEYS: &str = "ask:";

fn sha(text: &str) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

/// This moment, given by the caller.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Clock {
    /// Unix milliseconds: for dates.
    pub wall_ms: u64,
    /// A clock that never goes back while the service runs: for durations.
    pub mono_ms: u64,
    /// Local time minus UTC, in minutes.
    pub offset_min: i32,
}

impl Clock {
    /// Local time as milliseconds since 1970.
    pub fn local_ms(&self) -> i64 {
        i64::try_from(self.wall_ms).unwrap_or(i64::MAX).saturating_add(i64::from(self.offset_min) * MIN as i64)
    }
}

/// `text` cut to `max` characters, with `…` when something is missing.
pub(crate) fn cut(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_owned();
    }
    let mut short: String = text.chars().take(max.saturating_sub(1)).collect();
    short.truncate(short.trim_end().len());
    short + "…"
}

/// Only a person approves, answers and grants: a window without a session.
pub(crate) fn is_person(actor: &crate::todos::Actor) -> bool {
    actor.kind == crate::todos::ActorKind::Human && actor.session.is_none()
}
