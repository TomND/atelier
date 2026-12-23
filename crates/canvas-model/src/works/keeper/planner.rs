//! When the Planner runs: never without a reason, one at a time, with a gap
//! that grows while it finds nothing to plan.

use serde::{Deserialize, Serialize};

use crate::todos::Level;

use super::queue::WorkItem;
use super::state::{Engine, Facts, KeeperState, Stop};
use super::{Clock, HOUR};

const MAX_GAP_MS: u64 = 2 * HOUR;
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

/// How often it runs without another reason.
fn every_ms(state: &KeeperState, facts: &Facts, clock: &Clock) -> u64 {
    let program = facts.file.planner_agent().and_then(|a| facts.file.program_of(a)).unwrap_or_default();
    let more = facts.file.more.budget.get(program).cloned().unwrap_or_default();
    let mode = state.budgets.get(program).and_then(|b| b.mode_spec(&facts.file.base.budget, &more, clock).planner_every_ms);
    mode.unwrap_or(facts.file.more.planner.every_ms)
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
    if !paused && facts.items.iter().any(is_unit) {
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
