//! A small world for the tests of the decision core: it keeps state, facts
//! and clock, and plays the runner, the todo book and the owner.

use std::collections::{BTreeMap, BTreeSet};

use crate::todos::{Actor, Level, TodoOp};
use crate::works::{AgentSpec, ControlAct, Lane, LoopAct, LoopKind, LoopRun, LoopSpec, NewAsk, Proof, QueueAct, StageSpec, VerdictKind};

use super::budget::{Fault, HoldWhy};
use super::decide::{decide, waits};
use super::lanes::LaneHint;
use super::planner::is_unit;
use super::queue::{ItemClass, NeedState, ReviewBy, WorkItem, order};
use super::spec::{EngineFile, GuardSpec, LoopMore, PoolSpec, ResourceSpec, StageMore, Watch};
use super::standing::{Standing, StandingAction, grant, propose};
use super::state::{Act, Action, Beat, Facts, KeeperState, LostRun, Outcome, PersonAct, Role, RunFact, RunRec, Stop, What, Why};
use super::talk::{PlannedStep, Report, Word};
use super::{Clock, MIN, SECOND};

/// 2027-01-15 08:00 UTC.
pub const NOW: u64 = 1_800_000_000_000;

pub struct Sim {
    pub state: KeeperState,
    pub facts: Facts,
    pub clock: Clock,
    /// Each effect once, in order.
    pub effects: Vec<(String, What)>,
    /// Effects are done at once (else by [`Sim::effect_done`]).
    pub auto: bool,
    pub killed: Vec<(String, Why)>,
    /// Runs that started and that no test asked for yet.
    pub new: Vec<String>,
    /// What the list of the starts keeps of those that act outside.
    pub started: BTreeMap<String, super::state::Back>,
    acts: u32,
    made: u32,
    /// The parent of each step that the book ever had.
    pub parents: BTreeMap<String, String>,
    /// Steps whose proof is a pull request: the book closes them only when it
    /// is merged ([`Sim::merged`]).
    pub by_pull: BTreeSet<String>,
    /// The book has what a loop finds already, and makes no todo of it.
    pub found_before: bool,
}

/// A run with its id.
pub struct Run {
    pub id: String,
    rec: RunRec,
}

impl std::ops::Deref for Run {
    type Target = RunRec;
    fn deref(&self) -> &RunRec {
        &self.rec
    }
}

/// The place of the answer that means this.
pub fn place(ask: &NewAsk, meaning: Option<u8>) -> Option<u8> {
    (0..ask.choices.len() as u8).find(|n| super::asks::meant(ask, Some(*n)) == meaning).or(meaning)
}

pub fn sim() -> Sim {
    let mut file = EngineFile::default();
    file.base.name = "Paint app".into();
    file.base.agents.insert("w".into(), AgentSpec { program: "claude".into(), ..AgentSpec::default() });
    file.more.planner.agent = Some("w".into());
    file.more.care_places = 1;
    let facts = Facts { file, approved: true, ..Facts::default() };
    let state = KeeperState { brief_day: "2027-01-15".into(), ..KeeperState::default() };
    Sim { state, facts, clock: Clock { wall_ms: NOW, mono_ms: 1_000, offset_min: 0 }, effects: Vec::new(), auto: true, killed: Vec::new(), new: Vec::new(), started: BTreeMap::new(), acts: 0, made: 0, parents: BTreeMap::new(), by_pull: BTreeSet::new(), found_before: false }
}

pub fn good() -> Report {
    Report { result: Word::Done, line: "ready".into(), verdict: Some(true), proof: vec![Proof { kind: "test".into(), target: "all tests".into(), ..Proof::default() }], hint: super::lanes::LaneHint { undo: Some(true), visible: Some(false), ..Default::default() }, ..Report::default() }
}

pub fn push(remote: &str, branch: &str) -> StandingAction {
    StandingAction::Push { remote: remote.into(), branch: branch.into() }
}

impl Sim {
    // ----- the file

