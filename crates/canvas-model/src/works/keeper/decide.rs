//! The decision core: state, facts and a clock in; a new state and actions
//! out. The caller saves the state first and does the actions after that, so
//! a crash at any moment loses nothing and does nothing twice.

use std::collections::{BTreeMap, BTreeSet};

use crate::works::{BudgetMode, LoopRun, NewAsk, Stake};

use super::asks::{AskList, AwayFacts};
use super::budget::HoldWhy;
use super::ends::{MAX_ASKED_AGAIN, WORDS_KEY};
use super::guards::{self, GuardLevel};
use super::lanes::{LaneHint, stake_words, stakes, yes_for};
use super::planner::{self, PlanWhy};
use super::queue::{ItemClass, ItemRec, NeedState, Waits, WorkItem};
use super::record::HandItem;
use super::spec::{AlertKind, EngineFile};
use super::standing::{Standing, StandingAction, reserve};
use super::state::{Action, AlertRec, AskWhy, AskedRec, Beat, Effect, Engine, Facts, KeeperState, LoopDue, Outcome, Phase, RefusedRec, Role, RunFact, STATE_VERSION, Stop, What, Why};
use super::when::{Cron, every_due, local_minute, slot};
use super::{Clock, HOUR, MIN, brief, live, resources, slow};
use crate::todos::{Level, TodoOp};

/// One tick counts at most this much: the rest was sleep.
const MAX_TICK_MS: u64 = 5_000;
/// A runner that did not come after this time is started again.
const START_AGAIN_MS: u64 = 30_000;
/// Closed items of which something is remembered.
const MAX_CLOSED: usize = 500;
/// A stopped run whose folder is gone, or that still lives, after this time.
const KILL_LATE_MS: u64 = 10 * MIN;
/// A run of which nobody knows how it is: a person hears it after this time.
const UNKNOWN_MS: u64 = 5 * MIN;
/// Less processor time than this is no progress.
const CPU_MS: u64 = 500;
const CPU_WINDOW_MS: u64 = 2 * MIN;
/// The time in which failures of different items are a storm.
const STORM_MS: u64 = 15 * MIN;
const REPEAT_MS: u64 = 4 * HOUR;
const MAX_ENDED: usize = 50;
/// In the second key of new steps that the book did not take.
const AGAIN: &str = ":again:";
const MAX_ACTS: usize = 200;
/// Planned steps that the book did not show yet.
const MAX_PLANNED: usize = 500;
/// The wait after a change that the todo book refused, four times longer each
/// time, and the longest one.
const REFUSED_MS: u64 = super::MIN;
const REFUSED_MAX_MS: u64 = 6 * super::HOUR;

/// One decision.
pub fn decide(state: &KeeperState, facts: &Facts, clock: &Clock) -> (KeeperState, Vec<Action>) {
    Core::new(state, facts, clock).run(true)
}

/// What the end or the question of a todo is for: its key without the number of
/// the decision that sent it, and its item. `None`: something else, or a
/// person's own act, which never waits.
pub fn subject(effect: &Effect) -> Option<(String, &str)> {
    let item = match &effect.what {
        What::Todo(ops) => match ops.last()? {
            TodoOp::Done { id, .. } | TodoOp::Submit { id, .. } => id,
            _ => return None,
        },
        What::Ask(new) if !new.todo.is_empty() => &new.todo,
        _ => return None,
    };
    let at = effect.key.find(&format!(":{item}:")).filter(|_| !effect.key.starts_with("accepted:"))?;
    Some((effect.key[..at + 1 + item.len()].to_owned(), item))
}

/// Why each open item does not run now, in the order of work.
pub fn waits(state: &KeeperState, facts: &Facts, clock: &Clock) -> Vec<(String, Waits)> {
    let mut core = Core::new(state, facts, clock);
    core.sync_items();
    core.queue(false)
}

/// The questions that a person sees as one, with what they hold up. One is the
/// first thing for the person when nothing else goes on without its answers.
pub fn ask_lists(state: &KeeperState, facts: &Facts, clock: &Clock) -> Vec<AskList> {
    let mut lists = facts.asks.lists();
    if lists.is_empty() {
        return lists;
    }
    let works = state.runs.values().any(|r| r.active() && r.item.is_some());
    // Steps that wait for something else than a person.
    let step = |id: &str| facts.items.iter().any(|i| i.id == id && i.level == Level::Step);
    let other = waits(state, facts, clock).iter().any(|(id, w)| step(id) && !matches!(w, Waits::Step(_) | Waits::BadNeed { .. } | Waits::NeedsAnswer | Waits::Verdict | Waits::Book | Waits::Merge | Waits::Nobody | Waits::Aside(_) | Waits::Hold(_) | Waits::Steps(_)));
    for list in &mut lists {
        for line in &mut list.lines {
            line.holds = held_by(&facts.items, &line.todo);
        }
        list.first = !works && !other && list.lines.iter().any(|l| l.holds > 0);
    }
    lists.sort_by_key(|l| !l.first);
    lists
}

/// How many open items wait for this one, also through others.
fn held_by(items: &[WorkItem], id: &str) -> usize {
    let mut held = BTreeSet::from([id]);
    loop {
        let more: Vec<&str> = items.iter().filter(|i| !held.contains(i.id.as_str()) && i.needs.iter().any(|(need, state)| *state == NeedState::Open && held.contains(need.as_str()))).map(|i| i.id.as_str()).collect();
        if more.is_empty() {
            return held.len() - 1;
        }
        held.extend(more);
    }
}

/// The work of one decision.
/// So long a run does the same before it is ended.
const SAME_MS: u64 = MIN;

/// What is another thing `now`, also when nobody could name it before.
fn first_known(before: &super::lanes::Thing, now: &super::lanes::Thing) -> Option<String> {
    if before.known() || !now.known() {
        return before.changed(now);
    }
    Some(format!("it is known now what it is about: {}", now.pulls.keys().cloned().collect::<Vec<_>>().join(", ")))
}

pub(super) struct Core<'a> {
    pub s: KeeperState,
    pub f: &'a Facts,
    pub c: &'a Clock,
    /// Active time now.
    pub now: u64,
    pub kills: Vec<(String, Why)>,
    pub starts: Vec<String>,
    /// What the person's work needs ([`super::queue::helpers`]).
    pub helps: BTreeMap<String, ItemClass>,
    /// After a restart: what the restart ended may start again at once.
    pub repair: bool,
    /// Fold keys of the alerts that are true now.
    raised: BTreeSet<String>,
    /// The first run number that this state did not give.
    lost_from: u64,
    /// Lost runs that came back in this decision ([`Core::take_back`]).
    back: BTreeSet<String>,
}

impl<'a> Core<'a> {
    pub fn new(state: &KeeperState, facts: &'a Facts, clock: &'a Clock) -> Self {
        Core { s: state.clone(), f: facts, c: clock, now: state.active_ms, kills: Vec::new(), starts: Vec::new(), helps: BTreeMap::new(), repair: false, raised: BTreeSet::new(), lost_from: state.next_run, back: BTreeSet::new() }
    }

