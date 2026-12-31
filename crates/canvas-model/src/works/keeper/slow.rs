//! Slowness: the engine names its own causes, as one incident.

use std::collections::BTreeMap;

use super::queue::WorkItem;
use super::state::{Facts, KeeperState};
use super::{Clock, HOUR, MIN};

const FREE_MS: u64 = 10 * MIN;
const HELD_MS: u64 = 2 * HOUR;
const EMPTY_PLANS: u32 = 3;
const SAME_FAILURE: usize = 3;
pub(crate) const FAILURE_KEEP_MS: u64 = 2 * HOUR;
/// Without a cause for this long the incident is over.
const OVER_MS: u64 = 10 * MIN;

data! {
    /// Active times since when something is so.
    pub struct SlowRec {
        /// Stages with a free place while goals wait for the Planner or a step.
        pub free_since: BTreeMap<String, u64>,
        pub gone_since: Option<u64>,
        /// An incident is open; its text.
        pub text: String,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Cause {
    FreePlaces { stage: String, ms: u64 },
    LongWait { item: String, ms: u64 },
    HeldResource { id: String, by: String, ms: u64 },
    EmptyPlans(u32),
    SameFailure { text: String, times: u32 },
    /// Small requests of the owner take longer than the file wants.
    FastLate { ms: u64, target_ms: u64 },
}

impl Cause {
    pub fn words(&self) -> String {
        match self {
            Cause::FreePlaces { stage, .. } => format!("the stage {stage} has free places and nothing starts"),
            Cause::LongWait { item, ms } => format!("{item} waits for {} h", ms / HOUR),
            Cause::HeldResource { id, by, ms } => format!("{by} uses {id} for {} h", ms / HOUR),
            Cause::EmptyPlans(n) => format!("the Planner found no step {n} times"),
            Cause::SameFailure { text, times } => format!("the same failure {times} times: {text}"),
            Cause::FastLate { ms, target_ms } => format!("small requests take {} min, and the target is {} min", ms / MIN, target_ms / MIN),
        }
    }
}

/// A failure without numbers and paths: the same trouble has the same text.
pub(crate) fn normal(text: &str) -> String {
    let words = text.split_whitespace().filter(|w| !w.contains(['/', '\\']) && !w.chars().any(|c| c.is_ascii_digit()));
    super::cut(&words.collect::<Vec<_>>().join(" ").to_lowercase(), 100)
}

/// The causes of this moment. A paused or held factory is not slow.
pub fn causes(state: &KeeperState, facts: &Facts, clock: &Clock) -> Vec<Cause> {
    let active = state.active_ms;
    let mut found = Vec::new();
    for (stage, since) in &state.slow.free_since {
        let ms = active.saturating_sub(*since);
        if ms >= FREE_MS {
            found.push(Cause::FreePlaces { stage: stage.clone(), ms });
        }
    }
    let runs = |id: &str| state.runs.values().any(|r| r.active() && r.item.as_deref() == Some(id));
    let waits = |item: &&WorkItem| state.items.get(&item.id).filter(|_| !runs(&item.id) && !item.in_review).and_then(|r| r.queued_ms.filter(|_| r.aside.is_none() && r.asked.is_none() && r.finished.is_none())).map(|q| clock.wall_ms.saturating_sub(q));
    if let Some((item, ms)) = facts.items.iter().filter_map(|i| waits(&i).map(|ms| (i, ms))).filter(|(_, ms)| *ms >= facts.file.more.limits.long_wait_ms).max_by_key(|(_, ms)| *ms) {
        found.push(Cause::LongWait { item: item.title.clone(), ms });
    }
    for (id, rec) in &state.resources {
        let ms = rec.held_since.map_or(0, |since| active.saturating_sub(since));
        if ms >= HELD_MS {
            let by = facts.resources.get(id).and_then(|f| f.outside.clone()).or(rec.run.as_ref().map(|r| format!("the run {r}"))).unwrap_or_else(|| "somebody".into());
            found.push(Cause::HeldResource { id: id.clone(), by, ms });
        }
    }
    if state.planner.empty >= EMPTY_PLANS && state.planner.empty_queue && !state.planner.owners_turn {
        found.push(Cause::EmptyPlans(state.planner.empty));
    }
    let mut same: BTreeMap<String, usize> = BTreeMap::new();
    for failure in state.failures.iter().filter(|f| active.saturating_sub(f.active_ms) < FAILURE_KEEP_MS) {
        *same.entry(normal(&failure.text)).or_default() += 1;
    }
    if let Some((text, times)) = same.into_iter().filter(|(text, times)| !text.is_empty() && *times >= SAME_FAILURE).max_by_key(|(_, times)| *times) {
        found.push(Cause::SameFailure { text, times: times as u32 });
    }
    if let Some(spec) = &facts.file.more.fast
        && let Some(ms) = super::fast::median(state, clock.wall_ms).filter(|ms| *ms > spec.target_ms)
    {
        found.push(Cause::FastLate { ms, target_ms: spec.target_ms });
    }
    found
}

/// Follows the incident. `Some`: its text, while it is open; `true` when the
/// text is new.
pub(crate) fn follow(state: &mut KeeperState, facts: &Facts, clock: &Clock) -> Option<(String, bool)> {
    let causes = causes(state, facts, clock);
    if causes.is_empty() {
        let since = *state.slow.gone_since.get_or_insert(state.active_ms);
        if state.active_ms.saturating_sub(since) >= OVER_MS {
            state.slow.text.clear();
        }
        return None;
    }
    state.slow.gone_since = None;
    let text = causes.iter().map(Cause::words).collect::<Vec<_>>().join("; ");
    let new = state.slow.text.is_empty();
    state.slow.text = text.clone();
    Some((text, new))
}
