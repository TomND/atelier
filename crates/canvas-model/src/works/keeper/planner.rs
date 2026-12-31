//! When the Planner runs: never without a reason, one at a time, with a gap
//! that grows while it finds nothing to plan.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::todos::Level;

use super::queue::WorkItem;
use super::state::{Engine, Facts, KeeperState, Stop};
use super::{Clock, HOUR};

const MAX_GAP_MS: u64 = 2 * HOUR;
/// The longest rest of goals that wait for the owner ([`rest_ms`]).
const MAX_REST_MS: u64 = 8 * HOUR;
const MAX_WHYS: usize = 60;

/// A reason to plan; the text is the id of the item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlanWhy {
    /// A goal or request is new, changed, or all its steps are done.
    Request(String),
    /// This step is finished.
    Result(String),
    FreePlace,
    EmptyQueue,
    Slow,
    Interval,
    /// This step failed too often.
    Again(String),
    /// This step waits for something that failed or does not exist.
    BadNeed(String),
    Blocked(String),
    /// The person asked this back about a question of the factory.
    Question(String),
    /// Where did this use of a standing approval happen? (Never a plan:
    /// [`super::told::place_prompt`].)
    Place(String),
}

data! {
    pub struct PlannerRec {
        /// The end of the last run.
        pub last_ms: u64,
        pub last_active: u64,
        /// Runs in a row with no step, and runs in a row that failed.
        pub empty: u32,
        pub failed: u32,
        pub due: Vec<PlanWhy>,
        pub run: Option<String>,
        /// What it planned and the Keeper left out, the last time.
        pub said: Vec<String>,
        /// From the last look at the queue.
        pub free_place: bool,
        pub empty_queue: bool,
        /// Runs in a row that answered no question of the person, and when
        /// the last run about one ended ([`super::told`]).
        pub told_failed: u32,
        pub told_ms: u64,
        /// The book when the last run began ([`mark`]).
        pub saw: String,
        /// The owner has the turn: each request waits for them, and so does
        /// something of each goal, for which the last run found no step.
        pub owners_turn: bool,
        /// Those goals. They are looked at again ([`looks_again_ms`]).
        pub resting: Vec<String>,
    }
}

impl PlanWhy {
    pub fn item(&self) -> Option<&str> {
        match self {
            PlanWhy::Request(id) | PlanWhy::Result(id) | PlanWhy::Again(id) | PlanWhy::BadNeed(id) | PlanWhy::Blocked(id) => Some(id),
            _ => None,
        }
    }
}

/// Goals and requests: what there is to plan.
pub fn is_unit(item: &WorkItem) -> bool {
    item.level != Level::Step && item.level != Level::Unknown
}

/// Adds a reason once. A request or a result ends the back-off. When there
/// are too many, the oldest result makes room: it says the least.
pub fn add(rec: &mut PlannerRec, why: PlanWhy) {
    if rec.due.len() >= MAX_WHYS && !rec.due.contains(&why) {
        let old = rec.due.iter().position(|w| matches!(w, PlanWhy::Result(_)));
        match old {
            Some(old) => drop(rec.due.remove(old)),
            None => return,
        }
    }
    add_persons(rec, why);
}

/// The same for what a person waits for: it always gets in.
pub fn add_persons(rec: &mut PlannerRec, why: PlanWhy) {
    if rec.due.contains(&why) {
        return;
    }
    if matches!(why, PlanWhy::Request(_) | PlanWhy::Result(_)) {
        rec.empty = 0;
    }
    rec.due.push(why);
}

/// What a plan is made from. The order of the items does not count.
pub fn mark(items: &[WorkItem]) -> String {
    let mut all: Vec<String> = items.iter().map(|i| format!("{:?}", (&i.id, &i.text_hash, i.in_review, i.not_right, i.open_steps, i.closed_steps, &i.needs))).collect();
    all.sort_unstable();
    Sha256::digest(all.join("\n").as_bytes()).iter().take(8).map(|b| format!("{b:02x}")).collect()
}