    pub fn file(&self) -> &'a EngineFile {
        &self.f.file
    }

    pub fn item(&self, id: &str) -> Option<&'a WorkItem> {
        self.f.items.iter().find(|i| i.id == id)
    }

    /// `start`: new runs may start (not in a repair).
    pub fn run(mut self, start: bool) -> (KeeperState, Vec<Action>) {
        if self.s.version > STATE_VERSION {
            // A newer version wrote it: it is not ours to change.
            return (self.s, Vec::new());
        }
        self.repair = !start;
        self.s.version = STATE_VERSION;
        // Keys of effects have this number, and the todo book remembers them:
        // a state that begins anew must not use one again.
        self.s.seq = (self.s.seq + 1).max(self.c.wall_ms);
        self.time();
        self.outbox();
        self.sync_items();
        self.take_back();
        self.stop_files();
        self.acts();
        self.things();
        self.runs();
        self.answers();
        self.plan_findings();
        self.retire_publish_questions();
        self.unsaid_places();
        self.lost_runs();
        self.things();
        self.looks();
        self.checks_passed();
        self.by_hand();
        self.storm();
        for (id, why) in &self.f.helpers {
            self.alert(&format!("helper:{id}"), AlertKind::Wrong, why.clone());
        }
        self.guards();
        self.resources();
        self.budgets();
        self.live();
        self.away();
        self.ends_of_runs();
        self.late_words();
        self.due_loops();
        self.fast_lane();
        self.checklist();
        self.plan_reasons();
        if start {
            self.start_loops();
            self.start_planner();
            let waits = self.queue(true);
            self.look(&waits);
            self.standstill(&waits);
        }
        self.alerts();
        self.brief();
        self.forget();
        self.finish()
    }

    fn time(&mut self) {
        let passed = self.c.mono_ms.saturating_sub(self.s.last_mono_ms).min(MAX_TICK_MS);
        self.s.last_mono_ms = self.c.mono_ms;
        self.s.active_ms += passed;
        self.now = self.s.active_ms;
        let known = self.f.runs.keys().chain(self.s.runs.keys()).chain(self.f.spent.values()).map(|id| KeeperState::run_number(id)).max().unwrap_or(0).max(self.f.last_run);
        self.s.next_run = self.s.next_run.max(known + 1);
        self.s.approved |= self.f.approved;
    }

    /// Done effects go; what can never be done is told.
    fn outbox(&mut self) {
        let facts = self.f;
        self.s.outbox.retain(|e| !facts.done.contains(&e.key));
        for (key, why) in &facts.refused {
            if !self.s.waits_for(key) {
                continue;
            }
            let refused = self.s.outbox.iter().position(|e| e.key == *key).map(|at| self.s.outbox.remove(at));
            if key.starts_with(WORDS_KEY) {
                // Only a line in the history of a step.
                continue;
            }
            if let Some(Effect { what: what @ What::Steps { .. }, .. }) = refused {
                self.refused_steps(key, what, why);
                continue;
            }
            let about = refused.as_ref().and_then(subject).map(|(about, item)| (about, item.to_owned(), self.as_it_is(item)));
            for rec in self.s.items.values_mut() {
                if rec.finished.as_ref() == Some(key) {
                    (rec.finished, rec.finished_lane) = (None, None);
                    rec.aside = Some(super::cut(&format!("the todo book does not take its end: {why}"), 200));
                }
                if rec.logged.as_ref().is_some_and(|(_, _, k)| k == key) {
                    rec.logged = None;
                    rec.aside = Some("the use of its standing approval could not be logged".into());
                }
            }
            let Some((about, item, of)) = about else {
                self.alert(&format!("effect:{key}"), AlertKind::Wrong, format!("something could not be done: {why}"));
                continue;
            };
            let old = self.s.refused.get(&about).filter(|old| old.of == of && old.why == *why).map_or(0, |old| old.times);
            let wait = REFUSED_MS.saturating_mul(4u64.saturating_pow(old)).min(REFUSED_MAX_MS);
            self.s.refused.insert(about, RefusedRec { item, why: why.clone(), of, times: old + 1, until: self.now + wait });
        }
        // One alert for each, as long as it is so.
        for (about, rec) in self.s.refused.clone() {
            let done = facts.done.iter().any(|key| key.strip_prefix(&about).is_some_and(|rest| rest.starts_with(':')));
            let item = self.item(&rec.item);
            if done || item.is_none() || self.as_it_is(&rec.item) != rec.of || self.now > rec.until + REFUSED_MAX_MS {
                self.s.refused.remove(&about);
                continue;
            }
            let title = item.map(|i| super::cut(&i.title, 80)).unwrap_or_default();
            self.alert(&format!("effect:{about}"), AlertKind::Wrong, format!("something could not be done: {} (\"{title}\")", super::cut(&rec.why, 280)));
        }
    }

    /// What of an item a refusal can depend on.
    pub(super) fn as_it_is(&self, id: &str) -> String {
        let rec = self.s.items.get(id);
        self.item(id).map(|i| format!("{:?}", (&i.text_hash, i.in_review, &i.needs, &i.thing, &i.forge, &i.links, i.verdict.as_ref().map(|v| v.ms), rec.and_then(|r| r.maker_run.as_ref())))).unwrap_or_default()
    }

    /// The book refused the same a moment ago: it waits in the outbox.
    fn held(&self, effect: &Effect) -> bool {
        !self.s.refused.is_empty() && subject(effect).is_some_and(|(about, _)| self.s.refused.get(&about).is_some_and(|rec| self.now < rec.until))
    }

    /// The second key of steps that the book did not take the first time: they
    /// are there, or on their way. A state that was lost, or a line that comes
    /// back, does not make them once more.
    fn second_key(&self, key: &str) -> Option<String> {
        let start = format!("{key}{AGAIN}");
        let made = self.f.items.iter().filter_map(|i| i.made_by.rsplit_once('#').map(|(key, _)| key));
        self.s.outbox.iter().map(|e| e.key.as_str()).chain(made).find(|key| key.starts_with(&start)).map(str::to_owned)
    }

    /// New steps that the todo book did not take: a plan or a finding is not
    /// forgotten. They go out one time more with a key that is new for sure;
    /// after that their parent waits for the person, who hears what is missing.
    fn refused_steps(&mut self, key: &str, what: What, why: &str) {
        let What::Steps { steps, .. } = &what else { return };
        // Nobody wants work for what was closed since then, but its clean-up.
        if !key.starts_with(super::live::CLEAN_UP) && steps.iter().all(|step| !step.parent.is_empty() && self.item(&step.parent).is_none()) {
            let start = format!("{key}#");
            self.s.steps.retain(|made, _| !made.starts_with(&start));
            return;
        }
        let next = (!key.contains(AGAIN)).then(|| self.second_key(key).unwrap_or_else(|| format!("{key}{AGAIN}{}", self.s.seq)));
        for (n, step) in steps.iter().enumerate() {
            let made = format!("{key}#{}", n + 1);
            let settings = self.s.steps.remove(&made);
            if let Some(next) = &next {
                let new = format!("{next}#{}", n + 1);
                self.s.items.values_mut().flat_map(|r| &mut r.after).filter(|a| **a == made).for_each(|a| *a = new.clone());
                self.s.steps.extend(settings.map(|step| (new, step)));
            } else if let Some(rec) = self.s.items.get_mut(&step.parent) {
                // They were never there: they do not count for the one
                // judgement of their request.
                rec.steps = rec.steps.saturating_sub(1);
                rec.had_steps &= rec.steps > 0;
                rec.after.retain(|a| *a != made);
                rec.aside = Some(super::cut(&format!("the todo book does not take its new steps: {why}"), 200));
            }
        }
        match next {
            Some(next) => self.effect(&next, what),
            None => {
                let titles = steps.iter().map(|s| super::cut(&s.title, 60)).collect::<Vec<_>>().join("; ");
                self.alert(&format!("effect:{key}"), AlertKind::Wrong, format!("{} new steps are not in the todo book ({}): {why}", steps.len(), super::cut(&titles, 300)));
            }
        }
    }

    /// Puts an effect out, once for each key.
    pub fn effect(&mut self, key: &str, what: What) {
        if !self.s.waits_for(key) && !self.f.done.contains(key) {
            self.s.outbox.push(Effect { key: key.to_owned(), what });
        }
    }

    /// The records follow the todo book.
    pub fn sync_items(&mut self) {
        let facts = self.f;
        let open: BTreeSet<&str> = facts.items.iter().map(|i| i.id.as_str()).collect();
        let gone: Vec<String> = self.s.items.keys().filter(|id| !open.contains(id.as_str())).cloned().collect();
        for id in gone {
            if let Some(mut rec) = self.s.items.remove(&id) {
                if let Some(key) = rec.finished.as_ref().filter(|key| key.contains(":hand:")) {
                    self.s.outbox.retain(|e| &e.key != key);
                }
                // Another one closed it before a person judged what it did.
                if rec.seen.changed_rules && rec.finished_lane != Some(crate::works::Lane::Do) && !facts.judged.iter().any(|i| i.id == id) {
                    let files = if rec.seen.rule_files.is_empty() { "a file".into() } else { rec.seen.rule_files.join(", ") };
                    self.alert(&format!("rules:{id}"), AlertKind::Wrong, format!("the todo {id} was closed, and its work had changed {files}, which must stay as it is; nobody was asked about that"));
                }
                if let Some(item) = facts.judged.iter().find(|i| i.id == id)
                    && let Some(said) = item.verdict.as_ref().filter(|v| v.ms != rec.verdict_ms)
                {
                    self.learn_from(&rec, item, said.good);
                    rec.verdict_ms = said.ms;
                }
                let known = HandItem::of(&id, &rec, &self.s.asked);
                if known.says_something() {
                    self.s.closed.insert(id.clone(), (self.s.seq, known));
                }
            }
            planner::add(&mut self.s.planner, PlanWhy::Result(id));
        }
        for item in &facts.items {
            // A refused or delayed manual merge is evidence only for the same
            // work. Let by_hand evaluate the current forge answer from scratch.
            if let Some(key) = self.s.items.get(&item.id).and_then(|r| r.finished.as_ref())
                && let Some((_, mark)) = key.rsplit_once(":hand:")
                && self.s.waits_for(key) && mark != super::sha(&self.as_it_is(&item.id))
            {
                self.s.outbox.retain(|e| e.key != *key);
                if let Some(rec) = self.s.items.get_mut(&item.id) {
                    (rec.finished, rec.finished_lane) = (None, None);
                }
            }
            let new = !self.s.items.contains_key(&item.id);
            let planned = if new && !item.made_by.is_empty() { self.s.steps.remove(&item.made_by) } else { None };
            let closed = if new { self.s.closed.remove(&item.id) } else { None };
            let pending = self.s.items.get(&item.id).and_then(|r| r.finished.clone()).is_some_and(|key| self.s.waits_for(&key));
            let rec = self.s.items.entry(item.id.clone()).or_default();
            // Closed as good, and now not right: that counts too.
            let back = closed.as_ref().filter(|(_, known)| item.verdict.as_ref().is_some_and(|v| !v.good && v.ms != known.verdict_ms)).map(|(_, known)| ItemRec { hint: known.hint.clone().unwrap_or_default(), ..ItemRec::default() });
            // The book has the current verdict. Its clock can have moved back.
            let said = item.verdict.as_ref().filter(|v| v.ms != rec.verdict_ms);
            rec.verdict_ms = said.map_or(rec.verdict_ms, |v| v.ms);
            let not_right = !new && said.is_some_and(|v| !v.good);
            let judged = (not_right && rec.finished.is_some()).then(|| rec.clone());
            // Good, and still open: its pull request waits for the merge.
            let good = (!new && item.in_review && said.is_some_and(|v| v.good) && rec.finished.is_some()).then(|| rec.clone());
            if not_right {
                // It never keeps a yes to a start.
                rec.yes = None;
            }
            if let Some(step) = planned {
                (rec.settings, rec.hint, rec.not_before_ms) = (step.settings, step.hint, step.not_before_ms);
                rec.suggested = step.lane;
                if super::fast::is_step(item) {
                    rec.stage = facts.file.more.fast.as_ref().map(|f| f.stage.clone()).unwrap_or_default();
                }
            } else if let Some((_, known)) = closed {
                // It begins again, with what is known of it, and without the
                // yes that it had.
                (rec.settings, rec.aside, rec.hold, rec.not_before_ms) = (known.settings, known.aside, known.hold, known.not_before_ms);
                (rec.hint, rec.seen, rec.thing, rec.no_step, rec.hand_told) = (known.hint.unwrap_or_else(unknown_hint), known.seen, known.thing, known.no_step, known.hand_told);
                rec.ran = known.ran.then(|| super::starts::SOME_RUN.to_owned());
            } else if new && !item.made_by.is_empty() {
                // The Planner or a loop made it, and what it said of it is lost.
                rec.hint = unknown_hint();
            }
            // An agent added it and said nothing of what it does; its words can
            // change later, too.
            if item.by_agent && !item.discovery && item.made_by.is_empty() && rec.hint == Default::default() && (super::fast::careful(&item.title) || super::fast::careful(&item.text)) {
                rec.hint = unknown_hint();
            }
            // The book did what it was told, and the item is open: a person
            // opened it again, or it was "not right".
            if judged.is_some() || rec.finished.is_some() && rec.finished_lane != Some(crate::works::Lane::Ask) && !pending && !item.in_review {
                // The person's own words have a place of their own in the prompt.
                let why = if item.not_right { "a person says that it is not right" } else { "the person opened it again" };
                again(rec, item, facts, why);
            }
            if let Some(before) = back {
                self.learn(&super::ends::kind_of(&before, Some(item)), crate::works::Lane::Show, false);
            }
            if let Some(before) = judged {
                // An end that is on its way to the todo book does not go there.
                self.s.outbox.retain(|e| Some(&e.key) != before.finished.as_ref());
                self.learn_from(&before, item, false);
            }
            if let Some(before) = good {
                self.learn_from(&before, item, true);
            }
            if item.level != Level::Step {
                continue;
            }
            let Some(rec) = self.s.items.get_mut(&item.id) else { continue };
            let role = role_stage(facts, item);
            let fits = facts.file.stage(&rec.stage).is_some() && role.is_none_or(|r| r == rec.stage || facts.file.check_of(r) == Some(&rec.stage));
            if !fits {
                let first = first_stage(facts, item);
                if rec.stage != first {
                    rec.stage = first;
                    new_stage(rec);
                }
            }
            // Imported descriptions can lack an action. Only the approved local
            // stage of a still-open goal supplies that missing context. Never
            // reinterpret a used yes, an interrupted action or an explicit ask.
            if rec.hint.action == Some(StandingAction::Unknown) && rec.ran.is_none() && rec.used.is_none() && rec.yes.is_none()
                && !matches!(item.lane, Some(crate::works::Lane::Ask | crate::works::Lane::Unknown))
                && local_goal(facts, item, rec) && (item.discovery || !super::fast::careful(&item.title) && !super::fast::careful(&crate::works::need_text(&item.text)))
                && rec.asked.as_ref().is_none_or(|key| facts.asks.keepers(key).is_some_and(super::asks::is_open))
            {
                rec.hint.action = None;
                if stakes(&[&rec.hint], &rec.seen, None).is_empty() {
                    rec.suggested = Some(crate::works::Lane::Do);
                    if let Some(key) = rec.asked.clone().filter(|key| self.s.asked.get(key).is_some_and(|a| a.why == AskWhy::Start && a.new.stakes == [Stake::Unknown])) {
                        self.take_question_back(key, "the approved stage does local work");
                    }
                }
            }
        }
    }

    /// One planning pass per batch. Old questions are withdrawn before the
    /// queue re-evaluates the current step, never answered by matching titles.
    fn plan_findings(&mut self) {
        let facts = self.f;
        for item in facts.items.iter().filter(|i| i.level == Level::Step && !i.in_review) {
            let Some(rec) = self.s.items.get(&item.id) else { continue };
            if rec.finished.is_some() || rec.aside.is_some() || rec.hold.is_some() || rec.ran.is_some() { continue; }
            if let Some(key) = &rec.asked {
                if !self.s.asked.get(key).is_some_and(|a| a.why == AskWhy::Start && a.new.start_rule.is_empty() && a.new.choices.iter().any(|c| c == "Start it"))
                    || !facts.asks.keepers(key).is_some_and(super::asks::is_open) || super::policy::rule(facts, item, rec).is_none() { continue; }
                self.take_question_back(key.clone(), "");
            }
            if let Some(rec) = self.s.items.get_mut(&item.id)
                && rec.yes.is_some() && rec.yes_by.is_none()
                && let Some((key, _)) = rec.yes_id.rsplit_once('@')
                && let Some(ask) = facts.asks.keepers(key).filter(|a| !a.new.start_rule.is_empty() && a.answer.as_ref().is_some_and(|a| a.by.starts_with("rule: ")))
            {
                let yes = rec.yes.take();
                if super::policy::rule(facts, item, rec).as_ref() == Some(&ask.new.start_rule) { rec.yes = yes; }
            }
            if !item.discovery || facts.file.planner_agent().is_none() { continue; }
            let Some(rec) = self.s.items.get_mut(&item.id) else { continue };
            if rec.planned.is_none() && rec.maker_run.is_none() && rec.yes.is_none() && rec.tries == 0 {
                rec.planning = true;
            }
        }
    }

    /// Reconcile already-open verdicts after an upgrade. Never synthesize a yes
    /// or put the completed maker back in the start queue.
    fn retire_publish_questions(&mut self) {
        let pending: Vec<_> = self.s.asked.iter().filter(|(_, a)| a.why == AskWhy::Finished && a.new.stakes == [Stake::Publish]).map(|(key, a)| (key.clone(), a.of.clone(), a.yes_for.clone())).collect();
        for (key, id, original) in pending {
            let Some(item) = self.item(&id) else { continue };
            let Some(rec) = self.s.items.get(&id) else { continue };
            if rec.finished.as_ref() != Some(&key) || !local_goal(self.f, item, rec) || !rec.changed.is_empty()
                || original != yes_for(&rec.hint, &item.text_hash) || !self.f.asks.keepers(&key).is_some_and(super::asks::is_open)
                || rec.proofs.is_empty() || stakes(&[&rec.hint], &rec.seen, None) != [Stake::Publish]
            { continue; }
            let visible = rec.hint.visible == Some(true) || item.class == ItemClass::RoundNote;
            let said = rec.said.clone();
            self.take_question_back(key, "the publication has already finished");
            let (effect, lane) = if visible { (self.submit(&id, said), crate::works::Lane::Show) } else { (self.close(item, said, ""), crate::works::Lane::Do) };
            if let Some(rec) = self.s.items.get_mut(&id) {
                (rec.asked, rec.finished, rec.finished_lane) = (None, Some(effect), Some(lane));
            }
        }
    }

    /// A yes is for one exact thing: another one ends it. What nobody can say
    /// now is as it was.
    fn things(&mut self) {
        let facts = self.f;
        for item in &facts.items {
            let id = &item.id;
            if !self.s.items.contains_key(id) {
                continue;
            }
            if item.thing.known() {
                for asked in self.s.asked.values_mut().filter(|a| a.of == *id && a.why == AskWhy::Finished && !a.thing.known()) {
                    asked.thing = item.thing.clone();
                }
                // What a yes would be for is a part of its question. Another
                // thing, or one that nobody could name then, is another
                // question: an answer to the old one starts nothing. (Other
                // work acts on nothing: its question stays.)
                let old: Vec<(String, String)> = self.s.asked.iter().filter(|(_, a)| a.of == *id && a.why == AskWhy::Start && super::lanes::is_act(&a.yes_for)).filter_map(|(key, a)| Some((key.clone(), first_known(&a.thing, &item.thing)?))).collect();
                for (key, change) in old {
                    if let Some(ask) = facts.asks.keepers(&key).filter(|ask| !super::asks::is_open(ask)) {
                        // A new commit invalidates permission, not a refusal. Leave
                        // Cancel and Not now for answers() in this same decision.
                        if ask.answer.as_ref().is_some_and(|a| matches!(super::asks::meant(&ask.new, a.choice), Some(1 | 2))) {
                            continue;
                        }
                        self.s.heard.insert(key.clone(), ask.rev);
                    }
                    self.take_question_back(key, &change);
                }
            }
            let used = self.yes_used(id);
            let Some(rec) = self.s.items.get_mut(id) else { continue };
            if item.thing.known() {
                // Other commits have a check of their own, and it has its hour.
                if rec.thing.pulls != item.thing.pulls {
                    rec.check_since = None;
                }
                rec.thing = item.thing.clone();
            }
            let Some(yes) = &rec.yes else { continue };
            let change = if used || !super::lanes::is_act(yes) { rec.yes_thing.changed(&rec.thing) } else { first_known(&rec.yes_thing, &rec.thing) };
            if let Some(change) = change {
                (rec.yes, rec.changed) = (None, change);
            } else if !rec.yes_thing.known() {
                rec.yes_thing = rec.thing.clone();
            }
        }
    }

    /// A run began with the yes that the step has: what it opens now is its own.
    pub(super) fn yes_used(&self, item: &str) -> bool {
        let Some(rec) = self.s.items.get(item).filter(|rec| rec.yes.is_some()) else { return false };
        // One that is proven not to have run gave the yes back, and with it
        // another key.
        let waits = |run: &str| self.f.runs.get(run) == Some(&RunFact::Void) || self.s.runs.get(run).is_some_and(|run| run.phase == Phase::Intended && !run.seen);
        self.spent_by(&super::starts::yes_key(item, rec)).is_some_and(|run| !waits(&run))
    }

    /// A lost run that is certainly of its step is a run like each other: its
    /// report counts, and nothing starts next to it.
    fn take_back(&mut self) {
        let facts = self.f;
        let of = |item: &str| facts.lost_runs.iter().filter(move |(_, lost)| lost.item.as_deref().is_none_or(|of| of == item)).map(|(id, _)| KeeperState::run_number(id)).max();
        for (id, lost) in &facts.lost_runs {
            let Some(back) = lost.back.as_ref().filter(|_| self.s.may_have_lost(id, self.lost_from)) else { continue };
            let Some(item) = back.run.item.as_ref().filter(|item| self.s.items.contains_key(*item)) else { continue };
            if of(item) != Some(KeeperState::run_number(id)) || self.file().stage(&back.run.stage).is_none() {
                continue;
            }
            // What this state still sees at work had ended when it started.
            let before: Vec<(String, Outcome)> = self.s.runs.iter().filter(|(_, run)| run.active() && run.item.as_ref() == Some(item)).map(|(id, _)| (id.clone(), match facts.runs.get(id) {
                Some(RunFact::Result(outcome, ..)) => outcome.clone(),
                _ => Outcome::Interrupted,
            })).collect();
            if before.iter().any(|(id, _)| matches!(facts.runs.get(id), Some(RunFact::Live(_) | RunFact::Unknown(_) | RunFact::Unclaimed | RunFact::Waits(_)))) {
                continue;
            }
            for (id, outcome) in before {
                if let Some(run) = self.s.runs.get_mut(&id) {
                    run.phase = Phase::Ended(outcome);
                }
            }
            let old: Vec<String> = self.s.asked.iter().filter(|(_, a)| a.of == *item && !matches!(a.why, AskWhy::Keep | AskWhy::Offer | AskWhy::File | AskWhy::Place)).map(|(key, _)| key.clone()).collect();
            // The lost state had heard the answers from before the start. The
            // yes itself: only when it is still the same one.
            let of_yes = back.item.yes_id.rsplit_once('@').map(|(key, _)| key).unwrap_or_default();
            for ask in facts.asks.of_the_keeper().into_iter().filter(|ask| ask.new.todo == *item && !super::asks::is_open(ask)) {
                let key = &ask.new.key;
                let heard = if *key == of_yes { format!("{key}@{}", ask.rev) == back.item.yes_id } else { ask.answer.as_ref().is_none_or(|answer| answer.at_ms <= back.run.started_ms) };
                if heard {
                    self.s.heard.insert(key.clone(), ask.rev);
                }
            }
            for key in old {
                if key == of_yes || facts.asks.keepers(&key).is_some_and(|ask| !super::asks::is_open(ask)) {
                    self.s.asked.remove(&key);
                    self.s.outbox.retain(|e| e.key != key);
                } else {
                    self.take_question_back(key, "a run came back after the state was lost");
                }
            }
            // The active time of the lost state is not the one of this state.
            self.s.runs.insert(id.clone(), super::state::RunRec { phase: Phase::Running, seen: true, started_active: self.now, asked_active: self.now, beat_active_ms: self.now, kill: None, unknown_since: None, ..back.run.clone() });
            self.s.items.insert(item.clone(), ItemRec { asked: None, ..back.item.clone() });
            // It has its things too, whoever took one in the meantime.
            for one in &back.run.uses {
                if let Some(by) = facts.resources.get(one).and_then(|fact| fact.outside.as_deref()).filter(|by| *by != resources::UNCHECKED) {
                    self.alert(&format!("back:{id}:{one}"), AlertKind::Wrong, format!("the run {id} came back after the state was lost, and it uses {one}; {by} uses it too"));
                }
                self.s.resources.entry(one.clone()).or_default().run = Some(id.clone());
            }
            self.back.insert(id.clone());
        }
    }

    /// One yes starts a step one time, whatever file is lost: a run that the
    /// state does not know used it, or can have used it. (Once for each run,
    /// because the next number is after it now.)
    fn lost_runs(&mut self) {
        let before = self.s.clone();
        if self.f.spent_unsure {
            // What the list does not name is no proof that it did not run.
            let works: BTreeSet<&String> = before.runs.values().filter(|run| run.active()).filter_map(|run| run.item.as_ref()).collect();
            for (_, rec) in self.s.items.iter_mut().filter(|(id, _)| !works.contains(id)) {
                rec.yes = None;
                rec.logged = None;
                rec.ran.get_or_insert_with(|| super::starts::SOME_RUN.to_owned());
            }
            self.s.spent_seq = self.f.spent_seq;
        }
        self.s.spent_seq = self.s.spent_seq.max(self.f.spent_seq);
        // A lost state gave this number away, and no run comes a second time:
        // the approval gives another one.
        for rec in self.s.items.values_mut().filter(|rec| rec.logged.as_ref().is_some_and(|(_, run, _)| self.f.runs.contains_key(run) && !before.runs.contains_key(run))) {
            rec.logged = None;
        }
        for (id, lost) in self.f.lost_runs.iter().filter(|(id, _)| before.may_have_lost(id, self.lost_from)) {
            // Known from the list of the starts only, its number is taken too.
            self.s.next_run = self.s.next_run.max(KeeperState::run_number(id) + 1);
            for (_, rec) in self.s.items.iter_mut().filter(|(item, _)| lost.item.as_ref().is_none_or(|of| of == *item)) {
                (rec.yes, rec.logged) = (None, None);
                if rec.ran.as_ref().is_none_or(|old| KeeperState::run_number(old) < KeeperState::run_number(id)) {
                    (rec.ran, rec.ran_said) = (Some(id.clone()), String::new());
                }
            }
        }
    }

    fn forget_closed(&mut self) {
        while self.s.closed.len() > MAX_CLOSED {
            let Some(oldest) = self.s.closed.iter().min_by_key(|(_, (seq, _))| *seq).map(|(id, _)| id.clone()) else { break };
            self.s.closed.remove(&oldest);
        }
    }

    fn stop_files(&mut self) {
        if self.f.stop != Stop::Emergency {
            self.s.emergency_ended = false;
        } else if !self.s.emergency_ended {
            self.s.emergency = true;
        }
        if self.s.emergency {
            self.alert("emergency", AlertKind::Emergency, "the emergency stop is on: nothing runs until you end it".into());
        }
    }

    /// Why nothing new starts.
    pub fn halted(&self) -> Option<String> {
        if self.s.emergency {
            return Some("the emergency stop is on".into());
        }
        match &self.s.engine {
            Engine::HandedOver { to, .. } => return Some(format!("{to} runs this factory now")),
            Engine::Stopped { by, .. } => return Some(format!("the factory is stopped by {by}")),
            _ => {}
        }
        match self.f.stop {
            Stop::Now | Stop::Emergency => return Some("the stop file is there".into()),
            Stop::Pause => return Some("the pause file is there".into()),
            Stop::No => {}
        }
        match &self.s.engine {
            Engine::Paused { by, why, .. } if why.is_empty() => Some(format!("the factory is paused by {by}")),
            Engine::Paused { why, .. } => Some(format!("the factory is paused: {why}")),
            _ => None,
        }
    }

    /// A pause, and nothing harder than that.
    pub fn only_paused(&self) -> bool {
        !self.s.emergency && !matches!(self.s.engine, Engine::HandedOver { .. } | Engine::Stopped { .. }) && matches!(self.f.stop, Stop::Pause | Stop::No) && self.halted().is_some()
    }

    /// Runs end too.
    pub fn ends_all(&self) -> Option<Why> {
        if self.s.emergency {
            Some(Why::Emergency)
        } else if matches!(self.s.engine, Engine::Stopped { .. }) || matches!(self.f.stop, Stop::Now) {
            Some(Why::Stop)
        } else {
            None
        }
    }

    /// Takes the facts of the runs over.
    fn runs(&mut self) {
        let facts = self.f;
        for (run, session) in &facts.sessions {
            if let Some(rec) = self.s.runs.get(run).filter(|r| r.role == Role::Maker)
                && let Some(item) = rec.item.as_ref().and_then(|i| self.s.items.get_mut(i))
                && item.stage == rec.stage
                && rec.active()
            {
                item.session = Some((rec.agent.clone(), session.clone()));
            }
        }
        let mut ids: Vec<String> = facts.runs.keys().chain(self.s.runs.keys()).cloned().collect();
        ids.sort_by_key(|id| (KeeperState::run_number(id), id.clone()));
        ids.dedup();
        for id in ids {
            let fact = facts.runs.get(&id);
            if !self.s.runs.get(&id).is_some_and(|r| r.active()) {
                if matches!(fact, Some(RunFact::Live(_) | RunFact::Unknown(_))) {
                    self.kills.push((id, Why::Unknown));
                }
                continue;
            }
            // It came back just now. The next look at it sees what it changed,
            // as for each run, before its report counts.
            if self.back.contains(&id) {
                continue;
            }
            let seen = self.s.runs.get(&id).is_some_and(|r| r.seen);
            if let Some(run) = self.s.runs.get_mut(&id) {
                run.waits_for = if let Some(RunFact::Waits(on)) = fact { on.clone() } else { Vec::new() };
            }
            match fact {
                Some(RunFact::Unknown(why)) => self.unknown(&id, why, false),
                // Its own work is over: it is not late and not without progress.
                Some(RunFact::Waits(_)) => {
                    self.ran(&id);
                    if let Some(run) = self.s.runs.get_mut(&id) {
                        run.beat_active_ms = self.now;
                    }
                }
                // It had a runner, so it can still have one: it does not start
                // again and is not over.
                Some(RunFact::Unclaimed) if seen => self.unknown(&id, "its claim is gone", true),
                None if seen => self.unknown(&id, "its folder is gone", true),
                Some(RunFact::Unclaimed) => {
                    let late = self.s.runs.get(&id).is_some_and(|r| self.now.saturating_sub(r.asked_active) > START_AGAIN_MS);
                    if late {
                        let may = self.halted().is_none();
                        if let Some(run) = self.s.runs.get_mut(&id) {
                            run.asked_active = self.now;
                            run.asked_again += 1;
                            // Its place is for others, until it is tried again.
                            let lost = run.asked_again >= MAX_ASKED_AGAIN;
                            if run.kill.is_none() && (!may || lost) {
                                (run.kill, run.kill_active) = (Some(Why::NotStarted), self.now);
                            }
                            if run.kill.is_none() {
                                self.starts.push(id);
                            } else if lost {
                                let of = if run.program.is_empty() { run.loop_id.clone().unwrap_or_default() } else { run.program.clone() };
                                self.alert(&format!("runner:{of}"), AlertKind::Wrong, format!("the runner of {of} does not come: it was started {} times", MAX_ASKED_AGAIN + 1));
                            }
                        }
                    }
                }
                Some(RunFact::Live(beat)) => self.beat(&id, beat),
                Some(RunFact::Void) => self.end_run(&id, Outcome::Interrupted, None, &[]),
                Some(RunFact::Dead) => {
                    self.ran(&id);
                    self.end_run(&id, Outcome::Interrupted, None, &[]);
                }
                Some(RunFact::Result(outcome, report, flags)) => {
                    self.ran(&id);
                    self.end_run(&id, outcome.clone(), report.as_ref(), flags);
                }
                // No news. A stopped run whose folder is gone has ended.
                None => {
                    if self.s.runs.get(&id).is_some_and(|r| r.kill.is_some() && self.now.saturating_sub(r.kill_active) > KILL_LATE_MS) {
                        self.end_run(&id, Outcome::Interrupted, None, &[]);
                    }
                }
            }
        }
    }

    /// It has, or had, a runner.
    fn ran(&mut self, id: &str) {
        let now = self.now;
        let Some(run) = self.s.runs.get_mut(id) else { return };
        run.seen = true;
        if run.phase == Phase::Intended {
            (run.phase, run.started_active, run.beat_active_ms) = (Phase::Running, now, now);
        }
        if run.unknown_since.take().is_some() {
            // It is not its fault that nobody saw its progress.
            run.unknown.clear();
            run.beat_active_ms = now;
        }
    }

    /// Nobody can say how it is. It keeps its place and its things; with
    /// `stop` it is ended when that stays so.
    fn unknown(&mut self, id: &str, why: &str, stop: bool) {
        let now = self.now;
        let Some(run) = self.s.runs.get_mut(id) else { return };
        run.seen = true;
        if run.phase == Phase::Intended {
            (run.phase, run.started_active, run.beat_active_ms) = (Phase::Running, now, now);
        }
        run.unknown = super::cut(why, 200);
        let since = *run.unknown_since.get_or_insert(now);
        if now.saturating_sub(since) < UNKNOWN_MS {
            return;
        }
        if stop && run.kill.is_none() {
            (run.kill, run.kill_active) = (Some(Why::Unknown), now);
        }
        let text = format!("nobody can say how the run {id} is: {}", run.unknown);
        self.alert(&format!("unknown:{id}"), AlertKind::Wrong, text);
    }

    fn beat(&mut self, id: &str, beat: &Beat) {
        self.ran(id);
        let (now, wall, facts) = (self.now, self.c.wall_ms, self.f);
        let Some(run) = self.s.runs.get_mut(id) else { return };
        let limit = if matches!(run.role, Role::Maker | Role::Checker) { facts.file.repeat_limit(&run.stage) } else { 0 };
        let first = run.same_since.take().filter(|(times, _)| *times <= beat.repeats);
        if limit > 0 && beat.repeats >= limit {
            let (times, since) = *run.same_since.insert(first.unwrap_or((beat.repeats, now)));
            // Not for many equal lines at once: it goes on with it.
            if beat.repeats > times && now.saturating_sub(since) >= SAME_MS && run.kill.is_none() {
                (run.kill, run.kill_active) = (Some(Why::NoProgress), now);
                run.same = super::cut(if beat.same.is_empty() { "…" } else { &beat.same }, 150);
            }
        }
        // An idle program uses a little processor time too, so only a rate says
        // that it works. (A helper that ended is no longer in the sum, and a
        // sleep of the computer or a stop of the service says nothing: then a
        // new window begins.)
        let cpu = beat.cpu_ms + beat.helpers;
        let (from, since, clock) = *run.cpu_from.get_or_insert((cpu, now, wall));
        let window = now.saturating_sub(since);
        let gap = wall.abs_diff(clock) > window + MIN;
        let works = !gap && cpu.saturating_sub(from) >= (CPU_MS * window / CPU_WINDOW_MS).max(CPU_MS);
        if works || gap || cpu < from || window >= CPU_WINDOW_MS {
            run.cpu_from = Some((cpu, now, wall));
        }
        if works || beat.bytes > run.beat.bytes {
            run.beat_active_ms = now;
        }
        run.beat = Beat { bytes: beat.bytes.max(run.beat.bytes), ..beat.clone() };
    }

    /// Many different failures in a short time are one trouble.
    fn storm(&mut self) {
        let now = self.now;
        self.s.failures.retain(|f| now.saturating_sub(f.active_ms) < slow::FAILURE_KEEP_MS);
        let limit = self.file().more.limits.storm as usize;
        let failed: BTreeSet<&str> = self.s.failures.iter().filter(|f| now.saturating_sub(f.active_ms) < STORM_MS).map(|f| f.item.as_str()).collect();
        if limit > 0 && failed.len() >= limit {
            let last = self.s.failures.last().map(|f| super::cut(&f.text, 80)).unwrap_or_default();
            let why = format!("{} different steps failed in a short time (the last: {last})", failed.len());
            self.s.pause("the factory", why, self.c.wall_ms);
        }
        if let Engine::Paused { by, why, .. } = &self.s.engine
            && by == "the factory"
        {
            let text = format!("the factory paused itself: {why}");
            self.alert("storm", AlertKind::Paused, text);
        }
    }

    fn guards(&mut self) {
        let facts = self.f;
        for spec in &facts.file.more.guards {
            let rec = self.s.guards.entry(spec.id.clone()).or_default();
            guards::step(rec, spec, facts.guards.get(&spec.id).copied().flatten(), self.now);
            let level = rec.level;
            let start = spec.start.as_ref().filter(|_| guards::start_now(rec, self.now));
            if let Some(id) = start {
                self.loop_due(id);
            }
            if level == GuardLevel::Floor {
                self.alert(&format!("guard:{}", spec.id), AlertKind::Guard, format!("{} is below its floor of {}: no new work starts", spec.id, spec.floor));
            }
        }
        self.s.guards.retain(|id, _| facts.file.more.guards.iter().any(|g| g.id == *id));
    }

    /// A loop should run (once, however often this is said).
    pub fn loop_due(&mut self, id: &str) {
        let paused = self.s.loops.get(id).is_some_and(|r| r.paused);
        if self.file().loop_spec(id).is_some() && !self.s.retired.contains(id) && !paused {
            let since_ms = self.c.wall_ms;
            self.s.due.entry(id.to_owned()).or_insert(LoopDue { since_ms, ..LoopDue::default() });
        }
    }

    fn resources(&mut self) {
        let facts = self.f;
        for (id, spec) in &facts.file.more.resources {
            let fact = facts.resources.get(id).cloned().unwrap_or_default();
            // A run that is over has nothing.
            let has = self.s.resources.get(id).and_then(|r| r.run.clone());
            if has.is_some_and(|run| !self.s.runs.get(&run).is_some_and(|r| r.active())) {
                self.s.resources.entry(id.clone()).or_default().run = None;
            }
            let mut users = self.s.runs.iter().filter(|(_, run)| run.active() && run.uses.contains(id)).map(|(run, _)| run.clone()).collect::<Vec<_>>();
            users.sort_by_key(|run| KeeperState::run_number(run));
            let rec = self.s.resources.entry(id.clone()).or_default();
            // Of two, the one that stays has it.
            rec.run = rec.run.take().or_else(|| users.first().cloned());
            if users.len() > 1 {
                self.alert(&format!("twice:{id}"), AlertKind::Wrong, format!("{} is used by {} runs at the same time ({}): the state of the factory was lost, and one of them came back", spec.name, users.len(), users.join(", ")));
            }
            let rec = self.s.resources.entry(id.clone()).or_default();
            let repair = resources::see(rec, &fact, self.now);
            let used = rec.run.is_some() || fact.outside.is_some();
            rec.held_since = if used { rec.held_since.or(Some(self.now)) } else { None };
            let person = resources::needs_a_person(rec, self.now);
            if let Some(repair) = spec.repair.as_ref().filter(|_| repair) {
                self.loop_due(repair);
            }
            if person {
                self.alert(&format!("resource:{id}"), AlertKind::Wrong, format!("{} is not ready, and its repair did not help", spec.name));
            }
        }
        self.s.resources.retain(|id, rec| facts.file.more.resources.contains_key(id) || rec.run.is_some());
    }

    fn budgets(&mut self) {
        let facts = self.f;
        let programs: BTreeSet<&str> = facts.file.base.agents.values().map(|a| a.program.as_str()).collect();
        for program in programs {
            let more = facts.file.more.budget.get(program).cloned().unwrap_or_default();
            let probe = self.s.budgets.get(program).and_then(|b| b.probe.clone());
            let lost = probe.is_some_and(|run| !self.s.runs.get(&run).is_some_and(|r| r.active()));
            let runs = self.s.runs.values().filter(|r| r.active() && r.program == program).count() as u32;
            let budget = self.s.budgets.entry(program.to_owned()).or_default();
            if lost {
                budget.probe = None;
            }
            if let Some(sample) = facts.meters.get(program) {
                budget.sample(sample.clone());
            }
            budget.pace(runs, &facts.file.base.budget, &more, self.c);
            let silent = budget.silent_ms(self.c);
            if budget.hold.as_ref().is_some_and(|h| h.why == HoldWhy::Login) {
                self.alert(&format!("login:{program}"), AlertKind::Login, format!("{program} is not signed in: sign in, and its work goes on"));
            }
            // One time, however long it lasts.
            let fold = format!("meter:{program}");
            if silent.is_some() {
                if self.s.alerts.contains_key(&fold) {
                    self.told(&fold);
                } else {
                    self.alert(&fold, AlertKind::Wrong, format!("the meter of {program} says nothing any more: the use is only an estimate until it answers again"));
                }
            }
        }
    }

    fn live(&mut self) {
        let ended = live::update(&mut self.s, self.f, self.c);
        self.clean_up(ended);
    }

    /// The one step after a live time.
    pub fn clean_up(&mut self, ended: Option<(String, super::talk::PlannedStep)>) {
        if let Some((key, step)) = ended {
            self.new_steps(&key, vec![step], false, "keeper");
        }
    }

    /// New todos. The settings of each stay here until the book has it.
    pub fn new_steps(&mut self, key: &str, steps: Vec<super::talk::PlannedStep>, propose: bool, by: &str) {
        let second = self.second_key(key);
        if let Some(second) = &second {
            // Who waits for them waits for those.
            let start = format!("{key}#");
            self.s.items.values_mut().flat_map(|r| &mut r.after).filter(|a| a.starts_with(&start)).for_each(|a| *a = a.replacen(key, second, 1));
        }
        let key = second.as_deref().unwrap_or(key);
        if steps.is_empty() || self.f.done.contains(key) {
            return;
        }
        for (n, step) in steps.iter().enumerate() {
            self.s.steps.insert(format!("{key}#{}", n + 1), step.clone());
        }
        self.effect(key, What::Steps { steps, propose, by: by.into() });
    }

    /// Defaults that the owner allowed, when the owner does not answer.
    fn away(&mut self) {
        let mut asks = self.f.asks.clone();
        asks.seen = std::mem::take(&mut self.s.ask_seen);
        let standing = self.standing();
        let mut away = AwayFacts::default();
        for ask in asks.list.iter().filter(|a| super::asks::is_open(a) && a.new.default_choice.is_some()) {
            // Only work that somebody described.
            let Some(rec) = self.s.items.get(&ask.new.todo).filter(|r| r.maker_run.is_some() || r.hint != Default::default()) else { continue };
            away.hints.insert(ask.id.clone(), rec.hint.clone());
            // The use that it has already, also when that was the last one.
            let run = away_run(&ask.id);
            let has = standing.iter().find(|s| s.active(self.c.wall_ms) && s.unsaid().is_none() && Some(&s.action) == rec.hint.action.as_ref() && s.used.iter().any(|u| u.run == run));
            if let Some(item) = self.item(&ask.new.todo)
                && let Some(by) = self.approval(item, rec, &standing, has)
            {
                away.approvals.insert(ask.id.clone(), by.clone());
            }
        }
        let taken = if self.halted().is_none() {
            asks.take_defaults(&away, self.c, self.now)
        } else {
            asks.list.iter().filter(|a| super::asks::is_open(a)).for_each(|a| {
                asks.seen.entry(a.id.clone()).or_insert(self.now);
            });
            Vec::new()
        };
        let list = &asks.list;
        asks.seen.retain(|id, _| list.iter().any(|a| a.id == *id && (super::asks::is_open(a) || taken.iter().any(|t| t.ask == *id))));
        self.s.ask_seen = asks.seen;
        for one in taken {
            if let Some(by) = &one.by_approval {
                // The use is in the log, and counted, before it is taken.
                let run = away_run(&one.ask);
                if !self.f.standing.iter().any(|s| s.id == *by && s.used.iter().any(|u| u.run == run)) {
                    let item = self.f.asks.get(&one.ask).map(|a| a.new.todo.clone()).unwrap_or_default();
                    let key = format!("{run}:standing");
                    if !self.f.refused.contains_key(&key)
                        && !self.s.waits_for(&key)
                        && let Ok(line) = reserve(&mut self.standing(), by, &item, &run, self.c.wall_ms)
                    {
                        self.effect(&key, What::StandingLog(line));
                    }
                    continue;
                }
            }
            self.effect(&format!("taken:{}:{}", one.ask, one.rev), What::Taken(one));
        }
    }

    /// A person said yes to this work, or gave an approval for it, and took
    /// that back.
    fn yes_is_over(&self, run: &super::state::RunRec) -> bool {
        let said = run.yes.is_some() && run.item.as_ref().and_then(|i| self.s.items.get(i)).is_none_or(|r| r.yes != run.yes);
        // Its time can end while the run waits for its start, and its text can
        // become another one.
        let waits = run.phase == Phase::Intended && !run.seen;
        let other = || run.role == Role::Maker && run.yes.as_ref().is_some_and(|yes| run.item.as_ref().and_then(|id| Some((self.s.items.get(id)?, self.item(id)?))).is_some_and(|(rec, item)| *yes != super::lanes::yes_for(&rec.hint, &item.text_hash)));
        said || waits && other() || run.standing.as_ref().is_some_and(|id| self.f.standing.iter().any(|s| s.id == *id && (s.ended_ms.is_some() || waits && !s.active(self.c.wall_ms))))
    }

    /// Folder preparation and runner retries bypass the queue. Until a runner
    /// claims the work, a pause, hold or changed approval still prevents it.
    fn retry_blocked(&self, run: &super::state::RunRec) -> bool {
        if self.halted().is_some() {
            return true;
        }
        let Some(id) = &run.item else { return false };
        let (Some(rec), Some(item)) = (self.s.items.get(id), self.item(id)) else { return true };
        if rec.hold.is_some() || rec.aside.is_some() || run.on.known() && !item.thing.known() {
            return true;
        }
        let Some(by) = &run.standing else { return false };
        let counted = self.f.standing.iter().find(|s| s.id == *by);
        run.on.changed(&item.thing).is_some() || self.approval(item, rec, &[], counted).is_none()
    }

    /// Which runs the Keeper ends.
    fn ends_of_runs(&mut self) {
        let all = self.ends_all();
        let ids: Vec<String> = self.s.runs.iter().filter(|(_, r)| r.active()).map(|(id, _)| id.clone()).collect();
        for id in ids {
            let Some(run) = self.s.runs.get(&id) else { continue };
            if run.kill.is_none() {
                let closed = match (&run.item, &run.loop_id) {
                    (None, None) if matches!(run.whys.as_slice(), [PlanWhy::Question(id)] if id.starts_with("chat:") && self.f.asks.chat.iter().rev().any(|t| t.id == *id && t.answer == "■ Stopped by owner")) => true,
                    (Some(item), _) => self.s.items.get(item).is_none_or(|r| r.stage != run.stage || r.finished.is_some()),
                    (_, Some(id)) => self.file().loop_spec(id).is_none() || self.s.retired.contains(id),
                    _ => false,
                };
                let quiet = match run.role {
                    Role::Maker | Role::Checker => self.file().quiet_ms(&run.stage),
                    _ => super::QUIET_MS,
                };
                let running = run.phase == Phase::Running;
                let why = if let Some(why) = all {
                    Some(why)
                } else if run.uses.iter().any(|id| self.s.resources.get(id).is_some_and(|r| r.owner_until_ms == Some(u64::MAX))) {
                    // Also catches a run recovered after a restart. Timed reservations let users finish.
                    Some(Why::Stop)
                } else if closed {
                    Some(Why::Closed)
                } else if self.yes_is_over(run) {
                    Some(Why::NoYes)
                } else if run.phase == Phase::Intended && !run.seen
                    && self.f.runs.get(&id) == Some(&RunFact::Unclaimed)
                    && self.retry_blocked(run)
                {
                    Some(Why::NotStarted)
                } else if running && run.waits_for.is_empty() && self.now.saturating_sub(run.started_active) >= run.limit_ms {
                    Some(Why::OverTime)
                } else if running && run.unknown_since.is_none() && self.now.saturating_sub(run.beat_active_ms) >= quiet {
                    Some(Why::NoProgress)
                } else {
                    None
                };
                if let Some(why) = why
                    && let Some(run) = self.s.runs.get_mut(&id)
                {
                    (run.kill, run.kill_active) = (Some(why), self.now);
                }
            }
            let Some(run) = self.s.runs.get(&id) else { continue };
            if let Some(why) = run.kill {
                let late = run.waits_for.is_empty() && self.now.saturating_sub(run.kill_active) > KILL_LATE_MS;
                self.kills.push((id.clone(), why));
                if late {
                    self.alert(&format!("kill:{id}"), AlertKind::Wrong, format!("the run {id} was stopped and still lives"));
                }
            }
        }
        self.starts.retain(|id| !self.kills.iter().any(|(k, _)| k == id));
    }

    fn due_loops(&mut self) {
        let facts = self.f;
        self.s.due.retain(|id, _| facts.file.loop_spec(id).is_some());
        if matches!(self.s.engine, Engine::HandedOver { .. }) {
            return;
        }
        for spec in &facts.file.base.loops {
            let rec = self.s.loops.entry(spec.id.clone()).or_default();
            if self.s.retired.contains(&spec.id) || spec.run == LoopRun::Unknown {
                self.s.due.remove(&spec.id);
                continue;
            }
            if rec.paused {
                continue;
            }
            let runs = self.s.runs.values().any(|r| r.active() && r.loop_id.as_ref() == Some(&spec.id));
            let mut due = spec.event.as_ref().is_some_and(|e| facts.events.contains(e));
            if let Some(every) = spec.every_ms {
                due |= !runs && every_due(rec.last_ms, every, self.c).is_some();
            }
            if let Some(cron) = spec.cron.as_deref().and_then(|c| Cron::parse(c).ok()) {
                if rec.last_slot.is_empty() {
                    // A new loop waits for its first planned time.
                    rec.last_slot = slot(local_minute(self.c) - 1);
                }
                if let Some(slot) = cron.due(Some(&rec.last_slot), self.c) {
                    rec.last_slot = slot;
                    due = true;
                }
            }
            if due {
                self.loop_due(&spec.id);
            }
        }
    }

    /// What the queue shows besides the runs: places without work, long waits.
    fn look(&mut self, waits: &[(String, Waits)]) {
        let facts = self.f;
        let now = self.now;
        let halted = self.halted().is_some();
        let wait_of: BTreeMap<&str, &Waits> = waits.iter().map(|(id, w)| (id.as_str(), w)).collect();
        // It waits for a step that waits for the person, also through others.
        let behind = |wait: &Waits| {
            let next = |wait: &&Waits| if let Waits::Step(id) = wait { wait_of.get(id.as_str()).copied() } else { None };
            std::iter::successors(next(&wait), next).take(20).any(|w| matches!(w, Waits::Verdict | Waits::Merge | Waits::Nobody | Waits::NeedsAnswer | Waits::Hold(_) | Waits::Aside(_)))
        };
        for (id, wait) in waits {
            let limit = facts.file.more.limits.long_wait_ms;
            let Some(item) = self.item(id) else { continue };
            // A pause for the even use of the budget is no trouble.
            let rests = matches!(wait, Waits::Budget(..)) && !item.owner && !self.helps.contains_key(id) && self.s.items.get(id).and_then(|r| super::queue::chosen(&r.settings, &r.stage, &facts.file, &self.modes())).is_some_and(|with| self.rests(&with.program));
            let Some(rec) = self.s.items.get_mut(id) else { continue };
            if rests || behind(wait) {
                (rec.queued_ms, rec.long_told_ms) = (None, None);
            } else if wait.for_a_place() {
                rec.queued_ms.get_or_insert(self.c.wall_ms);
            }
            // A rollback cannot postpone a long-wait alert until the old date.
            rec.queued_ms = rec.queued_ms.map(|at| at.min(self.c.wall_ms));
            let theirs = matches!(wait, Waits::Running | Waits::Hold(_) | Waits::Aside(_) | Waits::NeedsAnswer | Waits::Verdict | Waits::Book | Waits::Merge | Waits::Nobody | Waits::Time(_));
            let long = !theirs && !halted && rec.queued_ms.is_some_and(|q| self.c.wall_ms.saturating_sub(q) >= limit);
            super::queue::tell_long_wait(rec, self.c.wall_ms, limit);
            if long {
                self.alert(&format!("long:{id}"), AlertKind::LongWait, format!("\"{}\" waits very long: {}", super::cut(&item.title, 80), wait.words()));
            }
        }
        // A goal that nobody works on, and that does not wait for a person.
        let idle = facts.items.iter().any(|goal| {
            let steps = facts.items.iter().filter(|i| i.level == Level::Step && i.goal.as_ref() == Some(&goal.id));
            goal.level == Level::Goal && self.plannable(goal) && steps.filter_map(|s| wait_of.get(s.id.as_str())).all(|w| matches!(w, Waits::Step(_) | Waits::BadNeed { .. } | Waits::Planner(_) | Waits::NotApproved(_)))
        });
        let steps = facts.items.iter().filter(|i| i.level == Level::Step);
        let moves = steps.filter_map(|s| wait_of.get(s.id.as_str())).filter(|w| w.for_a_place() || matches!(w, Waits::Running | Waits::Guard(_) | Waits::Time(_))).count();
        // What waits for the person. A request with such a step has its plan:
        // the answer is the next thing, and not the Planner. A goal goes on, but
        // one more plan of the same book mostly costs money and finds the same.
        let theirs: Vec<&WorkItem> = facts.items.iter().filter(|i| matches!(wait_of.get(i.id.as_str()), Some(Waits::Verdict | Waits::Merge | Waits::Nobody | Waits::NeedsAnswer | Waits::Hold(_) | Waits::Aside(_)))).collect();
        let above = |step: &WorkItem, id: &str| std::iter::successors(step.parent.as_deref(), |at| self.item(at)?.parent.as_deref()).take(10).any(|at| at == id);
        // A forge check already has a plan. A pending check or a fresh look
        // after a conflict is not an empty queue for its parent request.
        let checking: Vec<_> = facts.items.iter().filter(|i| {
            i.level == Level::Step && matches!(wait_of.get(i.id.as_str()), Some(Waits::Paused(_)))
                && self.s.items.get(&i.id).is_some_and(|r| r.check_since.is_some() || r.look.is_some())
        }).collect();
        let planned = |unit: &WorkItem| unit.level == Level::Request && theirs.iter().chain(&checking).any(|step| above(step, &unit.id));
        let units: Vec<&WorkItem> = facts.items.iter().filter(|i| planner::is_unit(i) && self.plannable(i) && !planned(i)).collect();
        let plannable = !units.is_empty();
        let waits_too = |unit: &WorkItem| unit.level == Level::Goal && theirs.iter().any(|i| i.goal.as_ref() == Some(&unit.id) || above(i, &unit.id));
        let same = self.s.planner.saw == planner::mark(&facts.items);
        let empty = if self.s.planner.owners_turn && !same { 0 } else { self.s.planner.empty };
        let turn = !theirs.is_empty() && (!plannable || empty > 0 && same && units.iter().all(|unit| waits_too(unit)));
        let resting = if turn { units.iter().map(|unit| unit.id.clone()).collect() } else { Vec::new() };
        (self.s.planner.owners_turn, self.s.planner.resting, self.s.planner.empty) = (turn, resting, empty);
        let mut free = Vec::new();
        for stage in facts.file.base.stages.iter().filter(|s| s.checks.is_none()) {
            let used = self.s.runs.values().filter(|r| r.active() && !r.care && r.item.is_some() && r.stage == stage.id).count();
            let ready = facts.items.iter().any(|i| wait_of.get(i.id.as_str()).is_some_and(|w| w.for_a_place()) && self.s.items.get(&i.id).is_some_and(|r| r.stage == stage.id));
            let full = facts.file.pools_of(&stage.id).any(|p| self.s.runs.values().filter(|r| r.active() && !r.care && r.item.is_some() && p.stages.contains(&r.stage)).count() >= p.limit as usize);
            if used < stage.limit as usize && !full && !ready && self.guard_of(&stage.id).is_none() {
                free.push(stage.id.clone());
            }
        }
        (self.s.planner.empty_queue, self.s.planner.free_place) = (plannable && moves == 0, plannable && !free.is_empty());
        let old = std::mem::take(&mut self.s.slow.free_since);
        if !halted && idle && !self.plans_rest() {
            self.s.slow.free_since = free.into_iter().map(|id| (id.clone(), old.get(&id).copied().unwrap_or(now))).collect();
        }
        if !halted
            && let Some((text, new)) = slow::follow(&mut self.s, facts, self.c)
        {
            if new && plannable {
                planner::add(&mut self.s.planner, PlanWhy::Slow);
            }
            self.alert("slow", AlertKind::Slow, format!("the factory is slow: {text}"));
        }
    }

    /// The Planner can do something for this goal or request.
    pub fn plannable(&self, item: &WorkItem) -> bool {
        // (A worker of the fast lane has it: one plan is enough.)
        !item.in_review && !self.fast_works(&item.id) && self.s.items.get(&item.id).is_none_or(|r| r.finished.is_none() && r.aside.is_none() && r.hold.is_none() && r.asked.is_none())
    }

    /// Something that a person should know, folded by its key. It is told
    /// again after its time while it is still true.
    pub fn alert(&mut self, fold: &str, kind: AlertKind, text: String) {
        self.raised.insert(fold.to_owned());
        let now = self.c.wall_ms;
        let repeat = self.repeat_ms(kind);
        let known = self.s.alerts.contains_key(fold);
        let rec = self.s.alerts.entry(fold.to_owned()).or_insert(AlertRec { kind, since_ms: now, told_ms: now, ..AlertRec::default() });
        // A time in the future comes from a wrong clock.
        rec.told_ms = rec.told_ms.min(now);
        (rec.kind, rec.text, rec.on) = (kind, super::cut(&text, 400), true);
        if !known || now - rec.told_ms >= repeat {
            rec.told_ms = now;
            let what = What::Alert { fold: fold.to_owned(), kind, text: rec.text.clone() };
            // An older state can reach this number again with different news.
            let news = serde_json::json!([kind, rec.text]).to_string();
            let key = format!("alert:{fold}:{}-{}", self.s.seq, &super::sha(&news)[..12]);
            self.effect(&key, what);
        }
    }

    /// The trouble of an alert is still there, and nothing more is to say.
    pub fn told(&mut self, fold: &str) {
        self.raised.insert(fold.to_owned());
        let now = self.c.wall_ms;
        if let Some(rec) = self.s.alerts.get_mut(fold) {
            (rec.told_ms, rec.on) = (now, true);
        }
    }

    fn repeat_ms(&self, kind: AlertKind) -> u64 {
        let specs = &self.file().more.alerts;
        specs.iter().filter(|a| a.kinds.contains(&kind) || a.kinds.contains(&AlertKind::All)).map(|a| a.repeat_ms).filter(|ms| *ms > 0).min().unwrap_or(REPEAT_MS)
    }

    fn alerts(&mut self) {
        let now = self.c.wall_ms;
        let mut raised = std::mem::take(&mut self.raised);
        // Recovery notices describe a past event. They stay until acknowledged.
        raised.extend(self.s.alerts.iter().filter(|(fold, rec)| rec.on && fold.starts_with("stray:")).map(|(fold, _)| fold.clone()));
        let old: Vec<String> = self.s.alerts.iter().filter(|(fold, a)| !raised.contains(*fold) && now.abs_diff(a.told_ms) >= self.repeat_ms(a.kind)).map(|(f, _)| f.clone()).collect();
        for fold in old {
            self.s.alerts.remove(&fold);
        }
        for (fold, rec) in &mut self.s.alerts {
            rec.on = raised.contains(fold);
        }
    }

    fn brief(&mut self) {
        if let Some(day) = brief::due(&self.s, self.file().base.brief.at_minutes, self.c) {
            self.s.brief_day = day.clone();
            self.effect(&format!("brief:{day}"), What::Brief(day));
        }
    }

    /// Asks a person, and remembers what the answer is for.
    pub fn ask(&mut self, why: AskWhy, of: &str, mut new: NewAsk) -> String {
        let word = serde_json::to_value(why).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default();
        (new.title, new.reason) = (super::cut(&new.title, crate::works::ask::MAX_ASK_TITLE), super::cut(&new.reason, crate::works::ask::MAX_ASK_REASON));
        // What a yes would open, from what the Keeper knows itself.
        let (mut yes, mut thing) = (String::new(), Default::default());
        if matches!(why, AskWhy::Start | AskWhy::Finished)
            && let Some(rec) = self.s.items.get(of)
        {
            for stake in stakes(&[&rec.hint], &rec.seen, None) {
                if !new.stakes.contains(&stake) {
                    new.stakes.push(stake);
                }
            }
            let item = self.item(of);
            if let Some(request) = item.and_then(|i| self.only_step(i)) {
                new.about = super::ends::request_mark(request);
            }
            yes = yes_for(&rec.hint, item.map(|i| i.text_hash.as_str()).unwrap_or_default());
            thing = item.map(|i| &i.thing).filter(|t| t.known()).unwrap_or(&rec.thing).clone();
        }
        // Work that did not end changed something too, and the person decides
        // now what becomes of it.
        if matches!(why, AskWhy::Failed | AskWhy::Blocked)
            && let Some(rec) = self.s.items.get(of)
        {
            let did = stakes(&[], &rec.seen, None);
            if !did.is_empty() {
                new.reason = super::cut(&format!("Look at what it did until now, because {}.\n\n{}", did.iter().map(|stake| stake_words(*stake)).collect::<Vec<_>>().join(", and "), new.reason), crate::works::ask::MAX_ASK_REASON);
            }
            new.stakes.extend(did);
        }
        if why == AskWhy::Offer {
            new.stakes = vec![Stake::Rules];
        }
        // An older state counts from an earlier number, also when the clock went
        // back: the key of another question is never the same.
        let what = serde_json::json!([new.title, new.reason, new.choices, yes, thing, new.about]).to_string();
        let key = format!("ask:{word}:{of}:{}-{}", self.s.seq, &super::sha(&what)[..12]);
        new.key = key.clone();
        self.s.asked.insert(key.clone(), AskedRec { new: new.clone(), why, of: of.to_owned(), active_ms: self.now, yes_for: yes, thing });
        self.effect(&key, What::Ask(new));
        key
    }

    /// Settings of steps that never became todos. They go when the book did
    /// what it was told and has no todo of them: a loop finds the same thing
    /// again and again, and the book has it already. Each one that stays keeps
    /// the folder of its run.
    fn forget_steps(&mut self) {
        let (facts, outbox) = (self.f, &self.s.outbox);
        self.s.steps.retain(|made, _| facts.proposed.contains(made) || outbox.iter().any(|e| made.strip_prefix(&e.key).is_some_and(|n| n.starts_with('#'))));
        let over = self.s.steps.len().saturating_sub(MAX_PLANNED);
        if over == 0 {
            return;
        }
        let made = |key: &str| key.split([':', '#']).next().map_or(0, KeeperState::run_number);
        let mut keys: Vec<&String> = self.s.steps.keys().collect();
        keys.sort_by_key(|k| made(k));
        let mut same: BTreeMap<(&str, String), Vec<&String>> = BTreeMap::new();
        for key in &keys {
            let step = &self.s.steps[*key];
            same.entry((step.parent.as_str(), step.title.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase())).or_default().push(key);
        }
        let repeats: BTreeSet<&String> = same.values().filter(|all| all.len() > 2).flat_map(|all| &all[1..all.len() - 1]).copied().collect();
        // Stable: the oldest first in both parts.
        keys.sort_by_key(|k| !repeats.contains(k));
        let gone: Vec<String> = keys.into_iter().take(over).cloned().collect();
        for key in gone {
            self.s.steps.remove(&key);
        }
    }

    /// Old things go.
    fn forget(&mut self) {
        // Each kind for itself: the programs of loops can run a thousand times in
        // a day, and would push out the others within minutes.
        for plain in [false, true] {
            let mut ended: Vec<String> = self.s.runs.iter().filter(|(_, r)| !r.active() && r.plain_loop() == plain).map(|(id, _)| id.clone()).collect();
            ended.sort_by_key(|id| KeeperState::run_number(id));
            let over = ended.len().saturating_sub(MAX_ENDED);
            for id in ended.into_iter().take(over) {
                self.s.runs.remove(&id);
            }
        }
        self.forget_steps();
        self.forget_closed();
        let over = self.s.acts.len().saturating_sub(MAX_ACTS);
        self.s.acts.drain(..over);
        // Nobody waits for the ask of a closed item.
        let lost: Vec<String> = self.s.asked.iter().filter(|(key, a)| !matches!(a.why, AskWhy::Keep | AskWhy::Offer | AskWhy::File | AskWhy::Place) && self.s.items.get(&a.of).is_none_or(|r| r.asked.as_ref() != Some(*key) && r.finished.as_ref() != Some(*key))).map(|(k, _)| k.clone()).collect();
        for key in lost {
            self.take_question_back(key, "the step no longer waited for this answer");
        }
    }

    pub fn take_question_back(&mut self, key: String, why: &str) {
        // Only the current start question owns this reason. An old question
        // going away must not clear a newer one or its explanation.
        if let Some(ask) = self.s.asked.remove(&key)
            && ask.why == AskWhy::Start
            && let Some(rec) = self.s.items.get_mut(&ask.of).filter(|rec| rec.asked.as_ref() == Some(&key))
        {
            (rec.asked, rec.changed) = (None, why.to_owned());
        }
        if self.s.waits_for(&key) {
            self.s.outbox.retain(|e| e.key != key);
        }
        // Also when it did not go out: that is not known for sure.
        self.effect(&format!("withdraw:{key}"), What::Withdraw(key));
    }

    fn finish(self) -> (KeeperState, Vec<Action>) {
        let out: Vec<Action> = self.s.outbox.iter().filter(|effect| !self.held(effect)).cloned().map(Action::Apply).collect();
        let mut actions: Vec<Action> = self.kills.into_iter().map(|(id, why)| Action::Kill(id, why)).collect();
        actions.extend(out);
        actions.extend(self.starts.into_iter().map(Action::Start));
        (self.s, actions)
    }

    /// The approvals with the uses that are on their way to the log.
    pub fn standing(&self) -> Vec<Standing> {
        let mut list = self.f.standing.clone();
        for effect in &self.s.outbox {
            match &effect.what {
                What::StandingLog(line) => super::standing::log(&mut list, line),
                What::StandingEnd { id, why } => drop(super::standing::end(&mut list, id, why, self.c.wall_ms)),
                _ => {}
            }
        }
        list
    }

    /// The mode in which a program works (for the settings of a run).
    pub fn modes(&self) -> BTreeMap<String, super::spec::ModeSpec> {
        let file = self.file();
        self.s.budgets.iter().map(|(program, budget)| (program.clone(), budget.mode_spec(&file.base.budget, &file.more.budget.get(program).cloned().unwrap_or_default(), self.c))).collect()
    }

    /// Sets a person's mode; `Normal` without more ends the choice.
    pub fn set_mode(&mut self, program: &str, over: super::budget::Override) {
        let plain = over.mode == BudgetMode::Normal && over.cap.is_none() && over.until_ms.is_none() && !over.until_reset;
        self.s.budgets.entry(program.to_owned()).or_default().over = (!plain).then_some(over);
    }
}

