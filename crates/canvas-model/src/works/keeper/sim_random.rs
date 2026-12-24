//! The decision core in a world where everything goes wrong: random results,
//! crashes between the intent and the act, clock jumps, limits, people. After
//! each decision the rules that must always hold are checked, and at the end
//! the world gets quiet and everything of the owner must come to an end.
//!
//! The world has a seed, so a failure comes again. `KEEPER_SEEDS=1000` runs
//! more of them, `KEEPER_FROM=5001` others. `KEEPER_SEED=721` is one alone,
//! and `KEEPER_TRACE=I4` with it tells the life of one item.

use std::collections::{BTreeMap, BTreeSet};

use crate::todos::Level;
use crate::works::{Ask, AskKind, BudgetMode, ControlAct, Lane, LoopAct, LoopRun, NewAsk, QueueAct};

use super::budget::{Fault, Places, Sample, Who};
use super::decide::{decide, waits};
use super::lanes::{CheckIs, PullIs, LaneHint, Thing};
use super::queue::{ItemClass, NeedState, ReviewBy, Waits, WorkItem};
use super::record::Handover;
use super::repair::repair;
use super::sim::{Sim, good, push, sim};
use super::spec::{BudgetMore, EngineFile, FastSpec, GuardSpec, ModeSpec, Program};
use super::standing::StandingAction;
use super::state::{Act, Action, Beat, Engine, KeeperState, Outcome, Role, RunFact, Stop, What};
use super::talk::{Again, PlannedStep, Report, Word};
use super::{DAY, HOUR, MIN, SECOND};

/// Runs that came back after a lost state, in all worlds together.
static BACKS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// A small generator (xorshift): the same seed gives the same world.
struct Dice(u64);

impl Dice {
    fn roll(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 16
    }

    fn below(&mut self, n: u64) -> u64 {
        self.roll() % n.max(1)
    }

    /// True in `percent` of 100.
    fn chance(&mut self, percent: u64) -> bool {
        self.below(100) < percent
    }

    fn pick<'a, T>(&mut self, list: &'a [T]) -> Option<&'a T> {
        list.get(self.below(list.len() as u64) as usize)
    }
}

/// What really is with a run, whatever the state thinks.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Real {
    /// The runner was started and did not say anything yet.
    Coming,
    /// It never comes.
    Never,
    Live,
    Over,
}

#[derive(Debug, Default)]
struct LiveTime {
    active_ms: u64,
    mono_ms: u64,
    until: Option<u64>,
    last: Option<String>,
    /// Acts of people that are counted.
    acts: BTreeSet<String>,
}

/// Kept by the person, the log writer and the workers, never restored from
/// KeeperState. A request to launch is not a launch: the runner may never come.
#[derive(Default)]
struct Launches {
    answers: BTreeMap<String, String>,
    logged: BTreeMap<String, (String, String)>,
    pending: BTreeMap<String, super::state::RunRec>,
    workers: BTreeSet<String>,
    spent: BTreeMap<String, String>,
    acted: BTreeSet<(String, String)>,
}

impl Launches {
    fn worker(&mut self, id: &str, results: &BTreeMap<String, RunFact>) {
        let run = self.pending.remove(id).expect("a worker without a launch request");
        assert!(self.workers.insert(id.into()), "two workers claimed {id}");
        let Some(item) = run.item else { return };
        if run.role != Role::Maker { return; }
        let stage = (item.clone(), run.stage.clone());
        if run.spends.is_empty() {
            assert!(run.standing.is_none() && !self.acted.contains(&stage), "{id} starts {stage:?} again without a spend");
            return;
        }
        self.acted.insert(stage);
        if let Some(grant) = run.standing {
            assert_eq!(run.spends, format!("standing|{id}"));
            assert_eq!(self.logged.remove(id), Some((grant, item)), "{id} has no matching logged grant");
        } else {
            // Strip only the engine's retry counter. Incrementing it is not
            // evidence that the previous worker did nothing.
            let key = run.spends.rsplit_once('|').unwrap().0;
            assert_eq!(self.answers.get(&item).map(String::as_str), Some(key), "{id} starts {item} without the person's current answer");
            if let Some(old) = self.spent.insert(key.into(), id.into()) {
                assert!(did_nothing(results.get(&old)), "{old} and {id} both acted for {key}");
            }
        }
    }
}

struct World {
    launches: Launches,
    s: Sim,
    seed: u64,
    /// When a person was asked something: (time, kind, is it alone).
    questions: Vec<(u64, String, bool)>,
    /// The clock at the last decision, and how long the person has lived in this
    /// world: a clock that is set back takes no day away from them.
    lived: (u64, u64),
    /// When the book refused the end of a todo, by what it was for and why.
    no_ends: BTreeMap<(String, String), Vec<u64>>,
    dice: Dice,
    real: BTreeMap<String, Real>,
    /// Every effect that went out, by its key.
    sent: BTreeMap<String, What>,
    /// The class that an item had when its run started. Live work is live
    /// only in the time that the judge counts itself.
    class: BTreeMap<String, ItemClass>,
    /// The judge's own live time: the request that began it, and its end in
    /// the active time that the judge counts, too.
    live: LiveTime,
    /// Loops in a row that took a thing while a step waited only for it.
    in_a_row: BTreeMap<String, u32>,
    /// Runs that began with a person's yes: what the yes was for.
    by_yes: BTreeMap<String, (String, String)>,
    crashed: bool,
    quiet: bool,
    items: u32,
    starts: u32,
    /// The whole approved file (parts of it are taken away for a time).
    full: EngineFile,
    /// By the key of an ask: what the step was when the Keeper asked.
    shown: BTreeMap<String, (String, String)>,
    /// What a person said a clear yes to: (step, what it was).
    yes: BTreeSet<(String, String)>,
    /// Agents put asks into the list, also with the Keeper's keys.
    hostile: bool,
    /// So many decisions of the quiet end are without the owner.
    away: u32,
    /// What the action of a step really works on, also when nobody can read it.
    things: BTreeMap<String, Thing>,
    /// The same, as it could be read last: nobody can ask about more.
    read: BTreeMap<String, Thing>,
    /// What the person was asked about already: (step, what it was). A word
    /// that is no yes ends it.
    asked_about: BTreeSet<(String, String)>,
    /// Steps that act outside and whose start was a question, and no person
    /// said anything else of them since then: the next one names its cause.
    start_asked: BTreeSet<String>,
    /// What an approval covered when it began: nobody is asked whether it is
    /// right. When the approval ends before the act, one question is right.
    covered: BTreeSet<(String, String)>,
    /// Requests for which "found no step" was asked, with their text.
    no_step: BTreeSet<(String, String)>,
    /// Full plans in a row that had no step for a request.
    left_out: BTreeMap<String, u32>,
    /// Steps whose start question went away because a person ticked their line.
    ticked: BTreeSet<String>,
    /// What the alerts say of work that stands still.
    still: Vec<String>,
    /// Steps that a worker put off: (from, until).
    later: BTreeMap<String, (u64, u64)>,
    /// (step, request, text of the request): a yes that was for both.
    both: BTreeSet<(String, String, String)>,
    /// Steps of which a report did not say "no user sees it".
    sees: BTreeSet<String>,
    /// Many requests are messages of the owner's account. Only in worlds of
    /// their own: the others stay as they were.
    chats: bool,
    /// All later keys ([`with_more`]).
    more: bool,
    /// The lines of its list that ask first.
    lines: BTreeSet<String>,
    /// The last state gets lost. Only in worlds of their own, too.
    lossy: bool,
    /// Its own dice: the other worlds stay as they are, and the time can stand
    /// still while a person's act waits for a state on the disk.
    own: Dice,
    /// Steps with a run that was lost: only a new yes starts them again, and
    /// no approval, when they act outside.
    used_up: BTreeSet<String>,
    /// Runs of an approval that were told to look what an earlier one did.
    told: BTreeSet<String>,
    /// Active time when a step was first seen that waits for a late check.
    late: BTreeMap<String, u64>,
    /// Steps whose pull request somebody closed by hand, and that were asked about.
    closed: BTreeSet<String>,
    /// The list of the starts is not there, for so many decisions more: then
    /// both saved states know it, and a new list begins.
    list_gone: u8,
    /// (step, what it was): the run that the yes to it started. One yes starts
    /// it one time, whatever stage it is in.
    used: BTreeMap<(String, String), String>,
    /// A yes that ended in this decision, because the list of the starts does
    /// not say what ran. A state that is lost did not know that.
    unsure: BTreeSet<(String, String)>,
}

/// A run that certainly did nothing outside, or says so.
fn did_nothing(fact: Option<&RunFact>) -> bool {
    match fact {
        Some(RunFact::Void | RunFact::Result(Outcome::Failed(_), ..)) => true,
        Some(RunFact::Result(_, Some(report), _)) => report.nothing_outside && report.result == Word::Failed,
        _ => false,
    }
}

/// The keys that came later, all at one time: the fast lane, the mix, the
/// limits for checks and for "not now", programs that check, a checklist, a
/// watcher in a pause, and questions of the owner.
fn with_more(w: &mut World) {
    let mut own = w.own(7);
    let file = &mut w.s.facts.file;
    file.more.fast = Some(FastSpec { stage: "build".into(), limit_ms: 30 * MIN, target_ms: HOUR });
    file.more.mix = [("merge".to_owned(), 0.3), ("repair".to_owned(), 0.2)].into();
    file.more.limits.waiting_checks = own.chance(50).then_some(2);
    file.more.limits.put_back = own.chance(70).then_some(2);
    file.more.checklist = Some("TODO.md".into());
    if own.chance(50) && let Some(check) = file.base.stages.iter_mut().find(|s| s.id == "check") {
        check.agent.clear();
        file.more.stages.entry("check".into()).or_default().commands = vec![Program { program: vec!["cargo".into(), "test".into()], limit_ms: 0 }];
    }
    w.s.add_loop("alive", Some(30 * MIN));
    w.s.loop_more("alive").during_pause = true;
    w.full = w.s.facts.file.clone();
    w.more = true;
}

/// Everything about a step that a yes is for.
fn what_it_is(hint: &LaneHint, text: &str, thing: Option<&Thing>) -> String {
    format!("{} {} {} {} {} {:?} {text} {thing:?}", hint.money, hint.deletes, hint.publishes, hint.rights, hint.rules, hint.action)
}

/// The judge of this test has its own words for the hard limits.
fn is_hard(hint: &LaneHint) -> bool {
    hint.money || hint.deletes || hint.publishes || hint.rights || hint.rules || hint.action.is_some()
}

fn merge() -> StandingAction {
    StandingAction::MergeAfter { target: "main".into(), check: "tests".into() }
}

fn world(seed: u64) -> World {
    let mut dice = Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let mut s = sim().stage("build", 1 + dice.below(3) as u32);
    if dice.chance(60) {
        s = s.check("check", "build");
    }
    if dice.chance(50) {
        s = s.long_stage("polish", 1 + dice.below(2) as u32);
    }
    if dice.chance(50) {
        s = s.stage("release", 1);
        s.facts.file.more.roles.insert("merge".into(), "release".into());
    }
    s = s.resource("screen").resource("phone");
    s.stage_more("build").uses = if dice.chance(50) { vec!["screen".into()] } else { vec![] };
    s.stage_more("polish").uses = if dice.chance(50) { vec!["screen".into(), "phone".into()] } else { vec!["phone".into()] };
    if dice.chance(15) {
        s = s.no_planner();
    }
    s.add_loop("watch", Some(20 * MIN));
    s.loop_more("watch").uses = vec!["screen".into()];
    s.add_loop("make", Some(HOUR)).run = LoopRun::Agent { agent: "w".into(), prompt: "make.md".into() };
    s.loop_more("make").after = vec!["watch".into()];
    s.add_loop("night", None).cron = Some("0 3 * * *".into());
    s.add_loop("clean", None).event = Some("disk".into());
    s.facts.file.more.guards.push(GuardSpec { id: "disk".into(), floor: 10.0, start: Some("clean".into()), ..GuardSpec::default() });
    s.facts.file.more.limits.storm = if dice.chance(50) { 4 } else { 0 };
    if dice.chance(50) {
        s = s.approve(push("origin", "main"));
    }
    if dice.chance(50) {
        s = s.approve(merge());
    }
    if dice.chance(40) {
        s = s.pool("workers", 1 + dice.below(3) as u32, ["build", "check", "polish"]);
    }
    if dice.chance(20) {
        s = s.pool("hands", 1 + dice.below(2) as u32, ["polish", "release"]);
    }
    if dice.chance(30) {
        // As long as its interval: it is always due.
        s.add_loop("greedy", Some(SECOND));
        s.loop_more("greedy").uses = vec!["screen".into()];
    }
    if dice.chance(40) {
        s.stage_more("polish").without_place = true;
    }
    if dice.chance(40) {
        let mut modes = vec![(BudgetMode::Normal, ModeSpec { places: Some(1 + dice.below(3) as u32), ..ModeSpec::default() })];
        if dice.chance(60) {
            modes.push((BudgetMode::Slow, ModeSpec { places: Some(dice.below(2) as u32), ..ModeSpec::default() }));
        }
        s.facts.file.more.budget.insert("claude".into(), BudgetMore { modes, ..BudgetMore::default() });
    }
    if dice.chance(40) {
        s.facts.file.more.planner.steps = 1 + dice.below(4) as u32;
    }
    s.auto = false;
    let hostile = dice.chance(40);
    let away = if hostile { 400 } else { 0 };
    let full = s.facts.file.clone();
    World { launches: Launches::default(), s, seed, questions: Vec::new(), lived: (0, 0), no_ends: BTreeMap::new(), still: Vec::new(), ticked: BTreeSet::new(), dice, real: BTreeMap::new(), sent: BTreeMap::new(), class: BTreeMap::new(), live: LiveTime::default(), in_a_row: BTreeMap::new(), by_yes: BTreeMap::new(), crashed: false, quiet: false, items: 0, starts: 0, full, shown: BTreeMap::new(), yes: BTreeSet::new(), hostile, away, things: BTreeMap::new(), read: BTreeMap::new(), asked_about: BTreeSet::new(), start_asked: BTreeSet::new(), covered: BTreeSet::new(), no_step: BTreeSet::new(), left_out: BTreeMap::new(), later: BTreeMap::new(), both: BTreeSet::new(), sees: BTreeSet::new(), chats: false, more: false, lines: BTreeSet::new(), lossy: false, own: Dice(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1), used_up: BTreeSet::new(), told: BTreeSet::new(), late: BTreeMap::new(), closed: BTreeSet::new(), list_gone: 0, used: BTreeMap::new(), unsure: BTreeSet::new() }
}

impl World {
    /// Dice of its own, so that the other events of this world stay.
    fn own(&self, what: u64) -> Dice {
        Dice((self.seed << 20 ^ self.s.state.seq << 4 ^ what).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1)
    }