/// How often it runs without another reason.
fn every_ms(state: &KeeperState, facts: &Facts, clock: &Clock) -> u64 {
    let program = facts.file.planner_agent().and_then(|a| facts.file.program_of(a)).unwrap_or_default();
    let more = facts.file.more.budget.get(program).cloned().unwrap_or_default();
    let mode = state.budgets.get(program).and_then(|b| b.mode_spec(&facts.file.base.budget, &more, clock).planner_every_ms);
    mode.unwrap_or(facts.file.more.planner.every_ms)
}

/// While the owner has the turn, goals are looked at less often after each run
/// that found no step: the project can change outside the book, and one weak
/// run must not stop a goal for a night.
fn rest_ms(state: &KeeperState, facts: &Facts, clock: &Clock) -> u64 {
    let every = every_ms(state, facts, clock);
    every.saturating_mul(1 << state.planner.empty.saturating_sub(1).min(20)).min(MAX_REST_MS.max(every))
}

/// When the Planner looks at the resting goals again, if they rest. It counts
/// from the end of the last run, which does not move: a page that looks at an
/// older state at a later time says the same. (Sleep of the computer can make
/// it later.)
pub fn looks_again_ms(state: &KeeperState, facts: &Facts, clock: &Clock) -> Option<u64> {
    let rec = &state.planner;
    (rec.owners_turn && !rec.resting.is_empty() && rec.run.is_none()).then(|| rec.last_ms.saturating_add(rest_ms(state, facts, clock)))
}

/// The gap after the last run.
pub fn gap_ms(state: &KeeperState, facts: &Facts) -> u64 {
    let doubled = facts.file.more.planner.min_gap_ms.saturating_mul(1 << state.planner.empty.max(state.planner.failed).saturating_sub(1).min(20));
    doubled.min(MAX_GAP_MS.max(facts.file.more.planner.min_gap_ms))
}

/// The reasons to start the Planner now, or `None`. (Whether its program has
/// a place is asked after this.)
pub fn due(state: &KeeperState, facts: &Facts, clock: &Clock) -> Option<Vec<PlanWhy>> {
    let rec = &state.planner;
    facts.file.planner_agent()?;
    if rec.run.is_some() || state.emergency || matches!(facts.stop, Stop::Now | Stop::Emergency) || matches!(state.engine, Engine::Stopped { .. } | Engine::HandedOver { .. }) {
        return None;
    }
    let find = |id: &str| facts.items.iter().find(|i| i.id == id);
    let owners = |why: &PlanWhy| match why {
        PlanWhy::Request(id) => find(id).is_some_and(|i| i.owner),
        PlanWhy::Question(_) => true,
        _ => false,
    };
    let paused = facts.stop == Stop::Pause || matches!(state.engine, Engine::Paused { .. });
    let mut whys: Vec<PlanWhy> = rec.due.clone();
    if !paused && rec.owners_turn {
        if !rec.resting.is_empty() && state.active_ms.saturating_sub(rec.last_active) >= rest_ms(state, facts, clock) {
            whys.push(PlanWhy::Interval);
        }
    } else if !paused && facts.items.iter().any(is_unit) {
        let quiet = state.active_ms.saturating_sub(rec.last_active);
        let more = [(rec.empty_queue, PlanWhy::EmptyQueue), (rec.free_place && !rec.empty_queue, PlanWhy::FreePlace), (quiet >= every_ms(state, facts, clock), PlanWhy::Interval)];
        whys.extend(more.into_iter().filter(|(yes, _)| *yes).map(|(_, why)| why));
    }
    if !facts.items.iter().any(is_unit) {
        // Nothing to plan for: only a step that needs help.
        whys.retain(|w| matches!(w, PlanWhy::Again(_) | PlanWhy::Blocked(_) | PlanWhy::BadNeed(_) | PlanWhy::Question(_)));
    }
    if paused {
        whys.retain(owners);
    }
    if whys.is_empty() {
        return None;
    }
    let first = rec.last_ms == 0 && rec.last_active == 0;
    let waited = first || state.active_ms.saturating_sub(rec.last_active) >= gap_ms(state, facts);
    // The owner is here and waits.
    let hurry = state.live.is_some() && whys.iter().any(owners) && rec.failed < 3;
    (waited || hurry).then_some(whys)
}