    pub fn stage(mut self, id: &str, limit: u32) -> Self {
        self.facts.file.base.stages.push(StageSpec { id: id.into(), name: id.into(), agent: "w".into(), limit, ..StageSpec::default() });
        self
    }

    pub fn long_stage(self, id: &str, limit: u32) -> Self {
        let mut s = self.stage(id, limit);
        s.stage_more(id).long = true;
        s
    }

    pub fn check(self, id: &str, of: &str) -> Self {
        let mut s = self.stage(id, 1);
        if let Some(stage) = s.facts.file.base.stages.last_mut() {
            stage.checks = Some(of.into());
        }
        s
    }

    /// One limit for several stages.
    pub fn pool<const N: usize>(mut self, id: &str, limit: u32, stages: [&str; N]) -> Self {
        self.facts.file.more.pools.push(PoolSpec { id: id.into(), name: id.into(), limit, stages: stages.map(str::to_owned).to_vec() });
        self
    }

    pub fn stage_more(&mut self, id: &str) -> &mut StageMore {
        self.facts.file.more.stages.entry(id.into()).or_default()
    }

    pub fn resource(mut self, id: &str) -> Self {
        self.facts.file.more.resources.insert(id.into(), ResourceSpec { id: id.into(), name: id.into(), ..ResourceSpec::default() });
        self
    }

    pub fn no_planner(mut self) -> Self {
        self.facts.file.more.planner.agent = None;
        self
    }

    /// A loop that runs a program.
    pub fn add_loop(&mut self, id: &str, every_ms: Option<u64>) -> &mut LoopSpec {
        let list = &mut self.facts.file.base.loops;
        list.push(LoopSpec { id: id.into(), name: id.into(), kind: LoopKind::Watcher, why: "a test".into(), every_ms, run: LoopRun::Program(vec!["look".into()]), ..LoopSpec::default() });
        let at = list.len() - 1;
        &mut list[at]
    }

    pub fn loop_more(&mut self, id: &str) -> &mut LoopMore {
        self.facts.file.more.loops.entry(id.into()).or_default()
    }

    /// A guard that is below its floor now, with an urgent loop that repairs.
    pub fn guard_floor_urgent(&mut self, id: &str, repair: &str) {
        self.add_loop(repair, None).event = Some("never".into());
        self.facts.file.more.guards.push(GuardSpec { id: id.into(), watch: Watch::Memory, floor: 10.0, start: Some(repair.into()), urgent: true, ..GuardSpec::default() });
        self.facts.guards.insert(id.into(), Some(5.0));
    }

    // ----- the todo book

    pub fn add(&mut self, id: &str, class: ItemClass) -> &mut WorkItem {
        let created_ms = self.facts.items.len() as u64;
        let owner = matches!(class, ItemClass::Live | ItemClass::Request | ItemClass::RoundNote);
        self.facts.items.push(WorkItem { id: id.into(), title: id.into(), class, owner, wanted: owner, goal: (class == ItemClass::Goal).then(|| "AIM".into()), text_hash: format!("hash of {id}"), created_ms, ..WorkItem::default() });
        let at = self.facts.items.len() - 1;
        &mut self.facts.items[at]
    }

    fn with(mut self, id: &str, class: ItemClass) -> Self {
        self.add(id, class);
        self
    }

    pub fn step(self, id: &str) -> Self {
        self.with(id, ItemClass::Goal)
    }

    pub fn goal_step(self, id: &str) -> Self {
        self.with(id, ItemClass::Goal)
    }

    pub fn steps<const N: usize>(self, ids: [&str; N]) -> Self {
        ids.into_iter().fold(self, |s, id| s.step(id))
    }

    pub fn request(self, id: &str) -> Self {
        self.with(id, ItemClass::Request)
    }

    pub fn note(self, id: &str) -> Self {
        self.with(id, ItemClass::RoundNote)
    }

    pub fn finding(self, id: &str) -> Self {
        self.with(id, ItemClass::Finding)
    }