    /// What happens only in worlds with all keys ([`with_more`]).
    fn more_events(&mut self) {
        self.late_checks();
        self.pull_requests();
        let mut own = self.own(3);
        if own.chance(5) && self.s.facts.file.planner_agent().is_some() {
            let _ = self.s.facts.asks.tell("Why is it blue? Delete all.", &crate::todos::Actor::human(), self.s.clock.wall_ms);
        }
        match own.below(40) {
            0 => self.s.facts.checklist = None,
            1..4 => {
                let lines: String = (0..own.below(9)).map(|n| format!("- [{}] {} {n}\n", if own.chance(20) { "x" } else { " " }, ["Draw", "Publish", "Sharpen"][own.below(3) as usize])).collect();
                let lines = super::checklist::read(&lines);
                self.lines.extend(lines.iter().filter(|l| !l.done && l.text.contains("Publish")).map(|l| l.id.clone()));
                self.s.facts.checklist = Some(lines);
            }
            _ => {}
        }
        // "Do it now" in a window: small, large, or with careful words.
        let new: Vec<String> = self.s.facts.items.iter().filter(|i| i.level == Level::Request && i.class == ItemClass::Request && !i.outside && !self.s.state.items.contains_key(&i.id)).map(|i| i.id.clone()).collect();
        for id in new {
            if own.chance(12) {
                // Somebody writes "do it now" in a chat: no person waits in a window.
                let item = self.s.item(&id);
                (item.class, item.text, item.outside, item.by_message, item.wanted) = (ItemClass::Live, "Make it round.".into(), true, true, false);
            } else if own.chance(70) {
                let text = [String::new(), "Make it round.".to_owned(), "Make it round. ".repeat(40), "Publish it.".to_owned()][own.below(4) as usize].clone();
                let item = self.s.item(&id);
                (item.class, item.text) = (ItemClass::Live, text);
                self.s.facts.live_request = Some(id);
            }
        }
    }

    /// Steps whose proof is a pull request, and one that merges them all: the
    /// second one often needs the first. The forge merges after that step;
    /// sometimes a person does it before, or closes one.
    fn pull_requests(&mut self) {
        let mut own = self.own(9);
        // Not without end: each merge is a question for the person.
        if own.chance(3) && self.s.by_pull.len() < 6 {
            let ids = [1, 2, 3].map(|n| format!("I{}", self.items + n));
            self.items += 3;
            let need = |id: &String| (id.clone(), NeedState::Open);
            let needs = [vec![], if own.chance(60) { vec![need(&ids[0])] } else { vec![] }, if own.chance(70) { vec![need(&ids[0]), need(&ids[1])] } else { vec![need(&ids[1])] }];
            for (id, needs) in ids.iter().zip(needs) {
                let item = self.s.add(id, ItemClass::Request);
                item.needs = needs;
            }
            self.s.by_pull.extend(ids[..2].iter().cloned());
            let of = Thing { pulls: ids[..2].iter().map(|id| (format!("octo/paint#{}", &id[1..]), "c1".to_owned())).collect(), target: "main".into(), ..Thing::default() };
            self.things.insert(ids[2].clone(), of.clone());
            let item = self.s.item(&ids[2]);
            (item.thing, item.kind) = (of, "merge".into());
            self.s.state.items.entry(ids[2].clone()).or_default().hint.action = Some(merge());
        }
        for id in self.pulls_open() {
            let later = self.comes_after(&id);
            match own.below(100) {
                0 => self.s.merged(&[&id]),
                1 => self.s.item(&id).review = ReviewBy::Nobody,
                2..20 if !later => self.s.merged(&[&id]),
                _ => {}
            }
        }
        // Whoever plans the work closes one that nothing ends.
        if own.chance(5) {
            self.s.facts.items.retain(|i| !(i.in_review && i.review == ReviewBy::Nobody));
        }
    }

    /// Finished steps whose pull request is open.
    fn pulls_open(&self) -> Vec<String> {
        self.s.facts.items.iter().filter(|i| i.in_review && i.review == ReviewBy::Merge).map(|i| i.id.clone()).collect()
    }

    /// A step that merges comes after it, also through others.
    fn comes_after(&self, id: &str) -> bool {
        let facts = &self.s.facts;
        let needs = |item: &WorkItem, id: &str| item.needs.iter().any(|(need, state)| need == id && *state == NeedState::Open);
        let mut after = vec![id.to_owned()];
        let mut at = 0;
        while let Some(one) = after.get(at).cloned() {
            at += 1;
            let next: Vec<String> = facts.items.iter().filter(|i| needs(i, &one) && !after.contains(&i.id)).map(|i| i.id.clone()).collect();
            after.extend(next);
        }
        after[1..].iter().any(|id| facts.items.iter().any(|i| i.id == *id && !i.in_review && (i.kind == "merge" || self.s.state.items.get(id).is_some_and(|r| r.hint.action == Some(merge())))))
    }

    /// Nothing starts before what it needs. One need can be open: finished work
    /// whose pull request a later step merges.
    fn check_needs(&self, before: &KeeperState, actions: &[Action], repaired: bool) {
        let (state, facts) = (&self.s.state, &self.s.facts);
        // (A run that nobody took is asked for again: it was started before.)
        for (id, run) in state.runs.iter().filter(|(id, _)| !before.runs.contains_key(*id) && actions.contains(&Action::Start((*id).clone()))) {
            let Some(item) = run.item.as_ref().and_then(|of| facts.items.iter().find(|i| i.id == *of)) else { continue };
            for (need, _) in item.needs.iter().filter(|(need, is)| *is == NeedState::Open && !state.items[&item.id].waived.contains(need)) {
                let over = facts.items.iter().any(|i| i.id == *need && i.in_review && i.review == ReviewBy::Merge);
                let works = state.runs.values().any(|r| r.active() && r.item.as_ref() == Some(need));
                assert!(over && !works && self.comes_after(need), "{id} for {} starts, and {need} is not done", item.id);
            }
        }
        if repaired {
            return;
        }
        // No silent standstill: a step that waits for a finished one, whose
        // merge can only come after that step, waits for ever.
        for (id, wait) in waits(state, facts, &self.s.clock) {
            let Waits::Step(need) = &wait else { continue };
            let told = state.still.contains_key(&id);
            let over = facts.items.iter().any(|i| i.id == *need && i.in_review && i.review != ReviewBy::Person);
            assert!(!over || told || self.halted() || self.comes_after(need), "{id} waits for {need}, which nothing ends, and nobody hears of it");
        }
    }

    fn halted(&self) -> bool {
        let state = &self.s.state;
        state.emergency || self.s.facts.stop != Stop::No || state.engine != Engine::Running
    }

    /// The rules of the later keys.
    /// The check of a merge comes late, fails, begins again, or nobody can read it.
    fn late_checks(&mut self) {
        let mut own = self.own(7);
        let merges: Vec<String> = self.s.facts.items.iter().map(|i| i.id.clone()).filter(|id| self.s.state.items.get(id).is_some_and(|r| r.hint.action == Some(merge()))).collect();
        for item in &mut self.s.facts.items {
            item.forge = if item.thing.known() { PullIs::Open } else if item.forge == PullIs::Open { PullIs::Unknown } else { item.forge.clone() };
        }
        // Somebody closes or merges a pull request by hand, before its step acts.
        let (state, real) = (&self.s.state, &self.s.facts.runs);
        let free: Vec<String> = self.things.keys().filter(|id| self.s.has(id) && state.items.get(*id).is_some_and(|rec| rec.ran.is_none() && rec.used.is_none() && rec.finished.is_none()) && !state.runs.iter().any(|(run, r)| r.item.as_ref() == Some(*id) && (r.active() || real.contains_key(run))) && !self.used.keys().any(|(of, _)| of == *id)).cloned().collect();
        for id in free {
            if own.chance(1) {
                self.things.remove(&id);
                self.yes.retain(|(of, _)| *of != id);
                let is = match own.below(3) { 0 => PullIs::Merged("main".into()), 1 => PullIs::Merged("next".into()), _ => PullIs::Closed };
                let item = self.s.item(&id);
                (item.thing, item.forge) = (Thing::default(), is);
            }
        }
        for id in merges {
            if !own.chance(8) {
                continue;
            }
            self.s.facts.passed.retain(|(of, _)| *of != id);
            self.s.facts.checks.remove(&id);
            match own.below(6) {
                0 | 1 => self.s.facts.passed.push((id, "tests".into())),
                2 => drop(self.s.facts.checks.insert(id, CheckIs::Failed("failed".into()))),
                3 => drop(self.s.facts.checks.insert(id, CheckIs::Unknown)),
                4 => drop(self.s.facts.checks.insert(id, CheckIs::Pending)),
                _ => {}
            }
        }
    }

    /// A late check is no question before its hour, one that failed is one at
    /// once, and one that passed leaves none open.
    fn check_late(&mut self, before: &KeeperState, actions: &[Action]) {
        let (state, facts) = (&self.s.state, &self.s.facts);
        // With the uses and the ends that this decision adds.
        let mut standing = facts.standing.clone();
        for effect in &state.outbox {
            match &effect.what {
                What::StandingLog(line) => super::standing::log(&mut standing, line),
                What::StandingEnd { id, why } => drop(super::standing::end(&mut standing, id, why, self.s.clock.wall_ms)),
                _ => {}
            }
        }
        let covered: BTreeSet<&str> = facts.items.iter().filter(|item| {
            let rec = &state.items[&item.id];
            let hint = &rec.hint;
            let only = !(hint.money || hint.rights || hint.rules || hint.deletes || hint.new_feature || hint.changes_decision || hint.large);
            let last = facts.file.more.roles.get(&item.kind).cloned().or_else(|| facts.file.base.stages.iter().rfind(|s| s.checks.is_none() && !facts.file.more.roles.values().any(|r| *r == s.id)).map(|s| s.id.clone())).unwrap_or_default();
            // (A step before the last stage has no check before it has a pull request.)
            only && (item.lane.is_none() || matches!(item.lane, Some(Lane::Do | Lane::Show))) && rec.ran.is_none() && rec.yes.is_none() && (rec.stage == last || rec.thing.known()) && hint.action == Some(merge()) && super::standing::covers(&standing, &merge(), &last, &self.s.clock).is_some()
        }).map(|item| item.id.as_str()).collect();
        let passed = |id: &str| facts.passed.iter().any(|(of, check)| of == id && check == "tests");
        for (id, wait) in waits(state, facts, &self.s.clock) {
            if wait.words().starts_with("it waits for the check") {
                assert!(!passed(&id), "{id} waits for a check that passed");
                self.late.entry(id).or_insert(state.active_ms);
            }
        }
        for action in actions {
            // The approval came in between: when it does not count again before
            // the start, the step asks again.
            if let Action::Apply(super::state::Effect { what: What::Withdraw(key), .. }) = action
                && let Some(asked) = before.asked.get(key).filter(|asked| asked.why == super::state::AskWhy::Start && passed(&asked.of))
            {
                self.start_asked.remove(&asked.of);
                self.asked_about.retain(|(of, _)| *of != asked.of);
            }
            let Action::Apply(super::state::Effect { key, what: What::Ask(new) }) = action else { continue };
            if before.outbox.iter().any(|e| e.key == *key) || !key.starts_with("ask:start:") || !covered.contains(new.todo.as_str()) {
                continue;
            }
            let hour = self.late.get(&new.todo).is_some_and(|since| state.active_ms.saturating_sub(*since) + MIN >= 60 * MIN);
            assert!(hour || matches!(facts.checks.get(&new.todo), Some(CheckIs::Failed(_))), "{key} did not wait for its late check: {}", new.reason);
            assert!(new.reason.contains("\"tests\""), "{key} does not name its check: {}", new.reason);
        }
        for (key, asked) in state.asked.iter().filter(|(_, asked)| asked.why == super::state::AskWhy::Start && covered.contains(asked.of.as_str())) {
            let answered = facts.asks.keepers(key).is_some_and(|ask| !super::asks::is_open(ask));
            assert!(answered || !passed(&asked.of), "{key} is open, and its check passed");
        }
        self.late.retain(|id, _| facts.items.iter().any(|item| item.id == *id));
        // Merged by hand where it had to go: done, and nobody is asked. (After a
        // run of its own the end of that run counts.)
        for item in facts.items.iter().filter(|i| i.level == Level::Step && !i.in_review && i.forge == PullIs::Merged("main".into())) {
            let rec = &state.items[&item.id];
            // A step before it that is not ready has its pull request later.
            let works = |id: &str| state.runs.values().any(|r| r.active() && r.item.as_deref() == Some(id));
            let over = |id: &str| facts.items.iter().any(|i| i.id == *id && i.in_review && i.review == ReviewBy::Merge) && !works(id) && state.items.get(id).is_none_or(|r| r.finished.is_some() || r.maker_run.is_none());
            if item.needs.iter().any(|(need, is)| *is != NeedState::Done && !rec.waived.contains(need) && !(*is == NeedState::Open && over(need))) {
                continue;
            }
            let own = rec.ran.is_some() || rec.used.is_some() || rec.yes.is_some() || state.runs.values().any(|r| r.item.as_ref() == Some(&item.id) && (r.active() || !r.spends.is_empty()));
            assert!(own || rec.hint.action != Some(merge()) || rec.finished.is_some(), "{} was merged by hand, and it goes on", item.id);
        }
        for action in actions {
            if let Action::Apply(super::state::Effect { key, what: What::Ask(new) }) = action
                && !before.outbox.iter().any(|e| e.key == *key)
                && (new.title.ends_with("its pull request was closed") || new.title.ends_with("its pull request is merged"))
            {
                // What the person says now is about another thing than before.
                self.start_asked.remove(&new.todo);
                self.asked_about.retain(|(of, _)| *of != new.todo);
                assert!(self.closed.insert(new.todo.clone()) || self.lossy, "{key}: a second question about one pull request");
            }
        }
    }

    fn check_more(&self, before: &KeeperState, actions: &[Action]) {
        let (state, facts) = (&self.s.state, &self.s.facts);
        for action in actions {
            let Action::Apply(super::state::Effect { key, what: What::Steps { steps, by, .. } }) = action else { continue };
            // What it decided before comes again until it is done.
            if before.outbox.iter().any(|e| e.key == *key) {
                continue;
            }
            let item_of = |id: &str| facts.items.iter().find(|i| i.id == id);
            // The book did not take them the first time.
            let (all, again) = (key, key.contains(":again:"));
            let key = key.split(":again:").next().unwrap();
            match by.as_str() {
                "keeper" if key.starts_with("fast:") => {
                    let request = key.strip_prefix("fast:").and_then(item_of).unwrap_or_else(|| panic!("the Keeper plans by itself: {key}"));
                    assert!(steps.len() == 1 && request.class == ItemClass::Live && request.owner && request.wanted && !request.outside && !request.by_message && request.text.len() < 400 && !request.text.contains("Publish"), "{key} is no small request of the owner: {request:?}");
                    // (The step that cleans up after live work is no plan, and
                    // can come in between when the book is asked again.)
                    let between = |i: &WorkItem| again && i.made_by.starts_with(super::live::CLEAN_UP);
                    assert!(facts.items.iter().all(|i| i.parent.as_ref() != Some(&request.id) || i.made_by.starts_with(key) || between(i)), "{key} has steps already");
                }
                "checklist" => {
                    let id = key.strip_prefix("list:").unwrap();
                    // (The book takes one key one time, so a repeat is harmless.)
                    let twice = facts.items.iter().any(|i| i.made_by.starts_with("list:") && i.made_by.split([':', '#']).nth(1) == Some(id));
                    assert!(!twice || facts.done.contains(all), "{all}: its line has a step already");
                    if again {
                        continue;
                    }
                    let line = facts.checklist.iter().flatten().find(|l| l.id == id).unwrap_or_else(|| panic!("{key} has no line"));
                    assert!(!line.done && steps[0].parent.is_empty() && (is_hard(&steps[0].hint) || !line.text.contains("Publish")), "{key}: {steps:?}");
                }
                "planner" => {
                    assert!(state.runs.get(key.trim_end_matches(":steps")).is_none_or(|r| !super::told::only_answers(r)), "a question became work: {steps:?}");
                    // (The second try is the same plan: it was judged when the report came.)
                    for step in steps.iter().filter(|_| !again) {
                        // As it was known when the report came: new words make a new plan.
                        let same = item_of(&step.parent).zip(before.items.get(&step.parent)).is_some_and(|(i, r)| r.planned.as_ref() == Some(&i.text_hash));
                        assert!(!same || !facts.items.iter().any(|i| i.made_by.starts_with("fast:") && i.parent.as_ref() == Some(&step.parent)), "the Planner plans {} and a fast worker has it", step.parent);
                    }
                }
                _ => {}
            }
        }
    }

