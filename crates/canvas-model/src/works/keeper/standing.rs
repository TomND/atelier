//! Standing approvals: an action that a person allowed until a time.

use serde::{Deserialize, Serialize};

use crate::todos::Actor;

use super::{Clock, DAY};

/// What a standing approval can cover. There is no kind for money, rights or
/// rules, and a kind this version does not know is refused.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StandingAction {
    Publish { place: String },
    DeleteWithCopy { folder: String, copy_to: String },
    /// After the named check passed for the item.
    MergeAfter { target: String, check: String },
    Push { remote: String, branch: String },
    #[default]
    #[serde(other)]
    Unknown,
}

data! {
    pub struct Standing {
        pub id: String,
        /// Grows when the proposal changes: a person grants what the person saw.
        pub rev: u64,
        pub action: StandingAction,
        /// Loops or stages; empty: all.
        pub only: Vec<String>,
        pub per_day: u32,
        pub why: String,
        pub proposed_by: String,
        pub granted_by: String,
        pub granted_ms: Option<u64>,
        pub until_ms: u64,
        pub ended_ms: Option<u64>,
        /// Why it ended.
        pub ended_why: String,
        /// Oldest first, the last 50.
        pub used: Vec<Use>,
    }

    pub struct Use {
        pub at_ms: u64,
        pub item: String,
        pub run: String,
        /// `None`: the run did not end yet.
        pub outcome: Option<bool>,
        /// The run is done and did not say where. Until a person says it, the
        /// approval starts nothing more.
        pub unsaid: bool,
        /// The run that said the place in its stead ("": the run itself, or the
        /// person).
        pub said_by: String,
    }
}

/// The longest time that a person can grant.
pub const MAX_GRANT_MS: u64 = 90 * DAY;
/// Uses in 24 hours when nobody says another number.
pub const PER_DAY: u32 = 10;
/// The most that a person can say.
pub const MAX_PER_DAY: u32 = 50;
/// Uses that are kept.
const MAX_USED: usize = 50;
const MAX_LIST: usize = 100;

data! {
    /// One line of `standing.log`: before the run (no outcome) and after it.
    pub struct LogLine {
        pub at_ms: u64,
        pub approval: String,
        pub item: String,
        pub run: String,
        pub action: StandingAction,
        pub place: String,
        pub outcome: Option<bool>,
        /// [`Use::unsaid`].
        pub unsaid: bool,
        /// [`Use::said_by`].
        pub said_by: String,
    }
}

impl StandingAction {
    /// The exact places, readable.
    pub fn place(&self) -> String {
        match self {
            StandingAction::Publish { place } => place.clone(),
            StandingAction::DeleteWithCopy { folder, copy_to } => format!("{folder} → {copy_to}"),
            StandingAction::MergeAfter { target, check } => format!("{target} after {check}"),
            StandingAction::Push { remote, branch } => format!("{remote} {branch}"),
            StandingAction::Unknown => String::new(),
        }
    }

    /// For people.
    pub fn words(&self) -> String {
        match self {
            StandingAction::Publish { place } => format!("publish to {place}"),
            StandingAction::DeleteWithCopy { folder, copy_to } => format!("delete in {folder} with a copy in {copy_to}"),
            StandingAction::MergeAfter { target, check } => format!("merge into {target} after the check {check}"),
            StandingAction::Push { remote, branch } => format!("push {branch} to {remote}"),
            StandingAction::Unknown => "something this version does not know".into(),
        }
    }

    fn validate(&self) -> Result<(), String> {
        let texts = match self {
            StandingAction::Publish { place } => vec![place],
            StandingAction::DeleteWithCopy { folder, copy_to } => vec![folder, copy_to],
            StandingAction::MergeAfter { target, check } => vec![target, check],
            StandingAction::Push { remote, branch } => vec![remote, branch],
            StandingAction::Unknown => return Err("a standing approval is only for publishing, deletion with a copy, a merge after a check, or a push; never for money, rights or rules".into()),
        };
        for text in texts {
            if text.trim().is_empty() || text.trim() != text || text.chars().count() > 200 {
                return Err("name the exact place (at most 200 characters)".into());
            }
            if text.chars().any(|c| c.is_control() || "*?[]{}".contains(c)) || text.starts_with('-') {
                return Err(format!("`{}` is not one exact place: patterns, options and control characters are refused", super::cut(&text.replace(char::is_control, " "), 60)));
            }
        }
        if let StandingAction::DeleteWithCopy { folder, copy_to } = self {
            let clean = |t: &str| t.replace('\\', "/").trim_end_matches('/').to_lowercase();
            let (folder, copy) = (clean(folder), clean(copy_to));
            if [&folder, &copy].iter().any(|p| p.split('/').any(|part| part == "..")) {
                return Err("a folder with `..` is refused".into());
            }
            if copy == folder || folder == "." || copy.starts_with(&format!("{folder}/")) {
                return Err("the copy must be outside the folder that is deleted".into());
            }
        }
        Ok(())
    }
}