    pub fn live(self, id: &str) -> Self {
        let mut s = self.with(id, ItemClass::Live);
        s.facts.live_request = Some(id.into());
        s
    }

    /// The person asks for something and waits.
    pub fn live_request(&mut self, id: &str) {
        self.add(id, ItemClass::Live);
        self.facts.live_request = Some(id.into());
    }

    /// A goal or request itself, for the Planner.
    pub fn unit(&mut self, id: &str, level: Level) -> &mut WorkItem {
        let class = if level == Level::Goal { ItemClass::Goal } else { ItemClass::Request };
        let item = self.add(id, class);
        (item.level, item.owner, item.wanted, item.goal) = (level, true, true, None);
        item
    }

    /// Puts an item at a stage, as if the stages before it were done.
    pub fn at_stage(&mut self, id: &str, stage: &str) {
        self.state.items.entry(id.into()).or_default().stage = stage.into();
    }

    pub fn item(&mut self, id: &str) -> &mut WorkItem {
        self.facts.items.iter_mut().find(|i| i.id == id).unwrap()
    }

    pub fn has(&self, id: &str) -> bool {
        self.facts.items.iter().any(|i| i.id == id)
    }

    /// The forge merged the pull requests of these finished steps.
    pub fn merged(&mut self, ids: &[&str]) {
        self.facts.items.retain(|i| !(i.in_review && ids.contains(&i.id.as_str())));
    }

    /// The states of needs, and how many steps are open.
    fn book(&mut self) {
        let open: BTreeSet<String> = self.facts.items.iter().map(|i| i.id.clone()).collect();
        let parents: Vec<String> = self.facts.items.iter().filter(|i| !i.in_review).filter_map(|i| i.parent.clone()).collect();
        self.parents.extend(self.facts.items.iter().filter_map(|i| Some((i.id.clone(), i.parent.clone()?))));
        for item in &mut self.facts.items {
            item.closed_steps = self.parents.iter().filter(|(id, parent)| **parent == item.id && !open.contains(*id)).count() as u32;
            item.open_steps = parents.iter().filter(|p| **p == item.id).count() as u32;
            for (need, state) in &mut item.needs {
                if *state == NeedState::Open && !open.contains(need) {
                    *state = NeedState::Done;
                }
            }
        }
    }

    // ----- the owner

    pub fn act(&mut self, act: Act) {
        self.acts += 1;
        self.facts.acts = vec![PersonAct { id: format!("act{}", self.acts), by: Actor::human(), act }];
    }

    pub fn control(&mut self, act: ControlAct) {
        self.act(Act::Control(act));
    }

    pub fn loop_act(&mut self, id: &str, act: LoopAct) {
        self.act(Act::Loop { id: id.into(), act });
    }

    pub fn queue_act(&mut self, item: &str, act: QueueAct) {
        self.act(Act::Queue { item: item.into(), act });
    }

    /// Titles of the open asks.
    pub fn asks(&self) -> Vec<String> {
        self.facts.asks.list.iter().filter(|a| super::asks::is_open(a)).map(|a| a.new.title.clone()).collect()
    }

    /// Answers the oldest open ask.
    /// `choice`: what it means ([`super::asks::meant`]).
    pub fn answer(&mut self, choice: Option<u8>, text: &str) {
        let ask = self.facts.asks.list.iter().find(|a| super::asks::is_open(a)).unwrap();
        let (id, rev, choice) = (ask.id.clone(), ask.rev, place(&ask.new, choice));
        self.facts.asks.answer(&id, rev, choice, text, &Actor::human(), self.clock.wall_ms).unwrap();
        self.tick();
    }

    pub fn approve(mut self, action: StandingAction) -> Self {
        let id = propose(&mut self.facts.standing, action, vec![], "it is routine", &Actor::bot("keeper")).unwrap();
        grant(&mut self.facts.standing, &id, 1, NOW + super::DAY, &Actor::human(), NOW).unwrap();
        self.auto = false;
        self
    }