/// The name of a taken default in the log of its standing approval.
fn away_run(ask: &str) -> String {
    format!("away:{ask}")
}

pub(super) fn local_goal(facts: &Facts, item: &WorkItem, rec: &ItemRec) -> bool {
    let Some(goal) = &item.goal else { return false };
    let Some(stage) = facts.file.stage(&rec.stage) else { return false };
    facts.approved && item.level == Level::Step
        && facts.file.base.agents.contains_key(&stage.agent)
        && rec.settings.agent.as_ref().is_none_or(|agent| facts.file.base.agents.contains_key(agent))
        && rec.settings.folder.as_ref().is_none_or(|folder| facts.file.more.folders.contains(folder))
        && facts.items.iter().any(|one| one.id == *goal && one.level == Level::Goal && !one.in_review)
}

/// Nobody can say what the work does: it is asked first.
pub(super) fn unknown_hint() -> LaneHint {
    LaneHint { action: Some(StandingAction::Unknown), ..LaneHint::default() }
}

/// The one stage that does this item: the file's for its kind of action, or
/// the one that its todo names.
pub(super) fn role_stage<'a>(facts: &'a Facts, item: &WorkItem) -> Option<&'a str> {
    let role = facts.file.more.roles.get(&item.kind).map(String::as_str).filter(|id| facts.file.stage(id).is_some());
    role.or_else(|| facts.file.work_stage(item.stage.as_deref()?))
}

