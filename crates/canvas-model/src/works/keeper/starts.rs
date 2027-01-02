//! What starts now: loops, the Planner, a probe, and the queue with its places.

use std::collections::{BTreeMap, BTreeSet};

use crate::todos::Level;
use crate::works::{AskKind, BudgetMode, Lane, LoopRun, LoopWord, NewAsk};

use super::asks::{BUILD_AGAIN, IS_DONE, LOOK_FIRST};
use super::budget::{Places, Who};
use super::decide::{Core, next_stage, role_stage};
use super::ends::{CHANGED, NO_YES, ONLY_START, WORDS_LIMIT_MS};
use super::guards::holds;
use super::lanes::{CheckIs, PullIs, hard_limit, is_act, since_yes, stake_words, stakes, yes_for};
use super::planner::{self, PlanWhy};
use super::queue::{Chosen, ItemClass, ItemRec, NeedState, QueueView, Waits, ReviewBy, WorkItem, bad_need, before_merge, chosen, circles, helpers, order, resource_wait, stands_still};
use super::resources::{self, Free};
use super::standing::{Standing, StandingAction, covers, reserve};
use super::state::{Engine, AskWhy, LoopDue, Phase, Role, RunRec, Stop, What};
use super::talk::Again;
use super::PLANNER_LIMIT_MS;

/// Who has the places of one stage.
#[derive(Default)]
struct Used {
    all: u32,
    goals: u32,
}

/// The next turn in a pool with one place, in `goal_turn` (a stage has no `:`).
fn turn_of(pool: &str) -> String {
    format!("pool:{pool}")
}

/// The name of a program in the waiting line.
fn line_of(program: &str) -> String {
    format!("program:{program}")
}

/// A person said yes to the start of exactly this.
fn said_yes(item: &WorkItem, rec: &ItemRec) -> bool {
    rec.yes.as_ref().is_some_and(|yes| *yes == yes_for(&rec.hint, &item.text_hash))
}

/// A run that nobody can name ([`ItemRec::ran`]): the list of the starts is not
/// certainly the last one.
pub const SOME_RUN: &str = "?";

/// So long (active time) a step waits for the check of its standing approval,
/// from the moment that it was ready. Then a person is asked.
pub const LATE_CHECK_MS: u64 = 60 * super::MIN;
/// So long work waits only for other waiting work before it is told: the book
/// and the forge need a moment.
pub const STILL_MS: u64 = 10 * super::MIN;

/// What a person's yes to work that acts outside permits, word for word as in
/// the documents.
pub const PROMISE: &str = "One yes, one start; again without a question only when the start is proven not to have happened.";

/// What a maker uses up of the yes that the step has now: the yes is for the
/// step, whichever of its stages runs first.
pub fn yes_key(item: &str, rec: &ItemRec) -> String {
    format!("{item}|{}|{}", rec.yes_id, rec.yes_free)
}

/// The same for a use of an approval that is in its log.
fn use_key(run: &str) -> String {
    format!("standing|{run}")
}