    // ----- time

    /// One decision; the world does its actions.
    pub fn tick(&mut self) -> Vec<Action> {
        self.move_clock(SECOND);
        self.decide()
    }

    pub fn move_clock(&mut self, ms: u64) {
        self.clock.wall_ms += ms;
        self.clock.mono_ms += ms;
    }

    pub fn decide(&mut self) -> Vec<Action> {
        self.book();
        let (state, actions) = decide(&self.state, &self.facts, &self.clock);
        self.state = state;
        for action in &actions {
            self.play_action(action);
        }
        self.facts.events.clear();
        actions
    }

    pub fn play_action(&mut self, action: &Action) {
        match action {
            Action::Start(id) => {
                let run = &self.state.runs[id];
                if !run.spends.is_empty() {
                    let item = self.state.items[run.item.as_ref().unwrap()].clone();
                    self.started.insert(id.clone(), super::state::Back { run: run.clone(), item });
                }
                if !run.spends.is_empty() {
                    let old = self.facts.spent.insert(run.spends.clone(), id.clone());
                    assert!(old.as_ref().is_none_or(|old| old == id), "{id} and {old:?} start with one yes: {run:?}");
                }
                if !self.facts.runs.contains_key(id) {
                    self.new.push(id.clone());
                    self.facts.runs.insert(id.clone(), RunFact::Live(Beat::default()));
                }
            }
            Action::Kill(id, why) => {
                self.killed.push((id.clone(), *why));
                self.facts.runs.insert(id.clone(), RunFact::Dead);
            }
            Action::Apply(effect) => {
                if !self.effects.iter().any(|(key, _)| *key == effect.key) {
                    self.effects.push((effect.key.clone(), effect.what.clone()));
                }
                if self.auto && !self.facts.done.contains(&effect.key) {
                    self.apply(&effect.key.clone(), &effect.what.clone());
                }
            }
        }
    }

    /// Does everything that is in the outbox.
    pub fn effect_done(&mut self) {
        for effect in self.state.outbox.clone() {
            self.apply(&effect.key, &effect.what);
        }
    }