impl Standing {
    /// Granted, not ended, and in its time.
    pub fn active(&self, now_ms: u64) -> bool {
        self.granted_ms.is_some() && self.ended_ms.is_none() && now_ms < self.until_ms
    }

    /// The use of which a person must say where it happened.
    pub fn unsaid(&self) -> Option<&Use> {
        self.used.iter().find(|used| used.unsaid)
    }

    /// Uses of the last 24 hours. A use "in the future" counts too: a clock
    /// that went back gives no new uses.
    fn today(&self, now_ms: u64) -> usize {
        self.used.iter().filter(|u| u.at_ms.saturating_add(DAY) > now_ms).count()
    }
}

/// A proposal: it has no effect until a person grants it. An equal open one is
/// the same proposal. Returns its id.
pub fn propose(list: &mut Vec<Standing>, action: StandingAction, only: Vec<String>, why: &str, by: &Actor) -> Result<String, String> {
    action.validate()?;
    let why = super::cut(why, 600);
    if let Some(old) = list.iter_mut().find(|s| s.ended_ms.is_none() && s.action == action && s.only == only) {
        if old.why != why && old.granted_ms.is_none() {
            old.why = why;
            old.rev += 1;
        }
        return Ok(old.id.clone());
    }
    if list.len() >= MAX_LIST {
        let old = list.iter().position(|s| s.ended_ms.is_some()).ok_or("too many standing approvals and proposals")?;
        list.remove(old);
    }
    let next = list.iter().filter_map(|s| s.id.strip_prefix('s')?.parse::<u64>().ok()).max().unwrap_or(0) + 1;
    let id = format!("s{next}");
    list.push(Standing { id: id.clone(), rev: 1, action, only, per_day: PER_DAY, why, proposed_by: by.label(), ..Standing::default() });
    Ok(id)
}

/// Only a person grants, and only what the person saw (`rev`).
pub fn grant(list: &mut [Standing], id: &str, rev: u64, until_ms: u64, by: &Actor, now_ms: u64) -> Result<(), String> {
    if !super::is_person(by) {
        return Err("only a person can grant a standing approval".into());
    }
    let it = list.iter_mut().find(|s| s.id == id).ok_or_else(|| format!("there is no standing approval {id}"))?;
    if it.ended_ms.is_some() {
        return Err("it has ended: a new proposal is needed".into());
    }
    if it.rev != rev {
        return Err("it changed after you saw it: look at it again".into());
    }
    if until_ms <= now_ms || until_ms - now_ms > MAX_GRANT_MS {
        return Err("it needs an end in the next 90 days".into());
    }
    it.action.validate()?;
    // Another window still showing this proposal cannot replace the grant.
    it.rev += 1;
    (it.granted_ms, it.granted_by, it.until_ms) = (Some(now_ms), by.label(), until_ms);
    Ok(())
}

/// So many uses in 24 hours. Only a person says it, and nothing else changes
/// the number: not a proposal, not a run and not a file.
pub fn set_per_day(list: &mut [Standing], id: &str, per_day: u32, by: &Actor) -> Result<(), String> {
    if !super::is_person(by) {
        return Err("only a person can say how often a standing approval counts".into());
    }
    if !(1..=MAX_PER_DAY).contains(&per_day) {
        return Err(format!("say a number from 1 to {MAX_PER_DAY} for the times in a day"));
    }
    list.iter_mut().find(|s| s.id == id).ok_or_else(|| format!("there is no standing approval {id}"))?.per_day = per_day;
    Ok(())
}

