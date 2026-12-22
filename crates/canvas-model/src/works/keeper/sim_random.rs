//! The decision core in a world where everything goes wrong: random results,
//! crashes between the intent and the act, clock jumps, limits, people. After
//! each decision the rules that must always hold are checked, and at the end
//! the world gets quiet and everything of the owner must come to an end.
//!
//! The world has a seed, so a failure comes again. `KEEPER_SEEDS=1000` runs
//! more of them.

use std::collections::BTreeMap;

use crate::todos::Level;
use crate::works::{BudgetMode, ControlAct, Lane, LoopAct, LoopRun, QueueAct};

use super::budget::Fault;
use super::decide::{decide, waits};
use super::queue::{ItemClass, NeedState, Waits};
use super::repair::repair;
use super::sim::{Sim, good, push, sim};
use super::spec::GuardSpec;
use super::state::{Act, Action, Beat, Engine, KeeperState, Outcome, Role, RunFact, Stop, What};
use super::talk::{PlannedStep, Report, Word};
use super::{DAY, HOUR, MIN, SECOND};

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
    Live,
    Over,
}

struct World {
    s: Sim,
    dice: Dice,
    real: BTreeMap<String, Real>,
    /// Every effect that went out, by its key.
    sent: BTreeMap<String, What>,
    /// The class that an item had when its run started.
    class: BTreeMap<String, ItemClass>,
    crashed: bool,
    quiet: bool,
    items: u32,
    starts: u32,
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
    s.auto = false;
    World { s, dice, real: BTreeMap::new(), sent: BTreeMap::new(), class: BTreeMap::new(), crashed: false, quiet: false, items: 0, starts: 0 }
}

impl World {
    fn new_item(&mut self) {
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
        if action == 0 {
            self.s.state.items.entry(id).or_default().hint.action = Some(push("origin", if lane < 6 { "main" } else { "next" }));
        } else if class == ItemClass::Live {
            self.s.facts.live_request = Some(id);
        }
    }