    pub fn apply(&mut self, key: &str, what: &What) {
        if self.facts.done.contains(key) {
            return;
        }
        // The book refuses the whole change for one proof that it cannot take.
        if let What::Todo(ops) = what {
            let proofs = ops.iter().flat_map(|op| match op {
                TodoOp::Done { proof, .. } | TodoOp::Submit { proof, .. } => proof.as_slice(),
                _ => &[],
            });
            if let Some(why) = proofs.filter_map(|proof| crate::todos::check_proof(proof.clone(), &Default::default(), 0).err()).next() {
                self.facts.refused.insert(key.to_owned(), why);
                return;
            }
        }
        self.facts.done.insert(key.to_owned());
        let now = self.clock.wall_ms;
        match what {
            What::Todo(ops) => {
                for op in ops {
                    match op {
                        TodoOp::Done { id, .. } if self.by_pull.contains(id) && self.has(id) && !key.starts_with("accepted:") => {
                            let item = self.item(id);
                            (item.in_review, item.not_right, item.review, item.pulls) = (true, false, ReviewBy::Merge, vec![format!("octo/paint#{id}")]);
                        }
                        TodoOp::Done { id, .. } | TodoOp::Cancel { id, .. } => self.facts.items.retain(|i| i.id != *id),
                        TodoOp::Submit { id, .. } if self.has(id) => (self.item(id).in_review, self.item(id).not_right) = (true, false),
                        _ => {}
                    }
                }
            }
            What::Ask(new) => {
                self.facts.asks.add(new.clone(), &Actor::bot("factory"), &self.clock).unwrap();
            }
            What::AnswerBack { question, text } => {
                self.facts.asks.answer_back(question, text, now);
            }
            What::Unclear { question, text } => self.facts.asks.unclear(question, text, &self.clock.clone()).unwrap(),
            What::Withdraw(key) => {
                if let Some(id) = self.facts.asks.keepers(key).map(|a| a.id.clone()) {
                    let _ = self.facts.asks.withdraw(&id, &Actor::bot("factory"));
                }
            }
            What::Taken(taken) => {
                self.facts.asks.apply(taken, now);
            }
            What::Steps { propose, by, .. } if self.found_before && (*propose || !matches!(by.as_str(), "planner" | "keeper")) => {}
            What::Steps { steps, propose: true, .. } => self.facts.proposed.extend((1..=steps.len()).map(|n| format!("{key}#{n}"))),
            What::Steps { steps, propose, .. } if !propose => {
                let first = self.made;
                for (n, step) in steps.iter().enumerate() {
                    self.made += 1;
                    let id = format!("P{}", self.made);
                    let parent = self.facts.items.iter().find(|i| i.id == step.parent).cloned();
                    let class = parent.as_ref().map_or(ItemClass::Finding, |p| p.class);
                    let needs = step.needs.iter().map(|need| (need.strip_prefix('#').and_then(|n| n.parse::<u32>().ok()).map_or_else(|| need.clone(), |n| format!("P{}", first + n)), NeedState::Open)).collect();
                    let item = self.add(&id, class);
                    (item.title, item.parent, item.made_by, item.needs) = (step.title.clone(), Some(step.parent.clone()).filter(|p| !p.is_empty()), format!("{key}#{}", n + 1), needs);
                    item.goal = parent.as_ref().and_then(|p| if p.level == Level::Goal { Some(p.id.clone()) } else { p.goal.clone() });
                    (item.owner, item.kind) = (parent.as_ref().is_some_and(|p| p.owner && p.class != ItemClass::Goal), step.kind.clone());
                    item.wanted = item.owner && parent.as_ref().is_some_and(|p| p.wanted);
                }
            }
            What::StandingLog(line) => {
                assert!(line.outcome.is_none() || self.facts.standing.iter().any(|s| s.used.iter().any(|u| u.run == line.run)));
                super::standing::log(&mut self.facts.standing, line);
            }
            What::Propose { action, why, by } => drop(propose(&mut self.facts.standing, action.clone(), vec![], why, &Actor::agent(by, ""))),
            What::StandingEnd { id, why } => super::standing::end(&mut self.facts.standing, id, why, now).unwrap(),
            _ => {}
        }
        self.book();
    }

    /// Many decisions, as the engine makes them: no more than 5 s apart.
    pub fn wait(&mut self, ms: u64) {
        for _ in 0..ms / (5 * SECOND) {
            self.move_clock(5 * SECOND);
            self.decide();
        }
    }

    /// The same, and all runs work.
    pub fn busy(&mut self, ms: u64) {
        for _ in 0..ms / MIN {
            self.beat(1, 0);
            self.wait(MIN);
        }
    }

    pub fn beat(&mut self, bytes: u64, cpu_ms: u64) {
        self.helpers(bytes, cpu_ms, 0);
    }

    pub fn helpers(&mut self, bytes: u64, cpu_ms: u64, helpers: u64) {
        for fact in self.facts.runs.values_mut() {
            if let RunFact::Live(beat) = fact {
                *beat = Beat { bytes: beat.bytes + bytes, cpu_ms: beat.cpu_ms + cpu_ms, helpers: beat.helpers + helpers, ..beat.clone() };
            }
        }
    }

    /// All runs did the same `more` times more; 0 with no line: something else.
    pub fn repeat(&mut self, more: u32, line: &str) {
        for fact in self.facts.runs.values_mut() {
            if let RunFact::Live(beat) = fact {
                (beat.repeats, beat.same) = (if line.is_empty() { 0 } else { beat.repeats + more }, line.to_owned());
            }
        }
    }

    /// The computer slept: one decision after a long time.
    pub fn sleep(&mut self, ms: u64) {
        self.move_clock(ms);
        self.decide();
    }