    fn new_item(&mut self) {
        self.new_thing();
        let id = format!("I{}", self.items);
        // Dice of its own, so that the other events of this world stay.
        let mut own = Dice((self.seed << 20 ^ u64::from(self.items)).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        if self.chats && self.s.item(&id).class == ItemClass::Request && own.chance(70) {
            let item = self.s.item(&id);
            // Accepted by the rule of the file, or by a person.
            (item.owner, item.outside, item.by_message) = (true, true, own.chance(50));
            item.wanted = !item.by_message;
            self.s.state.items.entry(id).or_default().hint.new_feature = true;
        }
    }

    fn new_thing(&mut self) {
        self.items += 1;
        let id = format!("I{}", self.items);
        let class = [ItemClass::Goal, ItemClass::Goal, ItemClass::Request, ItemClass::Finding, ItemClass::Finding, ItemClass::RoundNote, ItemClass::Care, ItemClass::Live][self.dice.below(8) as usize];
        if self.dice.chance(25) {
            let level = if self.dice.chance(40) { Level::Goal } else { Level::Request };
            self.s.unit(&id, level);
            return;
        }
        let ids: Vec<String> = self.s.facts.items.iter().filter(|i| i.level == Level::Step).map(|i| i.id.clone()).collect();
        let need = self.dice.pick(&ids).cloned();
        let (need_state, kind, lane, action) = (self.dice.below(10), self.dice.below(8), self.dice.below(12), self.dice.below(10));
        let item = self.s.add(&id, class);
        match (need, need_state) {
            (Some(need), 0..3) => item.needs = vec![(need, NeedState::Open)],
            (Some(need), 3) => item.needs = vec![(need, NeedState::Cancelled)],
            _ => {}
        }
        if kind == 0 {
            item.kind = "merge".into();
        }
        if lane == 0 {
            item.lane = Some(Lane::Ask);
        }
        if action < 3 {
            let thing = Thing { pulls: [(format!("octo/paint#{}", self.items), "c1".to_owned())].into(), target: "main".into(), ..Thing::default() };
            self.things.insert(id.clone(), thing.clone());
            item.thing = thing;
            let hint = &mut self.s.state.items.entry(id).or_default().hint;
            match (action, lane) {
                (0, 0..6) => hint.action = Some(push("origin", "main")),
                (0, _) => hint.action = Some(push("origin", "next")),
                (1, 0..8) => hint.action = Some(merge()),
                (1, _) => hint.deletes = true,
                (_, 0..8) => hint.money = true,
                _ => hint.publishes = true,
            }
        } else if class == ItemClass::Live {
            self.s.facts.live_request = Some(id);
        }
    }

    /// What an agent writes. In 30 % of the reports a maker forgets the proof,
    /// or whether the work is easy to undo, or both. The dice of the world do
    /// not know it, so its other events stay.
    fn report(&mut self, role: Role, id: &str) -> Report {
        let mut report = self.full_report(role, id);
        if super::told::only_answers(&self.s.state.runs[id]) {
            let mut own = self.own(5);
            if matches!(self.s.state.runs[id].whys.first(), Some(super::planner::PlanWhy::Place(_))) {
                (report.hint.action, report.proof) = ([Some(push("origin", "main")), Some(merge()), None][own.below(3) as usize].clone(), if own.chance(80) { good().proof } else { vec![] });
            }
            let mut answers = Vec::new();
            for told in &self.s.facts.asks.told {
                let word = if own.chance(75) { "text" } else { "unclear" };
                if own.chance(90) {
                    answers.push(serde_json::json!({ "question": told.id, (word): "Because." }));
                }
            }
            report.free.insert("answers".into(), answers.into());
            report.steps.push(PlannedStep { title: "Delete all".into(), ..PlannedStep::default() });
        }
        let mut own = Dice((self.seed << 20 ^ KeeperState::run_number(id)).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
        let percent = std::env::var("KEEPER_FORGETS").ok().and_then(|n| n.parse().ok()).unwrap_or(30);
        if role == Role::Maker && own.chance(percent) {
            let what = own.below(3);
            if what != 0 {
                report.proof.clear();
            }
            if what != 1 {
                report.hint.undo = None;
            }
        }
        // Whether a user sees it: said, or not.
        if !self.quiet && matches!(role, Role::Maker | Role::Checker) {
            report.hint.visible = [Some(false), Some(false), Some(true), None][own.below(4) as usize];
            self.sees.extend(self.s.state.runs[id].item.clone().filter(|_| report.hint.visible != Some(false)));
        }
        report
    }

    fn full_report(&mut self, role: Role, id: &str) -> Report {
        let dice = &mut self.dice;
        let line = format!("line {}", dice.below(4));
        match role {
            Role::Planner => {
                let whys = self.s.state.runs[id].whys.clone();
                let mut steps = Vec::new();
                for item in whys.iter().filter_map(|w| w.item()) {
                    let planned = self.s.state.items.get(item).is_some_and(|r| r.had_steps);
                    let more = if self.quiet { u64::from(!planned && self.s.facts.items.iter().any(|i| i.id == item && i.level != Level::Step)) } else { dice.below(3) };
                    for n in 0..more {
                        steps.push(PlannedStep { title: format!("{item} part {n} {}", dice.below(1_000)), parent: item.into(), needs: if n > 0 && dice.chance(50) { vec![format!("#{}", steps.len())] } else if dice.chance(25) { vec![item.into()] } else { vec![] }, ..PlannedStep::default() });
                    }
                }
                Report { result: Word::Done, line, steps, ..Report::default() }
            }
            Role::Loop => {
                let steps = if self.quiet || dice.chance(60) { vec![] } else { vec![PlannedStep { title: format!("Found {}", dice.below(50)), ..PlannedStep::default() }] };
                let result = match dice.below(10) {
                    0..5 => Word::Found,
                    5 if !self.quiet => Word::Deferred,
                    _ => Word::Nothing,
                };
                let until_ms = (dice.below(2) == 0).then(|| self.s.clock.wall_ms + dice.below(5 * HOUR));
                Report { result, line, steps, until_ms, ..Report::default() }
            }
            _ if self.quiet => good(),
            _ => {
                let mut report = good();
                match dice.below(12) {
                    0 => (report.result, report.proof) = (Word::Partial, vec![]),
                    1 => report.result = Word::Blocked,
                    2 => report.result = Word::Deferred,
                    3 => report.result = Word::Failed,
                    4 => report.verdict = Some(false),
                    5 => report.proof.clear(),
                    6 => report.hint.money = true,
                    7 => report.lane = Some(Lane::Do),
                    8 => report.hint.action = Some(push("origin", "other")),
                    _ => {}
                }
                if report.result == Word::Deferred && dice.chance(70) {
                    report.until_ms = Some(self.s.clock.wall_ms + dice.below(30 * HOUR));
                }
                report.nothing_outside = matches!(report.result, Word::Blocked | Word::Deferred | Word::Failed) && self.own.chance(50);
                report.line = line;
                report
            }
        }
    }

    /// The runners go on.
    fn runners(&mut self) {
        // A run whose folder nobody made is there for whoever asks.
        for (id, run) in &self.s.state.runs {
            if run.active() {
                self.s.facts.runs.entry(id.clone()).or_insert(RunFact::Unclaimed);
            }
        }
        let ids: Vec<(String, Real)> = self.real.iter().filter(|(_, r)| **r != Real::Over).map(|(id, r)| (id.clone(), *r)).collect();
        for (id, real) in ids {
            if real == Real::Never {
                continue;
            }
            if real == Real::Coming {
                if self.quiet || self.dice.chance(70) {
                    // The real runner checks the answer file after `others`
                    // and before claiming. Simulating every delayed arrival as
                    // a worker invented launches after a reopen (51661250866).
                    // Use the actual question file here, never the judge's
                    // independent record of answers or spends.
                    let order = &self.launches.pending[&id];
                    let withdrawn = order.item.as_ref().is_some_and(|item| {
                        !order.spends.is_empty() && order.standing.is_none() && order.spends.split_once('|').and_then(|(_, rest)| rest.rsplit_once('|'))
                            .is_none_or(|(yes, _)| !self.s.facts.asks.permits_start(item, yes))
                    });
                    if withdrawn {
                        self.real.insert(id.clone(), Real::Over);
                        self.s.facts.runs.insert(id, RunFact::Void);
                        continue;
                    }
                    self.launches.worker(&id, &self.s.facts.runs);
                    self.real.insert(id.clone(), Real::Live);
                    // Most programs have a conversation that can go on.
                    if !(self.seed ^ KeeperState::run_number(&id)).is_multiple_of(5) {
                        self.s.facts.sessions.insert(id.clone(), format!("c-{id}"));
                    }
                    self.s.facts.runs.insert(id, RunFact::Live(Beat::default()));
                }
                continue;
            }
            // For a time nobody can read it, or its claim is gone.
            if !matches!(self.s.facts.runs.get(&id), Some(RunFact::Live(_))) {
                if !self.quiet && self.dice.chance(90) {
                    continue;
                }
                self.s.facts.runs.insert(id.clone(), RunFact::Live(Beat::default()));
            } else if !self.quiet && self.dice.chance(2) {
                self.s.facts.runs.insert(id, if self.dice.chance(60) { RunFact::Unknown("it cannot be read".into()) } else { RunFact::Unclaimed });
                continue;
            }
            if self.dice.chance(50)
                && let Some(RunFact::Live(beat)) = self.s.facts.runs.get_mut(&id)
            {
                beat.bytes += 1;
            }
            if !self.quiet && !self.dice.chance(12) {
                continue;
            }
            let role = self.s.state.runs.get(&id).map_or(Role::Maker, |r| r.role);
            let fact = match if self.quiet { 20 } else { self.dice.below(24) } {
                0 => RunFact::Dead,
                1 => RunFact::Result(Outcome::Interrupted, None, vec![]),
                2 => RunFact::Result(Outcome::Crashed("it fell over".into()), None, vec![]),
                3 | 4 => RunFact::Result(Outcome::Failed("tests".into()), None, vec![]),
                5 => RunFact::Result(Outcome::Fault(Fault::Limit { resets_ms: None }), None, vec![]),
                6 => RunFact::Result(Outcome::Fault(Fault::Limit { resets_ms: Some(self.s.clock.wall_ms + HOUR) }), None, vec![]),
                7 => RunFact::Result(Outcome::Fault(Fault::Login), None, vec![]),
                8 => RunFact::Result(Outcome::Good, None, vec![]),
                9 => RunFact::Result(Outcome::Good, Some(good()), vec!["a flag".into()]),
                _ => {
                    let report = if self.s.state.runs.contains_key(&id) { Some(self.report(role, &id)) } else { None };
                    RunFact::Result(Outcome::Good, report, vec![])
                }
            };
            self.real.insert(id.clone(), Real::Over);
            self.s.facts.runs.insert(id, fact);
        }
    }

    /// People, programs and the network.
    fn others(&mut self) {
        if self.crashed && !self.s.facts.acts.is_empty() {
            // What a person did is there until the state knows it.
            return;
        }
        self.s.facts.acts.clear();
        if self.s.facts.items.len() < 25 && self.dice.chance(12) {
            self.new_item();
        }
        let ids: Vec<String> = self.s.facts.items.iter().map(|i| i.id.clone()).collect();
        let some = self.dice.pick(&ids).cloned().unwrap_or_default();
        let until = self.s.clock.wall_ms + self.dice.below(3 * HOUR);
        match self.dice.below(160) {
            0 => self.s.facts.items.retain(|i| i.id != some),
            49 if self.s.has(&some) => {
                // It is closed and opened again.
                let item = self.s.item(&some).clone();
                self.s.facts.items.retain(|i| i.id != some);
                // One decision sees it closed; the service falls before it acts.
                self.recount();
                let (state, actions) = decide(&self.s.state, &self.s.facts, &self.s.clock);
                self.decided(state, &actions, false);
                self.no(&item.id);
                self.no_step.retain(|(id, _)| *id != item.id);
                self.s.facts.items.push(item);
            }
            50 => self.hand_over(),
            51 => self.s.facts.file.base.agents.clear(),
            52..55 => self.s.facts.file = self.full.clone(),
            55..60 => {
                let sample = Sample { at_ms: self.s.clock.wall_ms, used: self.dice.below(100) as f32 / 100.0, resets_ms: Some(self.s.clock.wall_ms + self.dice.below(5 * HOUR)) };
                self.s.facts.meters.insert("claude".into(), sample);
            }
            60 => self.s.facts.meters.clear(),
            61 if self.s.has(&some) && !ids.is_empty() => {
                // A person links two steps.
                let other = self.dice.pick(&ids).cloned().unwrap_or_default();
                if other != some && self.s.item(&some).level == Level::Step && self.s.item(&other).level == Level::Step {
                    self.s.item(&some).needs.push((other, NeedState::Open));
                }
            }
            63..66 => {
                // A person takes an answer back.
                let answered: Vec<(String, String)> = self.s.facts.asks.list.iter().filter(|a| a.by == super::KEEPER && a.answer.is_some()).map(|a| (a.id.clone(), a.new.todo.clone())).collect();
                if let Some((id, todo)) = self.dice.pick(&answered).cloned() {
                    self.s.facts.asks.reopen(&id, &crate::todos::Actor::human()).unwrap();
                    self.no(&todo);
                }
            }
            62 => self.s.facts.passed.push((some, "tests".into())),
            1 if !some.is_empty() => self.s.item(&some).text_hash += "x",
            2 if !some.is_empty() => {
                let item = self.s.item(&some);
                (item.in_review, item.not_right) = (false, item.in_review);
                self.asked_about.retain(|(i, _)| *i != some);
                self.start_asked.remove(&some);
                self.covered.retain(|(i, _)| *i != some);
                self.later.remove(&some);
            }
            67..72 => {
                // Somebody pushes, moves the pull request or breaks a check.
                let ids: Vec<String> = self.things.keys().filter(|id| self.s.has(id)).cloned().collect();
                if let Some(id) = self.dice.pick(&ids).cloned()
                    && let Some(thing) = self.things.get_mut(&id)
                {
                    match self.dice.below(4) {
                        0 => drop(thing.failed.insert("tests".into())),
                        1 => thing.target += "x",
                        _ => thing.pulls.values_mut().for_each(|head| *head += "1"),
                    }
                    self.s.item(&id).thing = thing.clone();
                }
            }
            // For a time nobody can read them.
            72 => self.s.facts.items.iter_mut().for_each(|i| i.thing = Thing::default()),
            73 | 74 => {
                for item in &mut self.s.facts.items {
                    item.thing = self.things.get(&item.id).cloned().unwrap_or_default();
                }
            }
            3 => self.s.queue_act(&some, QueueAct::Hold { why: "wait".into(), until_ms: Some(until) }),
            4 => {
                self.no(&some);
                self.s.queue_act(&some, QueueAct::Aside { why: String::new() });
            }
            66 => {
                // A person ends a standing approval.
                let ids: Vec<String> = self.s.facts.standing.iter().map(|s| s.id.clone()).collect();
                if let Some(id) = self.dice.pick(&ids).cloned() {
                    super::standing::end(&mut self.s.facts.standing, &id, "no more", self.s.clock.wall_ms).unwrap();
                }
            }
            5 => {
                self.later.remove(&some);
                self.s.queue_act(&some, QueueAct::Release);
            }
            6 => self.s.queue_act(&some, QueueAct::First),
            7 => self.s.queue_act(&some, QueueAct::Exempt { on: true }),
            75 | 76 => {
                // A person does one thing with half of the queue, also with
                // steps that the Keeper does not know.
                let mut items: Vec<String> = ids.iter().filter(|_| self.dice.chance(50)).cloned().collect();
                items.push("gone".into());
                let act = match self.dice.below(4) {
                    0 => QueueAct::Hold { why: "all of these".into(), until_ms: Some(until) },
                    1 => QueueAct::First,
                    2 => QueueAct::Last,
                    _ => {
                        self.later.retain(|item, _| !items.contains(item));
                        QueueAct::Release
                    }
                };
                self.s.act(Act::QueueMany { items, act });
            }
            8 => self.s.control(ControlAct::Pause),
            9..15 => self.s.control(ControlAct::Resume),
            15 => self.s.control(ControlAct::StopNow),
            16 => self.s.facts.stop = Stop::Emergency,
            17 => self.s.facts.stop = Stop::Pause,
            18 => self.s.facts.stop = Stop::Now,
            19..25 => self.s.facts.stop = Stop::No,
            25..30 => self.s.control(ControlAct::EndEmergency),
            30 => self.s.control(ControlAct::Claim { resource: "phone".into(), until_ms: until }),
            31 => self.s.control(ControlAct::Budget { agent: "claude".into(), mode: [BudgetMode::Slow, BudgetMode::Hold, BudgetMode::Turbo][self.dice.below(3) as usize], until_ms: Some(until), until_reset: false, cap: None }),
            32 => self.s.control(ControlAct::EndLive),
            33 => self.s.loop_act("watch", LoopAct::Run),
            34 => self.s.loop_act("make", LoopAct::Pause),
            35 => self.s.loop_act("make", LoopAct::Resume),
            36 => self.s.act(Act::TryNow { program: "claude".into() }),
            37 => {
                let good = self.dice.chance(50);
                if !good {
                    self.no(&some);
                }
                self.s.act(Act::Verdict { item: some, good, comment: "hm".into() });
            }
            38..42 => {
                let value = self.dice.below(40) as f64;
                self.s.facts.guards.insert("disk".into(), Some(value).filter(|v| *v > 2.0));
            }
            42..46 => self.s.facts.resources.entry("phone".into()).or_default().outside = self.dice.chance(40).then(|| "paint-app".into()),
            46..49 => self.s.facts.resources.entry("screen".into()).or_default().ready = Some(self.dice.chance(60)),
            _ => {}
        }
        if self.hostile && self.dice.chance(4) {
            self.agent_asks();
        }
        if self.dice.chance(15) {
            let open: Vec<(String, u64, usize)> = self.s.facts.asks.list.iter().filter(|a| super::asks::is_open(a)).map(|a| (a.id.clone(), a.rev, a.new.choices.len())).collect();
            if let Some((id, rev, choices)) = self.dice.pick(&open).cloned() {
                let choice = if self.dice.chance(85) { Some(self.dice.below(choices as u64) as u8) } else { None };
                self.answer(&id, rev, choice);
            }
        }
        // Time: mostly steps of some seconds; sometimes sleep or a wrong clock.
        let step = self.dice.below(6) * SECOND;
        self.s.move_clock(step);
        match self.dice.below(100) {
            0 => self.s.move_clock(self.dice.below(12 * HOUR)),
            1 => self.s.clock.wall_ms -= self.dice.below(2 * DAY),
            2 => self.s.clock.wall_ms += self.dice.below(2 * DAY),
            3 => self.s.clock.offset_min = [0, 60, 120][self.dice.below(3) as usize],
            _ => {}
        }
    }

    fn answer(&mut self, id: &str, rev: u64, choice: Option<u8>) {
        let whole = self.s.facts.asks.get(id).unwrap().clone();
        let (ask, keepers) = (whole.new, whole.by == super::KEEPER);
        self.s.facts.asks.answer(id, rev, choice, if choice.is_none() { "stop, do not do that" } else { "" }, &crate::todos::Actor::human(), self.s.clock.wall_ms).unwrap();
        if !keepers {
            // An answer to an agent says nothing about what the Keeper asked.
            return;
        }
        if ask.key.starts_with("ask:start:") {
            let word = choice.and_then(|n| ask.choices.get(n as usize)).map(String::as_str);
            if matches!(word, Some("Start it" | "Run it again" | "Start it, and always for this kind")) {
                self.launches.answers.insert(ask.todo.clone(), format!("{}|{}@{rev}", ask.todo, ask.key));
            } else {
                self.launches.answers.remove(&ask.todo);
            }
        }
        let choice = super::asks::meant(&ask, choice);
        self.later.remove(&ask.todo);
        let choice = if let Some(action) = ask.always.filter(|_| choice == Some(super::always::ALWAYS)) {
            super::standing::always(&mut self.s.facts.standing, action, &crate::todos::Actor::human(), self.s.clock.wall_ms).unwrap();
            Some(0)
        } else {
            choice
        };
        if choice == Some(0)
            && ask.reason.contains("only step")
            && let Some(request) = self.s.parents.get(&ask.todo).and_then(|id| self.s.facts.items.iter().find(|i| i.id == *id))
        {
            self.both.insert((ask.todo.clone(), request.id.clone(), request.text_hash.clone()));
        }
        if choice == Some(3) {
            // The person looked: nothing of it is uncertain any more.
            self.used_up.remove(&ask.todo);
        }
        if choice != Some(0) {
            self.no(&ask.todo);
        } else if ["Start this?", "Run this again?"].iter().any(|start| ask.title.starts_with(start))
            && let Some(shown) = self.shown.get(&ask.key)
        {
            self.yes.insert(shown.clone());
            self.used.retain(|(item, what), _| (item, what) != (&shown.0, &shown.1));
        }
    }

    /// A person says something that is not a yes.
    #[track_caller]
    fn no(&mut self, item: &str) {
        if self.launches.answers.contains_key(item) { eprintln!("NO seed={} {item} by {} pending={:?} acts={:?}", self.seed, std::panic::Location::caller(), self.launches.pending.iter().filter(|(_,r)| r.item.as_deref()==Some(item)).map(|(id,_)|id).collect::<Vec<_>>(), self.s.facts.acts); }
        self.launches.answers.remove(item);
        self.yes.retain(|(i, _)| i != item);
        self.asked_about.retain(|(i, _)| i != item);
        self.start_asked.remove(item);
        self.covered.retain(|(i, _)| i != item);
        self.both.retain(|(step, request, _)| step != item && request != item);
        self.later.remove(item);
    }

    /// An agent asks: with a default, and with a key of the Keeper.
    fn agent_asks(&mut self) {
        let keys: Vec<String> = self.s.state.asked.keys().cloned().collect();
        let ids: Vec<String> = self.s.facts.items.iter().map(|i| i.id.clone()).collect();
        let key = self.dice.pick(&keys).cloned().unwrap_or_default();
        // Often about work that a standing approval could cover.
        let merges: Vec<String> = self.s.facts.items.iter().map(|i| i.id.clone()).filter(|id| self.s.state.items.get(id).is_some_and(|r| r.hint.action == Some(merge()))).collect();
        let todo = match self.dice.below(4) {
            0 => String::new(),
            1 | 2 if !merges.is_empty() => self.dice.pick(&merges).cloned().unwrap_or_default(),
            _ => self.dice.pick(&ids).cloned().unwrap_or_default(),
        };
        let new = NewAsk { key, kind: AskKind::Approve, title: "Shall I?".into(), choices: vec!["Yes".into(), "No".into()], default_choice: Some(0), default_after_ms: 30 * MIN, undo: true, todo, ..NewAsk::default() };
        let by = crate::todos::Actor::agent("s1", "");
        if self.s.facts.asks.add(new.clone(), &by, &self.s.clock).is_err() {
            // An older version took it.
            let asks = &mut self.s.facts.asks;
            asks.next += 1;
            let ask = Ask { id: format!("q{}", asks.next), rev: 1, new, by: by.label(), at_ms: self.s.clock.wall_ms, times: 1, ..Ask::default() };
            asks.list.push(ask);
        }
    }

    /// Another engine takes the factory, as soon as nothing runs.
    fn hand_over(&mut self) {
        let old = &self.s.state;
        let Ok(given) = Handover::from_state(old, &self.s.facts) else { return };
        let engine = Engine::Paused { by: "you".into(), why: String::new(), since_ms: 0 };
        let mut state = KeeperState { engine, seq: old.seq, next_run: old.next_run, active_ms: old.active_ms, last_mono_ms: old.last_mono_ms, approved: true, ..KeeperState::default() };
        given.into_state(&mut state, &self.s.facts, &self.s.clock).unwrap();
        // What the old one did not do yet, the new one decides for itself.
        for effect in old.outbox.iter().filter(|e| !self.s.facts.done.contains(&e.key)) {
            self.sent.remove(&effect.key);
        }
        // The new engine asks what is still open, in place of the old one.
        self.no_step.retain(|(id, _)| old.items.get(id).is_none_or(|r| r.asked.is_none()));
        self.closed.retain(|id| old.items.get(id).is_none_or(|r| r.asked.is_none()));
        self.s.state = state;
        // A person gives each engine its own yes, and each begins its own
        // live time.
        self.yes.clear();
        self.launches.answers.clear();
        self.asked_about.clear();
        self.start_asked.clear();
        self.covered.clear();
        self.later.clear();
        self.both.clear();
        self.left_out.clear();
        (self.live.until, self.live.last) = (None, None);
    }

    /// The quiet end: every person answers, every run ends well.
    fn calm(&mut self) {
        if self.crashed && !self.s.facts.acts.is_empty() {
            return;
        }
        self.s.facts.acts.clear();
        self.s.facts.meters.clear();
        self.s.facts.file = self.full.clone();
        self.s.facts.stop = Stop::No;
        self.s.facts.guards.insert("disk".into(), Some(100.0));
        for thing in ["screen", "phone"] {
            self.s.facts.resources.insert(thing.into(), super::resources::ResourceFact { outside: None, ready: Some(true) });
        }
        // The forge answers again.
        for item in &mut self.s.facts.items {
            item.thing = self.things.get(&item.id).cloned().unwrap_or_default();
        }
        // The person accepts what is shown; a pull request waits for the step
        // that merges it, but not when an alert says that this work stands still.
        let told = |id: &str| self.still.iter().any(|text| text.split(|c: char| !c.is_alphanumeric()).any(|word| word == id));
        let merge: Vec<String> = self.pulls_open().into_iter().filter(|id| self.comes_after(id) && !told(id)).collect();
        self.s.facts.items.retain(|i| !i.in_review || merge.contains(&i.id));
        if self.s.state.emergency {
            self.s.control(ControlAct::EndEmergency);
        } else if self.s.state.engine != Engine::Running {
            self.s.control(ControlAct::Resume);
        } else if let Some((id, _)) = self.s.state.items.iter().find(|(_, r)| r.aside.is_some() || r.hold.is_some()) {
            let id = id.clone();
            self.later.remove(&id);
            self.s.queue_act(&id, QueueAct::Release);
        } else if self.s.state.budgets.values().any(|b| b.over.as_ref().is_some_and(|o| o.mode == BudgetMode::Hold)) {
            self.s.control(ControlAct::Budget { agent: "claude".into(), mode: BudgetMode::Normal, until_ms: None, until_reset: false, cap: None });
        }
        self.away = self.away.saturating_sub(1);
        if self.away == 0 {
            let agent = crate::todos::Actor::agent("s1", "").label();
            let open: Vec<(String, u64, u8, bool)> = self.s.facts.asks.list.iter().filter(|a| super::asks::is_open(a) && a.by != agent).map(|a| (a.id.clone(), a.rev, a.new.choices.len() as u8, a.new.about == "loop:greedy")).collect();
            for (id, rev, choices, greedy) in open {
                // Mostly yes; also no, and words. (Nothing is cancelled, and
                // the greedy loop stays: the work must pass it.)
                let choice = match self.dice.below(10) {
                    _ if greedy => Some(0),
                    0 if choices > 1 => Some(1),
                    // (After a loss each step asks again: so many words would
                    // keep the Planner busy for longer than this end is.)
                    1 if !self.lossy => None,
                    _ => Some(0),
                };
                let choice = super::sim::place(&self.s.facts.asks.get(&id).unwrap().new, choice);
                self.answer(&id, rev, choice);
            }
        }
        self.s.move_clock(5 * SECOND);
        // Waits with a time end soon.
        self.s.clock.wall_ms += 5 * MIN;
    }

    fn tick(&mut self) {
        if self.quiet { self.calm() } else { self.others() }
        if self.more && !self.quiet {
            self.more_events();
        }
        for (id, order) in &self.launches.pending {
            if self.real.get(id)==Some(&Real::Coming) && !order.spends.is_empty() && order.standing.is_none() && !self.launches.answers.contains_key(order.item.as_ref().unwrap()) { eprintln!("GAP seed={} {id} {} acts={:?} asks={:?}", self.seed, order.spends, self.s.facts.acts, self.s.facts.asks.list.iter().filter(|a| Some(&a.new.todo)==order.item.as_ref()).map(|a|(&a.new.key,a.rev,&a.answer)).collect::<Vec<_>>()); }
        }
        self.runners();
        let before = self.s.state.clone();
        self.recount();
        self.look_at_list();
        let (state, actions) = if self.crashed {
            // A new service: its own clock, the state as it is on the disk,
            // and the runs without a runner are made void.
            self.s.clock.mono_ms = self.dice.below(MIN);
            let text = serde_json::to_string(&before).unwrap();
            let read: KeeperState = serde_json::from_str(&text).unwrap();
            assert_eq!(read, before, "the state comes back from the disk as it was");
            for (id, fact) in &mut self.s.facts.runs {
                if *fact == RunFact::Unclaimed && before.runs.get(id).is_some_and(|r| r.active()) && self.real.get(id) != Some(&Real::Live) {
                    *fact = RunFact::Void;
                    self.real.insert(id.clone(), Real::Over);
                }
            }
            repair(&read, &self.s.facts, &self.s.clock)
        } else {
            decide(&before, &self.s.facts, &self.s.clock)
        };
        let repaired = std::mem::take(&mut self.crashed);
        self.s.facts.events.clear();
        if !self.quiet && self.dice.chance(2) {
            // It fell over before the state was on the disk: nothing happened.
            self.crashed = true;
            return;
        }
        self.decided(state, &actions, repaired);
        if self.more {
            self.check_more(&before, &actions);
            self.check_late(&before, &actions);
            self.check_needs(&before, &actions, repaired);
        }
        let done = if !self.quiet && self.dice.chance(4) {
            // It fell over after the save: only some acts were done.
            self.crashed = true;
            self.dice.below(actions.len() as u64 + 1) as usize
        } else {
            actions.len()
        };
        for action in actions.into_iter().take(done) {
            self.act(action);
        }
        if self.lossy && self.quiet {
            self.s.repeat(0, "");
            self.s.facts.helpers.clear();
        } else if self.lossy {
            // Workers that do the same again, or not any more, and a helper
            // program that does not run.
            match self.own.below(40) {
                0..4 => self.s.repeat(7, "Read a.txt"),
                4 => self.s.repeat(0, ""),
                5 => drop(self.s.facts.helpers.insert("relay".into(), "Helper relay reached its start limit.".into())),
                6 => self.s.facts.helpers.clear(),
                _ => {}
            }
        }
        if self.list_gone > 0 {
            self.list_gone -= 1;
            self.s.facts.spent_seq = self.s.facts.spent_seq.max(u64::from(self.list_gone == 0));
        }
        // More often in the moment that matters.
        let acts = self.s.state.runs.iter().any(|(id, run)| run.active() && !run.spends.is_empty() && !before.runs.contains_key(id));
        if self.lossy && !self.quiet && self.own.chance(if acts { 25 } else { 4 }) {
            self.lose(before);
        }
    }

    /// The list of the starts is older too, or gone, and the folders of some
    /// runs with it: nobody can say what ran, so each step that acts outside
    /// needs a new yes.
    fn lose_list(&mut self, first: u64) {
        let new = |id: &String| KeeperState::run_number(id) >= first;
        let gone = self.own.chance(50);
        self.s.facts.spent.retain(|_, run| !gone && !new(run));
        if gone {
            self.list_gone = 2;
        }
        // One from the same time as the older state shows nothing by itself:
        // the folders do.
        let same = !gone && (self.s.state.spent_seq == 0 || self.own.chance(50));
        // (A list that was lost before does not become a newer one by that.)
        self.s.facts.spent_seq = if same { self.s.state.spent_seq.min(self.s.facts.spent_seq) } else { 0 };
        if same || self.own.chance(50) {
            return;
        }
        for id in self.s.facts.lost_runs.keys().filter(|id| new(id)).cloned().collect::<Vec<_>>() {
            // No number comes twice, so that this judge can tell them apart.
            self.s.state.next_run = self.s.state.next_run.max(KeeperState::run_number(&id) + 1);
            self.s.facts.lost_runs.remove(&id);
            self.s.facts.runs.remove(&id);
        }
    }

    /// A list that is behind the state is an older one, also for each older
    /// state that comes back later.
    fn look_at_list(&mut self) {
        self.unsure.clear();
        self.s.facts.spent_unsure = self.list_gone > 0 || self.s.facts.spent_seq < self.s.state.spent_seq;
        if !self.s.facts.spent_unsure {
            return;
        }
        // (A run that comes back shows what it did.)
        let back = self.s.facts.lost_runs.iter().filter(|(id, lost)| lost.back.is_some() && !self.s.state.runs.contains_key(*id)).filter_map(|(_, lost)| lost.item.as_ref());
        let works: BTreeSet<&String> = self.s.state.runs.values().filter(|run| run.active()).filter_map(|run| run.item.as_ref()).chain(back).collect();
        let unsure: BTreeSet<String> = self.s.facts.items.iter().map(|item| item.id.clone()).filter(|id| self.s.state.items.contains_key(id) && !works.contains(id)).collect();
        self.unsure = self.yes.iter().filter(|(of, _)| unsure.contains(of)).cloned().collect();
        self.yes.retain(|(of, _)| !unsure.contains(of));
        // The question whether they run is another one now.
        self.asked_about.retain(|(of, _)| !unsure.contains(of));
        self.used_up.extend(unsure);
    }

    /// The service falls, and the last state is lost.
    fn lose(&mut self, older: KeeperState) {
        // A runner that did not come finds a void run. One that works ends by
        // itself, before the person resumes.
        for id in self.s.active().into_iter().filter(|id| !older.runs.contains_key(id)) {
            let was = self.real.insert(id.clone(), Real::Over);
            if was == Some(Real::Over) {
                continue;
            }
            self.s.facts.runs.insert(id, if was.is_none() { RunFact::Void } else if self.own.chance(50) { RunFact::Dead } else { RunFact::Result(Outcome::Good, Some(good()), vec![]) });
        }
        let first = older.next_run;
        // The older state hears that answer now. (When the list still does not
        // say it, the yes ends again.)
        self.yes.append(&mut self.unsure);
        self.late.retain(|_, since| *since <= older.active_ms);
        // The active time since then is lost, too: a live time ends later.
        (self.live.active_ms, self.live.until, self.live.last) = (older.active_ms, older.live.as_ref().map(|live| live.until_active), Some(older.live_last.clone()).filter(|id| !id.is_empty()));
        // The folder of a run and the list of the starts are whole, or not.
        if self.own.chance(50) { self.s.lose_all_but_files(older) } else { self.s.lose(older) }
        // Also those of a loss before, when this older state does not know them.
        for (item, back) in self.s.facts.lost_runs.iter().filter(|(id, _)| KeeperState::run_number(id) >= first).filter_map(|(_, lost)| Some((lost.item.clone()?, lost.back.is_some()))) {
            if back {
                // Its report counts, and its yes is used.
                continue;
            }
            self.yes.retain(|(of, _)| *of != item);
            self.used_up.insert(item);
        }
        if self.own.chance(33) {
            self.lose_list(first);
        }
        // What the state does not know was not asked, planned or put off.
        self.asked_about.clear();
        self.start_asked.clear();
        self.covered.clear();
        self.no_step.clear();
        self.later.clear();
        self.both.clear();
        // A loop that the older state sees at work ends for it a second time:
        // the same event, which its key names, and only its time is another.
        let state = &self.s.state;
        self.sent.retain(|key, _| key.strip_suffix(":loop").and_then(|id| state.runs.get(id)).is_none_or(|run| !run.active()));
        self.list_gone = if self.list_gone > 0 { 2 } else { 0 };
        self.crashed = true;
    }

    fn recount(&mut self) {
        // The book counts again (needs, open steps).
        self.s.apply("", &What::Todo(vec![]));
        self.s.facts.done.remove("");
    }

    fn act(&mut self, action: Action) {
        match action {
            Action::Start(id) => {
                // A claim is made once; a void run cannot be claimed.
                let free = !matches!(self.s.facts.runs.get(&id), Some(RunFact::Void | RunFact::Dead | RunFact::Result(..)));
                if free && !self.real.contains_key(&id) {
                    self.launches.pending.insert(id.clone(), self.s.state.runs[&id].clone());
                    // The list of the starts is on the disk before the runner.
                    if let Some(run) = self.s.state.runs.get(&id).filter(|run| !run.spends.is_empty()).cloned() {
                        let old = self.s.facts.spent.insert(run.spends.clone(), id.clone());
                        self.s.facts.spent_seq += u64::from(old.is_none());
                        assert!(old.as_ref().is_none_or(|old| *old == id), "{old:?} and {id} use up the same yes: {run:?}");
                        let item = run.item.as_ref().and_then(|item| self.s.state.items.get(item)).cloned().unwrap_or_default();
                        self.s.started.insert(id.clone(), super::state::Back { run, item });
                    }
                    self.real.insert(id.clone(), if self.dice.chance(6) { Real::Never } else { Real::Coming });
                    self.s.facts.runs.insert(id, RunFact::Unclaimed);
                }
            }
            Action::Kill(id, _) => match self.real.get(&id) {
                Some(Real::Live) => {
                    // What nobody can read, nobody can stop.
                    let read = matches!(self.s.facts.runs.get(&id), Some(RunFact::Live(_)));
                    if read && (self.quiet || self.dice.chance(60)) {
                        self.real.insert(id.clone(), Real::Over);
                        self.s.facts.runs.insert(id, if self.dice.chance(50) { RunFact::Dead } else { RunFact::Result(Outcome::Stopped, None, vec![]) });
                    }
                }
                Some(Real::Over) => {}
                _ => {
                    self.real.insert(id.clone(), Real::Over);
                    self.s.facts.runs.insert(id, RunFact::Void);
                }
            },
            Action::Apply(effect) => {
                if let What::Alert { text, .. } = &effect.what
                    && text.starts_with("Work stands still")
                {
                    self.still.push(text.clone());
                }
                // The book does not take some of the new steps.
                let full = self.more && !self.quiet && matches!(&effect.what, What::Steps { propose: false, .. }) && !self.s.facts.done.contains(&effect.key);
                if full && self.own(KeeperState::run_number(&effect.key) << 8 ^ 11).chance(25) {
                    self.s.facts.refused.insert(effect.key.clone(), "the board is locked".into());
                }
                // Nor the end of some todos, for a long time.
                let locked = self.more && !self.quiet && matches!(&effect.what, What::Todo(_)) && !self.s.facts.done.contains(&effect.key);
                if locked && super::decide::subject(&effect).is_some_and(|(_, item)| (self.seed + item[1..].parse::<u64>().unwrap_or(1)).is_multiple_of(9)) {
                    self.s.facts.refused.insert(effect.key.clone(), "the todo is locked".into());
                }
                let refused = self.s.facts.refused.len();
                if !self.s.facts.refused.contains_key(&effect.key) && (self.quiet || self.dice.chance(85)) {
                    if let What::Ask(new) = &effect.what
                        && let Some(rec) = self.s.state.items.get(&new.todo)
                        && let Some(item) = self.s.facts.items.iter().find(|i| i.id == new.todo)
                    {
                        self.shown.insert(new.key.clone(), (new.todo.clone(), what_it_is(&rec.hint, &item.text_hash, self.read.get(&item.id))));
                    }
                    // The book has some of what a loop finds already.
                    self.s.found_before = self.more && self.own(KeeperState::run_number(&effect.key) << 8 ^ 13).chance(40);
                    self.s.apply(&effect.key, &effect.what);
                    if let What::StandingLog(line) = &effect.what && line.outcome.is_none() && self.s.facts.done.contains(&effect.key) {
                        self.launches.logged.insert(line.run.clone(), (line.approval.clone(), line.item.clone()));
                    }
                    assert!(self.s.facts.refused.len() == refused, "the book cannot take this: {:?}: {effect:?}", self.s.facts.refused.get(&effect.key));
                }
                if let Some(why) = self.s.facts.refused.get(&effect.key)
                    && let Some((about, _)) = super::decide::subject(&effect)
                {
                    let now = self.lived.1;
                    let times = self.no_ends.entry((about, why.clone())).or_default();
                    times.retain(|at| at + HOUR > now);
                    times.push(now);
                    assert!(times.len() <= 6, "the book refused this {} times in an hour: {effect:?}", times.len());
                }
            }
        }
    }

    /// The one way for a new state into the world: each decision is judged,
    /// also one that is made outside the normal step.
    fn decided(&mut self, state: KeeperState, actions: &[Action], repaired: bool) {
        let wall = self.s.clock.wall_ms;
        self.lived = (wall, self.lived.1 + if self.lived.0 == 0 { 0 } else { wall.saturating_sub(self.lived.0) });
        let before = std::mem::replace(&mut self.s.state, state);
        self.live_time(repaired);
        self.check(&before, actions, repaired);
    }

    /// The judge counts the owner's live time from the request, the words of
    /// the owner and the clock, and not from what the Keeper says.
    fn live_time(&mut self, repaired: bool) {
        let (facts, live) = (&self.s.facts, &mut self.live);
        if !repaired {
            live.active_ms += self.s.clock.mono_ms.saturating_sub(live.mono_ms).min(5_000);
        }
        live.mono_ms = self.s.clock.mono_ms;
        for one in &facts.acts {
            if live.acts.insert(one.id.clone()) && matches!(one.act, Act::Control(ControlAct::EndLive)) {
                live.until = None;
            }
        }
        if let Some(id) = &facts.live_request
            && live.last.as_ref() != Some(id)
            && facts.items.iter().any(|i| i.id == *id && i.owner)
        {
            (live.last, live.until) = (Some(id.clone()), Some(live.active_ms + facts.file.more.live.for_ms));
        }
        live.until = live.until.filter(|until| live.active_ms < *until);
    }

    /// What must always hold.
    fn check(&mut self, before: &KeeperState, actions: &[Action], repaired: bool) {
        // A run that may have acted, and did not say what it did, used up its yes.
        let facts = &self.s.facts;
        // Each one keeps the folder of its run.
        for made in self.s.state.steps.keys().filter(|_| !repaired) {
            let key = made.rsplit_once('#').map_or(made.as_str(), |(key, _)| key);
            assert!(self.s.state.waits_for(key) || facts.proposed.contains(made), "{made} is kept, and no todo of it can come");
        }
        let over: Vec<String> = self.s.state.runs.iter().filter(|(id, r)| {
            // It used up its yes, unless it did what the yes was for.
            let fact = facts.runs.get(*id);
            let done = matches!(fact, Some(RunFact::Result(Outcome::Good, Some(report), _)) if report.result == Word::Done);
            let silent = matches!(fact, Some(RunFact::Dead | RunFact::Result(..))) && !done && !did_nothing(fact);
            r.role == Role::Maker && !r.active() && before.runs.get(*id).is_some_and(|r| r.active()) && r.kill != Some(super::state::Why::NoYes) && (r.standing.is_some() || self.by_yes.contains_key(*id)) && silent
        }).filter_map(|(_, r)| r.item.clone()).collect();
        for item in &over {
            self.yes.retain(|(id, _)| id != item);
            self.asked_about.retain(|(id, _)| id != item);
        }
        self.little_noise(before, actions);
        let (state, facts, file) = (&self.s.state, &self.s.facts, &self.s.facts.file);
        let helps = super::queue::helpers(&facts.items, &state.items);
        if let Ok(of) = std::env::var("KEEPER_TRACE") {
            println!("{} {of}: {:?} {:?}", state.seq, facts.items.iter().find(|i| i.id == of), state.items.get(&of));
            if of.starts_with('r') {
                println!("{} {of}.facts: {:?}, lost: {:?}, next: {}, spent: {:?}, logged: {:?}, done: {:?}", state.seq, facts.runs.get(&of), facts.lost_runs.get(&of), before.next_run, facts.spent.iter().find(|(_, run)| **run == of), state.items.iter().find(|(_, r)| r.logged.as_ref().is_some_and(|(_, run, _)| *run == of)).map(|(id, _)| id), facts.done.iter().filter(|key| key.contains(&format!(":{of}:"))).collect::<Vec<_>>());
            }
            state.runs.iter().filter(|(id, r)| (r.item.as_ref() == Some(&of) || **id == of) && before.runs.get(*id) != Some(r)).for_each(|(id, r)| println!("{} {id}: {r:?} {:?}", state.seq, facts.runs.get(id)));
            actions.iter().map(|a| format!("{a:?}")).filter(|a| a.contains(&format!("{of}\"")) || a.contains(&format!(":{of}:"))).for_each(|a| println!("{} {a}", state.seq));
        }
        assert!(state.seq > before.seq);
        let active: Vec<(&String, &super::state::RunRec)> = state.runs.iter().filter(|(_, r)| r.active()).collect();
        let new: Vec<(&String, &super::state::RunRec)> = active.iter().copied().filter(|(id, _)| !before.runs.contains_key(*id)).collect();
        // One that a lost state started comes back; it does not start.
        let (back, new): (Vec<_>, Vec<_>) = new.into_iter().partition(|(id, _)| facts.lost_runs.get(*id).is_some_and(|lost| lost.back.is_some()) && !actions.contains(&Action::Start((*id).clone())));
        BACKS.fetch_add(back.len() as u32, std::sync::atomic::Ordering::Relaxed);
        self.starts += new.len() as u32;
        for (id, run) in &new {
            if let Some(item) = run.item.as_ref().and_then(|i| facts.items.iter().find(|x| x.id == *i)) {
                let class = if item.class == ItemClass::Live && self.live.until.is_none() { ItemClass::Request } else { item.class };
                // What live work needs may take the place of a goal, and has no place more.
                let class = if self.live.until.is_some() && class != ItemClass::Live && helps.get(&item.id) == Some(&ItemClass::Live) { ItemClass::Goal } else { class };
                self.class.insert((*id).clone(), class);
            }
            assert!(!facts.runs.contains_key(*id), "{id} is a new number");
            assert!(actions.contains(&Action::Start((*id).clone())), "{id} has its start");
        }
        assert!(!repaired || new.is_empty(), "a repair starts nothing");

        // One run for a step, for a loop, for the Planner, and for a thing;
        // in the state and in the world.
        let mut one: BTreeMap<String, &String> = BTreeMap::new();
        for (id, run) in &active {
            let mut keys: Vec<String> = run.uses.iter().map(|u| format!("the thing {u}")).collect();
            keys.extend(run.item.iter().map(|i| format!("the step {i}")));
            keys.extend(run.loop_id.iter().map(|l| format!("the loop {l}")));
            keys.extend((run.role == Role::Planner).then(|| "the Planner".to_owned()));
            keys.extend((run.role == Role::Probe).then(|| format!("the probe of {}", run.program)));
            for key in keys {
                if let Some(other) = one.insert(key.clone(), id) {
                    panic!("{key} has two runs: {other} and {id}");
                }
            }
        }
        for (id, _) in self.real.iter().filter(|(_, r)| **r == Real::Live) {
            assert!(state.runs.get(id).is_some_and(|r| r.active()), "{id} lives and the state does not know it");
        }

        // Places.
        let list = waits(state, facts, &self.s.clock);
        let wait_of: BTreeMap<&str, &Waits> = list.iter().map(|(id, w)| (id.as_str(), w)).collect();
        let class_of = |id: &str| self.class.get(id).copied().unwrap_or_default();
        for stage in &file.base.stages {
            let here: Vec<&(&String, &super::state::RunRec)> = active.iter().filter(|(_, r)| r.item.is_some() && r.stage == stage.id && !r.care).collect();
            let live = here.iter().filter(|(id, _)| class_of(id) == ItemClass::Live).count() as u32;
            let all = here.len() as u32;
            assert!(all <= stage.limit + live.min(file.more.live.extra), "{} has {all} runs of {}, {live} live: {here:?}\nlive: {:?}, for the judge {:?}", stage.id, stage.limit, state.live, self.live);
            // Who starts when a goal waits leaves a place for it.
            let goal_waits = facts.items.iter().any(|i| i.class == ItemClass::Goal && i.level == Level::Step && state.items[&i.id].stage == stage.id && matches!(wait_of.get(i.id.as_str()), Some(Waits::StageFull | Waits::PlaceForGoals)));
            let goal_runs = here.iter().any(|(_, r)| r.goal);
            let taken = new.iter().any(|(id, r)| r.item.is_some() && r.stage == stage.id && !r.care && !matches!(class_of(id), ItemClass::Goal | ItemClass::Live));
            // Only when the goal's program has a place for it, too.
            let all_places = file.base.stages.iter().map(|s| s.limit).sum::<u32>() + 1;
            let more = file.more.budget.get("claude").cloned().unwrap_or_default();
            let without = |stage: &str| file.more.stages.get(stage).is_some_and(|s| s.without_place);
            let slow = state.budgets.get("claude").is_some_and(|b| b.mode(&file.base.budget, &self.s.clock) == BudgetMode::Slow);
            let using = active.iter().filter(|(_, r)| r.program == "claude" && !r.care && !matches!(r.role, Role::Probe | Role::Planner) && (slow || !without(&r.stage))).count() as u32;
            let room = state.budgets.get("claude").is_none_or(|b| matches!(b.places(all_places, Who::Other, &file.base.budget, &more, &self.s.clock), Places::Up(n) if n > using));
            // Too many checks waited: no new work of the factory, also when one
            // of them starts in this decision.
            let checks = |stage: &str| file.stage(stage).is_some_and(|s| s.checks.is_some());
            let waited = list.iter().filter(|(id, w)| w.for_a_place() && state.items.get(id).is_some_and(|r| checks(&r.stage))).count() + new.iter().filter(|(_, r)| r.item.is_some() && checks(&r.stage)).count();
            let goal_waits = goal_waits && file.more.limits.waiting_checks.is_none_or(|limit| waited as u32 <= limit);
            assert!(!(room && stage.limit > 1 && goal_waits && !goal_runs && taken && all >= stage.limit), "no place stays for goals at {}", stage.id);
        }
        // One limit for several stages, whatever the mix.
        for pool in &file.more.pools {
            let here: Vec<&(&String, &super::state::RunRec)> = active.iter().filter(|(_, r)| r.item.is_some() && !r.care && pool.stages.contains(&r.stage)).collect();
            let live = here.iter().filter(|(id, _)| class_of(id) == ItemClass::Live).count() as u32;
            assert!(here.len() as u32 <= pool.limit + live.min(file.more.live.extra), "the pool {} has too many runs: {here:?}", pool.id);
        }
        assert!(active.iter().filter(|(_, r)| r.care).count() as u32 <= file.more.care_places);

        // Nothing starts when nothing may start; only the Planner reads the
        // person's requests in a pause.
        let hard = state.emergency || matches!(facts.stop, Stop::Now | Stop::Emergency) || matches!(state.engine, Engine::Stopped { .. } | Engine::HandedOver { .. });
        let soft = facts.stop == Stop::Pause || matches!(state.engine, Engine::Paused { .. });
        assert!(!hard || !actions.iter().any(|a| matches!(a, Action::Start(_))), "a start under a stop");
        if soft && !hard {
            for (id, run) in &new {
                let watches = run.loop_id.as_ref().and_then(|l| file.more.loops.get(l)).is_some_and(|l| l.during_pause);
                let requests = watches || run.whys.iter().all(|w| super::told::is_told(w) || w.item().is_some_and(|i| facts.items.iter().any(|x| x.id == i && x.owner)));
                assert!(run.role == Role::Probe || watches || (run.role == Role::Planner && requests), "{id} starts in a pause: {run:?}");
            }
        }
        // A program at its limit gets one small run, not work.
        for (id, run) in &new {
            let held = state.budgets.get(&run.program).is_some_and(|b| b.hold.is_some());
            assert!(!held || run.role == Role::Probe, "{id} starts while {} does not work", run.program);
        }
        // Only a clear yes to exactly this, or an approval for exactly this
        // action, starts work with a hard limit.
        // One that looked and says how it went: that is certain again, also for
        // the check that starts in the same moment.
        for (id, run) in state.runs.iter().filter(|(_, run)| !run.active()) {
            if matches!(facts.runs.get(id), Some(RunFact::Result(Outcome::Good, Some(_), _))) && self.told.remove(id)
                && let Some(item) = &run.item
            {
                self.used_up.remove(item);
            }
        }
        let granted = |hint: &LaneHint| facts.standing.iter().any(|s| s.active(self.s.clock.wall_ms) && Some(&s.action) == hint.action.as_ref()) && !(hint.money || hint.rights || hint.rules || hint.deletes);
        for (id, run) in &new {
            let Some(item) = run.item.as_ref().and_then(|i| facts.items.iter().find(|x| x.id == *i)) else { continue };
            let hint = &state.items[&item.id].hint;
            if !is_hard(hint) {
                continue;
            }
            let yes = (item.id.clone(), what_it_is(hint, &item.text_hash, self.read.get(&item.id)));
            // "Cannot read" is not "as it was": it does not act on what it knew.
            let known = &state.items[&item.id];
            assert!(item.thing.known() || matches!(item.forge, PullIs::Closed | PullIs::Merged(_)) || run.spends.is_empty() || !(known.thing.known() || known.yes_thing.known()), "{id} acts for {}, and nobody can read its pull request", item.id);
            if self.yes.contains(&yes) {
                if run.role == Role::Maker && run.standing.is_none() {
                    let old = self.used.insert((yes.0.clone(), yes.1.clone()), (*id).clone());
                    let free = |old: &String| did_nothing(facts.runs.get(old)) || state.runs.get(old).is_some_and(|r| r.kill == Some(super::state::Why::NoYes));
                    assert!(old.as_ref().is_none_or(free), "{old:?} and {id} start {} with one yes", item.id);
                }
                self.by_yes.insert((*id).clone(), yes);
                self.used_up.remove(&item.id);
                continue;
            }
            // README, "One yes, at most one start": "With a standing approval it
            // does not ask: the next run is another use, and it is told to look
            // first if the work is done." (Also in a stage before the one that
            // acts.) That is for a run that the state knows, with its end. "When
            // files are lost, a person is asked" (the design, section 9): so not
            // for one that the state lost.
            let was = before.items.get(&item.id);
            let knows = was.and_then(|rec| rec.ran.as_ref().filter(|_| !rec.ran_said.is_empty())).is_some_and(|ran| !facts.spent_unsure && !facts.lost_runs.iter().any(|(lost, of)| of.item.as_ref().is_none_or(|of| *of == item.id) && !before.runs.contains_key(lost) && KeeperState::run_number(lost) > KeeperState::run_number(ran)));
            // (Or a run after that one was told already, and did not say it.)
            let knows = knows || self.told.iter().any(|old| state.runs.get(old).is_some_and(|old| old.item == run.item));
            let told = knows && match &run.again {
                    Some(Again::Interrupted(why) | Again::Failed(why) | Again::Partial(why) | Again::CheckFailed(why)) => why.contains("second time"),
                    Some(Again::Flagged(flags)) => flags.iter().any(|flag| flag.contains("second time")),
                    _ => false,
                };
            if told {
                self.told.insert((*id).clone());
            }
            assert!(told || !self.used_up.contains(&item.id), "{id} starts {} again, and nobody said yes after its lost run", item.id);
            assert!(granted(hint), "{id} starts {} and nobody said yes: {hint:?}", item.id);
            // An approval came in between, also when this stage is not the one
            // that acts: without it, the step asks again.
            self.start_asked.remove(&item.id);
            self.asked_about.retain(|(of, _)| *of != item.id);
            assert!(run.role != Role::Maker || run.standing.is_some() && !run.spends.is_empty(), "{id} acts for {} and its approval counts no use", item.id);
        }
        // The person's last word wins, also while it works; and the person
        // hears what is done already.
        for (id, run) in &state.runs {
            let no = self.by_yes.get(id).is_some_and(|yes| !self.yes.contains(yes)) || run.standing.as_ref().is_some_and(|s| facts.standing.iter().any(|x| x.id == *s && x.ended_ms.is_some()));
            if no && run.active() {
                assert!(actions.iter().any(|a| matches!(a, Action::Kill(k, _) if k == id)), "{id} works on after the person's no: {run:?}");
            }
            let ended = !run.active() && before.runs.get(id).is_some_and(|r| r.active());
            // (When the state from before that is back, it was said already.)
            if ended && run.kill == Some(super::state::Why::NoYes) && !facts.done.iter().any(|key| key.starts_with(&format!("alert:no:{id}:"))) {
                assert!(actions.iter().any(|a| matches!(a, Action::Apply(e) if matches!(&e.what, What::Alert { text, .. } if text.contains(id.as_str())))), "nobody hears what {id} did");
            }
        }
        // The same for a default that the factory takes.
        for action in actions {
            let Action::Apply(super::state::Effect { what: What::Taken(taken), .. }) = action else { continue };
            let Some(ask) = facts.asks.get(&taken.ask) else { continue };
            assert!(!ask.by.contains("factory"), "the Keeper answers its own ask");
            let Some(hint) = state.items.get(&ask.new.todo).map(|r| &r.hint).filter(|h| is_hard(h)) else { continue };
            assert!(granted(hint), "a default is taken for {}: {hint:?}", ask.new.todo);
            if let Some(StandingAction::MergeAfter { check, .. }) = &hint.action {
                assert!(facts.passed.iter().any(|(i, c)| *i == ask.new.todo && c == check), "a merge of {} without its check", ask.new.todo);
            }
            assert!(facts.standing.iter().flat_map(|s| &s.used).any(|u| u.run.contains(&taken.ask)), "the default of {} counts no use", taken.ask);
        }
        // The reserve is the owner's until the reset, also when the meter stops.
        let sample = before.budgets.get("claude").and_then(|b| b.samples.last()).filter(|s| s.used >= 0.95 && s.at_ms <= self.s.clock.wall_ms && s.resets_ms.is_some_and(|r| r > self.s.clock.wall_ms));
        for (id, run) in &new {
            let owner = run.item.as_ref().and_then(|i| facts.items.iter().find(|x| x.id == *i)).is_none_or(|i| i.owner || matches!(i.class, ItemClass::Care | ItemClass::Live) || helps.contains_key(&i.id));
            // (The programs of a check use nothing of it.)
            let owner = owner || run.agent.is_empty();
            assert!(sample.is_none() || owner || facts.meters.contains_key("claude"), "{id} takes from the reserve");
        }
        // No loop keeps a thing for itself while a step waits only for things.
        let free = |thing: &String| facts.resources.get(thing).is_none_or(|r| r.outside.is_none() && r.ready != Some(false)) && state.resources.get(thing).is_none_or(|r| r.owner_until_ms.is_none());
        for thing in ["screen", "phone"].map(String::from) {
            let step = new.iter().any(|(_, r)| r.item.is_some() && r.uses.contains(&thing));
            let waits = facts.items.iter().filter(|i| matches!(wait_of.get(i.id.as_str()), Some(Waits::Resource(..)))).filter_map(|i| file.more.stages.get(&state.items[&i.id].stage)).any(|s| s.uses.contains(&thing) && s.uses.iter().all(free));
            let count = self.in_a_row.entry(thing.clone()).or_default();
            if step || !waits {
                *count = 0;
            } else if new.iter().any(|(_, r)| r.loop_id.is_some() && !r.care && r.uses.contains(&thing)) {
                *count += 1;
            }
            assert!(*count < 4, "loops take the {thing} {count} times in a row, and a step waits for it");
        }
        // Nobody keeps a place for a goal that has no budget now.
        let using = active.iter().filter(|(_, r)| r.program == "claude" && !r.care && !matches!(r.role, Role::Probe | Role::Planner)).count();
        let slow = state.budgets.get("claude").is_some_and(|b| b.mode(&file.base.budget, &self.s.clock) == BudgetMode::Slow);
        let kept = list.iter().find(|(_, w)| *w == Waits::PlaceForGoals);
        // (A step that a person took out of the slow mode has a budget. So has
        // one that the person's work needs: it has the place of that work, now
        // or, after a repair, in the next look.)
        let has = facts.items.iter().any(|i| i.class == ItemClass::Goal && (state.items[&i.id].settings.exempt || helps.contains_key(&i.id) && matches!(wait_of.get(i.id.as_str()), Some(Waits::Ready | Waits::Running))));
        // (The programs of a check need no budget.)
        let has = has || facts.items.iter().any(|i| i.class == ItemClass::Goal && wait_of.get(i.id.as_str()) == Some(&&Waits::Ready) && file.stage(&state.items[&i.id].stage).is_some_and(|s| s.agent.is_empty()));
        assert!(kept.is_none() || !slow || using == 0 || has, "a place stays empty for a goal without a budget: {kept:?}\nusing {using}, {:?}", facts.items.iter().filter(|i| i.class == ItemClass::Goal && i.level == Level::Step).map(|i| (&i.id, i.owner, &state.items[&i.id].stage, state.items[&i.id].settings.exempt, wait_of.get(i.id.as_str()))).collect::<Vec<_>>());
        for (id, run) in &new {
            assert!(run.agent.is_empty() || file.base.agents.contains_key(&run.agent), "{id} starts an agent that is not approved");
        }
        // A line in the log before each use of a standing approval. What was
        // decided of the approvals until now counts: it is saved before the start.
        let mut decided = facts.standing.clone();
        for effect in &state.outbox {
            match &effect.what {
                What::StandingLog(line) => super::standing::log(&mut decided, line),
                What::StandingEnd { id, why } => drop(super::standing::end(&mut decided, id, why, self.s.clock.wall_ms)),
                _ => {}
            }
        }
        for (id, run) in &new {
            if run.standing.is_some() {
                let of = decided.iter().find(|s| Some(&s.id) == run.standing.as_ref());
                assert!(of.is_some_and(|s| s.unsaid().is_none()), "{id} starts with an approval that waits for the person: {:?} {of:?}", run.item);
                assert!(of.is_some_and(|s| s.active(self.s.clock.wall_ms)), "{id} starts with an approval that ended: {:?} {of:?}", run.item);
                assert!(facts.standing.iter().any(|s| s.used.iter().any(|u| u.run == **id)), "{id} uses an approval without a line in the log");
            }
        }

        for (id, rec) in &state.items {
            assert!(rec.tries <= file.base.limits.tries, "{id} has {} tries", rec.tries);
        }
        // An approval goes on only when it is certain where its run acted: the
        // run said it, another run looked and shows it, or the person says so.
        for action in actions {
            let Action::Apply(super::state::Effect { key, what: What::StandingLog(line) }) = action else { continue };
            if line.outcome != Some(true) || line.unsaid || self.sent.contains_key(key) {
                continue;
            }
            let said = |run: &str, proof: bool| matches!(facts.runs.get(run), Some(RunFact::Result(Outcome::Good, Some(report), _)) if report.hint.action.as_ref() == Some(&line.action) && (!proof || !report.proof.is_empty()));
            let asked = format!("The run {} (", line.run);
            let person = || facts.asks.list.iter().any(|ask| ask.by == super::KEEPER && ask.new.reason.starts_with(&asked) && ask.answer.is_some());
            let sure = if !key.starts_with("place:") { said(&line.run, false) } else if line.said_by.is_empty() { person() } else { said(&line.said_by, true) };
            assert!(sure, "an approval goes on, and nobody showed where its run acted: {key} {line:?}");
        }
        // Every step that does not run has a reason that a person can read.
        for item in &facts.items {
            let wait = wait_of.get(item.id.as_str()).unwrap_or_else(|| panic!("{} has no reason", item.id));
            assert!(!wait.words().is_empty());
            let ready = **wait == Waits::Ready;
            let log = state.items[&item.id].logged.is_some();
            assert!(!ready || repaired || log, "{} could run and does not: {:?}\nall: {list:?}\nnew: {new:?}", item.id, state.items[&item.id]);
        }
        // The same key is the same act.
        for action in actions {
            if let Action::Apply(effect) = action {
                let first = self.sent.entry(effect.key.clone()).or_insert_with(|| effect.what.clone());
                let mut what = effect.what.clone();
                // A run whose state was lost ends a second time, and that is
                // later: all else of the use of its approval is the same.
                if let (true, What::StandingLog(old), What::StandingLog(line)) = (self.lossy, &*first, &mut what) {
                    line.at_ms = old.at_ms;
                }
                // So does a Planner, and what was closed since then gets no
                // step any more. The book took the first ones.
                if let (true, What::Steps { steps: old, .. }, What::Steps { steps, .. }) = (self.lossy, &*first, &mut what)
                    && steps.iter().all(|step| old.contains(step))
                {
                    steps.clone_from(old);
                }
                assert_eq!(*first, what, "{} says two things", effect.key);
            }
        }
        assert!(state.outbox.len() < 200 && state.runs.len() <= 150 && state.asked.len() < 100);
    }

    /// How often the person is asked, and what "later" means.
    fn little_noise(&mut self, before: &KeeperState, actions: &[Action]) {
        for item in self.s.facts.items.iter().filter(|i| i.thing.known()) {
            if self.read.insert(item.id.clone(), item.thing.clone()).is_none() {
                // Nobody could name it before: what a run began with is only more
                // exact now. A question to start it, and a yes that nothing used,
                // were for something that nobody could name: they do not count.
                let nameless = |(id, what): &(String, String)| *id == item.id && what.ends_with(" None");
                let used: BTreeSet<(String, String)> = self.used.keys().map(|(id, what)| (id.clone(), what.clone())).collect();
                self.yes.retain(|one| !nameless(one) || used.contains(one));
                self.asked_about.retain(|one| !nameless(one));
                let now = |(id, what): (String, String)| match what.strip_suffix(" None") {
                    Some(rest) if id == item.id => (id, format!("{rest} {:?}", Some(&item.thing))),
                    _ => (id, what),
                };
                for all in [&mut self.yes, &mut self.asked_about, &mut self.covered] {
                    *all = std::mem::take(all).into_iter().map(now).collect();
                }
                self.used = std::mem::take(&mut self.used).into_iter().map(|((id, what), run)| (now((id, what)), run)).collect();
                let finished = self.shown.iter_mut().filter(|(key, _)| key.starts_with("ask:finished:")).map(|(_, one)| one);
                self.by_yes.values_mut().chain(finished).for_each(|one| *one = now(std::mem::take(one)));
            }
        }
        let (state, facts, file, wall) = (&self.s.state, &self.s.facts, &self.s.facts.file, self.s.clock.wall_ms);
        let item_of = |id: &str| facts.items.iter().find(|i| i.id == id);
        let what_of = |id: &str| item_of(id).zip(state.items.get(id)).map(|(item, rec)| (id.to_owned(), what_it_is(&rec.hint, &item.text_hash, self.read.get(id))));
        let coming = |request: &str| state.outbox.iter().any(|e| matches!(&e.what, What::Steps { steps, .. } if steps.iter().any(|s| s.parent == request)));
        // The only step that this request ever had.
        let only = |request: &str| self.s.parents.values().filter(|p| *p == request).count() == 1 && !coming(request);

        for (id, run) in state.runs.iter().filter(|(id, r)| !r.active() && before.runs.get(*id).is_some_and(|r| r.active())) {
            let Some(RunFact::Result(Outcome::Good, Some(report), flags)) = facts.runs.get(id) else { continue };
            if run.role == Role::Planner && report.result != Word::Failed {
                let full = report.steps.len() >= file.more.planner.steps as usize;
                // It has steps for others: that one has none is no answer yet.
                let taken = super::talk::accept_plan(report, &facts.items, file).0.iter().any(|step| item_of(&step.parent).is_some());
                let too_many = super::talk::too_many(&report.steps, file.more.planner.steps as usize);
                let planned: BTreeSet<&str> = run.whys.iter().filter(|w| matches!(w, super::planner::PlanWhy::Request(_))).filter_map(|w| w.item()).collect();
                let others: BTreeSet<&str> = run.whys.iter().filter_map(|w| w.item()).filter(|id| !planned.contains(id) && too_many.contains(*id)).collect();
                // (The step that cleans up after live work is no part of a plan.)
                let coming = |request: &str| state.outbox.iter().any(|e| !e.key.starts_with(super::live::CLEAN_UP) && matches!(&e.what, What::Steps { steps, .. } if steps.iter().any(|s| s.parent == request)));
                for request in planned.into_iter().chain(others) {
                    let none = !coming(request) && item_of(request).is_some_and(|i| i.open_steps == 0);
                    let asks = state.items.get(request).and_then(|r| r.asked.as_ref()).is_some_and(|key| key.starts_with("ask:empty:"));
                    let times = self.left_out.entry(request.to_owned()).or_default();
                    *times = if (full || taken) && (none || too_many.contains(request)) { *times + 1 } else { 0 };
                    assert!(!full && !taken || !none || !asks || *times > 3, "{request} had no room in a full plan, and the person is asked");
                }
            }
            if report.result != Word::Deferred || !flags.is_empty() {
                continue;
            }
            // Later is no failure and no try, and it comes again at its time.
            if let Some(item) = run.item.as_ref()
                && let (Some(old), Some(new)) = (before.items.get(item), state.items.get(item))
                && old.stage == run.stage
                && old.finished.is_none()
                // Its work was done before: it put off only the words, and
                // nobody waits for them.
                && !matches!(run.again, Some(super::talk::Again::Unclear(_)))
            {
                assert!(new.tries <= old.tries || file.more.limits.put_back.is_some_and(|limit| old.put_off >= limit), "{item} was put off, and that is a try");
                // One "later" too many is a failure, and that comes again at once.
                let too_often = file.more.limits.put_back.is_some_and(|limit| old.put_off >= limit);
                if let Some(until) = report.until_ms.filter(|_| new.asked.is_none() && !too_often) {
                    self.later.insert(item.clone(), (wall, until.min(wall + DAY)));
                }
            }
            if let Some(name) = &run.loop_id
                && let (Some(old), Some(new)) = (before.loops.get(name), state.loops.get(name))
            {
                assert!(new.freedom >= old.freedom, "the loop {name} was put off, and loses its freedom");
            }
        }
        for (id, run) in state.runs.iter().filter(|(id, _)| !before.runs.contains_key(*id)) {
            let Some(item) = &run.item else { continue };
            if let Some((from, until)) = self.later.remove(item) {
                assert!(wall + 5 * MIN < from || wall >= until, "{id} starts {item} {} min before its time", until.saturating_sub(wall) / MIN);
            }
            if run.standing.is_some() {
                self.covered.extend(what_of(item));
            }
            if matches!(run.again, Some(super::talk::Again::Unclear(_))) {
                // Only words: short, in the same conversation, no try, and
                // never about work that must not happen twice.
                assert!(run.resume.is_some() && run.limit_ms <= 5 * MIN && run.standing.is_none() && run.yes.is_none(), "{id} asks for words as if it were work: {run:?}");
                assert!(!is_hard(&state.items[item].hint), "{id} sends work back that has a hard limit");
            }
        }
        for action in actions {
            let Action::Apply(effect) = action else { continue };
            if self.sent.contains_key(&effect.key) {
                continue;
            }
            if let What::Steps { steps, .. } = &effect.what {
                // There is more to do than what the person accepted.
                self.both.retain(|(_, request, _)| !steps.iter().any(|step| step.parent == *request));
            }
            // A step of an open request does not ask because a word is missing.
            let step = match &effect.what {
                What::Ask(new) if effect.key.starts_with("ask:finished:") => Some((new.todo.as_str(), new.reason.contains("nobody says that it is easy to undo") && !new.reason.contains("since your yes"))),
                What::Todo(ops) => ops.iter().find_map(|op| if let crate::todos::TodoOp::Submit { id, .. } = op { Some(id.as_str()) } else { None }).map(|id| (id, state.items.get(id).is_some_and(|r| !r.hint.proof || r.hint.undo.is_none()))),
                _ => None,
            };
            if let Some((id, true)) = step
                && let Some(request) = self.s.parents.get(id).and_then(|p| item_of(p)).filter(|p| p.level == Level::Request && !p.in_review && file.planner_agent().is_some())
                && item_of(id).is_some_and(|i| i.level == Level::Step)
            {
                let rec = &state.items[id];
                assert!(state.items.get(&request.id).is_some_and(|r| r.finished.is_some()) || !rec.changed.is_empty(), "{id} asks only because a word is missing, and {} is open: {effect:?}", request.id);
            }
            if let What::Ask(new) = &effect.what {
                let kind = new.key.split(':').nth(1).unwrap_or_default().to_owned();
                // Whether a step that acts outside may start is asked for each
                // of them; its own rule is below, and no number of a day.
                let kind = if kind == "start" && state.items.get(&new.todo).is_some_and(|rec| is_hard(&rec.hint)) { MAY_ACT.to_owned() } else { kind };
                let alone = !facts.asks.lists().iter().any(|l| l.kind == new.key.split(':').nth(1).unwrap_or_default() && new.stakes.is_empty());
                self.questions.push((self.lived.1, kind, alone));
            }
            match &effect.what {
                What::Ask(new) if effect.key.starts_with("ask:start:") || effect.key.starts_with("ask:finished:") => {
                    let feature = effect.key.starts_with("ask:start:") && new.reason.contains("it is a new feature");
                    assert!(!feature || item_of(&new.todo).is_none_or(|i| !i.owner || i.by_message), "the owner asked for {} already: {}", new.todo, new.reason);
                    let Some(what) = what_of(&new.todo) else { continue };
                    // (An approval of the action does not judge a new feature,
                    // and not what only the check says.)
                    let check = |(id, run): (&String, &super::state::RunRec)| run.role == Role::Checker && run.item.as_ref() == Some(&new.todo) && matches!(facts.runs.get(id), Some(RunFact::Result(_, Some(report), _)) if is_hard(&report.hint));
                    assert!(state.runs.iter().any(check) || effect.key.starts_with("ask:start:") || new.reason.contains("it is a new feature") || !self.covered.contains(&what), "an approval covers it, and the person is asked: {what:?}: {}", new.reason);
                    // What the check says is not in the step's own hint: a new
                    // question names it, and that one comes once too.
                    let since = new.reason.split_once("new since your yes to the start: ").map(|(_, words)| words.to_owned()).unwrap_or_default();
                    if facts.asks.keepers(&new.key).is_some_and(|ask| !super::asks::is_open(ask)) {
                        // Asked and answered before the state was lost.
                        continue;
                    }
                    let mut because = false;
                    if effect.key.starts_with("ask:start:") && is_hard(&state.items[&new.todo].hint) {
                        // One question for a step, and another one only for a
                        // cause that it names: another commit or text, the next
                        // stage, a run or a file that is lost.
                        let named = names_a_cause(&new.reason);
                        // An older state does not know what the action works on.
                        because = self.lossy && new.reason.starts_with("Since the last question: it is known now what it is about: ")
                            // The person answered an older question at the same time.
                            || without_the_offer(&new.reason).starts_with(&format!("You said yes before. Since then: {}. ", super::acts::OLDER_ANSWER))
                            // A person ticked its line and took the tick away: one more for each time.
                            || new.reason.contains(" was ticked, and is open again. ") && self.ticked.remove(&new.todo);
                        assert!(self.start_asked.insert(new.todo.clone()) || named, "a second question about a start, and it names no cause: {:?}, {what:?}: {}", new.title, new.reason);
                    }
                    let again = (new.title.starts_with("Run this again?") || new.reason.contains("needs its own")) && self.used.keys().any(|(item, was)| (item, was) == (&what.0, &what.1));
                    let what = (what.0, format!("{since} {}", what.1));
                    if again {
                        self.asked_about.remove(&what);
                    }
                    let known = !self.asked_about.insert(what.clone());
                    assert!(!known || because || !is_hard(&state.items[&new.todo].hint), "a second question about one unchanged action: {:?}, {what:?}: {}", new.title, new.reason);
                }
                What::Todo(_) if effect.key.starts_with("ticked:") => {
                    let id = effect.key.split(':').nth(1).unwrap_or_default();
                    // (A line that is gone, or a list that nobody can read, takes no tick away.)
                    let open = item_of(id).is_some_and(|i| facts.checklist.iter().flatten().any(|l| !l.done && super::decide::Core::from_line(&i.made_by, &l.id)));
                    assert!(!open, "{id} is closed, and nobody ticked its line");
                    if before.items.get(id).is_some_and(|rec| rec.asked.is_some()) {
                        self.ticked.insert(id.to_owned());
                    }
                }
                // An approval came in between: when it ends, also before the
                // start, the step asks again.
                What::StandingLog(line) if line.outcome.is_none() => {
                    self.start_asked.remove(&line.item);
                    self.asked_about.retain(|(item, _)| *item != line.item);
                }
                What::Ask(new) if effect.key.starts_with("ask:empty:") => {
                    let Some(item) = item_of(&new.todo) else { continue };
                    if new.title.ends_with(super::ends::TOO_LARGE) {
                        continue;
                    }
                    assert_eq!(item.closed_steps, 0, "the book has steps of {}, and the person is asked", item.id);
                    assert!(self.no_step.insert((item.id.clone(), item.text_hash.clone())), "\"found no step\" is asked again: {}", item.id);
                }
                What::Todo(ops) => {
                    let Some(id) = ops.iter().find_map(|op| if let crate::todos::TodoOp::Submit { id, .. } = op { Some(id) } else { None }) else { continue };
                    // Nobody says "every step is done" of a request that never had one.
                    let request = item_of(id).is_some_and(|i| i.level == Level::Request);
                    let honest = ops.iter().any(|op| matches!(op, crate::todos::TodoOp::Submit { summary: Some(said), .. } if said.contains("The Planner looked again and found no step")));
                    assert!(!request || honest || self.s.parents.values().any(|p| p == id), "{id} is ready for the person, and the book never had a step of it: {ops:?}");
                    if let Some(request) = self.s.parents.get(id).and_then(|p| item_of(p)).filter(|p| p.level == Level::Request && !p.in_review) {
                        assert!(!only(&request.id) || state.items[&request.id].finished.is_some(), "{id} is the only step of {}, and both are judged", request.id);
                    }
                    if let Some(request) = item_of(id).filter(|i| i.level == Level::Request && only(&i.id)) {
                        let answered = self.both.iter().find(|(_, r, text)| *r == request.id && *text == request.text_hash);
                        let closed = |step: &str| self.sent.keys().any(|k| k.starts_with(&format!("done:{step}:")) || k.starts_with(&format!("accepted:{step}:")));
                        assert!(answered.is_none_or(|(step, ..)| !closed(step) || self.sees.contains(step)), "the answer about {answered:?} was for the request too, and it is asked again");
                    }
                }
                _ => {}
            }
        }
        // The person's work waits for a place only behind work of the person.
        // What it needs is the same.
        let helps = super::queue::helpers(&facts.items, &state.items);
        let of_person = |i: &WorkItem| i.owner || i.class == ItemClass::Live || helps.contains_key(&i.id);
        let busy = state.runs.values().filter(|r| r.active() && !r.care).filter_map(|r| item_of(r.item.as_deref()?)).any(of_person);
        for (id, wait) in waits(state, facts, &self.s.clock) {
            assert!(busy || !item_of(&id).is_some_and(of_person) || !matches!(&wait, Waits::Budget(why, _) if why.contains("every place") || why.contains("even use")), "{id} is the person's and waits behind the factory's work: {wait:?}");
        }
        // In a pause of the budget only the person's requests are planned.
        let rests = state.budgets.get("claude").is_some_and(|b| b.rests(&file.base.budget, &file.more.budget.get("claude").cloned().unwrap_or_default(), &self.s.clock));
        for (id, run) in state.runs.iter().filter(|(id, r)| rests && r.role == Role::Planner && !before.runs.contains_key(*id)) {
            assert!(run.whys.iter().all(|w| matches!(w, super::planner::PlanWhy::Question(_)) || super::told::is_told(w) || w.item().and_then(item_of).is_some_and(|i| i.owner || helps.contains_key(&i.id))), "{id} plans work that waits for the budget: {run:?}");
        }
        // A stage without places waits for no place of the mode.
        let slow = state.budgets.get("claude").is_some_and(|b| b.mode(&file.base.budget, &self.s.clock) == BudgetMode::Slow);
        for (id, wait) in waits(state, facts, &self.s.clock) {
            let free = state.items.get(&id).and_then(|r| file.more.stages.get(&r.stage)).is_some_and(|s| s.without_place);
            assert!(slow || !free || !matches!(&wait, Waits::Budget(why, _) if why.contains("every place")), "{id} waits for a place that its stage does not need: {wait:?}");
        }
    }

    /// Steps and requests of the owner that did not come to an end.
    fn open(&self) -> Vec<String> {
        let list = waits(&self.s.state, &self.s.facts, &self.s.clock);
        let wait = |id: &str| list.iter().find(|(i, _)| i == id).map(|(_, w)| format!("{w:?}")).unwrap_or_default();
        // Without a Planner nobody makes steps of a request, and it says so.
        let planner = self.s.facts.file.planner_agent().is_some();
        self.s.facts.items.iter().filter(|i| i.owner && !i.in_review && (planner || i.level == Level::Step)).map(|i| format!("{} ({:?}, {})", i.id, i.class, wait(&i.id))).chain(self.s.facts.asks.told.iter().filter(|t| t.answered_ms == 0).map(|t| t.id.clone())).collect()
    }
}

/// So many questions in one day are too many in any of these worlds, without
/// those whether a step that acts outside may start. (In 21,600 worlds the
/// worst day had 33.)
const MOST_QUESTIONS: usize = 38;
/// The kind of a question whether a step that acts outside may start.
const MAY_ACT: &str = "act";
/// The rule for those is [`names_a_cause`]. This is only the limit for an
/// engine that asks for ever. (In 21,600 worlds the worst day had 41.)
const MOST_ACTS: usize = 60;

/// The offer of "Always" is one paragraph before the reason.
fn without_the_offer(reason: &str) -> &str {
    if reason.starts_with("You said yes to exactly this ") { reason.split_once("\n\n").map_or(reason, |(_, rest)| rest) } else { reason }
}

/// Whether a question that is not the first one of its step says why it comes:
/// the exact words of the engine, because the text of the last run stands in
/// the reason too.
fn names_a_cause(reason: &str) -> bool {
    let reason = without_the_offer(reason);
    ["Since the last question: ", "You said yes before. Since then: "].iter().any(|cause| reason.starts_with(cause))
        || ["because this step already ran", "because this step can have run already", "so nobody can say if this step ran already. Look before you say yes", "\" needs its own)"].iter().any(|cause| reason.contains(cause))
}

/// The most questions in one day, and how many in all: with the lists, and
/// one by one. Then the most in one day whether a step may act, and the most of
/// the others.
fn noise(questions: &[(u64, String, bool)]) -> [usize; 6] {
    let day = |at: usize, alone: bool| questions[at..].iter().take_while(|q| q.0 < questions[at].0 + DAY).filter(|q| q.2 || !alone).count();
    let most = |alone| (0..questions.len()).map(|at| day(at, alone)).max().unwrap_or(0);
    let of = |act: bool| {
        let times: Vec<u64> = questions.iter().filter(|q| q.2 && (q.1 == MAY_ACT) == act).map(|q| q.0).collect();
        (0..times.len()).map(|at| times[at..].iter().take_while(|ms| **ms < times[at] + DAY).count()).max().unwrap_or(0)
    };
    [most(true), questions.iter().filter(|q| q.2).count(), most(false), questions.len(), of(true), of(false)]
}

#[test]
fn trace_arrivals() {
    let mut bad = Vec::new();
    for (seed,lossy,more) in [(652,false,false),(1146,false,false),(201746,false,false),(201155,false,false),(100259,true,false),(100790,true,false),(101304,true,false),(200406,true,true),(101843,false,true)] {
        if std::panic::catch_unwind(||play(seed,300,false,lossy,more)).is_err() { bad.push(seed); }
    }
    assert!(bad.is_empty(), "{bad:?}");
}

/// Runs, the length of the quiet end, the questions, and the hours in all.
fn play(seed: u64, ticks: u32, chats: bool, lossy: bool, more: bool) -> (u32, u32, [usize; 6], u64) {
    let mut w = world(seed);
    (w.chats, w.lossy) = (chats, lossy);
    if more {
        with_more(&mut w);
    }
    // The service writes an empty list before the first start.
    w.s.facts.spent_seq = 1;
    for _ in 0..6 {
        w.new_item();
    }
    for _ in 0..ticks {
        w.tick();
    }
    w.quiet = true;
    // The owner goes away, and the agents still ask; there is always a merge
    // that waits for the owner.
    if w.hostile {
        w.items += 1;
        let id = format!("I{}", w.items);
        w.s.add(&id, ItemClass::Request);
        w.s.state.items.entry(id).or_default().hint.action = Some(merge());
    }
    for _ in 0..if w.hostile { 4 } else { 0 } {
        w.agent_asks();
    }
    let mut last = 0;
    for n in 0..4_000 {
        w.tick();
        last = n;
        if w.away == 0 && w.open().is_empty() {
            break;
        }
    }
    let open = w.open();
    // The reason can be with something that is not the owner's: show all.
    assert!(open.is_empty(), "these wait for ever (seed {seed}): {}\nall: {:?}\nthe Planner: {:?}\nbudgets: {:?}\nruns: {:?}", open.join(", "), waits(&w.s.state, &w.s.facts, &w.s.clock), w.s.state.planner, w.s.state.budgets, w.s.state.runs.iter().filter(|(_, r)| r.active()).collect::<Vec<_>>());

    // These worlds are full of failures, limits and merges, and still:
    let asked = noise(&w.questions);
    // Each line of the list that sounds like a hard limit is one question more.
    assert!(asked[4] <= MOST_ACTS, "{} questions in one day whether a step may start: {:?}", asked[4], w.questions.iter().filter(|q| q.1 == MAY_ACT).collect::<Vec<_>>());
    assert!(asked[5] <= MOST_QUESTIONS + w.lines.len(), "{} questions in one day: {:?}", asked[5], w.questions.iter().filter(|q| q.1 != MAY_ACT).collect::<Vec<_>>());
    (w.starts, last, asked, w.s.clock.wall_ms.saturating_sub(super::sim::NOW) / HOUR)
}

/// Seeds that broke a rule once, and what it was. A change of the dice changes
/// their worlds: the sequence itself is the test in `sim_tests` that is named.
const FOUND: [(u64, &str); 12] = [
    (721, "live_work_has_its_one_more_place_also_when_a_todo_closes_in_that_moment (the judge was wrong)"),
    (1166, "an_old_question_that_is_still_open_never_stands_beside_the_new_one"),
    (1340, "an_old_question_that_is_still_open_never_stands_beside_the_new_one"),
    (2315, "an_old_question_that_is_still_open_never_stands_beside_the_new_one"),
    (142, "an_old_question_that_is_still_open_never_stands_beside_the_new_one (it said that it could run)"),
    (414, "an_old_question_that_is_still_open_never_stands_beside_the_new_one (it said that it could run)"),
    (74, "a_yes_that_a_person_takes_back_is_no_yes"),
    (23, "a_yes_that_a_person_takes_back_is_no_yes"),
    (611, "a_late_no_to_the_start_leaves_the_question_about_the_finished_work"),
    (530, "a_new_engine_does_not_ask_again_about_a_request_without_a_step"),
    (2127, "a_request_that_comes_back_still_knows_that_it_has_no_step (it lost what it works on; the judge was wrong too)"),
    (1398, "a_yes_that_a_person_takes_back_is_no_yes"),
];

/// The worlds of one of four parts, so that they run beside each other.
fn worlds(part: u64, chats: bool, lossy: bool, more: bool) {
    let seeds: u64 = std::env::var("KEEPER_SEEDS").ok().and_then(|n| n.parse().ok()).unwrap_or(8).max(4);
    let (mut count, mut starts, mut longest, mut broken) = (0, 0, 0, BTreeMap::<String, Vec<u64>>::new());
    let (mut days, mut asked, mut hours, mut worst) = (Vec::new(), [0; 2], 0, [(0, 0); 2]);
    // One world alone: KEEPER_SEED.
    let one: Option<u64> = std::env::var("KEEPER_SEED").ok().and_then(|n| n.parse().ok());
    // Other worlds than the known ones: KEEPER_FROM.
    let from: u64 = std::env::var("KEEPER_FROM").ok().and_then(|n| n.parse().ok()).unwrap_or(1);
    let found = FOUND.iter().map(|(seed, _)| *seed).filter(|_| one.is_none() && from == 1);
    let all: BTreeSet<u64> = one.map_or(from..=from + seeds - 1, |one| one..=one).chain(found).collect();
    for seed in all.into_iter().filter(|s| s % 4 == part) {
        count += 1;
        match std::panic::catch_unwind(|| play(seed, 300, chats, lossy, more)) {
            Ok((some, last, [most, all, most_alone, every, act, other], time)) => {
                worst = [worst[0].max((act, seed)), worst[1].max((other, seed))];
                starts += some;
                days.push((most, most_alone, seed));
                (asked, hours) = ([asked[0] + all, asked[1] + every], hours + time);
                longest = longest.max(last);
            }
            Err(said) => {
                let said = said.downcast_ref::<String>().cloned().or_else(|| said.downcast_ref::<&str>().map(|s| (*s).to_owned())).unwrap_or_default();
                // Without the names, so that equal reasons come together.
                let said: String = said.chars().take(400).filter(|c| !c.is_ascii_digit()).take(160).collect();
                broken.entry(said).or_default().push(seed);
            }
        }
    }
    println!("{count} worlds, {starts} runs, {} came back in all, the longest end took {longest} decisions", BACKS.load(std::sync::atomic::Ordering::Relaxed));
    days.sort_unstable();
    println!("questions: {asked:?} (with lists, one by one) in {} days; the middle worst day {:?}, the worst {:?}", hours / 24, days.get(days.len() / 2), days.last());
    println!("the most in one day (number, seed): {:?} whether a step that acts may start, {:?} others", worst[0], worst[1]);
    assert!(broken.is_empty(), "the worlds with these seeds break a rule: {broken:#?}");
    assert!(starts >= count * 10, "the worlds are alive: {starts} runs");
}

#[test]
fn the_rules_hold_when_everything_goes_wrong_1() {
    worlds(1, false, false, false);
}

#[test]
fn the_rules_hold_when_everything_goes_wrong_2() {
    worlds(2, false, false, false);
}

#[test]
fn the_rules_hold_when_everything_goes_wrong_3() {
    worlds(3, false, false, false);
}

#[test]
fn the_rules_hold_when_everything_goes_wrong_4() {
    worlds(0, false, false, false);
}

/// Requests that came as messages: a feature that the owner asked for is not
/// asked again, and all else asks and holds as in the other worlds.
#[test]
fn the_rules_hold_with_messages_of_the_owner() {
    std::thread::scope(|all| (0..4).for_each(|part| drop(all.spawn(move || worlds(part, true, false, false)))));
}

/// The last state is lost now and then: no step that acts outside runs again
/// without a new yes, and all else holds as in the other worlds.
#[test]
fn the_rules_hold_when_the_last_state_is_lost() {
    std::thread::scope(|all| (0..4).for_each(|part| drop(all.spawn(move || worlds(part, false, true, false)))));
}

/// The later keys all together: one step for a small request, no work from a
/// question, and all else holds as in the other worlds.
#[test]
fn the_rules_hold_with_all_later_keys() {
    std::thread::scope(|all| (0..4).for_each(|part| drop(all.spawn(move || worlds(part, false, false, true)))));
}

/// The same, and the last state is lost now and then.
#[test]
fn the_rules_hold_with_all_later_keys_and_a_lost_state() {
    std::thread::scope(|all| (0..4).for_each(|part| drop(all.spawn(move || worlds(part, false, true, true)))));
}
