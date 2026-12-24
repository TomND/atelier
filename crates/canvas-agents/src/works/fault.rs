//! Points where a test ends the service at once, as a loss of power does:
//! `ATELIER_WORKS_FAULT=<point>[:<n>]` ends it at the n-th pass (from 1). It
//! works only in a service with the stand-in agent (`ATELIER_FAKE_COPILOT=1`).

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use canvas_model::works::keeper::state::{Action, Effect, KeeperState, Phase, RunRec, What};

pub const ENV: &str = "ATELIER_WORKS_FAULT";

pub const POINTS: [&str; 23] = [
    "folder-made", "intent-saved", "runner-started", "claim-seen", "result-seen", "end-saved", "effect-applied", "effect-saved",
    "kill-saved", "loop-due-saved", "brief-saved", "ask-saved", "standing-logged", "resource-taken", "default-taken",
    "prompt-saved", "spec-saved", "task-saved", "starts-saved", "home-starts-saved", "room-saved", "claim-saved", "record-saved",
];

/// Ends the service here, when a test asks for it.
pub fn at(point: &str) {
    static WANTED: OnceLock<Option<(String, AtomicU32)>> = OnceLock::new();
    let wanted = WANTED.get_or_init(|| {
        let text = std::env::var(ENV).ok().filter(|_| std::env::var_os("ATELIER_FAKE_COPILOT").is_some_and(|on| on == "1"))?;
        let (point, n) = text.split_once(':').unwrap_or((&text, "1"));
        Some((point.to_owned(), AtomicU32::new(n.parse().ok()?)))
    });
    if let Some((of, left)) = wanted
        && of == point
        && left.fetch_sub(1, Ordering::Relaxed) == 1
    {
        // No clean-up of any kind.
        std::process::abort();
    }
}

/// The points of a state that is on the disk now.
pub fn saved(before: &KeeperState, after: &KeeperState, actions: &[Action]) {
    saved_points(before, after, actions).into_iter().for_each(at);
}

fn saved_points(before: &KeeperState, after: &KeeperState, actions: &[Action]) -> Vec<&'static str> {
    let new = |is: &dyn Fn(&RunRec) -> bool| after.runs.iter().any(|(id, run)| is(run) && !before.runs.get(id).is_some_and(is));
    let effect = |is: &dyn Fn(&Effect) -> bool| actions.iter().any(|action| matches!(action, Action::Apply(effect) if is(effect)));
    let taken = |state: &KeeperState| state.resources.values().filter(|rec| rec.run.is_some()).count();
    [
        ("intent-saved", new(&|run| run.phase == Phase::Intended)),
        ("claim-seen", new(&|run| run.phase == Phase::Running)),
        ("end-saved", new(&|run| matches!(run.phase, Phase::Ended(_)))),
        ("kill-saved", new(&|run| run.kill.is_some())),
        ("effect-saved", before.outbox.iter().any(|old| !after.outbox.iter().any(|now| now.key == old.key))),
        ("loop-due-saved", after.due.keys().any(|id| !before.due.contains_key(id))),
        ("brief-saved", effect(&|effect| matches!(effect.what, What::Brief(_)))),
        ("resource-taken", taken(after) > taken(before)),
    ]
    .into_iter()
    .filter_map(|(point, is)| is.then_some(point))
    .collect()
}

/// The points of an effect that is done, and that the state does not know yet.
pub fn applied(effect: &Effect) {
    at("effect-applied");
    match &effect.what {
        What::Ask(_) => at("ask-saved"),
        What::StandingLog(_) => at("standing-logged"),
        What::Taken(_) => at("default-taken"),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_state_names_its_points() {
        let run = |phase: Phase| RunRec { phase, ..RunRec::default() };
        let of = |phase: Phase| {
            let mut state = KeeperState::default();
            state.runs.insert("r1".into(), run(phase));
            state
        };
        let (none, new, runs) = (KeeperState::default(), of(Phase::Intended), of(Phase::Running));
        assert_eq!(saved_points(&none, &new, &[]), ["intent-saved"]);
        assert_eq!(saved_points(&new, &runs, &[]), ["claim-seen"]);
        assert!(saved_points(&runs, &runs, &[]).is_empty());
        assert!(saved_points(&new, &runs, &[]).iter().all(|point| POINTS.contains(point)));
        // Nothing asks for a fault here.
        POINTS.into_iter().for_each(at);
    }
}