/// The person's "always" to a question: a proposal and its grant in one.
pub fn always(list: &mut Vec<Standing>, action: StandingAction, by: &Actor, now_ms: u64) -> Result<String, String> {
    if !super::is_person(by) {
        return Err("only a person can grant a standing approval".into());
    }
    let id = propose(list, action, vec![], "you said \"always\" to a question", by)?;
    let rev = list.iter().find(|s| s.id == id).map_or(0, |s| s.rev);
    grant(list, &id, rev, now_ms + super::always::ALWAYS_MS, by, now_ms)?;
    Ok(id)
}

pub fn end(list: &mut [Standing], id: &str, why: &str, now_ms: u64) -> Result<(), String> {
    let it = list.iter_mut().find(|s| s.id == id).ok_or_else(|| format!("there is no standing approval {id}"))?;
    if it.ended_ms.is_none() {
        (it.ended_ms, it.ended_why) = (Some(now_ms), super::cut(why, 200));
    }
    Ok(())
}

/// The approval for exactly this action at this loop or stage, with a use left.
pub fn covers<'a>(list: &'a [Standing], wanted: &StandingAction, at: &str, clock: &Clock) -> Option<&'a Standing> {
    let now = clock.wall_ms;
    list.iter().find(|s| *wanted != StandingAction::Unknown && s.action == *wanted && s.active(now) && s.unsaid().is_none() && (s.only.is_empty() || s.only.iter().any(|o| o == at)) && s.today(now) < s.per_day as usize)
}

/// Counts a use. The line goes to the log before the run starts.
pub fn reserve(list: &mut [Standing], id: &str, item: &str, run: &str, now_ms: u64) -> Result<LogLine, String> {
    let it = list.iter_mut().find(|s| s.id == id).ok_or_else(|| format!("there is no standing approval {id}"))?;
    if !it.active(now_ms) {
        return Err("the standing approval has ended".into());
    }
    if !it.used.iter().any(|u| u.run == run) {
        if it.today(now_ms) >= it.per_day as usize {
            return Err(format!("the standing approval is used {} times in 24 hours", it.per_day));
        }
        it.used.push(Use { at_ms: now_ms, item: item.to_owned(), run: run.to_owned(), ..Use::default() });
        // Never forget a use that still counts for the day.
        let over = it.used.len().saturating_sub(MAX_USED.max(it.per_day as usize));
        it.used.drain(..over);
    }
    Ok(LogLine { at_ms: now_ms, approval: id.to_owned(), item: item.to_owned(), run: run.to_owned(), place: it.action.place(), action: it.action.clone(), outcome: None, unsaid: false, said_by: String::new() })
}

/// A line of the log: a use before its run, and what came of it.
pub fn log(list: &mut [Standing], line: &LogLine) {
    match line.outcome {
        None => drop(reserve(list, &line.approval, &line.item, &line.run, line.at_ms)),
        // The core compared the place; a wrong one ends the approval by itself.
        Some(good) => list.iter_mut().filter(|one| one.id == line.approval).flat_map(|one| &mut one.used).filter(|used| used.run == line.run).for_each(|used| (used.outcome, used.unsaid, used.said_by) = (Some(good), line.unsaid, line.said_by.clone())),
    }
}

/// How a report fits the approved action.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fits {
    Yes,
    /// It names another action or place: that is certain, and why.
    No(String),
    /// It is done, and nobody can read where: a person says it.
    Unsaid,
}