impl Core<'_> {
    /// The run that used it up already, as far as the list of the starts and
    /// the state know.
    pub fn spent_by(&self, key: &str) -> Option<String> {
        self.f.spent.get(key).cloned().or_else(|| self.s.runs.iter().find(|(_, run)| run.spends == key).map(|(id, _)| id.clone())).or_else(|| self.s.items.values().filter_map(|rec| rec.yes_by.as_ref()).find(|(by, ..)| by == key).map(|(_, run, _)| run.clone()))
    }

    /// One rule for each start that acts outside: what a run used up starts
    /// nothing more. Then the step has no yes, and names that run.
    fn use_up(&mut self, item: &WorkItem, rec: &ItemRec) -> Option<ItemRec> {
        let checker = self.file().stage(&rec.stage).is_some_and(|s| s.checks.is_some());
        let yes = (!checker && rec.yes.is_some()).then(|| yes_key(&item.id, rec));
        let logged = rec.logged.as_ref().map(|(_, run, _)| use_key(run));
        let run = [yes, logged].into_iter().flatten().find_map(|key| self.spent_by(&key))?;
        // The file does not say which of several stages acts outside, so the
        // first one had the yes, and the next one asks.
        let ran_at = self.s.runs.get(&run).map(|ran| &ran.stage).or_else(|| rec.yes_by.as_ref().filter(|(_, by, _)| *by == run).map(|(.., stage)| stage));
        let how = ran_at.map(|stage| if *stage == rec.stage { super::ends::how_it_ended(rec.last.as_ref()) } else { format!("did the stage \"{stage}\" with your yes (the stage \"{}\" needs its own)", rec.stage) });
        let rec = self.s.items.get_mut(&item.id)?;
        (rec.yes, rec.logged) = (None, None);
        if rec.ran.as_ref() != Some(&run) {
            (rec.ran, rec.ran_said) = (Some(run), how.unwrap_or_default());
        }
        Some(rec.clone())
    }

    /// A new run, in the state before its runner starts.
    fn start(&mut self, id: Option<String>, run: RunRec) -> String {
        let id = id.unwrap_or_else(|| {
            self.s.next_run += 1;
            format!("r{}", self.s.next_run - 1)
        });
        resources::take(&mut self.s.resources, &run.uses, &id);
        // Whose turn it is with each thing and program.
        if !run.care && !matches!(run.role, Role::Probe | Role::Planner) {
            let program = (!run.program.is_empty()).then(|| line_of(&run.program));
            for one in run.uses.iter().cloned().chain(program) {
                if run.role == Role::Loop {
                    self.s.loop_had.insert(one);
                } else {
                    self.s.loop_had.remove(&one);
                }
            }
        }
        self.s.runs.insert(id.clone(), RunRec { phase: Phase::Intended, started_ms: self.c.wall_ms, started_active: self.now, asked_active: self.now, beat_active_ms: self.now, ..run });
        self.starts.push(id.clone());
        id
    }

    fn active(&self) -> impl Iterator<Item = &RunRec> {
        self.s.runs.values().filter(|r| r.active())
    }

    /// The guard that holds new work of a stage ("": a loop), readable.
    pub fn guard_of(&self, stage: &str) -> Option<String> {
        self.file().more.guards.iter().find(|g| self.s.guards.get(&g.id).is_some_and(|r| holds(g, r.level, stage))).map(|g| format!("{} is below its floor", g.id))
    }

    /// The runs of a stage take no place of the budget now. The slow mode
    /// counts them as others.
    fn without_place(&self, program: &str, stage: &str) -> bool {
        let slow = || self.s.budgets.get(program).is_some_and(|b| b.mode(&self.file().base.budget, self.c) == BudgetMode::Slow);
        // (Programs of the project use no budget at all.)
        program.is_empty() || self.file().more.stages.get(stage).is_some_and(|s| s.without_place) && !slow()
    }

    /// The places of a program, for one kind of work.
    fn places(&self, program: &str, who: Who) -> Places {
        let file = self.file();
        let of = |agent: &str| file.program_of(agent) == Some(program);
        let stages: u32 = file.base.stages.iter().filter(|s| of(&s.agent) && !self.without_place(program, &s.id)).map(|s| s.limit).sum();
        let loops = file.base.loops.iter().filter(|l| matches!(&l.run, LoopRun::Agent { agent, .. } if of(agent))).count() as u32;
        let live = if self.s.live.is_some() { file.more.live.extra } else { 0 };
        // A step can choose an agent that no stage names.
        let max = (stages + loops).max(1) + live;
        let budget = self.s.budgets.get(program).cloned().unwrap_or_default();
        budget.places(max, who, &file.base.budget, &file.more.budget.get(program).cloned().unwrap_or_default(), self.c)
    }

    /// Runs that use a program's places. Care has places of its own.
    fn using(&self, program: &str) -> u32 {
        self.active().filter(|r| r.program == program && !r.care && !matches!(r.role, Role::Probe | Role::Planner) && !(r.item.is_some() && self.without_place(program, &r.stage))).count() as u32
    }

    /// A run more for this item, when the mode has so many places. The person
    /// never waits behind the factory's own runs, also not behind those that
    /// began before the mode changed: one run of the person's work, and the
    /// extra ones of live work, need none of the places. What that work needs
    /// is the same.
    fn fits(&self, program: &str, max: u32, item: Option<&WorkItem>) -> bool {
        if self.using(program) < max {
            return true;
        }
        let of_person = |i: &WorkItem| i.owner || i.class == ItemClass::Live || self.helps.contains_key(&i.id);
        let live = |i: &WorkItem| (i.class == ItemClass::Live || self.helps.get(&i.id) == Some(&ItemClass::Live)) && self.s.live.is_some();
        let Some(item) = item.filter(|i| of_person(i)) else { return false };
        let extra = if self.s.live.is_some() { self.file().more.live.extra } else { 0 };
        let (mut lives, mut owns) = (0, 0);
        for one in self.active().filter(|r| r.program == program && !r.care).filter_map(|r| self.item(r.item.as_deref()?)).filter(|i| of_person(i)) {
            *(if live(one) { &mut lives } else { &mut owns }) += 1;
        }
        (live(item) && lives < extra) || owns + lives.saturating_sub(extra) < 1
    }

    /// The slow mode of the Planner's program, or of all that its steps use,
    /// has no places.
    pub fn rests(&self, program: &str) -> bool {
        let file = self.file();
        self.s.budgets.get(program).is_some_and(|b| b.rests(&file.base.budget, &file.more.budget.get(program).cloned().unwrap_or_default(), self.c))
    }

    /// New steps would only wait for the even use of the budget.
    pub fn plans_rest(&self) -> bool {
        let file = self.file();
        let planner = file.planner_agent().and_then(|a| file.program_of(a)).is_some_and(|p| self.rests(p));
        planner || (!file.base.stages.is_empty() && file.base.stages.iter().any(|s| !s.agent.is_empty()) && file.base.stages.iter().filter(|s| !s.agent.is_empty()).all(|s| file.program_of(&s.agent).is_some_and(|p| self.rests(p))))
    }

    /// Whether one more run of a program may start; `Err`: why not. `care`:
    /// it needs no place (repair work, and a stage without places).
    fn place(&mut self, program: &str, who: Who, item: Option<&WorkItem>, care: bool, start: bool) -> Result<(), Waits> {
        match self.places(program, who) {
            Places::Up(max) if care || self.fits(program, max, item) => Ok(()),
            Places::Up(_) => Err(Waits::Budget(format!("{program}: every place of its budget is in use"), None)),
            Places::None { why, until_ms } => Err(Waits::Budget(format!("{program}: {why}"), until_ms)),
            Places::ProbeFirst => {
                if start {
                    self.probe(program);
                }
                Err(Waits::Budget(format!("{program}: one small run shows first that it works again"), None))
            }
        }
    }

    /// One small run shows whether a program works again.
    fn probe(&mut self, program: &str) {
        if self.s.budgets.get(program).is_none_or(|b| b.probe.is_some()) {
            return;
        }
        let file = self.file();
        let Some((agent, spec)) = file.base.agents.iter().find(|(_, a)| a.program == program) else { return };
        let model = file.more.agents.get(agent).and_then(|m| m.models.first().cloned()).or_else(|| Some(spec.model.clone()).filter(|m| !m.is_empty()));
        let id = self.start(None, RunRec { role: Role::Probe, agent: agent.clone(), program: program.to_owned(), model, limit_ms: PLANNER_LIMIT_MS, ..RunRec::default() });
        if let Some(budget) = self.s.budgets.get_mut(program) {
            budget.probe = Some(id);
        }
    }

    /// Loops that a repair needs: they have a place of their own.
    fn care_loop(&self, id: &str) -> bool {
        self.file().care_loop(id)
    }

    fn care_places(&self) -> u32 {
        self.file().more.care_places.max(1)
    }

    fn caring(&self) -> u32 {
        self.active().filter(|r| r.care).count() as u32
    }

    fn free(&self, now_ms: u64) -> BTreeMap<String, (String, Free)> {
        let none = Default::default();
        self.file().more.resources.iter().map(|(id, spec)| (id.clone(), (spec.name.clone(), resources::free(&self.s.resources.get(id).cloned().unwrap_or_default(), self.f.resources.get(id).unwrap_or(&none), now_ms)))).collect()
    }

    pub fn start_loops(&mut self) {
        let halted = self.halted().is_some();
        let pause = self.only_paused();
        let file = self.file();
        let mut due: Vec<(bool, u64, String, LoopDue)> = self.s.due.iter().map(|(id, d)| (!self.care_loop(id), d.since_ms, id.clone(), d.clone())).collect();
        // Loops are considered before the work queue. Do not let a recurring
        // check take the editor just released for an owner's runnable step.
        let mut reserved = BTreeSet::new();
        if !halted && due.iter().any(|(_, _, id, _)| file.more.loops.get(id).is_some_and(|l| !l.uses.is_empty()))
            && self.f.items.iter().any(|i| i.level == Level::Step && i.owner_request.is_some())
        {
            for (id, wait) in self.queue(false) {
                if matches!(wait, Waits::Ready | Waits::Resource(..)) && self.item(&id).is_some_and(|i| i.owner_request.is_some())
                    && let Some(stage) = self.s.items.get(&id).and_then(|rec| file.more.stages.get(&rec.stage))
                {
                    reserved.extend(stage.uses.iter().cloned());
                }
            }
        }
        due.sort_by(|a, b| (a.0, a.1, &a.2).cmp(&(b.0, b.1, &b.2)));
        for (_, _, id, one) in due {
            let Some(spec) = file.loop_spec(&id) else { continue };
            let more = file.more.loops.get(&id).cloned().unwrap_or_default();
            if halted && !(pause && more.during_pause && matches!(spec.run, LoopRun::Program(_))) {
                continue;
            }
            let care = self.care_loop(&id);
            // After a clock that went back, a short wait is over.
            let later = one.later.is_some_and(|(from, until)| self.c.wall_ms + 5 * super::MIN >= from && self.c.wall_ms < until);
            if one.not_before > self.now || later {
                continue;
            }
            if self.active().any(|r| r.loop_id.as_ref() == Some(&id)) || (care && self.caring() >= self.care_places()) {
                continue;
            }
            // A good result of the loops before it, newer than its own last run.
            let last = self.s.loops.get(&id).and_then(|r| r.last_ms).unwrap_or(0);
            let ready = |other: &String| self.s.loops.get(other).and_then(|r| r.results.iter().rev().find(|r| r.word != LoopWord::Failed)).is_some_and(|r| r.at_ms + r.took_ms > last);
            if !more.after.iter().all(ready) {
                continue;
            }
            let urgent = file.more.guards.iter().any(|g| g.urgent && g.start.as_ref() == Some(&id));
            if (self.s.live.is_some() && more.long && !urgent) || (!care && self.guard_of("").is_some()) {
                continue;
            }
            // Its repair can use a thing that is not ready; nobody can use one that is taken.
            let free = self.free(self.c.wall_ms);
            let blocked = more.uses.iter().any(|r| match free.get(r) {
                Some((_, Free::Held { .. })) => true,
                Some((_, Free::NotReady)) => file.more.resources.get(r).and_then(|s| s.repair.as_ref()) != Some(&id),
                _ => false,
            });
            // A step waits for the same thing, and a loop had it last.
            let first = |thing: &String| !care && (reserved.contains(thing) || self.s.line.contains(thing) && self.s.loop_had.contains(thing));
            if blocked || more.uses.iter().any(first) {
                continue;
            }
            let (mut agent, mut program, mut model) = (String::new(), String::new(), None);
            match &spec.run {
                LoopRun::Agent { agent: name, .. } => {
                    let Some(known) = file.base.agents.get(name) else { continue };
                    (agent, program, model) = (name.clone(), known.program.clone(), Some(known.model.clone()).filter(|m| !m.is_empty()));
                    if first(&line_of(&program)) || self.place(&program, if care { Who::Owner } else { Who::Other }, None, care, true).is_err() {
                        continue;
                    }
                }
                LoopRun::Program(program) if !program.is_empty() => {}
                _ => continue,
            }
            self.s.due.remove(&id);
            self.start(None, RunRec { loop_id: Some(id.clone()), role: Role::Loop, agent, program, model, limit_ms: file.loop_limit_ms(&id), uses: more.uses, care, due: Some(one), ..RunRec::default() });
        }
    }

    /// Reasons that the todo book gives to the Planner.
    pub fn plan_reasons(&mut self) {
        let facts = self.f;
        if facts.file.planner_agent().is_none() {
            return;
        }
        let running: Vec<PlanWhy> = self.s.planner.run.as_ref().and_then(|r| self.s.runs.get(r)).map(|r| r.whys.clone()).unwrap_or_default();
        let coming: BTreeSet<String> = self.s.outbox.iter().filter_map(|e| if let What::Steps { steps, .. } = &e.what { Some(steps.iter().map(|s| s.parent.clone())) } else { None }).flatten().collect();
        for item in &facts.items {
            let Some(rec) = self.s.items.get(&item.id) else { continue };
            if !self.plannable(item) {
                continue;
            }
            let why = if planner::is_unit(item) {
                let new = rec.planned.as_ref() != Some(&item.text_hash);
                // All its steps are done, or an answer left it without a plan.
                let over = item.open_steps == 0 && !coming.contains(&item.id);
                (new || over).then(|| PlanWhy::Request(item.id.clone()))
            } else if item.discovery && rec.planning && rec.planned.is_none() {
                let batch = PlanWhy::Again(item.goal.clone().unwrap_or_else(|| item.id.clone()));
                (!running.contains(&batch)).then_some(batch)
            } else if rec.planning {
                // Also when the reason got lost.
                let known = |w: &PlanWhy| w.item() == Some(&item.id) && !matches!(w, PlanWhy::Result(_));
                (!self.s.planner.due.iter().any(known) && !running.iter().any(known)).then(|| PlanWhy::Again(item.id.clone()))
            } else {
                None
            };
            if let Some(why) = why.filter(|w| !running.contains(w)) {
                let add = if item.owner { planner::add_persons } else { planner::add };
                add(&mut self.s.planner, why);
            }
        }
        let questions: BTreeSet<String> = facts.asks.questions().into_iter().map(|(id, ..)| id).filter(|id| !self.s.waits_for(&format!("back:{id}"))).collect();
        for why in questions.iter().map(|id| PlanWhy::Question(id.clone())).filter(|w| !running.contains(w)) {
            planner::add_persons(&mut self.s.planner, why);
        }
        self.s.planner.due.retain(|w| !matches!(w, PlanWhy::Question(id) if !questions.contains(id)));
        // A reason about something that is closed says nothing, except its end.
        let open = |id: &str| facts.items.iter().any(|i| i.id == id);
        let units = facts.items.iter().any(planner::is_unit);
        self.s.planner.due.retain(|w| if matches!(w, PlanWhy::Result(_)) { units } else { w.item().is_none_or(open) });
    }

    /// A run for the questions of the person alone: it can only read, so it
    /// may never plan too.
    fn start_answers(&mut self) {
        let off = self.s.emergency || matches!(self.f.stop, Stop::Now | Stop::Emergency) || matches!(self.s.engine, Engine::Stopped { .. } | Engine::HandedOver { .. });
        let chat = self.f.asks.chat.last().filter(|t| t.answer.is_empty() && !self.s.outbox.iter().any(|e| matches!(&e.what, What::AnswerBack { question, .. } if question == &t.id)));
        let mut whys: Vec<PlanWhy> = if let Some(t) = chat { vec![PlanWhy::Question(t.id.clone())] }
            else if self.told_may() { self.told_due().into_iter().map(PlanWhy::Question).collect() } else { Vec::new() };
        if whys.is_empty() {
            // One for each: an answer is about one run.
            whys.extend(self.s.places.iter().find(|(of, (_, looked))| looked.is_empty() && !self.s.asked.values().any(|a| a.why == AskWhy::Place && a.of == **of)).map(|(of, _)| PlanWhy::Place(of.clone())));
        }
        if off || whys.is_empty() || self.s.planner.run.is_some() {
            return;
        }
        let file = self.file();
        let agent = if chat.is_some() { Some(file.base.chat.as_str()) } else { file.planner_agent() };
        let Some((agent, spec)) = agent.and_then(|a| Some((a, file.base.agents.get(a)?))) else { return };
        if self.place(&spec.program, Who::Owner, None, true, true).is_err() {
            return;
        }
        let model = Some(spec.model.clone()).filter(|m| !m.is_empty());
        let id = self.start(None, RunRec { role: Role::Planner, agent: agent.to_owned(), program: spec.program.clone(), model, limit_ms: file.more.planner.limit_ms, whys, ..RunRec::default() });
        self.s.planner.run = Some(id);
    }

    pub fn start_planner(&mut self) {
        // A run that is over, or that nobody knows, is not in the way.
        if self.s.planner.run.as_ref().is_some_and(|id| !self.s.runs.get(id).is_some_and(|r| r.active())) {
            self.s.planner.run = None;
        }
        self.start_answers();
        let Some(mut whys) = planner::due(&self.s, self.f, self.c) else { return };
        if self.plans_rest() {
            // Only what the person waits for; the rest is still due after it.
            let helps = helpers(&self.f.items, &self.s.items);
            whys.retain(|w| matches!(w, PlanWhy::Question(_)) || w.item().and_then(|id| self.item(id)).is_some_and(|i| i.owner && i.class != ItemClass::Goal || helps.contains_key(&i.id)));
            if whys.is_empty() {
                return;
            }
        }
        let file = self.file();
        let Some((agent, spec)) = file.planner_agent().and_then(|a| Some((a, file.base.agents.get(a)?))) else { return };
        if !matches!(self.places(&spec.program, Who::Planner), Places::Up(_)) {
            // The person's own requests do not stop at the reserve.
            let owner = whys.iter().any(|w| matches!(w, PlanWhy::Request(id) if self.item(id).is_some_and(|i| i.owner)));
            if !owner || self.place(&spec.program, Who::Owner, None, true, true).is_err() {
                if !owner {
                    let _ = self.place(&spec.program, Who::Planner, None, false, true);
                }
                return;
            }
        }
        let model = Some(spec.model.clone()).filter(|m| !m.is_empty());
        let limit_ms = file.more.planner.limit_ms;
        self.s.planner.due.retain(|w| !whys.contains(w));
        let id = self.start(None, RunRec { role: Role::Planner, agent: agent.to_owned(), program: spec.program.clone(), model, limit_ms, whys, ..RunRec::default() });
        self.s.planner.run = Some(id);
        self.s.planner.saw = planner::mark(&self.f.items);
    }

    /// Gives the places in the order of work, and says why the rest waits.
    /// `start`: runs, asks and lines of the log come from it. Each start
    /// changes what the others wait for (a goal that lost its thing keeps no
    /// place), so it looks again until nothing more starts.
    pub fn queue(&mut self, start: bool) -> Vec<(String, Waits)> {
        loop {
            let before = self.starts.len();
            let list = self.give_places(start);
            if self.starts.len() == before {
                return list;
            }
        }
    }

    fn give_places(&mut self, start: bool) -> Vec<(String, Waits)> {
        let facts = self.f;
        let file = self.file();
        let halted = self.halted();
        let live = self.s.live.is_some();
        let modes = self.modes();
        self.helps = helpers(&facts.items, &self.s.items);
        let helps = self.helps.clone();
        let coming = self.s.outbox.iter().filter_map(|e| if let What::Steps { steps, .. } = &e.what { Some((1..=steps.len()).map(|n| format!("{}#{n}", e.key)).collect::<Vec<_>>()) } else { None }).flatten();
        let mut view = QueueView {
            now_ms: self.c.wall_ms,
            paused: halted.clone(),
            live,
            open: facts.items.iter().map(|i| i.id.clone()).collect(),
            made: facts.items.iter().map(|i| i.made_by.clone()).filter(|m| !m.is_empty()).chain(coming).collect(),
            circles: circles(&facts.items, &self.s.items),
            passes: before_merge(&facts.items, &self.s.items, &self.active().filter_map(|r| r.item.clone()).collect()),
            resources: self.free(self.c.wall_ms),
            guards: file.base.stages.iter().filter_map(|s| Some((s.id.clone(), self.guard_of(&s.id)?))).collect(),
            budgets: BTreeMap::new(),
            modes,
        };
        let programs: BTreeSet<&str> = file.base.agents.values().map(|a| a.program.as_str()).collect();
        let places = |core: &Self, who: Who| -> BTreeMap<String, Places> { programs.iter().map(|p| ((*p).to_owned(), core.places(p, who))).collect() };
        let by_who = [places(self, Who::Owner), places(self, Who::Other), places(self, Who::Exempt)];
        let standing = self.standing();
        let mut used: BTreeMap<String, Used> = BTreeMap::new();
        // By pool: the runs of all its stages together.
        let mut pools: BTreeMap<&str, Used> = BTreeMap::new();
        let mut findings = 0;
        for run in self.active().filter(|r| r.item.is_some()) {
            findings += u32::from(run.finding);
            if !run.care {
                let one = used.entry(run.stage.clone()).or_default();
                one.all += 1;
                one.goals += u32::from(run.goal);
                for pool in file.pools_of(&run.stage) {
                    let one = pools.entry(&pool.id).or_default();
                    one.all += 1;
                    one.goals += u32::from(run.goal);
                }
            }
        }
        let share = (file.all_places() as f32 * file.base.limits.findings_share).floor() as u32;
        let running: BTreeSet<String> = self.active().filter_map(|r| r.item.clone()).collect();
        let sorted = order(&facts.items, &self.s.items, live);
        let class_of = |item: &WorkItem| if item.class == ItemClass::Live && !live { ItemClass::Request } else { item.class };
        let who_of = |item: &WorkItem, rec: &ItemRec| {
            if rec.settings.exempt {
                2
            } else if item.owner || matches!(item.class, ItemClass::Care | ItemClass::Live) || helps.contains_key(&item.id) {
                0
            } else {
                1
            }
        };
        let old: BTreeSet<String> = facts.asks.old_questions(&self.s.asked).into_iter().map(|a| a.new.todo.clone()).collect();
        // First: what could run if there were places.
        let mut list: Vec<(String, Waits)> = Vec::new();
        for n in &sorted {
            let item = &facts.items[*n];
            let Some(rec) = self.s.items.get(&item.id).cloned() else { continue };
            if running.contains(&item.id) {
                list.push((item.id.clone(), Waits::Running));
                continue;
            }
            if item.level != Level::Step {
                list.push((item.id.clone(), self.unit_waits(item, &rec, &view)));
                continue;
            }
            view.budgets = by_who[who_of(item, &rec)].clone();
            // Live work waits for it: it is not too long for the live time.
            let as_live = (helps.get(&item.id) == Some(&ItemClass::Live) && item.class != ItemClass::Care).then(|| WorkItem { class: ItemClass::Live, ..item.clone() });
            let mut wait = super::queue::waits(as_live.as_ref().unwrap_or(item), &rec, file, &view);
            if old.contains(&item.id) && (wait.for_a_place() || matches!(wait, Waits::BadNeed { .. })) {
                // First the old question goes: two of them could get two answers.
                wait = Waits::NeedsAnswer;
            } else if start && halted.is_none() {
                wait = self.gate(item, &rec, wait, &view, &standing);
            } else if !start && wait.for_a_place() {
                // The page says the same reason, and asks nothing.
                wait = self.place_open(item, &rec, &standing).or_else(|| self.not_read(item, &rec, &standing)).or_else(|| self.check_open(item, &rec, &standing)?.err()).unwrap_or(wait);
            }
            list.push((item.id.clone(), wait));
        }
        self.checks_full(&mut list);
        self.mix(&mut list);
        // A goal's step that waits only for a place.
        let mut goal_ready: BTreeMap<String, bool> = BTreeMap::new();
        // The same for a pool, when nothing but the pool can stop that step.
        let mut goal_ready_in: BTreeSet<&str> = BTreeSet::new();
        for (id, wait) in &list {
            if *wait == Waits::Ready
                && let (Some(item), Some(rec)) = (self.item(id), self.s.items.get(id))
                && item.class == ItemClass::Goal
                // Its program has a place for it, too: else nobody would use it.
                && let Some(with) = chosen(&rec.settings, &rec.stage, file, &view.modes)
                && matches!(self.places(&with.program, [Who::Owner, Who::Other, Who::Exempt][who_of(item, rec)]), Places::Up(max) if self.fits(&with.program, max, Some(item)) || self.without_place(&with.program, &rec.stage))
            {
                goal_ready.insert(rec.stage.clone(), true);
                let room = used.get(&rec.stage).map_or(0, |u| u.all) < file.stage(&rec.stage).map_or(0, |s| s.limit);
                if room && file.pools_of(&rec.stage).all(|p| pools.get(p.id.as_str()).map_or(0, |u| u.all) < p.limit) {
                    goal_ready_in.extend(file.more.pools.iter().filter(|p| p.stages.contains(&rec.stage)).map(|p| p.id.as_str()));
                }
            }
        }
        // Then the places, in the order of work.
        let mut wanted: BTreeMap<String, String> = BTreeMap::new();
        let mut owner_waits: BTreeSet<String> = BTreeSet::new();
        let mut others = false;
        let mut line: BTreeSet<String> = BTreeSet::new();
        for (id, wait) in &mut list {
            let Some(item) = self.item(id).filter(|i| i.level == Level::Step) else { continue };
            let Some(rec) = self.s.items.get(id).cloned() else { continue };
            let class = class_of(item);
            // A place that is kept for goals is not kept from what live work needs.
            let first = item.owner_request.is_some() || matches!(class, ItemClass::Goal | ItemClass::Live) || live && helps.get(id) == Some(&ItemClass::Live);
            let uses = file.more.stages.get(&rec.stage).map(|s| s.uses.clone()).unwrap_or_default();
            if *wait == Waits::Ready {
                let one = used.entry(rec.stage.clone()).or_default();
                let limit = file.stage(&rec.stage).map_or(0, |s| s.limit);
                let (all, goals) = (one.all, one.goals);
                let reserved = goal_ready.contains_key(&rec.stage) && goals == 0 && !first;
                let care = class == ItemClass::Care && file.more.care_places > 0;
                let extra = if class == ItemClass::Live { file.more.live.extra } else { 0 };
                let turn = self.s.goal_turn.contains(&rec.stage) && class != ItemClass::RoundNote;
                let full = if care { self.caring() >= self.care_places() } else { all >= limit + extra };
                let pool_full = file.pools_of(&rec.stage).find(|p| !care && pools.get(p.id.as_str()).map_or(0, |u| u.all) >= p.limit + extra);
                let pool_kept = file.pools_of(&rec.stage).any(|p| {
                    let (all, goals) = pools.get(p.id.as_str()).map_or((0, 0), |u| (u.all, u.goals));
                    let turn = self.s.goal_turn.contains(&turn_of(&p.id)) && class != ItemClass::RoundNote;
                    goal_ready_in.contains(p.id.as_str()) && goals == 0 && !first && (if p.limit > 1 { all + 1 >= p.limit } else { turn })
                });
                *wait = if full {
                    Waits::StageFull
                } else if let Some(pool) = pool_full {
                    Waits::PoolFull(pool.name.clone())
                } else if !care && (pool_kept || (reserved && (if limit > 1 { all + 1 >= limit } else { turn }))) {
                    Waits::PlaceForGoals
                } else if class == ItemClass::Finding && !helps.contains_key(id) && (owner_waits.contains(&rec.stage) || findings >= share.max(1) || (share == 0 && others)) {
                    Waits::Share
                } else {
                    // Two runs of this moment can want the same thing.
                    view.resources = self.free(self.c.wall_ms);
                    let first = uses.iter().find_map(|r| wanted.get(r).map(|by| Waits::Resource(file.more.resources.get(r).map_or_else(|| r.clone(), |s| s.name.clone()), format!("{by} is first"))));
                    resource_wait(&uses, &view).or(first).unwrap_or(Waits::Ready)
                };
                if *wait == Waits::Ready
                    && let Some(with) = chosen(&rec.settings, &rec.stage, file, &view.modes)
                {
                    let who = [Who::Owner, Who::Other, Who::Exempt][who_of(item, &rec)];
                    if let Err(why) = self.place(&with.program, who, Some(item), care || self.without_place(&with.program, &rec.stage), start) {
                        if matches!(self.places(&with.program, who), Places::Up(_)) {
                            line.insert(line_of(&with.program));
                        }
                        *wait = why;
                    } else if start && self.start_item(item, &rec, with, uses.clone(), care, &standing) {
                        *wait = Waits::Running;
                        self.mixed(item, &rec.stage);
                        findings += u32::from(class == ItemClass::Finding);
                        if !care {
                            let one = used.entry(rec.stage.clone()).or_default();
                            one.all += 1;
                            one.goals += u32::from(class == ItemClass::Goal);
                            for pool in file.more.pools.iter().filter(|p| p.stages.contains(&rec.stage)) {
                                let one = pools.entry(&pool.id).or_default();
                                one.all += 1;
                                one.goals += u32::from(class == ItemClass::Goal);
                                if pool.limit == 1 && class == ItemClass::Goal {
                                    self.s.goal_turn.remove(&turn_of(&pool.id));
                                } else if pool.limit == 1 && goal_ready_in.contains(pool.id.as_str()) {
                                    self.s.goal_turn.insert(turn_of(&pool.id));
                                }
                            }
                        }
                        if limit == 1 && !care {
                            if class == ItemClass::Goal {
                                self.s.goal_turn.remove(&rec.stage);
                            } else if goal_ready.contains_key(&rec.stage) {
                                self.s.goal_turn.insert(rec.stage.clone());
                            }
                        }
                    }
                }
            } else if start && let Waits::Budget(..) = wait {
                // Somebody waits: is the program there again?
                if let Some(with) = chosen(&rec.settings, &rec.stage, file, &view.modes)
                    && matches!(self.places(&with.program, Who::Owner), Places::ProbeFirst)
                {
                    self.probe(&with.program);
                }
            }
            if wait.for_a_place() {
                if item.owner || helps.contains_key(id) {
                    owner_waits.insert(rec.stage.clone());
                }
                others |= class != ItemClass::Finding && matches!(wait, Waits::Ready | Waits::StageFull | Waits::PoolFull(_) | Waits::PlaceForGoals);
            }
            // What only waits for the end of runs keeps its place in the line
            // for each thing, so that work with one thing does not pass it for ever.
            if matches!(wait, Waits::Resource(..)) && uses.iter().all(|r| !matches!(self.free(self.c.wall_ms).get(r), Some((_, Free::NotReady))) && (self.s.resources.get(r).is_some_and(|x| x.run.is_some()) || matches!(self.free(self.c.wall_ms).get(r), Some((_, Free::Yes)) | None))) {
                line.extend(uses.iter().cloned());
                for r in &uses {
                    wanted.entry(r.clone()).or_insert_with(|| id.clone());
                }
            }
        }
        if start {
            self.s.line = line;
            self.tell_senders(&list);
        }
        list
    }

    /// Why a goal or a request does not go on by itself.
    fn unit_waits(&self, item: &WorkItem, rec: &ItemRec, view: &QueueView) -> Waits {
        if item.in_review || rec.finished.is_some() {
            Waits::Verdict
        } else if let Some(why) = &rec.aside {
            Waits::Aside(why.clone())
        } else if let Some(hold) = rec.hold.as_ref().filter(|h| !super::queue::hold_over(h, view)) {
            Waits::Hold(hold.why.clone())
        } else if rec.asked.is_some() {
            Waits::NeedsAnswer
        } else if self.file().planner_agent().is_none() {
            Waits::NotApproved("an agent that plans".into())
        } else if item.open_steps > 0 {
            Waits::Steps(item.open_steps)
        } else if let Some(why) = view.paused.as_ref().filter(|_| !(item.owner && self.may_plan())) {
            Waits::Paused(why.clone())
        } else {
            Waits::Planner(if rec.had_steps { "all its steps are done" } else if rec.planned.is_some() { "it has no open step" } else { "it is new" }.into())
        }
    }

    /// The Planner may read the person's requests, also in a pause.
    fn may_plan(&self) -> bool {
        use super::state::Engine;
        !self.s.emergency && !matches!(self.f.stop, Stop::Now | Stop::Emergency) && !matches!(self.s.engine, Engine::Stopped { .. } | Engine::HandedOver { .. })
    }

    /// The stage where an approved action happens: the last one of the item.
    pub(super) fn acts_at(&self, item: &WorkItem) -> String {
        let mut stage = role_stage(self.f, item).map_or_else(|| super::decide::first_stage(self.f, item), str::to_owned);
        while let Some(next) = next_stage(self.f, item, &stage) {
            stage = next;
        }
        stage
    }

    /// The standing approval for the action of an item, if it may be used now.
    /// `has`: one whose use for this is counted already.
    pub fn approval<'b>(&self, item: &WorkItem, rec: &ItemRec, standing: &'b [Standing], has: Option<&'b Standing>) -> Option<&'b Standing> {
        let action = rec.hint.action.as_ref()?;
        if let StandingAction::MergeAfter { check, .. } = action {
            // A local checker proves the step's text, never the current PR head.
            let local = !item.thing.known() && !rec.thing.known() && rec.passed.get(check) == Some(&item.text_hash);
            let passed = local || self.f.passed.iter().any(|(i, c)| *i == item.id && c == check);
            if !passed {
                return None;
            }
        }
        has.or_else(|| covers(standing, action, &self.acts_at(item), self.c)).filter(|s| s.only.is_empty() || s.only.contains(&rec.stage))
    }

    /// The approval whose use for this step is in the log already.
    fn counted<'b>(&self, rec: &ItemRec, standing: &'b [Standing]) -> Option<&'b Standing> {
        let (by, ..) = rec.logged.as_ref()?;
        standing.iter().find(|s| s.id == *by && s.active(self.c.wall_ms) && s.unsaid().is_none() && Some(&s.action) == rec.hint.action.as_ref())
    }

    /// Its approval would cover it, but waits for the place of an earlier run.
    fn place_open(&self, item: &WorkItem, rec: &ItemRec, standing: &[Standing]) -> Option<Waits> {
        if said_yes(item, rec) || standing.iter().all(|s| s.unsaid().is_none()) {
            return None;
        }
        let said: Vec<Standing> = standing.iter().map(|s| Standing { used: s.used.iter().map(|u| super::standing::Use { unsaid: false, ..u.clone() }).collect(), ..s.clone() }).collect();
        let by = self.approval(item, rec, &said, self.counted(rec, &said))?;
        let run = &standing.iter().find(|s| s.id == by.id)?.unsaid()?.run;
        Some(Waits::Paused(format!("its standing approval starts nothing more until you say where the run {run} did its work")))
    }

    /// Before the first run: what the Planner or a person must say first.
    fn gate(&mut self, item: &WorkItem, rec: &ItemRec, wait: Waits, view: &QueueView, standing: &[Standing]) -> Waits {
        if let Waits::BadNeed { id, state } = &wait {
            if rec.planning {
                return wait;
            }
            let bad = item.needs.iter().filter(|(n, s)| *s != NeedState::Done && !rec.waived.contains(n)).map(|(n, s)| format!("{n} {s:?}")).collect::<Vec<_>>().join(", ");
            let planner = self.file().planner_agent().is_some();
            if planner && rec.need_told != bad {
                if let Some(rec) = self.s.items.get_mut(&item.id) {
                    (rec.need_told, rec.planning) = (bad, true);
                }
                planner::add(&mut self.s.planner, PlanWhy::BadNeed(item.id.clone()));
            } else {
                // Also when the last answer did not decide it (put aside and
                // released again): it never waits without a question.
                let new = NewAsk { kind: AskKind::Decide, title: format!("{} waits for {id}", super::cut(&item.title, 80)), reason: format!("Only you can waive the dependency: {}. Choose Start it anyway to proceed without {id}, or Put aside to wait for a fix.", Waits::BadNeed { id: id.clone(), state: *state }.words()), choices: vec!["Put aside".into(), "Start it anyway".into(), "Cancel it".into()], no_answer: "The step stays blocked.".into(), undo: true, todo: item.id.clone(), about: format!("need:{id}"), ..NewAsk::default() };
                self.ask_item(AskWhy::Need, &item.id, new);
                return Waits::NeedsAnswer;
            }
            return wait;
        }
        debug_assert!(bad_need(item, rec, view).is_none() || !wait.for_a_place());
        if !wait.for_a_place() {
            return wait;
        }
        let used = self.use_up(item, rec);
        let rec = used.as_ref().unwrap_or(rec);
        if let Some(wait) = self.not_read(item, rec, standing) {
            return wait;
        }
        if said_yes(item, rec) {
            return wait;
        }
        let ran = self.lost_run(item, rec);
        if ran.as_ref().is_some_and(|(open, ..)| *open) {
            return Waits::Paused("a run of it that the state had lost still works".into());
        }
        // Its use can be in the log already, and be the last one of the day.
        let logged = self.counted(rec, standing);
        let approval = self.approval(item, rec, standing, logged);
        if approval.is_none() && let Some(wait) = self.place_open(item, rec, standing) {
            return wait;
        }
        if approval.is_some()
            && let Some(rec) = self.s.items.get_mut(&item.id)
        {
            rec.check_since = None;
        }
        let late = match self.check_open(item, rec, standing) {
            Some(late) => {
                if let Some(rec) = self.s.items.get_mut(&item.id) {
                    rec.check_since.get_or_insert(self.now);
                }
                match late {
                    Err(wait) => return wait,
                    Ok(cause) => Some(cause),
                }
            }
            None => None,
        };
        let Some(why) = late.clone().or_else(|| self.asks_why(item, rec, approval, ran.as_ref())) else { return wait };
        // A question names the run before it, whatever it asks for.
        let why = match (&ran, late) {
            (Some((_, said, _)), Some(cause)) => format!("{said}. Also, {cause}"),
            (Some((_, said, _)), None) => said.clone(),
            (None, _) => why,
        };
        // This stage did not run yet: only the one before it did.
        let next = ran.is_some() && rec.ran.as_ref().and_then(|id| self.s.runs.get(id)).is_some_and(|ran| ran.stage != rec.stage);
        // An earlier yes, and what is another thing now.
        let changed = match &rec.yes {
            Some(yes) => since_yes(yes, &rec.hint, &Default::default(), &item.text_hash, false).join(", and "),
            None => rec.changed.clone(),
        };
        let changed = if changed.is_empty() { changed } else { format!("{}: {}. ", if rec.yes_id.is_empty() { "Since the last question" } else { "You said yes before. Since then" }, super::cut(&changed, 200)) };
        // When it has happened, nothing is left to judge for its request.
        let only = if self.only_step(item).is_some() && is_act(&yes_for(&rec.hint, &item.text_hash)) { ONLY_START } else { "" };
        let promise = if is_act(&yes_for(&rec.hint, &item.text_hash)) { format!(" {PROMISE}") } else { String::new() };
        let mut new = NewAsk { kind: AskKind::Approve, title: format!("{} {}", if ran.is_some() && !next { "Run this again?" } else { "Start this?" }, super::cut(&item.title, 90)), reason: format!("{changed}You decide, because {why}.{only}{}{}{promise}\n\n{}", match &rec.last {
            Some(Again::Interrupted(text)) if text.starts_with(NO_YES) || text.starts_with(CHANGED) => format!(" {text}."),
            _ => String::new(),
        }, rec.hint.action.as_ref().map(|a| format!(" It wants to {}.", super::cut(&a.words(), 150))).unwrap_or_default(), super::cut(&item.text, 300)), choices: match ran.as_ref().filter(|_| !next) {
            Some((_, _, true)) => vec![IS_DONE.into(), "Run it again".into(), "Not now".into(), "Cancel it".into()],
            Some(_) => vec![LOOK_FIRST.into(), "Run it again".into(), IS_DONE.into(), "Cancel it".into()],
            None => vec!["Not now".into(), "Start it".into(), "Cancel it".into()],
        }, no_answer: "It does not start.".into(), todo: item.id.clone(), ..NewAsk::default() };
        if ran.is_none() && let Some(rule) = super::policy::rule(self.f, item, rec) {
            new.start_rule = rule;
        } else if ran.is_none() && item.lane != Some(Lane::Ask) && item.lane != Some(Lane::Unknown) {
            self.offer_always(&item.id, &rec.hint, &mut new);
        }
        self.ask_item(AskWhy::Start, &item.id, new);
        Waits::NeedsAnswer
    }

    /// Why a person decides about its start, when it has this approval.
    /// `ran`: [`Core::lost_run`].
    fn asks_why(&self, item: &WorkItem, rec: &ItemRec, approval: Option<&Standing>, ran: Option<&(bool, String, bool)>) -> Option<String> {
        let limits: Vec<&str> = stakes(&[&rec.hint], &Default::default(), approval).into_iter().map(stake_words).collect();
        // Its approval permits another use, and the next run is told to look
        // first. Not when the state had lost that run: then a person is asked.
        let why = if let Some((_, said, _)) = ran.filter(|_| rec.ran_said.is_empty() || approval.is_none() || !limits.is_empty()) {
            return Some(said.clone());
        } else if !limits.is_empty() {
            return Some(limits.join(", and "));
        } else if rec.logged.as_ref().is_some_and(|(by, ..)| approval.is_some_and(|a| a.id == *by)) {
            return None;
        } else if item.lane == Some(Lane::Ask) {
            "its lane is \"ask first\""
        } else if item.lane == Some(Lane::Unknown) {
            "this version does not know its lane"
        } else if self.file().stage(&rec.stage).is_some_and(|s| s.checks.is_some()) {
            // It is built: what it is, is a question about the result.
            return None;
        } else if rec.hint.new_feature && (!item.owner || item.by_message || item.by_agent) {
            "it is a new feature"
        } else if rec.hint.changes_decision {
            "it changes an earlier decision"
        } else if rec.hint.large {
            "it is large"
        } else {
            return None;
        };
        Some(why.into())
    }

    /// Its yes or its approval is for a pull request that nobody can read now:
    /// "cannot read" is not "as it was", so it does not act before that.
    fn not_read(&self, item: &WorkItem, rec: &ItemRec, standing: &[Standing]) -> Option<Waits> {
        let checker = self.file().stage(&rec.stage).is_some_and(|s| s.checks.is_some());
        let (yes, known) = (said_yes(item, rec), rec.thing.known() || rec.yes_thing.known());
        // (Merged or closed is an answer: `by_hand`.)
        if checker || item.thing.known() || !matches!(item.forge, PullIs::Unknown | PullIs::Open) || !known || !is_act(&yes_for(&rec.hint, &item.text_hash)) {
            return None;
        }
        let acts = yes || self.approval(item, rec, standing, self.counted(rec, standing)).is_some();
        acts.then(|| Waits::Paused("its pull request cannot be read now: it waits until GitHub answers".into()))
    }

    /// Only the check of its standing approval is missing. `Err`: it waits for
    /// that; `Ok`: why a person is asked now.
    fn check_open(&self, item: &WorkItem, rec: &ItemRec, standing: &[Standing]) -> Option<Result<String, Waits>> {
        let action = rec.hint.action.as_ref()?;
        let StandingAction::MergeAfter { check, .. } = action else { return None };
        let has = self.counted(rec, standing);
        if said_yes(item, rec) || self.approval(item, rec, standing, has).is_some() {
            return None;
        }
        // Before a PR exists, a local stage can be the check. Once there is
        // a PR its forge check may share a name with any stage (e.g. build).
        let at = self.acts_at(item);
        if !rec.thing.known() && (rec.stage != at || self.file().stage(check).is_some()) {
            return None;
        }
        let by = has.or_else(|| covers(standing, action, &at, self.c))?;
        if self.asks_why(item, rec, Some(by), self.lost_run(item, rec).as_ref()).is_some() {
            return None;
        }
        let check = super::cut(check, 80);
        Some(match self.f.checks.get(&item.id) {
            Some(CheckIs::Failed(how)) => Ok(format!("the check \"{check}\" of its standing approval {}", super::cut(how, 150))),
            _ if rec.check_since.is_none_or(|since| self.now.saturating_sub(since) < LATE_CHECK_MS) => Err(Waits::Paused(format!("it waits for the check \"{check}\""))),
            // One alert for all of them, and no question for each ([`Core::by_hand`]).
            None | Some(CheckIs::Unknown) if item.forge == PullIs::Unknown && !item.thing.known() && rec.thing.known() => Err(Waits::Paused(format!("it waits for the check \"{check}\", which cannot be read now"))),
            Some(CheckIs::Pending) => Ok(format!("the check \"{check}\" of its standing approval did not end within 60 minutes")),
            _ => Ok(format!("the check \"{check}\" of its standing approval did not pass within 60 minutes, and nobody could read how it is")),
        })
    }

    /// What the forge says of the pull request of a step that did not act yet.
    /// Merged by hand: its work is there. Closed by hand: a person is asked one
    /// time, and an earlier yes is over. Not readable for long: one alert for
    /// all steps together.
    pub fn by_hand(&mut self) {
        let (facts, standing) = (self.f, self.standing());
        let works: BTreeSet<String> = self.active().filter_map(|run| run.item.clone()).collect();
        let mut unread = 0;
        let passes = before_merge(&facts.items, &self.s.items, &works);
        for item in facts.items.iter().filter(|item| item.level == Level::Step && !item.in_review && !works.contains(&item.id)) {
            let Some(rec) = self.s.items.get(&item.id).cloned() else { continue };
            // (After a run of its own it is that run's end.)
            let own_merge = !item.pulls.is_empty() && matches!(item.forge, PullIs::Merged(_)) && !item.links.is_empty();
            if rec.finished.is_some() || rec.ran.is_some() || rec.used.is_some() || self.yes_used(&item.id) || !own_merge && !is_act(&yes_for(&rec.hint, &item.text_hash)) {
                continue;
            }
            let what = if own_merge { item.pulls.join(", ") } else { rec.thing.names() };
            let (told, title, reason, choices) = match &item.forge {
                PullIs::Open => {
                    if !rec.hand_told.is_empty() && let Some(rec) = self.s.items.get_mut(&item.id) {
                        rec.hand_told.clear();
                    }
                    continue;
                }
                PullIs::Unknown => {
                    let check = || !item.thing.known() && rec.thing.known() && matches!(self.check_open(item, &rec, &standing), Some(Err(_))) && !matches!(facts.checks.get(&item.id), Some(CheckIs::Pending));
                    unread += u32::from(self.not_read(item, &rec, &standing).is_some() || check());
                    continue;
                }
                // The other steps before it are not ready: their pull requests come later.
                PullIs::Merged(_) if item.needs.iter().any(|(id, is)| *is != NeedState::Done && !rec.waived.contains(id) && !passes.contains(&(item.id.clone(), id.clone()))) => continue,
                PullIs::Merged(to) => {
                    let to = if to.is_empty() { &rec.thing.target } else { to };
                    // Older engines tracked the branch but did not declare a merge action.
                    let matched = match &rec.hint.action {
                        Some(StandingAction::MergeAfter { target, .. }) => target == to,
                        None | Some(StandingAction::Unknown) => rec.thing.target.is_empty() || rec.thing.target == *to,
                        _ => false,
                    };
                    if matched {
                        self.merged_by_hand(item, &rec, format!("Merged by hand: {what} is in {to}."));
                        continue;
                    }
                    let place = if to.is_empty() { String::new() } else { format!(" to {}", super::cut(to, 80)) };
                    let wants = rec.hint.action.as_ref().map(|a| format!(" It wants to {}.", super::cut(&a.words(), 150))).unwrap_or_default();
                    (format!("merged{place}"), "is merged", format!("Somebody merged {what} by hand{place}.{wants} Is the step done?"), vec!["Put aside".into(), IS_DONE.into(), "Go on with it".into(), "Cancel it".into()])
                }
                PullIs::Closed => ("closed".to_owned(), "was closed", format!("{what}: was closed by hand, without a merge. End the step, or build it again? An earlier yes does not count any more."), vec!["Put aside".into(), BUILD_AGAIN.into(), "End it".into()]),
            };
            let start = rec.asked.as_ref().filter(|key| self.s.asked.get(*key).is_some_and(|asked| asked.why == AskWhy::Start));
            if rec.hand_told == told || rec.aside.is_some() || rec.asked.is_some() && start.is_none() {
                continue;
            }
            if let Some(key) = start {
                self.take_question_back(key.clone(), &format!("the pull request {title}"));
            }
            if let Some(rec) = self.s.items.get_mut(&item.id) {
                (rec.yes, rec.logged, rec.asked, rec.hand_told) = (None, None, None, told);
            }
            self.ask_item(AskWhy::Blocked, &item.id, NewAsk { kind: AskKind::Decide, title: format!("{}: its pull request {title}", super::cut(&item.title, 80)), reason, choices, no_answer: "It waits.".into(), undo: true, todo: item.id.clone(), ..NewAsk::default() });
        }
        if unread == 0 {
            self.s.forge_since = None;
            return;
        }
        let (since, wall) = *self.s.forge_since.get_or_insert((self.now, self.c.wall_ms));
        if self.now.saturating_sub(since) >= LATE_CHECK_MS {
            let at = super::when::slot(i64::from(self.c.offset_min) + (wall / super::MIN) as i64).replace('T', " ");
            self.alert("forge", super::spec::AlertKind::Wrong, format!("GitHub cannot be read since {at}: {unread} steps that merge or publish wait for it"));
        }
    }

    /// Work that waits only for other waiting work: nobody would hear of it,
    /// and nothing ends it. It is told one time, with the names.
    pub fn standstill(&mut self, waits: &[(String, Waits)]) {
        if self.halted().is_some() {
            return;
        }
        let still = stands_still(&self.f.items, &self.s.items, waits);
        self.s.still.retain(|id, _| still.contains_key(id));
        for id in still.keys() {
            self.s.still.entry(id.clone()).or_insert((self.now, String::new()));
        }
        let told: BTreeSet<String> = self.s.still.values().map(|(_, fold)| fold.clone()).filter(|fold| !fold.is_empty()).collect();
        for fold in told {
            self.told(&fold);
        }
        let new: Vec<String> = self.s.still.iter().filter(|(_, (since, fold))| fold.is_empty() && self.now.saturating_sub(*since) >= STILL_MS).map(|(id, _)| id.clone()).collect();
        let Some(first) = new.first() else { return };
        let fold = format!("still:{first}:{}", self.s.seq);
        // The steps first: a request only waits for them.
        let mut lines: Vec<&WorkItem> = new.iter().filter_map(|id| self.item(id)).collect();
        lines.sort_by_key(|item| item.level != Level::Step);
        let names = lines.iter().take(4).map(|item| format!("{} \"{}\" waits for {}", item.id, super::cut(&item.title, 40), super::cut(&still[&item.id], 60))).collect::<Vec<_>>().join("; ");
        let more = if lines.len() > 4 { format!("; and {} more", lines.len() - 4) } else { String::new() };
        // What they wait for in the end, when that is a pull request.
        let ends: BTreeSet<&str> = new.iter().flat_map(|id| still[id].split(", ")).collect();
        let pull = ends.iter().filter_map(|id| self.item(id)).find(|item| item.in_review && item.review == ReviewBy::Merge);
        let pull = pull.map(|item| format!(". No step can merge the pull request of {}{}", item.id, item.pulls.first().map(|p| format!(" ({})", super::cut(p, 60))).unwrap_or_default())).unwrap_or_default();
        self.alert(&fold, super::spec::AlertKind::Wrong, format!("Work stands still, and nothing here ends that: {names}{more}{pull}"));
        for id in new {
            self.s.still.insert(id, (self.now, fold.clone()));
        }
    }

    /// The check passed while its question is open: the standing approval
    /// decides, and the question goes. An answer that came first counts.
    pub fn checks_passed(&mut self) {
        let (facts, standing) = (self.f, self.standing());
        for item in &facts.items {
            let Some(rec) = self.s.items.get(&item.id) else { continue };
            let Some(key) = rec.asked.clone().filter(|key| self.s.asked.get(key).is_some_and(|asked| asked.why == AskWhy::Start)) else { continue };
            if !matches!(rec.hint.action, Some(StandingAction::MergeAfter { .. })) || facts.asks.keepers(&key).is_some_and(|ask| !super::asks::is_open(ask)) {
                continue;
            }
            let Some(by) = self.approval(item, rec, &standing, self.counted(rec, &standing)) else { continue };
            if self.asks_why(item, rec, Some(by), self.lost_run(item, rec).as_ref()).is_some() {
                continue;
            }
            self.take_question_back(key, "the check passed and the standing approval covered this step for a time");
            if let Some(rec) = self.s.items.get_mut(&item.id) {
                rec.check_since = None;
            }
        }
    }

    /// A step that acts outside, and that a lost run did already or can have
    /// done: whether that run still works, what is known of it, and whether it
    /// left a result.
    fn lost_run(&self, item: &WorkItem, rec: &ItemRec) -> Option<(bool, String, bool)> {
        let id = rec.ran.as_ref()?;
        let lost = self.f.lost_runs.get(id).cloned().unwrap_or_default();
        if !rec.ran_said.is_empty() {
            return Some((false, format!("this step already ran: the run {id} {}, and may already have acted. Look at what it did before you say yes", rec.ran_said), false));
        }
        if !is_act(&yes_for(&rec.hint, &item.text_hash)) && stakes(&[&rec.hint, &lost.hint], &Default::default(), None).is_empty() {
            return None;
        }
        if id == SOME_RUN {
            return Some((false, "an earlier run of it, or the list of what was started, is not known here any more, so nobody can say if this step ran already. Look before you say yes".into(), false));
        }
        let at = lost.last_ms.map(|ms| format!(" at {}", super::when::slot(i64::from(self.c.offset_min) + (ms / super::MIN) as i64).replace('T', " "))).unwrap_or_default();
        let whose = if lost.item.is_some() { "this step already ran" } else { "this step can have run already" };
        let end = match &lost.result {
            Some(said) => format!("the run {id} ended{at}: \"{}\"", super::cut(said, 150)),
            None => format!("the run {id} left no result that can be read, and was last seen{at}"),
        };
        Some((lost.open, format!("{whose}, and the state of the factory was lost: {end}. Look at what it did before you say yes"), lost.result.is_some()))
    }

    /// Starts a step, or first writes the use of its standing approval.
    /// `false`: that line comes first.
    fn start_item(&mut self, item: &WorkItem, rec: &ItemRec, with: Chosen, uses: Vec<String>, care: bool, standing: &[Standing]) -> bool {
        let checker = self.file().stage(&rec.stage).is_some_and(|s| s.checks.is_some());
        let (mut id, mut approval) = (None, None);
        // A revoked yes or a handover can leave no retry marker. A maker
        // entrusted with the action needs its own use at every stage.
        if !checker && !said_yes(item, rec) && hard_limit(&[&rec.hint], &Default::default(), None).is_some() {
            match &rec.logged {
                Some((_, _, key)) if self.s.waits_for(key) => return false,
                Some((by, ..)) if standing.iter().any(|s| s.id == *by && s.unsaid().is_some()) => return false,
                Some((by, run, _)) if self.f.standing.iter().any(|s| s.id == *by && s.active(self.c.wall_ms)) => (id, approval) = (Some(run.clone()), Some(by.clone())),
                old => {
                    if old.is_some()
                        && let Some(rec) = self.s.items.get_mut(&item.id)
                    {
                        // It ended in the meantime: the next look asks a person.
                        rec.logged = None;
                        return false;
                    }
                    let Some(by) = self.approval(item, rec, standing, None).map(|a| a.id.clone()) else { return false };
                    let run = format!("r{}", self.s.next_run);
                    let mut list = self.standing();
                    let Ok(line) = reserve(&mut list, &by, &item.id, &run, self.c.wall_ms) else { return false };
                    self.s.next_run += 1;
                    let key = format!("{run}:standing");
                    self.effect(&key, What::StandingLog(line));
                    if let Some(rec) = self.s.items.get_mut(&item.id) {
                        rec.logged = Some((by, run, key));
                    }
                    return false;
                }
            }
        }
        // The conversation goes on when the last run did not fail, with the
        // same agent.
        let goes_on = matches!(rec.last, Some(Again::Interrupted(_) | Again::Partial(_) | Again::CheckFailed(_) | Again::Flagged(_) | Again::Unclear(_)));
        let resume = rec.session.as_ref().filter(|(agent, _)| goes_on && !checker && !rec.crashed_resume && *agent == with.agent).map(|(_, id)| id.clone());
        let words_only = matches!(rec.last, Some(Again::Unclear(_)));
        if words_only && resume.is_none() {
            // Another worker would do the work again.
            self.no_words(&item.id);
            return false;
        }
        let limit_ms = if words_only { if with.limit_ms == 0 { WORDS_LIMIT_MS } else { with.limit_ms.min(WORDS_LIMIT_MS) } } else { with.limit_ms };
        let role = if checker { Role::Checker } else { Role::Maker };
        let mut again = rec.last.clone();
        if !checker
            && (!rec.ran_said.is_empty() || is_act(&yes_for(&rec.hint, &item.text_hash)))
            && let Some(rec) = self.s.items.get_mut(&item.id)
        {
            super::ends::tell_of_it(rec);
            again = rec.last.clone();
            // A local stage that never heard about the lost run cannot clear
            // the uncertainty for a later stage that acts outside.
            (rec.ran, rec.ran_said) = (None, String::new());
        }
        let yes = rec.yes.clone().filter(|_| said_yes(item, rec));
        let spends = match (&id, &yes) {
            (Some(run), _) => use_key(run),
            (_, Some(_)) if !checker => yes_key(&item.id, rec),
            _ => String::new(),
        };
        let used = yes.is_some().then(|| spends.clone()).filter(|key| !key.is_empty());
        let run = self.start(id, RunRec { item: Some(item.id.clone()), role, stage: rec.stage.clone(), agent: with.agent, program: with.program, model: with.model, effort: with.effort, folder: with.folder, limit_ms, uses, care, goal: item.class == ItemClass::Goal, finding: item.class == ItemClass::Finding, on: if spends.is_empty() { Default::default() } else { rec.thing.clone() }, standing: approval, yes, spends, resume, again, ..RunRec::default() });
        if let Some(rec) = self.s.items.get_mut(&item.id) {
            (rec.logged, rec.check_since) = (None, None);
            if let Some(key) = used {
                rec.yes_by = Some((key, run, rec.stage.clone()));
            }
        }
        true
    }

    /// Whoever sent a request hears once that a limit of use stops it.
    fn tell_senders(&mut self, waits: &[(String, Waits)]) {
        let file = self.file();
        let planner = file.planner_agent().and_then(|a| file.program_of(a)).unwrap_or_default().to_owned();
        for (id, wait) in waits {
            let Some(item) = self.item(id).filter(|i| i.owner) else { continue };
            let Some(rec) = self.s.items.get(id) else { continue };
            let program = match wait {
                Waits::Budget(..) => chosen(&rec.settings, &rec.stage, file, &self.modes()).map(|c| c.program).unwrap_or_default(),
                Waits::Planner(_) if item.level != Level::Step => planner.clone(),
                _ => continue,
            };
            let Some(budget) = self.s.budgets.get(&program) else { continue };
            let Some(until) = budget.hold.as_ref().and_then(|h| h.until_ms).filter(|u| *u > self.c.wall_ms) else { continue };
            let holds = budget.holds;
            // A step tells it for its request.
            let to = item.parent.clone().filter(|p| self.s.items.contains_key(p)).unwrap_or_else(|| id.clone());
            let Some(rec) = self.s.items.get_mut(&to) else { continue };
            if rec.sender_told.as_ref() == Some(&(program.clone(), holds)) {
                continue;
            }
            rec.sender_told = Some((program.clone(), holds));
            let minute = (self.c.offset_min as i64) + (until / super::MIN) as i64;
            let text = format!("This waits: {program} cannot work before {}. It goes on by itself then.", super::when::slot(minute).replace('T', " "));
            // The time is in the key: after a new record the text can be another.
            self.effect(&format!("tell:{to}:{program}:{holds}:{minute}"), What::TellSender { item: to, text });
        }
    }
}