    /// Somebody or the network sets the clock.
    pub fn set_wall(&mut self, by: i64) {
        self.clock.wall_ms = self.clock.wall_ms.saturating_add_signed(by);
        self.decide();
    }

    /// The last state is lost: the disk has this older one. What the engine
    /// tells of the runs that it does not know ([`Facts::lost_runs`]).
    /// `certain`: the files of the lost runs are whole.
    pub fn lose_all_but_files(&mut self, older: KeeperState) {
        let known: BTreeSet<String> = self.facts.lost_runs.keys().cloned().collect();
        self.lose(older);
        for (id, lost) in self.facts.lost_runs.iter_mut().filter(|(id, _)| !known.contains(*id)) {
            if matches!(self.facts.runs.get(id), Some(RunFact::Live(_) | RunFact::Result(_, Some(_), _))) {
                lost.back = self.started.get(id).cloned();
            }
        }
    }

    pub fn lose(&mut self, older: KeeperState) {
        for (id, run) in self.state.runs.iter().filter(|(id, r)| r.role == Role::Maker && older.may_have_lost(id, older.next_run)) {
            let (open, result, hint) = match self.facts.runs.get(id) {
                None | Some(RunFact::Void) => continue,
                Some(RunFact::Result(_, Some(report), _)) => (false, Some(report.line.clone()), report.hint.clone()),
                Some(RunFact::Result(..) | RunFact::Dead) => (false, None, LaneHint::default()),
                Some(_) => (true, None, LaneHint::default()),
            };
            self.facts.lost_runs.insert(id.clone(), LostRun { item: run.item.clone(), open, last_ms: Some(self.clock.wall_ms), result, hint, back: None });
        }
        self.state = older;
    }

    /// A new service with the state from the disk.
    pub fn restart(&mut self) {
        let text = serde_json::to_string(&self.state).unwrap();
        self.state = serde_json::from_str(&text).unwrap();
        self.clock.mono_ms = 10;
        let (state, actions) = super::repair::repair(&self.state, &self.facts, &self.clock);
        self.state = state;
        for action in &actions {
            self.play_action(action);
        }
        self.tick();
    }

    // ----- runs

    pub fn active(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.state.runs.iter().filter(|(_, r)| r.active()).map(|(id, _)| id.clone()).collect();
        ids.sort_by_key(|id| KeeperState::run_number(id));
        ids
    }

    fn name(&self, id: &str) -> String {
        let run = &self.state.runs[id];
        run.item.clone().or(run.loop_id.clone()).unwrap_or_else(|| format!("{:?}", run.role))
    }

    /// The newest run; when there is none, the one that starts now.
    pub fn start(&mut self) -> Run {
        if self.active().is_empty() {
            self.tick();
        }
        self.new.clear();
        let id = self.active().pop().expect("something starts");
        Run { rec: self.state.runs[&id].clone(), id }
    }

    pub fn start_with_session(&mut self, session: &str) {
        let run = self.start();
        self.facts.sessions.insert(run.id, session.into());
        self.tick();
    }

    /// What started since the last question: items, loops, or the role.
    pub fn started(&mut self) -> Vec<String> {
        self.tick();
        std::mem::take(&mut self.new).iter().map(|id| self.name(id)).collect()
    }

    pub fn started_at(&mut self, stage: &str) -> Vec<String> {
        self.tick();
        self.active().iter().filter(|id| self.state.runs[*id].stage == stage).map(|id| self.name(id)).collect()
    }

    pub fn started_role(&mut self) -> Role {
        self.start().role
    }

    pub fn end(&mut self, id: &str, outcome: Outcome, report: Option<Report>) {
        self.facts.runs.insert(id.to_owned(), RunFact::Result(outcome, report, vec![]));
    }

    /// The newest run ends so.
    pub fn play(&mut self, outcome: Outcome) {
        let run = self.start();
        let report = (outcome == Outcome::Good).then(good);
        self.end(&run.id, outcome, report);
        self.tick();
    }