    fn report(&mut self, role: Role, id: &str) -> Report {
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
                        steps.push(PlannedStep { title: format!("{item} part {n} {}", dice.below(1_000)), parent: item.into(), needs: if n > 0 && dice.chance(50) { vec![format!("#{}", steps.len())] } else { vec![] }, ..PlannedStep::default() });
                    }
                }
                Report { result: Word::Done, line, steps, ..Report::default() }
            }
            Role::Loop => {
                let steps = if self.quiet || dice.chance(60) { vec![] } else { vec![PlannedStep { title: format!("Found {}", dice.below(50)), ..PlannedStep::default() }] };
                Report { result: if dice.chance(50) { Word::Found } else { Word::Nothing }, line, steps, ..Report::default() }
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
            if real == Real::Coming {
                if self.quiet || self.dice.chance(70) {
                    self.real.insert(id.clone(), Real::Live);
                    self.s.facts.runs.insert(id, RunFact::Live(Beat::default()));
                } else if self.dice.chance(10) {
                    // It never comes.
                    self.real.remove(&id);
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
        self.s.facts.acts.clear();
        if self.s.facts.items.len() < 25 && self.dice.chance(12) {
            self.new_item();
        }
        let ids: Vec<String> = self.s.facts.items.iter().map(|i| i.id.clone()).collect();
        let some = self.dice.pick(&ids).cloned().unwrap_or_default();
        let until = self.s.clock.wall_ms + self.dice.below(3 * HOUR);
        match self.dice.below(160) {
            0 => self.s.facts.items.retain(|i| i.id != some),
            1 if !some.is_empty() => self.s.item(&some).text_hash += "x",
            2 if !some.is_empty() => {
                let item = self.s.item(&some);
                (item.in_review, item.not_right) = (false, item.in_review);
            }
            3 => self.s.queue_act(&some, QueueAct::Hold { why: "wait".into(), until_ms: Some(until) }),
            4 => self.s.queue_act(&some, QueueAct::Aside { why: String::new() }),
            5 => self.s.queue_act(&some, QueueAct::Release),
            6 => self.s.queue_act(&some, QueueAct::First),
            7 => self.s.queue_act(&some, QueueAct::Exempt { on: true }),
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
            37 => self.s.act(Act::Verdict { item: some, good: self.dice.chance(50), comment: "hm".into() }),
            38..42 => {
                let value = self.dice.below(40) as f64;
                self.s.facts.guards.insert("disk".into(), Some(value).filter(|v| *v > 2.0));
            }
            42..46 => self.s.facts.resources.entry("phone".into()).or_default().outside = self.dice.chance(40).then(|| "paint-app".into()),
            46..49 => self.s.facts.resources.entry("screen".into()).or_default().ready = Some(self.dice.chance(60)),
            _ => {}
        }
        if self.dice.chance(15) {
            let open: Vec<(String, u64, usize)> = self.s.facts.asks.list.iter().filter(|a| super::asks::is_open(a)).map(|a| (a.id.clone(), a.rev, a.new.choices.len())).collect();
            if let Some((id, rev, choices)) = self.dice.pick(&open).cloned() {
                let choice = if self.dice.chance(85) { Some(self.dice.below(choices as u64) as u8) } else { None };
                self.s.facts.asks.answer(&id, rev, choice, "words", &crate::todos::Actor::human(), self.s.clock.wall_ms).unwrap();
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

    /// The quiet end: every person answers, every run ends well.
    fn calm(&mut self) {
        self.s.facts.acts.clear();
        self.s.facts.stop = Stop::No;
        self.s.facts.guards.insert("disk".into(), Some(100.0));
        for thing in ["screen", "phone"] {
            self.s.facts.resources.insert(thing.into(), super::resources::ResourceFact { outside: None, ready: Some(true) });
        }
        // The person accepts what is shown.
        self.s.facts.items.retain(|i| !i.in_review);
        if self.s.state.emergency {
            self.s.control(ControlAct::EndEmergency);
        } else if self.s.state.engine != Engine::Running {
            self.s.control(ControlAct::Resume);
        } else if let Some((id, _)) = self.s.state.items.iter().find(|(_, r)| r.aside.is_some() || r.hold.is_some()) {
            let id = id.clone();
            self.s.queue_act(&id, QueueAct::Release);
        } else if self.s.state.budgets.values().any(|b| b.over.is_some()) {
            self.s.control(ControlAct::Budget { agent: "claude".into(), mode: BudgetMode::Normal, until_ms: None, until_reset: false, cap: None });
        }
        let open: Vec<(String, u64)> = self.s.facts.asks.list.iter().filter(|a| super::asks::is_open(a)).map(|a| (a.id.clone(), a.rev)).collect();
        for (id, rev) in open {
            self.s.facts.asks.answer(&id, rev, Some(0), "", &crate::todos::Actor::human(), self.s.clock.wall_ms).unwrap();
        }
        self.s.move_clock(5 * SECOND);
        // Waits with a time end soon.
        self.s.clock.wall_ms += 5 * MIN;
    }

    fn tick(&mut self) {
        if self.quiet { self.calm() } else { self.others() }
        self.runners();
        let before = self.s.state.clone();
        self.recount();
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
        self.s.state = state;
        self.check(&before, &actions, repaired);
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
                    self.real.insert(id.clone(), Real::Coming);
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
                if self.quiet || self.dice.chance(85) {
                    self.s.apply(&effect.key, &effect.what);
                }
            }
        }
    }

    /// What must always hold.
    fn check(&mut self, before: &KeeperState, actions: &[Action], repaired: bool) {
        let (state, facts, file) = (&self.s.state, &self.s.facts, &self.s.facts.file);
        assert!(state.seq > before.seq);
        let active: Vec<(&String, &super::state::RunRec)> = state.runs.iter().filter(|(_, r)| r.active()).collect();
        let new: Vec<(&String, &super::state::RunRec)> = active.iter().copied().filter(|(id, _)| !before.runs.contains_key(*id)).collect();
        self.starts += new.len() as u32;
        for (id, run) in &new {
            if let Some(item) = run.item.as_ref().and_then(|i| facts.items.iter().find(|x| x.id == *i)) {
                self.class.insert((*id).clone(), item.class);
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
            assert!(all <= stage.limit + live.min(file.more.live.extra), "{} has {all} runs", stage.id);
            // Who starts when a goal waits leaves a place for it.
            let goal_waits = facts.items.iter().any(|i| i.class == ItemClass::Goal && i.level == Level::Step && state.items[&i.id].stage == stage.id && matches!(wait_of.get(i.id.as_str()), Some(Waits::StageFull | Waits::PlaceForGoals)));
            let goal_runs = here.iter().any(|(_, r)| r.goal);
            let taken = new.iter().any(|(id, r)| r.item.is_some() && r.stage == stage.id && !r.care && !matches!(class_of(id), ItemClass::Goal | ItemClass::Live));
            assert!(!(stage.limit > 1 && goal_waits && !goal_runs && taken && all >= stage.limit), "no place stays for goals at {}", stage.id);
        }
        assert!(active.iter().filter(|(_, r)| r.care).count() as u32 <= file.more.care_places);

        // Nothing starts when nothing may start; only the Planner reads the
        // person's requests in a pause.
        let hard = state.emergency || matches!(facts.stop, Stop::Now | Stop::Emergency) || matches!(state.engine, Engine::Stopped { .. } | Engine::HandedOver { .. });
        let soft = facts.stop == Stop::Pause || matches!(state.engine, Engine::Paused { .. });
        assert!(!hard || !actions.iter().any(|a| matches!(a, Action::Start(_))), "a start under a stop");
        if soft && !hard {
            for (id, run) in &new {
                let requests = run.whys.iter().all(|w| w.item().is_some_and(|i| facts.items.iter().any(|x| x.id == i && x.owner)));
                assert!(run.role == Role::Probe || (run.role == Role::Planner && requests), "{id} starts in a pause: {run:?}");
            }
        }
        // A program at its limit gets one small run, not work.
        for (id, run) in &new {
            let held = state.budgets.get(&run.program).is_some_and(|b| b.hold.is_some());
            assert!(!held || run.role == Role::Probe, "{id} starts while {} does not work", run.program);
        }
        // A line in the log before each use of a standing approval.
        for (id, run) in &new {
            if run.standing.is_some() {
                assert!(facts.standing.iter().any(|s| s.used.iter().any(|u| u.run == **id)), "{id} uses an approval without a line in the log");
            }
        }

        for (id, rec) in &state.items {
            assert!(rec.tries <= file.base.limits.tries, "{id} has {} tries", rec.tries);
        }
        // Every step that does not run has a reason that a person can read.
        for item in &facts.items {
            let wait = wait_of.get(item.id.as_str()).unwrap_or_else(|| panic!("{} has no reason", item.id));
            assert!(!wait.words().is_empty());
            let ready = **wait == Waits::Ready;
            let log = state.items[&item.id].logged.is_some() || state.items[&item.id].hint.action.is_some();
            assert!(!ready || repaired || log, "{} could run and does not: {:?}\nall: {list:?}\nnew: {new:?}", item.id, state.items[&item.id]);
        }
        // The same key is the same act.
        for action in actions {
            if let Action::Apply(effect) = action {
                let first = self.sent.entry(effect.key.clone()).or_insert_with(|| effect.what.clone());
                assert_eq!(*first, effect.what, "{} says two things", effect.key);
            }
        }
        assert!(state.outbox.len() < 200 && state.runs.len() <= 100 && state.asked.len() < 100);
    }

    /// Steps and requests of the owner that did not come to an end.
    fn open(&self) -> Vec<String> {
        let list = waits(&self.s.state, &self.s.facts, &self.s.clock);
        let wait = |id: &str| list.iter().find(|(i, _)| i == id).map(|(_, w)| format!("{w:?}")).unwrap_or_default();
        // Without a Planner nobody makes steps of a request, and it says so.
        let planner = self.s.facts.file.planner_agent().is_some();
        self.s.facts.items.iter().filter(|i| i.owner && !i.in_review && (planner || i.level == Level::Step)).map(|i| format!("{} ({:?}, {})", i.id, i.class, wait(&i.id))).collect()
    }
}

fn play(seed: u64, ticks: u32) -> (u32, u32) {
    let mut w = world(seed);
    for _ in 0..6 {
        w.new_item();
    }
    for _ in 0..ticks {
        w.tick();
    }
    w.quiet = true;
    let mut last = 0;
    for n in 0..4_000 {
        w.tick();
        last = n;
        if w.open().is_empty() {
            break;
        }
    }
    let open = w.open();
    // The reason can be with something that is not the owner's: show all.
    assert!(open.is_empty(), "these wait for ever (seed {seed}): {}\nall: {:?}\nthe Planner: {:?}\nbudgets: {:?}\nruns: {:?}", open.join(", "), waits(&w.s.state, &w.s.facts, &w.s.clock), w.s.state.planner, w.s.state.budgets, w.s.state.runs.iter().filter(|(_, r)| r.active()).collect::<Vec<_>>());

    (w.starts, last)
}

/// The worlds of one of four parts, so that they run beside each other.
fn worlds(part: u64) {
    let seeds: u64 = std::env::var("KEEPER_SEEDS").ok().and_then(|n| n.parse().ok()).unwrap_or(8).max(4);
    let (mut count, mut starts, mut longest, mut broken) = (0, 0, 0, Vec::new());
    for seed in (1..=seeds).filter(|s| s % 4 == part) {
        count += 1;
        match std::panic::catch_unwind(|| play(seed, 300)) {
            Ok((some, last)) => {
                starts += some;
                longest = longest.max(last);
            }
            Err(_) => broken.push(seed),
        }
    }
    println!("{count} worlds, {starts} runs, the longest end took {longest} decisions");
    assert!(broken.is_empty(), "the worlds with these seeds break a rule (see above): {broken:?}");
    assert!(starts > count * 10, "the worlds are alive: {starts} runs");
}

#[test]
fn the_rules_hold_when_everything_goes_wrong_1() {
    worlds(1);
}

#[test]
fn the_rules_hold_when_everything_goes_wrong_2() {
    worlds(2);
}

#[test]
fn the_rules_hold_when_everything_goes_wrong_3() {
    worlds(3);
}

#[test]
fn the_rules_hold_when_everything_goes_wrong_4() {
    worlds(0);
}