/// Stages that make something, in the order of the file. A stage that is
/// another kind's own is not in the way of the rest.
fn makers(facts: &Facts) -> Vec<&str> {
    let all: Vec<&str> = facts.file.base.stages.iter().filter(|s| s.checks.is_none()).map(|s| s.id.as_str()).collect();
    let common: Vec<&str> = all.iter().copied().filter(|id| !facts.file.more.roles.values().any(|r| r == id)).collect();
    if common.is_empty() { all.into_iter().take(1).collect() } else { common }
}

pub(super) fn first_stage(facts: &Facts, item: &WorkItem) -> String {
    role_stage(facts, item).or_else(|| makers(facts).first().copied()).unwrap_or_default().to_owned()
}

/// The stage after `stage` (a maker's), for this item.
pub(super) fn next_stage(facts: &Facts, item: &WorkItem, stage: &str) -> Option<String> {
    if role_stage(facts, item).is_some() {
        return None;
    }
    let all = makers(facts);
    let at = all.iter().position(|s| *s == stage)?;
    all.get(at + 1).map(|s| (*s).to_owned())
}

/// A new part of the work begins: the failures of the last one do not count.
pub(super) fn new_stage(rec: &mut ItemRec) {
    (rec.tries, rec.partial, rec.partial_all, rec.interrupted, rec.limits) = (0, 0, 0, 0, 0);
    (rec.replanned, rec.crashed_resume) = (false, false);
    (rec.session, rec.last, rec.logged, rec.deferred, rec.unclear, rec.check_since) = (None, None, None, None, None, None);
}

/// Finished work begins again.
pub(super) fn again(rec: &mut ItemRec, item: &WorkItem, facts: &Facts, why: &str) {
    new_stage(rec);
    (rec.finished, rec.finished_lane, rec.asked, rec.blocked) = (None, None, None, None);
    (rec.yes, rec.used, rec.accepted) = (None, None, None);
    (rec.steps, rec.steps_before, rec.unproven, rec.unsaid, rec.new_part) = (0, item.closed_steps, 0, 0, false);
    rec.changed.clear();
    rec.passed.clear();
    // The person judged what it changed until now.
    rec.seen = Default::default();
    rec.planned = None;
    rec.last = Some(super::talk::Again::CheckFailed(super::cut(why, 1_000)));
    if item.level == Level::Step {
        rec.stage = first_stage(facts, item);
    }
}