    pub fn play_after(&mut self, ms: u64, outcome: Outcome) {
        self.start();
        self.wait(ms);
        self.play(outcome);
    }

    pub fn play_report(&mut self, report: Report) {
        let run = self.start();
        self.end(&run.id, Outcome::Good, Some(report));
        self.tick();
    }

    /// All runs of this moment end together.
    pub fn play_each(&mut self, outcome: Outcome) {
        self.start();
        for id in self.active() {
            self.end(&id, outcome.clone(), None);
        }
        self.tick();
    }

    /// Everything ends well, one after the other; the order of the starts.
    pub fn play_all(&mut self) -> Vec<String> {
        let mut order = Vec::new();
        for _ in 0..100 {
            self.tick();
            let Some(id) = self.active().first().cloned() else { break };
            order.push(self.name(&id));
            self.end(&id, Outcome::Good, Some(good()));
            self.new.clear();
        }
        order
    }

    /// The Planner made these steps.
    pub fn plan(&mut self, steps: &[(&str, &str)]) {
        let id = self.active().into_iter().find(|id| self.state.runs[id].role == Role::Planner).expect("the Planner runs");
        let steps = steps.iter().map(|(title, parent)| PlannedStep { title: (*title).into(), parent: (*parent).into(), ..PlannedStep::default() }).collect();
        self.end(&id, Outcome::Good, Some(Report { result: Word::Done, steps, ..Report::default() }));
        self.tick();
    }

    /// When a program is on hold: its probe comes, and it works.
    pub fn probe_works(&mut self) {
        for _ in 0..200 {
            if self.state.budgets.values().all(|b| b.hold.is_none()) {
                return;
            }
            if let Some(id) = self.active().into_iter().find(|id| self.state.runs[id].role == Role::Probe) {
                self.end(&id, Outcome::Good, None);
                self.tick();
            } else {
                self.busy(5 * MIN);
            }
        }
        panic!("no probe came");
    }

    // ----- what happened

    pub fn kills(&self) -> Vec<(String, Why)> {
        let mut list = self.killed.clone();
        list.dedup();
        list
    }

    /// Texts of all alerts so far.
    pub fn alerts(&self) -> Vec<String> {
        self.effects.iter().filter_map(|(_, w)| if let What::Alert { text, .. } = w { Some(text.clone()) } else { None }).collect()
    }

    pub fn effects_with(&self, start: &str) -> Vec<&(String, What)> {
        self.effects.iter().filter(|(key, _)| key.starts_with(start)).collect()
    }

    pub fn tick_kinds(&mut self) -> Vec<String> {
        let kind = |a: &Action| match a {
            Action::Apply(e) => format!("{:?}", e.what).split(['(', ' ']).next().unwrap_or_default().to_owned(),
            Action::Start(_) => "Start".into(),
            Action::Kill(..) => "Kill".into(),
        };
        self.tick().iter().map(kind).collect()
    }

    pub fn standing_ended(&self) -> bool {
        self.effects.iter().any(|(_, w)| matches!(w, What::StandingEnd { .. }))
    }

    /// Why an item waits, for people.
    pub fn waits(&self, id: &str) -> String {
        waits(&self.state, &self.facts, &self.clock).into_iter().find(|(i, _)| i == id).map(|(_, w)| w.words()).unwrap_or_default()
    }

    pub fn order(mut self) -> Vec<String> {
        self.tick();
        order(&self.facts.items, &self.state.items, self.state.live.is_some()).into_iter().map(|n| self.facts.items[n].id.clone()).collect()
    }
}

#[test]
fn the_world_of_the_tests_works() {
    let mut s = sim().stage("build", 1).step("A");
    assert_eq!(s.play_all(), ["A"]);
    assert!(s.item("A").in_review && s.item("A").level == Level::Step && !is_unit(s.item("A")));
    let _ = (Lane::Do, VerdictKind::Good, HoldWhy::Limit, Fault::Login, Stop::No, Standing::default());
}