/// `did`: the action that the report names.
pub fn fits(approved: &StandingAction, good: bool, did: Option<&StandingAction>) -> Fits {
    match did.filter(|did| **did != StandingAction::Unknown) {
        Some(did) if did == approved => Fits::Yes,
        Some(did) => Fits::No(format!("approved was \"{}\", the report says \"{}\"", approved.words(), did.words())),
        None if good => Fits::Unsaid,
        None => Fits::Yes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_800_000_000_000;

    fn push(remote: &str, branch: &str) -> StandingAction {
        StandingAction::Push { remote: remote.into(), branch: branch.into() }
    }

    fn publish(place: &str) -> StandingAction {
        StandingAction::Publish { place: place.into() }
    }

    fn agent(session: &str) -> Actor {
        Actor::agent(session, "")
    }

    fn you() -> Actor {
        Actor::human()
    }

    fn at(wall_ms: u64) -> Clock {
        Clock { wall_ms, ..Clock::default() }
    }

    fn granted(action: StandingAction, until_ms: u64) -> Vec<Standing> {
        let mut list = vec![];
        let id = propose(&mut list, action, vec![], "", &you()).unwrap();
        grant(&mut list, &id, 1, until_ms, &you(), NOW).unwrap();
        list
    }

    #[test]
    fn only_a_person_grants_and_only_what_the_person_saw() {
        let mut list = vec![];
        let id = propose(&mut list, push("origin", "main"), vec![], "Each release needs it.", &agent("s1")).unwrap();
        assert!(covers(&list, &push("origin", "main"), "release", &at(NOW)).is_none(), "a proposal has no effect");
        let window_in_a_session = Actor { session: Some("s1".into()), ..Actor::human() };
        for by in [agent("s1"), Actor::bot("factory"), window_in_a_session] {
            assert!(grant(&mut list, &id, 1, NOW + DAY, &by, NOW).unwrap_err().contains("person"));
        }
        assert!(grant(&mut list, &id, 2, NOW + DAY, &you(), NOW).unwrap_err().contains("changed"));
        assert!(grant(&mut list, &id, 1, NOW + 91 * DAY, &you(), NOW).is_err(), "at most 90 days");
        grant(&mut list, &id, 1, NOW + DAY, &you(), NOW).unwrap();
        assert!(covers(&list, &push("origin", "main"), "release", &at(NOW)).is_some());
    }

    #[test]
    fn a_proposal_that_changes_after_the_person_saw_it_is_not_granted() {
        let mut list = vec![];
        let id = propose(&mut list, push("origin", "main"), vec![], "One.", &agent("s1")).unwrap();
        assert_eq!(propose(&mut list, push("origin", "main"), vec![], "Two.", &agent("s1")).unwrap(), id);
        assert!(grant(&mut list, &id, 1, NOW + DAY, &you(), NOW).is_err());
        assert!(grant(&mut list, &id, 2, NOW + DAY, &you(), NOW).is_ok());
    }

    #[test]
    fn it_covers_the_exact_place_until_its_end() {
        let list = granted(push("origin", "main"), NOW + DAY);
        for other in [push("origin", "main2"), push("Origin", "main"), push("origin", "*"), publish("site"), StandingAction::Unknown] {
            assert!(covers(&list, &other, "release", &at(NOW)).is_none());
        }
        assert!(covers(&list, &push("origin", "main"), "release", &at(NOW + DAY)).is_none());
        let mut only = granted(push("origin", "main"), NOW + DAY);
        only[0].only = vec!["release".into()];
        assert!(covers(&only, &push("origin", "main"), "release", &at(NOW)).is_some());
        assert!(covers(&only, &push("origin", "main"), "build", &at(NOW)).is_none());
    }

    #[test]
    fn money_and_unknown_kinds_are_refused() {
        for text in [r#"{"kind":"pay","place":"shop"}"#, r#"{"kind":"money"}"#, r#"{"kind":"rights"}"#] {
            let action: StandingAction = serde_json::from_str(text).unwrap();
            assert!(propose(&mut vec![], action, vec![], "", &you()).is_err(), "{text}");
        }
    }

    #[test]
    fn a_use_is_counted_before_the_run_and_the_day_limit_holds() {
        let mut list = granted(push("origin", "main"), NOW + 80 * DAY);
        for n in 0..PER_DAY {
            let line = reserve(&mut list, "s1", "A", &format!("r{n}"), NOW).unwrap();
            assert_eq!((line.outcome, line.place.as_str()), (None, "origin main"));
        }
        assert!(reserve(&mut list, "s1", "A", "r0", NOW).is_ok(), "the same run again is the same use");
        assert_eq!(list[0].used.len(), PER_DAY as usize);
        assert!(covers(&list, &push("origin", "main"), "", &at(NOW)).is_none());
        assert!(reserve(&mut list, "s1", "A", "r99", NOW).is_err());
        assert!(covers(&list, &push("origin", "main"), "", &at(NOW + DAY)).is_some());
    }

    #[test]
    fn a_clock_that_went_back_gives_no_new_uses() {
        let mut list = granted(push("origin", "main"), NOW + 80 * DAY);
        list[0].per_day = 1;
        reserve(&mut list, "s1", "A", "r1", NOW).unwrap();
        assert!(covers(&list, &push("origin", "main"), "", &at(NOW - 3 * DAY)).is_none());
    }

    #[test]
    fn only_another_place_is_certainly_wrong() {
        let main = push("origin", "main");
        let of = |good, did: Option<StandingAction>| fits(&main, good, did.as_ref());
        assert!(matches!(of(true, Some(push("origin", "other"))), Fits::No(why) if why.contains("push other to origin")));
        assert!(matches!(of(false, Some(publish("site"))), Fits::No(_)), "also when it failed");
        assert_eq!((of(true, Some(main.clone())), of(false, None)), (Fits::Yes, Fits::Yes));
        assert_eq!((of(true, None), of(true, Some(StandingAction::Unknown))), (Fits::Unsaid, Fits::Unsaid));
    }

    #[test]
    fn a_use_without_its_place_holds_the_approval_and_does_not_end_it() {
        let main = push("origin", "main");
        let mut list = granted(main.clone(), NOW + DAY);
        let line = reserve(&mut list, "s1", "A", "r1", NOW).unwrap();
        for (unsaid, covered) in [(true, false), (false, true)] {
            log(&mut list, &LogLine { outcome: Some(!unsaid), unsaid, ..line.clone() });
            assert_eq!((covers(&list, &main, "", &at(NOW)).is_some(), list[0].active(NOW), list[0].unsaid().is_some()), (covered, true, unsaid));
        }
    }

    #[test]
    fn only_a_person_says_how_often_it_counts() {
        let main = push("origin", "main");
        let mut list = granted(main.clone(), NOW + DAY);
        assert!(set_per_day(&mut list, "s1", 20, &agent("s1")).is_err() && set_per_day(&mut list, "s1", 20, &Actor::bot("keeper")).is_err());
        assert!(set_per_day(&mut list, "s1", 0, &you()).is_err() && set_per_day(&mut list, "s1", MAX_PER_DAY + 1, &you()).is_err());
        assert_eq!(list[0].per_day, PER_DAY);
        set_per_day(&mut list, "s1", 2, &you()).unwrap();
        // The same action, proposed again by an agent, changes nothing.
        propose(&mut list, main.clone(), vec![], "more often", &agent("s1")).unwrap();
        for run in ["r1", "r2"] {
            assert!(covers(&list, &main, "", &at(NOW)).is_some());
            reserve(&mut list, "s1", "A", run, NOW).unwrap();
        }
        assert!(covers(&list, &main, "", &at(NOW)).is_none());
        set_per_day(&mut list, "s1", MAX_PER_DAY, &you()).unwrap();
        for n in 2..MAX_PER_DAY {
            reserve(&mut list, "s1", "A", &format!("q{n}"), NOW).unwrap();
        }
        assert!(reserve(&mut list, "s1", "A", "q99", NOW).is_err(), "every use of the day is remembered");
    }

    #[test]
    fn a_place_with_a_pattern_or_a_control_character_is_refused() {
        let delete = |folder: &str, copy: &str| StandingAction::DeleteWithCopy { folder: folder.into(), copy_to: copy.into() };
        for action in [push("origin", "*"), push("", "main"), push("origin", "a\nb"), push("--mirror", "main"), publish(" site"), delete("out", "out/old"), delete("../x", "copy"), delete("Out", "out")] {
            assert!(propose(&mut vec![], action.clone(), vec![], "", &you()).is_err(), "{action:?}");
        }
        assert!(propose(&mut vec![], delete("out", "copies"), vec![], "", &you()).is_ok());
    }

    #[test]
    fn an_ended_approval_cannot_be_granted_again() {
        let mut list = granted(push("origin", "main"), NOW + DAY);
        end(&mut list, "s1", "", NOW).unwrap();
        assert!(covers(&list, &push("origin", "main"), "", &at(NOW)).is_none());
        assert!(grant(&mut list, "s1", 1, NOW + DAY, &you(), NOW).is_err());
        assert_eq!(propose(&mut list, push("origin", "main"), vec![], "", &you()).unwrap(), "s2");
    }
}
