//! One-user resources: a screen, a device, a folder that one run at a time
//! uses, across stages and loops, and also beside programs outside the factory.

use std::collections::BTreeMap;

use super::MIN;

/// Between two starts of a repair, and how many of them before an alert.
pub const REPAIR_GAP_MS: u64 = 30 * MIN;
pub const REPAIR_ALERT: u32 = 3;

/// Blocks starts before the first measurement, but is not evidence of a conflict.
pub const UNCHECKED: &str = "somebody, perhaps: nobody looked yet";

data! {
    /// What the Keeper remembers of a resource.
    pub struct ResourceRec {
        /// The run that has it.
        pub run: Option<String>,
        /// A person has it until then.
        pub owner_until_ms: Option<u64>,
        /// It was not ready when it was last looked at.
        pub broken: bool,
        /// Active time of the last start of its repair, and how many starts
        /// since it was last ready.
        pub repair_ms: Option<u64>,
        pub repairs: u32,
        /// Active time since which somebody has it (for "held for 2 h").
        pub held_since: Option<u64>,
        /// Since when a person has it (wall clock).
        pub owner_since_ms: Option<u64>,
    }

    /// What is true now.
    pub struct ResourceFact {
        /// A program or another factory that uses it.
        pub outside: Option<String>,
        /// The answer of its ready program (`None`: there is none, or it was
        /// not asked yet).
        pub ready: Option<bool>,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Free {
    Yes,
    Held { by: String, until_ms: Option<u64> },
    NotReady,
}

pub fn free(rec: &ResourceRec, fact: &ResourceFact, now_ms: u64) -> Free {
    if let Some(run) = &rec.run {
        return Free::Held { by: format!("the run {run}"), until_ms: None };
    }
    if let Some(until) = rec.owner_until_ms.filter(|until| *until > now_ms) {
        return Free::Held { by: "you".into(), until_ms: Some(until) };
    }
    if let Some(by) = &fact.outside {
        return Free::Held { by: by.clone(), until_ms: None };
    }
    if fact.ready.map_or(rec.broken, |ready| !ready) { Free::NotReady } else { Free::Yes }
}

/// Gives all of `uses` to `run`, or none of them: so two runs can never wait
/// for each other. (Whether each is free for this run is asked before.)
pub fn take(recs: &mut BTreeMap<String, ResourceRec>, uses: &[String], run: &str) -> bool {
    if uses.iter().any(|id| recs.get(id).is_some_and(|r| r.run.as_deref().is_some_and(|other| other != run))) {
        return false;
    }
    for id in uses {
        recs.entry(id.clone()).or_default().run = Some(run.to_owned());
    }
    true
}

/// The end of a run gives all back.
pub fn give_back(recs: &mut BTreeMap<String, ResourceRec>, run: &str) {
    recs.values_mut().filter(|r| r.run.as_deref() == Some(run)).for_each(|r| r.run = None);
}

/// Takes the fact of this moment over. `true`: start its repair now.
pub fn see(rec: &mut ResourceRec, fact: &ResourceFact, active_ms: u64) -> bool {
    match fact.ready {
        Some(true) => (rec.broken, rec.repair_ms, rec.repairs) = (false, None, 0),
        Some(false) => rec.broken = true,
        None => {}
    }
    // While a run has it, that run may be the reason, or the repair itself.
    if !rec.broken || rec.run.is_some() || rec.repair_ms.is_some_and(|at| active_ms.saturating_sub(at) < REPAIR_GAP_MS) {
        return false;
    }
    rec.repair_ms = Some(active_ms);
    rec.repairs = rec.repairs.saturating_add(1);
    true
}

/// Its repair did not help so often that a person must look.
pub fn needs_a_person(rec: &ResourceRec, active_ms: u64) -> bool {
    rec.broken && (rec.repairs > REPAIR_ALERT || (rec.repairs == REPAIR_ALERT && rec.repair_ms.is_some_and(|at| active_ms.saturating_sub(at) >= REPAIR_GAP_MS / 2)))
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000;

    fn recs<const N: usize>(ids: [&str; N]) -> BTreeMap<String, ResourceRec> {
        ids.map(|id| (id.to_owned(), ResourceRec::default())).into()
    }

    fn uses<const N: usize>(ids: [&str; N]) -> Vec<String> {
        ids.map(str::to_owned).to_vec()
    }

    fn ready(ready: bool) -> ResourceFact {
        ResourceFact { ready: Some(ready), ..ResourceFact::default() }
    }

    #[test]
    fn all_resources_or_none() {
        let mut recs = recs(["screen", "phone"]);
        assert!(take(&mut recs, &uses(["phone"]), "r1"));
        assert!(!take(&mut recs, &uses(["screen", "phone"]), "r2"));
        assert_eq!(recs["screen"].run, None, "no half claim, so no two runs can wait for each other");
    }

    #[test]
    fn an_ended_run_gives_all_back() {
        let mut recs = recs(["screen", "phone"]);
        assert!(take(&mut recs, &uses(["screen", "phone"]), "r1"));
        give_back(&mut recs, "r2");
        assert_eq!(recs["screen"].run.as_deref(), Some("r1"));
        give_back(&mut recs, "r1");
        assert!(recs.values().all(|r| r.run.is_none()));
    }

    #[test]
    fn the_owners_claim_waits_for_the_run_and_then_holds() {
        let mut rec = ResourceRec { run: Some("r1".into()), owner_until_ms: Some(NOW + MIN), ..ResourceRec::default() };
        assert_eq!(free(&rec, &ready(true), NOW), Free::Held { by: "the run r1".into(), until_ms: None });
        rec.run = None;
        assert_eq!(free(&rec, &ready(true), NOW), Free::Held { by: "you".into(), until_ms: Some(NOW + MIN) });
    }

    #[test]
    fn a_claim_ends_by_time() {
        let rec = ResourceRec { owner_until_ms: Some(NOW + MIN), ..ResourceRec::default() };
        assert_eq!(free(&rec, &ready(true), NOW + MIN), Free::Yes);
    }

    #[test]
    fn a_program_or_factory_outside_holds_it() {
        for by in ["paint-app", "the factory Todo bot"] {
            let fact = ResourceFact { outside: Some(by.into()), ready: Some(true) };
            assert_eq!(free(&ResourceRec::default(), &fact, NOW), Free::Held { by: by.into(), until_ms: None });
        }
    }

    #[test]
    fn not_ready_starts_one_repair_and_not_two() {
        let mut rec = ResourceRec::default();
        assert!(!see(&mut rec, &ready(true), 0));
        assert!(see(&mut rec, &ready(false), 1_000));
        assert_eq!(free(&rec, &ResourceFact::default(), NOW), Free::NotReady, "also while nobody looked again");
        assert_eq!((1..30).filter(|n| see(&mut rec, &ready(false), 1_000 + n * MIN)).count(), 0, "one in 30 minutes");
        assert!(see(&mut rec, &ready(false), 1_000 + 30 * MIN));
        assert!(!needs_a_person(&rec, 1_000 + 59 * MIN));
        assert!(see(&mut rec, &ready(false), 1_000 + 60 * MIN));
        assert!(!needs_a_person(&rec, 1_000 + 61 * MIN) && needs_a_person(&rec, 1_000 + 76 * MIN));
        see(&mut rec, &ready(true), 0);
        assert_eq!((rec.repairs, free(&rec, &ready(true), NOW)), (0, Free::Yes));
    }
}
