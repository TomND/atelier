//! The engine of one factory: facts in, a decision, the state on the disk,
//! and only then the actions. What an action did is a fact of the next tick.
//!
//! The order is the promise: a crash at any point leaves a state that knows
//! of each run that can live, and each action can be done again.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use canvas_model::works::keeper::Clock;
use canvas_model::works::keeper::decide::decide;
use canvas_model::works::keeper::record::{self, Handover};
use canvas_model::works::keeper::repair::repair;
use canvas_model::works::keeper::spec::{AlertKind, StartLimits};
use canvas_model::works::keeper::state::{Act, Action, Back, Effect, Engine as Course, Facts, KeeperState, PersonAct, Phase, Role, LostRun, RunFact, RunRec, STATE_VERSION, Stop, What, Why};
use canvas_model::todos::Actor;
use canvas_model::works::{ControlAct, QueueAct};
use serde::{Deserialize, Serialize};

use super::fault;
use super::record::{Decided, subject};
use super::spawn;
use super::store::{Loaded, Stamped, StateStore, WriteError};
use super::world::is_person;

/// A state in which only the time moved is written this often.
const SAVE_MS: u64 = 30_000;
/// How often [`Factory::stop_now`] looks whether the runs have ended.
const ENDS: u32 = 100;
/// How often the folders of runs that the state does not know are looked for.
const OTHERS_MS: u64 = 60_000;

impl Stamped for KeeperState {
    fn seq(&self) -> u64 {
        self.seq
    }
    fn owner(&self) -> &str {
        &self.owner
    }
}

/// What came of an effect.
#[derive(Clone, Debug, PartialEq)]
pub enum Applied {
    Done,
    /// It is tried again with the same key.
    Later(String),
    /// The same, and nothing is wrong.
    Waits,
    /// It can never be done.
    Refused(String),
}

/// Why a run has no folder.
#[derive(Clone, Debug, PartialEq)]
pub enum NotMade {
    /// With what is approved now, this run can never start.
    Never(String),
    /// The core asks again.
    Later(String),
    /// At one of the next ticks, and nothing is wrong.
    Soon,
}

/// What the engine does in the world. `dir` is the folder of a run.
pub trait Hands {
    /// Makes the folder and returns the fingerprint of the approved order for an outside action.
    fn prepare(&self, dir: &Path, id: &str, state: &KeeperState, facts: &Facts) -> Result<Option<[u8; 32]>, NotMade>;
    fn start(&self, dir: &Path) -> io::Result<()>;
    /// How an active run is. A result can wait for more than the run itself.
    fn look(&self, dir: &Path) -> RunFact;
    /// Only whether something of a run lives: for a stop, and for a run that
    /// the state has as ended or does not know.
    fn lives(&self, dir: &Path) -> RunFact;
    fn void(&self, dir: &Path) -> RunFact;
    /// The runner of a void run said itself that it did not start.
    fn never_began(&self, dir: &Path) -> bool;
    /// Returns at once; [`Hands::look`] says when the run has ended.
    fn kill(&self, dir: &Path);
    fn save(&self, state: &KeeperState) -> Result<(), WriteError>;
    /// Both copies of the state that are on the disk now, the last one last.
    /// `None`: one is not there, or cannot be read.
    fn saved(&self) -> Option<[KeeperState; 2]>;
    fn apply(&self, effect: &Effect) -> Applied;
    /// The folders of all runs of the factory.
    fn all(&self) -> io::Result<Vec<PathBuf>>;
    /// What the run of a folder is for, as the folder says it.
    fn whose(&self, dir: &Path) -> Option<Whose>;
    /// When something was last known of a run.
    fn last_ms(&self, _dir: &Path) -> Option<u64> {
        None
    }
    /// The starts of the last hours, also of the time before a restart.
    fn starts(&self) -> Result<Starts, String>;
    fn keep_starts(&self, starts: &Starts) -> Result<(), String>;
    /// The list of the starts was damaged when it was opened, and is the one
    /// before the last.
    fn starts_older(&self) -> bool {
        false
    }
    /// Each decision, for the record.
    fn record(&self, _tick: &Decided) -> Result<(), String> {
        Ok(())
    }
    /// Counts a start of an agent for all factories of the data home.
    fn home_add(&self, _run: &str, _now_ms: u64) -> Result<(), String> {
        Ok(())
    }
    /// Why no factory of the data home starts an agent.
    fn home_held(&self) -> Result<Option<String>, String> {
        Ok(None)
    }
    fn home_release(&self) -> Result<(), String> {
        Ok(())
    }
    /// Keeps a stop beside the state, on any disk that works, or ends it.
    fn keep_stop(&self, on: bool) -> Result<(), String>;
    /// Whether a stop is kept, or nobody can say it.
    fn kept_stop(&self) -> bool;
    /// The processes of a run that live, for a person.
    fn living(&self, dir: &Path) -> Vec<String>;
    /// A moment, while a run ends.
    fn pause(&self) {}
}

pub struct Whose {
    pub role: Role,
    pub item: Option<String>,
    pub stage: String,
    /// [`RunRec::spends`].
    pub spends: String,
}

/// More starts of one step, loop or planner than this in [`QUICK_MS`] are a
/// fault, whatever the reason is: then nothing of it starts until a person
/// says so. A loop of a program can come each minute.
const QUICK: usize = 10;
const QUICK_LOOP: usize = 15;
const QUICK_MS: u64 = 10 * 60_000;
/// And of one step in [`SLOW_MS`].
const SLOW: usize = 30;
const SLOW_MS: u64 = 6 * 60 * 60_000;
/// And of a loop that starts an agent: one each 5 minutes is less.
const SLOW_LOOP: usize = 80;
const HOUR_MS: u64 = 60 * 60_000;
/// A disk that is busy for a moment is nothing for a person: an effect that
/// waits is told from this try on.
const TELL_LATE: u32 = 3;
const DAY_MS: u64 = 24 * HOUR_MS;
/// The key of the hold of all starts with an agent.
const ALL: &str = "all";


/// The starts that really happened, by what they were for. The core does not
/// know it: this limit holds when the core or a fact is wrong.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Starts {
    /// Subject → its runs and when they started.
    list: BTreeMap<String, Vec<(String, u64)>>,
    /// Subject → why nothing of it starts.
    held: BTreeMap<String, String>,
    /// Each start of an agent in the last day.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    agents: Vec<(String, u64)>,
    /// What a start used up (`RunRec::spends`) → by whom. It is on the disk
    /// before the program starts, and nothing starts with it again.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    spent: BTreeMap<String, Spent>,
    /// Grows with each entry of `spent`; the state knows the newest one that it
    /// saw. 0: a list that nobody has written.
    seq: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Spent {
    run: String,
    item: String,
    at_ms: u64,
    /// The run and its step when it started, for a state that lost them.
    back: Option<Back>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    order: Option<[u8; 32]>,
}

/// What a saved state can still use of the list: its runs, and `<step>|<key of
/// a question>` for each yes that it has or waits for.
#[derive(Default)]
struct Uses {
    runs: BTreeSet<String>,
    asks: BTreeSet<String>,
}

impl Uses {
    fn of(state: &KeeperState) -> Uses {
        let recs = || state.items.iter();
        let logged = recs().filter_map(|(_, rec)| rec.logged.as_ref().map(|(_, run, _)| run));
        let yes = recs().filter(|(_, rec)| !rec.yes_id.is_empty()).map(|(id, rec)| format!("{id}|{}", rec.yes_id.rsplit_once('@').map_or("", |(key, _)| key)));
        Uses { runs: state.runs.keys().chain(logged).chain(recs().filter_map(|(_, rec)| rec.ran.as_ref())).cloned().collect(), asks: yes.chain(state.asked.iter().map(|(key, asked)| format!("{}|{key}", asked.of))).collect() }
    }

    fn has(&self, what: &str, run: &str) -> bool {
        let of = what.split_once('|').and_then(|(item, rest)| Some(format!("{item}|{}", rest.rsplit_once('@')?.0)));
        self.runs.contains(run) || of.is_some_and(|of| self.asks.contains(&of))
    }
}

impl Starts {
    /// What a run was for (`step <id>`, ...).
    fn of(&self, run: &str) -> Option<&str> {
        self.list.iter().find(|(_, runs)| runs.iter().any(|(id, _)| id == run)).map(|(of, _)| of.as_str())
    }

    /// Counts the start of an agent, whatever it is for.
    pub fn add_agent(&mut self, who: &str, run: &str, now_ms: u64, caps: &StartLimits) -> Result<(), String> {
        if let Some(why) = self.held.get(ALL) {
            return Err(why.clone());
        }
        self.agents.retain(|(_, at)| now_ms.abs_diff(*at) < DAY_MS);
        if self.agents.iter().any(|(id, _)| id == run) {
            return Ok(());
        }
        let hour = self.agents.iter().filter(|(_, at)| now_ms.abs_diff(*at) < HOUR_MS).count();
        let much = if hour >= caps.per_hour as usize { Some((hour, "an hour")) } else { (self.agents.len() >= caps.per_day as usize).then_some((self.agents.len(), "a day")) };
        if let Some((times, time)) = much {
            let why = format!("{who} started {times} agents in {time}, so no agent starts any more. Look at the last runs, then resume the factory in a window.");
            self.held.insert(ALL.into(), why.clone());
            return Err(why);
        }
        self.agents.push((run.to_owned(), now_ms));
        Ok(())
    }

    /// Uses it up for `run`; `Err`: another run did.
    fn spend(&mut self, what: &str, run: &str, item: &str, now_ms: u64, back: Option<Back>) -> Result<(), String> {
        self.seq += u64::from(!self.spent.contains_key(what));
        let spent = self.spent.entry(what.to_owned()).or_insert_with(|| Spent { run: run.to_owned(), item: item.to_owned(), at_ms: now_ms, back, order: None });
        if spent.run == run { Ok(()) } else { Err(format!("The run {run} does not start: the run {} already used the yes that it has.", spent.run)) }
    }

    /// The records of a lost run, when its folder and this list say the same
    /// of its step, its stage and its yes.
    pub(super) fn back(&self, run: &str, whose: &Whose) -> Option<Back> {
        let (what, spent) = self.spent.iter().find(|(_, spent)| spent.run == run)?;
        let back = spent.back.as_ref()?;
        let same = !what.is_empty() && *what == back.run.spends && *what == whose.spends && whose.role == Role::Maker && back.run.role == Role::Maker && whose.item.as_ref() == Some(&spent.item) && back.run.item == whose.item && back.run.stage == whose.stage;
        same.then(|| back.clone())
    }

    pub(super) fn order(&self, key: &str) -> Option<[u8; 32]> {
        self.spent.get(key)?.order
    }

    /// Forgets what no saved state can use any more.
    fn forget_spent(&mut self, saved: [&Uses; 2]) {
        self.spent.retain(|what, spent| saved.iter().any(|uses| uses.has(what, &spent.run)));
    }

    /// Why no agent starts.
    pub fn all_held(&self) -> Option<&String> {
        self.held.get(ALL)
    }

    /// Counts the start of `run`; an error when `of` started too often. A run
    /// that is started again (its runner did not come) counts once. `agent`:
    /// the limits for all, when the run has an agent.
    fn add(&mut self, of: &str, run: &str, now_ms: u64, agent: Option<&StartLimits>) -> Result<(), String> {
        if let Some(why) = self.held.get(of) {
            return Err(why.clone());
        }
        // The clock can have been set back: such a time counts too.
        self.list.values_mut().for_each(|runs| runs.retain(|(_, at)| now_ms.abs_diff(*at) < SLOW_MS));
        self.list.retain(|_, runs| !runs.is_empty());
        let runs = self.list.entry(of.to_owned()).or_default();
        if runs.iter().any(|(id, _)| id == run) {
            return Ok(());
        }
        let quick = runs.iter().filter(|(_, at)| now_ms.abs_diff(*at) < QUICK_MS).count();
        let most = if of.starts_with("loop ") { QUICK_LOOP } else { QUICK };
        let much = if quick >= most { Some((quick, "10 minutes")) } else {
            let slow = if of.starts_with("step ") { SLOW } else if of.starts_with("loop ") && agent.is_some() { SLOW_LOOP } else { usize::MAX };
            (runs.len() >= slow).then_some((runs.len(), "6 hours"))
        };
        if let Some((times, time)) = much {
            let why = format!("The {of} started {times} times in {time}, so nothing of it starts any more. Look at its last runs, then resume the factory in a window.");
            self.held.insert(of.to_owned(), why.clone());
            return Err(why);
        }
        if let Some(caps) = agent {
            self.add_agent("This factory", run, now_ms, caps)?;
        }
        self.list.entry(of.to_owned()).or_default().push((run.to_owned(), now_ms));
        Ok(())
    }

    /// A person says that it may start again (`None`: all). Whether something changed.
    pub fn release(&mut self, of: Option<&str>) -> bool {
        if of.is_none() && self.held.contains_key(ALL) {
            self.agents.clear();
        }
        let gone: Vec<String> = self.held.keys().filter(|key| of.is_none_or(|of| of == key.as_str())).cloned().collect();
        gone.iter().for_each(|key| drop((self.held.remove(key), self.list.remove(key))));
        !gone.is_empty()
    }
}

/// Whose starts are counted together.
fn counted(run: &RunRec) -> String {
    let (of, _) = subject(run);
    match run.role {
        Role::Maker | Role::Checker => format!("step {of}"),
        Role::Loop => format!("loop {of}"),
        Role::Planner => "planner".into(),
        Role::Probe => format!("test of {of}"),
    }
}

/// What a person must know of the engine itself, one line for each.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tick {
    pub health: Vec<String>,
    /// Another engine writes the state: this one has ended.
    pub lost: bool,
}

pub struct Factory<H> {
    hands: H,
    /// `<home>/works/<key>`.
    dir: PathBuf,
    state: KeeperState,
    /// What is on the disk, without its times.
    saved: Option<KeeperState>,
    saved_mono_ms: u64,
    /// The state after a start is repaired before any new decision.
    repaired: bool,
    /// Why the state cannot be used: then nothing is decided and nothing written.
    refused: Option<String>,
    /// There was no state file.
    new: bool,
    /// The state is the one before the last: said until a person can have seen it.
    older: Option<String>,
    lost: bool,
    /// New runs that this process never gave to a runner.
    unlaunched: BTreeSet<String>,
    /// [`Hands::starts_older`].
    list_older: bool,
    /// The first run number that the state on the disk did not give, at the start.
    lost_from: u64,
    /// For the next decision; they stay until a state that knows them is on the disk.
    acts: Vec<PersonAct>,
    events: Vec<String>,
    done: BTreeSet<String>,
    never: BTreeMap<String, String>,
    /// Runs that could not be prepared, and why.
    unprepared: BTreeMap<String, String>,
    /// Folders of runs that the state does not have as active.
    others: BTreeMap<String, FolderFact>,
    /// Runs that lived without the state knowing them: an older or empty state
    /// took the place of the right one. What is told of each.
    strays: BTreeMap<String, String>,
    others_mono_ms: Option<u64>,
    /// Runs that are not made yet and are tried again: they have no folder,
    /// and that does not mean that they are over.
    waiting: BTreeSet<String>,
    /// The facts of the last decision, with its runs.
    facts: Option<Arc<Facts>>,
    /// Effects and starts that did not work at the last tick.
    trouble: Vec<String>,
    /// How often an effect was tried and has to wait, by its key.
    late: BTreeMap<String, u32>,
}

impl<H: Hands> Factory<H> {
    /// `loaded`: what [`StateStore::open`] gave; `owner`: of this start
    /// (`lock::Owner::id`).
    pub fn open(dir: &Path, loaded: Loaded<KeeperState>, owner: &str, hands: H) -> Factory<H> {
        let new = matches!(loaded, Loaded::None);
        let (state, older, refused) = match loaded {
            Loaded::None => (KeeperState { version: STATE_VERSION, ..KeeperState::default() }, None, None),
            Loaded::Good(state) => (state, None, None),
            Loaded::Previous(state, why) => (state, Some(format!("The last state was damaged; the one before it is used ({why}).")), None),
            Loaded::Refused(why) => (KeeperState::default(), None, Some(why)),
        };
        let mut state = KeeperState { owner: owner.to_owned(), ..state };
        // The last state can have had a pause or a stop that this one has not.
        if older.is_some() {
            state.pause("Atelier", "the last state was damaged, and an older one is used; look at the todos, then resume".into(), super::now_ms());
        }
        if matches!(state.engine, Course::Running | Course::Paused { .. }) && hands.kept_stop() {
            state.engine = Course::Stopped { by: "a stop that is kept on the disk".into(), since_ms: super::now_ms() };
        }
        Factory {
            dir: dir.to_owned(),
            unlaunched: BTreeSet::new(),
            list_older: hands.starts_older(),
            hands,
            lost_from: state.next_run,
            state,
            saved: None,
            saved_mono_ms: 0,
            repaired: false,
            refused,
            new,
            older,
            lost: false,
            acts: Vec::new(),
            events: Vec::new(),
            done: BTreeSet::new(),
            never: BTreeMap::new(),
            unprepared: BTreeMap::new(),
            others: BTreeMap::new(),
            strays: BTreeMap::new(),
            others_mono_ms: None,
            waiting: BTreeSet::new(),
            facts: None,
            trouble: Vec::new(),
            late: BTreeMap::new(),
        }
    }

    pub fn hands(&self) -> &H {
        &self.hands
    }

    /// The state on the disk or newer by its times.
    pub fn state(&self) -> &KeeperState {
        &self.state
    }

    /// The facts of the last decision, with its runs.
    pub fn facts(&self) -> Option<Arc<Facts>> {
        self.facts.clone()
    }

    /// Whether the state has each run that lives: without that, no folder of a
    /// run may be deleted.
    pub fn knows_its_runs(&self) -> bool {
        self.repaired && !self.lost && self.refused.is_none() && !self.others.values().any(FolderFact::open)
    }

    /// The runs that a line for a person names, each in quotes.
    pub fn stray_ids(&self) -> String {
        self.strays.keys().map(|id| format!(" \"{id}\"")).collect()
    }

    /// For the next decision.
    pub fn act(&mut self, act: PersonAct) {
        // A resume waiting for a stray would otherwise run after this pause.
        if matches!(act.act, Act::Control(ControlAct::Pause)) && !self.state.acts.contains(&act.id) {
            self.acts.retain(|old| !matches!(old.act, Act::Control(ControlAct::Resume)));
        }
        self.acts.push(act);
    }

    pub fn event(&mut self, kind: &str) {
        if !self.events.iter().any(|have| have == kind) {
            self.events.push(kind.to_owned());
        }
    }

    fn run_dir(&self, id: &str) -> PathBuf {
        self.dir.join("runs").join(id)
    }

    /// One tick. `facts`: all that the engine does not see itself; without a
    /// readable todo book there are none, and nothing is decided.
    pub fn tick(&mut self, facts: Result<Facts, String>, clock: &Clock) -> Tick {
        if self.lost {
            return self.report(Vec::new());
        }
        if let Some(why) = &self.refused {
            let health = vec![format!("The state cannot be used, and nothing starts: {why}")];
            self.end_when_stopped();
            return Tick { health, lost: false };
        }
        let mut facts = match facts {
            Ok(facts) => facts,
            Err(why) => {
                self.end_when_stopped();
                return self.report(vec![format!("Nothing is decided: {why}")]);
            }
        };
        if let Err(e) = self.scan(clock) {
            // The number of a new run could be one that is there.
            if !self.repaired {
                self.end_when_stopped();
                return self.report(vec![format!("The runs cannot be listed, and nothing starts: {e}")]);
            }
            self.trouble.push(format!("The runs cannot be listed: {e}"));
        }
        self.run_facts(&mut facts);
        if facts.runs.iter().any(|(id, fact)| matches!(fact, RunFact::Result(..)) && self.state.runs.get(id).is_some_and(RunRec::active)) {
            fault::at("result-seen");
        }
        facts.lost_runs = match self.lost_runs() {
            Ok(runs) => runs,
            Err(why) => {
                self.end_when_stopped();
                return self.report(vec![format!("Nothing is decided, because nobody can say which work has run already: {why}")]);
            }
        };
        // Without the list nothing starts.
        let starts = self.first_list().unwrap_or_else(|why| {
            self.trouble.push(format!("The list of the starts cannot be written: {why}"));
            self.hands.starts().unwrap_or_default()
        });
        (facts.spent_seq, facts.spent_unsure) = (starts.seq, self.unsure(&starts) && self.hands.starts().is_ok());
        facts.spent = starts.spent.into_iter().filter(|(_, spent)| facts.items.iter().any(|item| item.id == spent.item)).map(|(what, spent)| (what, spent.run)).collect();
        if !self.repaired {
            // One that ended while no service ran is named, too.
            let of_open = |lost: &LostRun| lost.item.as_ref().is_none_or(|of| facts.items.iter().any(|item| item.id == *of));
            self.strays.extend(facts.lost_runs.iter().filter(|(id, lost)| !lost.open && lost.back.is_none() && self.others.contains_key(*id) && of_open(lost)).map(|(id, _)| (id.clone(), String::new())));
        }
        let strays = self.find_strays(&facts, clock);
        // Runs without a state: it was lost, and with it a pause or a stop.
        let lost = self.new && !self.repaired && !self.others.is_empty();
        if lost || strays {
            let why = if strays { "runs work that the state of the factory does not know; when they have ended, look at the todos, then resume" } else { "the file with the state of the factory is gone; look at the todos, then resume" };
            self.state.pause("Atelier", why.into(), clock.wall_ms);
        }
        facts.acts.extend(self.acts.iter().cloned());
        // Their steps could start twice: a resume waits for their end.
        let (held, acts) = std::mem::take(&mut facts.acts).into_iter().partition(|act| strays && matches!(act.act, Act::Control(ControlAct::Resume)));
        facts.acts = acts;
        let held: Vec<PersonAct> = held;
        if !held.is_empty() {
            self.trouble.push("The factory resumes when the runs that its state does not know have ended.".into());
        }
        // The core ends what the state does not know. Only a person's stop does that here.
        if !self.ends_all(&facts) {
            for id in self.strays.keys() {
                if let Some(fact) = facts.runs.get_mut(id).filter(|fact| open(fact)) {
                    *fact = RunFact::Unclaimed;
                }
            }
        }
        facts.events.extend(self.events.iter().cloned());
        facts.done.extend(self.done.iter().cloned());
        facts.refused.extend(self.never.clone());
        let (next, actions) = if self.repaired { decide(&self.state, &facts, clock) } else { repair(&self.state, &facts, clock) };
        let next = KeeperState { owner: self.state.owner.clone(), ..next };
        let quiet = without_times(&next);
        let due = clock.mono_ms.saturating_sub(self.saved_mono_ms) >= SAVE_MS;
        if !actions.is_empty() || due || self.saved.as_ref() != Some(&quiet) {
            match self.hands.save(&next) {
                Ok(()) => {
                    (self.saved, self.saved_mono_ms) = (Some(quiet), clock.mono_ms);
                }
                Err(WriteError::Lost) => {
                    self.lost = true;
                    return self.report(Vec::new());
                }
                // The old state goes on: what it does not know did not happen.
                Err(WriteError::Disk(why)) => {
                    self.end_when_stopped();
                    return self.report(vec![format!("The state cannot be written. New work waits. ({why})")]);
                }
            }
        }
        fault::saved(&self.state, &next, &actions);
        self.unlaunched.retain(|id| next.runs.get(id).is_some_and(RunRec::active));
        self.unlaunched.extend(next.runs.iter().filter(|(id, run)| run.phase == Phase::Intended && !self.state.runs.contains_key(*id)).map(|(id, _)| id.clone()));
        let recorded = self.hands.record(&Decided { before: &self.state, after: &next, facts: &facts, clock, actions: &actions });
        self.state = next;
        self.repaired = true;
        self.release(&facts);
        self.acts = held;
        self.events.clear();
        self.done.clear();
        self.never.clear();
        // A person ended the stop, so a restart must not find it.
        if !self.state.emergency && matches!(self.state.engine, Course::Running | Course::Paused { .. }) && self.hands.kept_stop() {
            self.trouble.extend(self.hands.keep_stop(false).err());
        }
        self.unprepared.retain(|id, _| self.state.runs.get(id).is_some_and(RunRec::active));
        // Only one that the state still wants to start.
        let state = &self.state;
        let mut actions = actions;
        actions.extend(std::mem::take(&mut self.waiting).into_iter().filter(|id| !state.emergency && state.runs.get(id).is_some_and(|run| run.phase == Phase::Intended && run.kill.is_none())).map(Action::Start).filter(|start| !actions.contains(start)).collect::<Vec<_>>());
        let mut trouble = self.play(actions, &facts, clock);
        // The factory works on without its record.
        trouble.extend(recorded.err());
        // Recovery above sees every folder. Only keep the runs
        // still in the state and possible strays for the page and handover.
        facts.runs.retain(|id, fact| open(fact) || self.state.runs.contains_key(id));
        self.facts = Some(Arc::new(facts));
        let report = self.report(trouble.clone());
        self.trouble = trouble;
        report
    }

    /// The facts for a handover: nothing of the last decision is on its way.
    fn settled(&self) -> Result<Arc<Facts>, String> {
        if self.lost || self.refused.is_some() || !self.repaired {
            return Err("the factory does not work now: see its Health".into());
        }
        // The state does not know these runs, so it cannot refuse for them.
        if let Some(run) = self.others.iter().find(|(_, fact)| fact.open()).map(|(id, _)| id) {
            return Err(format!("the run {run} still lives: wait for its end"));
        }
        if !self.acts.is_empty() {
            return Err("something that a person did is not on the disk yet: try again in a moment".into());
        }
        self.facts.clone().ok_or_else(|| "nothing is decided yet: try again in a moment".into())
    }

    /// A state that a person ordered: on the disk first.
    fn replace(&mut self, next: KeeperState, clock: &Clock) -> Result<(), String> {
        let next = KeeperState { owner: self.state.owner.clone(), ..next };
        match self.hands.save(&next) {
            Ok(()) => {
                (self.saved, self.saved_mono_ms) = (Some(without_times(&next)), clock.mono_ms);
                self.state = next;
                Ok(())
            }
            Err(WriteError::Lost) => {
                self.lost = true;
                Err("another engine runs this factory now".into())
            }
            Err(WriteError::Disk(why)) => Err(format!("the state cannot be written: {why}")),
        }
    }

    /// Gives the factory to another engine: this one starts nothing any more.
    /// It can be asked again, when its answer was lost.
    pub fn hand_over(&mut self, to: &str, clock: &Clock, clean: &super::secrets::Redactor) -> Result<Handover, String> {
        let facts = self.settled()?;
        let (next, given) = record::hand_over(&self.state, &facts, to, clock)?;
        // Editing a handover could change an id or the meaning of a hold.
        // Refuse before transferring ownership rather than export edited state.
        let text = serde_json::to_string(&given).map_err(|e| e.to_string())?;
        if clean.text(&text) != text {
            return Err("the handover contains a secret or token: remove it before exporting".into());
        }
        self.replace(next, clock)?;
        Ok(given)
    }

    /// Takes a factory over; it is paused after it. The lines say what was
    /// not taken.
    pub fn take_over(&mut self, given: Handover, clock: &Clock) -> Result<Vec<String>, String> {
        let facts = self.settled()?;
        let mut next = self.state.clone();
        let said = given.into_state(&mut next, &facts, clock)?;
        next.seq += 1;
        self.replace(next, clock)?;
        Ok(said)
    }

    fn report(&mut self, mut health: Vec<String>) -> Tick {
        health.append(&mut self.trouble);
        if !matches!(self.state.engine, Course::Running) { health.extend(self.older.clone()); }
        health.extend(self.strays.iter().filter(|(id, _)| self.others.get(*id).is_some_and(FolderFact::open)).map(|(_, line)| line.clone()));
        health.retain(|line| !line.trim().is_empty());
        if self.lost {
            health.push("Another engine runs this factory now, so this one has ended.".into());
        }
        health.sort();
        health.dedup();
        Tick { health, lost: self.lost }
    }

    /// Look for folders that the state does not know.
    fn scan(&mut self, clock: &Clock) -> io::Result<()> {
        if self.others_mono_ms.is_none_or(|at| clock.mono_ms.saturating_sub(at) >= OTHERS_MS) {
            let mut others = BTreeMap::new();
            for dir in self.hands.all()? {
                let Some(id) = dir.file_name().map(|name| name.to_string_lossy().into_owned()) else { continue };
                if self.state.runs.get(&id).is_some_and(RunRec::active) {
                    continue;
                }
                // One that is over stays over.
                let fact = match self.others.remove(&id) {
                    Some(fact) if !fact.open() => {
                        others.insert(id, fact);
                        continue;
                    }
                    _ => self.hands.lives(&dir),
                };
                // Nobody may start it later.
                let fact = if fact == RunFact::Unclaimed { self.hands.void(&dir) } else { fact };
                others.insert(id, FolderFact::from(fact));
            }
            (self.others, self.others_mono_ms) = (others, Some(clock.mono_ms));
        }
        Ok(())
    }

    /// A month's finished folders used to be copied into every tick and
    /// again into the recorder. Keep their numbers reserved via last_run.
    /// Recovery, live runs and references from the state still need the facts.
    fn run_facts(&self, facts: &mut Facts) {
        let mut runs = self.look();
        let named: BTreeSet<&String> = self.state.items.values().flat_map(|item| {
            item.ran.iter().chain(item.logged.iter().map(|(_, id, _)| id)).chain(item.yes_by.iter().map(|(_, id, _)| id))
        }).collect();
        for (id, fact) in &self.others {
            facts.last_run = facts.last_run.max(run_number(id));
            if (!self.repaired || fact.open() || self.state.runs.contains_key(id) || named.contains(id)) && !runs.contains_key(id) {
                runs.insert(id.clone(), fact.fact());
            }
        }
        facts.runs = runs;
    }

    /// The runs of steps that the state lost: at the start all that began after
    /// it, by their folders and by the list of the starts; later those that a
    /// step still names. A folder that says nothing is a run of any step.
    fn lost_runs(&self) -> Result<BTreeMap<String, LostRun>, String> {
        let named: BTreeSet<&String> = self.state.items.values().filter_map(|rec| rec.ran.as_ref()).filter(|run| run_number(run) > 0).collect();
        if self.repaired && named.is_empty() {
            return Ok(BTreeMap::new());
        }
        let starts = self.hands.starts();
        let starts = if self.repaired || (self.older.is_none() && !self.new) { starts.unwrap_or_default() } else { starts? };
        let counted = starts.list.values().flatten().map(|(id, _)| id).chain(starts.spent.values().map(|spent| &spent.run));
        let ids: BTreeSet<&String> = self.others.keys().chain(counted).filter(|id| !self.repaired && self.state.may_have_lost(id, self.lost_from)).chain(named).collect();
        let mut lost = BTreeMap::new();
        for id in ids {
            let dir = self.run_dir(id);
            // With its report, which is not kept.
            let fact = self.others.get(id).map(|kept| match (kept, matches!(kept, FolderFact::Result(_)).then(|| self.hands.lives(&dir))) {
                (_, Some(whole @ RunFact::Result(..))) => whole,
                _ => kept.fact(),
            });
            let fact = fact.as_ref();
            let whose = self.hands.whose(&dir);
            // It never started; or it does nothing that may not come twice.
            let spends = whose.as_ref().map_or_else(|| starts.spent.values().any(|spent| spent.run == *id), |whose| !whose.spends.is_empty());
            if fact == Some(&RunFact::Void) && (!spends || self.hands.never_began(&dir)) {
                continue;
            }
            // One that works, or that left its report.
            let back = whose.as_ref().filter(|_| matches!(fact, Some(RunFact::Live(_) | RunFact::Result(_, Some(_), _)))).and_then(|whose| starts.back(id, whose));
            let item = match (whose, starts.of(id)) {
                (Some(whose), _) => match whose.item {
                    Some(item) if whose.role == Role::Maker => Some(item),
                    _ => continue,
                },
                (None, Some(of)) => match of.strip_prefix("step ") {
                    Some(item) => Some(item.to_owned()),
                    None => continue,
                },
                (None, None) => starts.spent.values().find(|spent| spent.run == *id).map(|spent| spent.item.clone()),
            };
            let (result, hint) = match fact {
                Some(RunFact::Result(_, Some(report), _)) => (Some(report.line.clone()), report.hint.clone()),
                Some(RunFact::Result(outcome, None, _)) => (Some(format!("no report ({outcome:?})")), Default::default()),
                _ => (None, Default::default()),
            };
            lost.insert(id.clone(), LostRun { item, open: fact.is_some_and(open), last_ms: self.hands.last_ms(&dir), result, hint, back });
        }
        Ok(lost)
    }

    fn look(&self) -> BTreeMap<String, RunFact> {
        let mut runs = BTreeMap::new();
        for (id, rec) in self.state.runs.iter().filter(|(_, rec)| rec.active()) {
            if let Some(why) = self.unprepared.get(id) {
                runs.insert(id.clone(), RunFact::Result(canvas_model::works::keeper::state::Outcome::Failed(why.clone()), None, Vec::new()));
                continue;
            }
            let dir = self.run_dir(id);
            let fact = self.hands.look(&dir);
            // After a start of the engine: with new approvals and settings, a
            // new run is made in its place.
            let fact = if !self.repaired && fact == RunFact::Unclaimed { self.hands.void(&dir) } else { fact };
            let fact = match fact {
                RunFact::Void if self.waiting.contains(id) => RunFact::Unclaimed,
                // It had a runner. Without its folder and its record nobody
                // can say that the worker is gone; a stop by a person ends it.
                RunFact::Void if rec.seen && rec.kill.is_none() => RunFact::Unknown("its folder and its record are gone; if its worker does not run any more, stop the factory and resume it".into()),
                // It can have come, worked and gone while nobody looked. The
                // state named it before its start, so a list of the starts
                // without it can be an older one, and a claim that the service
                // made now says nothing: only the word of its runner is a proof,
                // or that this process did not start it.
                RunFact::Void if !rec.spends.is_empty() && !self.unlaunched.contains(id) && !self.hands.never_began(&dir) => RunFact::Dead,
                fact => fact,
            };
            runs.insert(id.clone(), fact);
        }
        runs
    }

    /// A person's stop ends also what the state does not know.
    fn ends_all(&self, facts: &Facts) -> bool {
        self.state.emergency || matches!(self.state.engine, Course::Stopped { .. }) || matches!(facts.stop, Stop::Now | Stop::Emergency)
    }

    /// Looks for runs that live and that the state does not know. They finish
    /// and keep their results. Whether one still lives.
    fn find_strays(&mut self, facts: &Facts, clock: &Clock) -> bool {
        let mut lives = false;
        let stray = |(id, fact): &(&String, &FolderFact)| !self.state.runs.contains_key(*id) && facts.lost_runs.get(*id).is_none_or(|lost| lost.back.is_none()) && (fact.open() || self.strays.contains_key(*id));
        let strays: Vec<(String, RunFact)> = self.others.iter().filter(stray).map(|(id, fact)| (id.clone(), fact.fact())).collect();
        for (id, fact) in strays {
            let dir = self.run_dir(&id);
            let whose = self.hands.whose(&dir);
            // A newer run has its step: the core ends this one.
            let replaced = whose.as_ref().is_some_and(|whose| {
                whose.item.is_some() && self.state.runs.iter().any(|(other, run)| run_number(other) > run_number(&id) && (run.role, &run.item, &run.stage) == (whose.role, &whose.item, &whose.stage))
            });
            if replaced {
                self.strays.remove(&id);
                continue;
            }
            lives |= open(&fact);
            let of = whose.and_then(|whose| whose.item.map(|item| format!(" (the todo {item}, {})", whose.stage))).unwrap_or_default();
            let text = if open(&fact) {
                format!("The run {id}{of} works, but the state of the factory does not know it: the state was lost or is an older one. It is not ended, and the factory is paused. Stop the factory to end it.")
            } else {
                format!("The run {id}{of} has ended, and the state of the factory did not know it. Its files are in {}. Check the result.", dir.display())
            };
            if self.strays.get(&id) != Some(&text) {
                let fold = format!("stray:{id}");
                if !open(&fact) {
                    self.state.alerts.entry(fold.clone()).or_insert_with(|| canvas_model::works::keeper::state::AlertRec {
                        kind: AlertKind::Wrong, text: text.clone(), since_ms: clock.wall_ms, told_ms: clock.wall_ms, on: true,
                    });
                }
                if !self.ends_all(facts) {
                    self.hands.apply(&Effect { key: format!("alert:{fold}:{}", clock.wall_ms), what: What::Alert { fold, kind: AlertKind::Wrong, text: text.clone() } });
                }
                self.strays.insert(id, text);
            }
        }
        lives
    }

    /// Whether the list is not certainly the last one: what it does not name is
    /// no proof then.
    fn unsure(&self, starts: &Starts) -> bool {
        let lost = self.older.is_some() || (self.new && !self.others.is_empty());
        starts.seq < self.state.spent_seq || !self.repaired && (self.list_older || lost && starts.seq == 0)
    }

    /// The list of the starts. A new one is on the disk before the first
    /// start, so that one that is gone later is noticed.
    fn first_list(&self) -> Result<Starts, String> {
        let mut starts = self.hands.starts().unwrap_or_default();
        if starts.seq == 0 && self.hands.starts().is_ok() && !self.unsure(&starts) {
            starts.seq = 1;
            self.hands.keep_starts(&starts)?;
        }
        Ok(starts)
    }

    /// Why the run may not start: too many starts, or nobody can say how many.
    fn held(&self, id: &str) -> Option<String> {
        let of = counted(self.state.runs.get(id)?);
        match self.hands.starts() {
            Ok(starts) => {
                if let Some(why) = starts.held.get(&of) {
                    return Some(why.clone());
                }
                if self.state.runs.get(id)?.program.is_empty() {
                    return None;
                }
                starts.all_held().cloned().or_else(|| self.hands.home_held().unwrap_or_else(|why| Some(format!("Nothing starts, because the list of the last starts of all factories cannot be read: {why}"))))
            }
            Err(why) => Some(format!("Nothing starts, because the list of the last starts cannot be read: {why}")),
        }
    }

    /// Counts a start that comes now.
    fn count(&self, id: &str, facts: &Facts, clock: &Clock, order: Option<[u8; 32]>) -> Result<(), String> {
        let run = self.state.runs.get(id).ok_or("the state does not know the run")?;
        let (of, agent) = (counted(run), !run.program.is_empty());
        let mut starts = self.hands.starts()?;
        let mut may = starts.add(&of, id, clock.wall_ms, agent.then_some(&facts.file.more.starts));
        if may.is_ok() && !run.spends.is_empty() {
            let item = run.item.as_ref().and_then(|item| self.state.items.get(item));
            may = starts.spend(&run.spends, id, run.item.as_deref().unwrap_or_default(), clock.wall_ms, item.map(|item| Back { run: run.clone(), item: item.clone() }));
            if may.is_ok() && let Some(spent) = starts.spent.get_mut(&run.spends) {
                // A retry can prepare a new conversation. Only the order
                // published before this launch may win the same run's claim.
                spent.order = order;
            }
        }
        // Only what neither copy of the state on the disk can use any more, as
        // they are now: a copy that somebody deleted changed which ones they are.
        if !run.spends.is_empty()
            && let Some([before, last]) = self.hands.saved()
        {
            starts.forget_spent([&Uses::of(&before), &Uses::of(&last)]);
        }
        self.hands.keep_starts(&starts).map_err(|why| format!("The run {id} waits: {why}"))?;
        fault::at("starts-saved");
        if may.is_ok() && agent {
            may = self.hands.home_add(id, clock.wall_ms);
            if may.is_ok() { fault::at("home-starts-saved"); }
        }
        if let Err(text) = &may {
            let fold = format!("starts:{of}");
            self.hands.apply(&Effect { key: format!("alert:{fold}:{}", clock.wall_ms), what: What::Alert { fold, kind: AlertKind::Wrong, text: text.clone() } });
        }
        may
    }

    /// What a person did ends a hold for too many starts.
    fn release(&mut self, facts: &Facts) {
        let mut free: Vec<Option<String>> = Vec::new();
        for act in facts.acts.iter().filter(|act| is_person(&act.by)) {
            match &act.act {
                Act::Control(ControlAct::Resume) => free.push(None),
                Act::Queue { item, act: QueueAct::Release | QueueAct::First } => free.push(Some(format!("step {item}"))),
                Act::QueueMany { items, act: QueueAct::Release | QueueAct::First } => free.extend(items.iter().map(|item| Some(format!("step {item}")))),
                _ => {}
            }
        }
        if free.is_empty() {
            return;
        }
        let done = self.hands.starts().and_then(|mut starts| {
            let mut changed = false;
            for of in &free {
                changed |= starts.release(of.as_deref());
            }
            if changed { self.hands.keep_starts(&starts) } else { Ok(()) }
        });
        let done = if free.contains(&None) { done.and_then(|()| self.hands.home_release()) } else { done };
        if let Err(why) = done {
            self.trouble.push(format!("The hold for too many starts cannot be ended: {why}"));
        }
    }

    /// Runs that can live: those of the state, and folders that it does not know.
    fn open_runs(&self) -> Vec<PathBuf> {
        let ids: BTreeSet<String> = self.state.runs.iter().filter(|(_, run)| run.active()).map(|(id, _)| id.clone()).chain(self.others.iter().filter(|(_, fact)| fact.open()).map(|(id, _)| id.clone())).collect();
        ids.iter().map(|id| self.run_dir(id)).filter(|dir| open(&self.hands.lives(dir))).collect()
    }

    /// Also when nothing can be decided or written, a stop ends the runs.
    fn end_when_stopped(&self) {
        if self.state.emergency || matches!(self.state.engine, Course::Stopped { .. }) {
            self.open_runs().iter().for_each(|dir| self.hands.kill(dir));
        }
    }

    /// Stops the factory and ends its runs, without a decision, facts or a
    /// disk. `Err` says what is not so: a run that still lives, or a stop
    /// that a restart would lose.
    pub fn stop_now(&mut self, by: &Actor, clock: &Clock) -> Result<String, String> {
        if self.lost {
            return Err("another engine runs this factory now: stop it there".into());
        }
        let kept = self.hands.keep_stop(true);
        // A resume held until a stray ends must not undo this later stop.
        self.acts.retain(|act| !matches!(act.act, Act::Control(ControlAct::Resume)));
        let mut open_too = Vec::new();
        let listed = self.hands.all().map(|dirs| {
            for dir in dirs {
                let Some(id) = dir.file_name().map(|name| name.to_string_lossy().into_owned()) else { continue };
                if !self.state.runs.get(&id).is_some_and(RunRec::active) {
                    open_too.push((id, FolderFact::from(self.hands.lives(&dir))));
                }
            }
        });
        self.others.extend(open_too);
        let ends = self.open_runs();
        ends.iter().for_each(|dir| self.hands.kill(dir));
        for run in self.state.runs.values_mut().filter(|run| run.active() && run.kill.is_none()) {
            (run.kill, run.kill_active) = (Some(Why::Stop), self.state.active_ms);
        }
        if !matches!(self.state.engine, Course::HandedOver { .. }) {
            self.state.engine = Course::Stopped { by: by.label(), since_ms: clock.wall_ms };
        }
        self.state.seq += 1;
        let saved = match &self.refused {
            Some(why) => Err(why.clone()),
            None => self.hands.save(&self.state).map_err(|e| match e {
                WriteError::Lost => "another engine writes it".to_owned(),
                WriteError::Disk(why) => why,
            }),
        };
        // The next tick writes it again.
        self.saved = None;
        self.others_mono_ms = None;
        for _ in 0..ENDS {
            if ends.iter().all(|dir| !open(&self.hands.lives(dir))) {
                break;
            }
            self.hands.pause();
        }
        let mut wrong: Vec<String> = Vec::new();
        for dir in ends.iter().filter(|dir| open(&self.hands.lives(dir))) {
            let living = self.hands.living(dir);
            let named = if living.is_empty() { "nobody can say which processes it has".to_owned() } else { format!("its processes: {}", living.join(", ")) };
            wrong.push(format!("The run {} still lives, and its end is tried again; {named}.", dir.file_name().unwrap_or_default().to_string_lossy()));
        }
        if let Err(e) = listed {
            wrong.push(format!("The runs cannot be listed, so there can be more: {e}."));
        }
        if let (Err(why), Err(also)) = (&kept, &saved) {
            wrong.push(format!("No disk keeps the stop ({why}; {also}): a restart of Atelier would lose it."));
        }
        if wrong.is_empty() { Ok(format!("Stopped. {} runs were ended.", ends.len())) } else { Err(format!("The factory starts nothing now, but not all is stopped. {}", wrong.join(" "))) }
    }

    /// Does the actions; gives what did not work.
    fn play(&mut self, actions: Vec<Action>, facts: &Facts, clock: &Clock) -> Vec<String> {
        let mut trouble = Vec::new();
        self.late.retain(|key, _| self.state.outbox.iter().any(|effect| effect.key == *key));
        for action in actions {
            match action {
                Action::Kill(id, _) => {
                    self.others_mono_ms = None;
                    self.hands.kill(&self.run_dir(&id));
                }
                Action::Apply(effect) => match self.hands.apply(&effect) {
                    Applied::Done => {
                        fault::applied(&effect);
                        self.done.insert(effect.key);
                    }
                    Applied::Refused(why) => {
                        self.never.insert(effect.key, why);
                    }
                    Applied::Waits => {}
                    Applied::Later(why) => {
                        let tries = self.late.entry(effect.key).or_default();
                        *tries += 1;
                        if *tries >= TELL_LATE {
                            trouble.push(format!("Something waits to be done: {why}"));
                        }
                    }
                },
                Action::Start(id) => {
                    let dir = self.run_dir(&id);
                    if let Some(why) = self.held(&id) {
                        trouble.push(why);
                        self.waiting.insert(id);
                        continue;
                    }
                    match self.hands.prepare(&dir, &id, &self.state, facts) {
                        Ok(order) => {
                            fault::at("folder-made");
                            // On the disk before the start.
                            if let Err(why) = self.count(&id, facts, clock, order) {
                                trouble.push(why);
                                self.waiting.insert(id);
                            } else {
                                self.unlaunched.remove(&id);
                                match self.hands.start(&dir) {
                                    Ok(()) => fault::at("runner-started"),
                                    Err(e) => trouble.push(format!("The run {id} cannot be started: {e}")),
                                }
                            }
                        }
                        Err(NotMade::Soon) => {
                            self.waiting.insert(id);
                        }
                        Err(NotMade::Later(why)) => {
                            trouble.push(format!("The run {id} waits: {why}"));
                            self.waiting.insert(id);
                        }
                        // A runner of an earlier start can still come.
                        Err(NotMade::Never(why)) => match self.hands.void(&dir) {
                            RunFact::Void | RunFact::Dead => {
                                self.unprepared.insert(id, why);
                            }
                            _ => trouble.push(format!("The run {id} cannot be made again: {why}")),
                        },
                    }
                }
            }
        }
        trouble
    }
}

/// It lives, or nobody can say it.
pub(super) fn run_number(id: &str) -> u64 {
    id.strip_prefix('r').and_then(|n| n.parse().ok()).unwrap_or(0)
}

fn open(fact: &RunFact) -> bool {
    matches!(fact, RunFact::Unclaimed | RunFact::Live(_) | RunFact::Unknown(_) | RunFact::Waits(_))
}

/// `RunFact::Result(_, None, _)` still reserves an entire inline Report in
/// each map slot. Thousands of completed folders need only the outcome.
#[derive(Debug)]
enum FolderFact {
    Result(canvas_model::works::keeper::state::Outcome),
    Other(Box<RunFact>),
}

impl From<RunFact> for FolderFact {
    fn from(fact: RunFact) -> Self {
        match fact {
            RunFact::Result(outcome, ..) => Self::Result(outcome),
            other => Self::Other(Box::new(other)),
        }
    }
}

impl FolderFact {
    fn open(&self) -> bool {
        matches!(self, Self::Other(fact) if open(fact))
    }

    fn fact(&self) -> RunFact {
        match self {
            Self::Result(outcome) => RunFact::Result(outcome.clone(), None, Vec::new()),
            Self::Other(fact) => (**fact).clone(),
        }
    }
}

/// `state` without what changes in each tick.
pub(super) fn without_times(state: &KeeperState) -> KeeperState {
    let mut state = state.clone();
    (state.seq, state.active_ms, state.last_mono_ms) = (0, 0, 0);
    for run in state.runs.values_mut() {
        (run.beat, run.beat_active_ms, run.cpu_from) = (Default::default(), 0, None);
    }
    state
}

/// The part of [`Hands`] that is about runs and the state, for the real world.
pub struct Runs {
    /// The stable copy of `atelier`.
    exe: PathBuf,
    dir: PathBuf,
    store: Mutex<StateStore<KeeperState>>,
    /// Runs that a thread ends now.
    ending: Arc<Mutex<BTreeSet<PathBuf>>>,
}

impl Runs {
    /// `dir`: `<home>/works/<key>`.
    pub fn open(exe: &Path, dir: &Path) -> (Runs, Loaded<KeeperState>) {
        // Without it, nobody could say of a run that it has no folder. An
        // error comes back with each look.
        let _ = super::make_dir(&dir.join("runs"));
        let (store, loaded) = StateStore::open(&dir.join("state.json"), STATE_VERSION);
        (Runs { exe: exe.to_owned(), dir: dir.to_owned(), store: Mutex::new(store), ending: Arc::default() }, loaded)
    }

    pub fn start(&self, dir: &Path) -> io::Result<()> {
        spawn::start(&self.exe, dir)
    }

    pub fn look(&self, dir: &Path) -> RunFact {
        // The end of a run takes seconds, and a second one beside it helps nobody.
        if lock(&self.ending).contains(dir) {
            return RunFact::Unknown("it is being ended".into());
        }
        spawn::look(dir)
    }

    pub fn void(&self, dir: &Path) -> RunFact {
        spawn::void(dir)
    }

    pub fn never_began(&self, dir: &Path) -> bool {
        spawn::never_began(dir)
    }

    pub fn kill(&self, dir: &Path) {
        if !lock(&self.ending).insert(dir.to_owned()) {
            return;
        }
        let (ending, of) = (self.ending.clone(), dir.to_owned());
        let end = move || {
            // An error is what the next look says too.
            let _ = std::panic::catch_unwind(|| spawn::kill(&of));
            lock(&ending).remove(&of);
        };
        if std::thread::Builder::new().name("works-kill".into()).spawn(end).is_err() {
            // The core asks again.
            lock(&self.ending).remove(dir);
        }
    }

    pub fn save(&self, state: &KeeperState) -> Result<(), WriteError> {
        lock(&self.store).write(state)
    }

    pub fn all(&self) -> io::Result<Vec<PathBuf>> {
        spawn::all(&self.dir)
    }
}

fn lock<T>(of: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use canvas_model::works::keeper::lanes::LaneHint;
    use canvas_model::works::keeper::queue::{ItemClass, WorkItem};
    use canvas_model::works::keeper::spec::EngineFile;
    use canvas_model::works::keeper::state::{Beat, Outcome};
    use canvas_model::works::keeper::talk::{Report, Word};
    use canvas_model::works::{AgentSpec, StageSpec};

    use super::*;

    /// A world that logs each call.
    #[derive(Default)]
    struct World {
        log: RefCell<Vec<String>>,
        runs: RefCell<BTreeMap<String, RunFact>>,
        save_fails: Cell<bool>,
        other_engine: Cell<bool>,
        unlisted: Cell<bool>,
        /// The folders of the runs do not name the yes.
        strange: Cell<bool>,
        no_program: Cell<bool>,
        /// The list of the starts is the one before the last.
        older_list: Cell<bool>,
        /// How often a run cannot be made yet.
        not_yet: Cell<u32>,
        /// The disk that keeps a stop does not work.
        no_stop_file: Cell<bool>,
        stop_file: Cell<bool>,
        /// A run that does not end.
        hangs: Cell<bool>,
        /// Each run is over at the next look.
        ends: Cell<bool>,
        /// What a run changed is not known (any more).
        unseen: Cell<bool>,
        /// No effect can be done now; how often each was tried.
        busy: Cell<bool>,
        tried: RefCell<BTreeMap<String, u32>>,
        starts: RefCell<Starts>,
        /// Runs whose runner said that it did not start.
        never: RefCell<BTreeSet<String>>,
        /// The todo that the folder of a run names.
        items: RefCell<BTreeMap<String, String>>,
        alerts: RefCell<Vec<String>>,
        disk: RefCell<Option<KeeperState>>,
        /// The copy before it.
        before: RefCell<Option<KeeperState>>,
    }

    fn id(dir: &Path) -> String {
        dir.file_name().unwrap().to_string_lossy().into_owned()
    }

    impl Hands for &World {
        fn prepare(&self, dir: &Path, _: &str, _: &KeeperState, _: &Facts) -> Result<Option<[u8; 32]>, NotMade> {
            if self.no_program.get() {
                return Err(NotMade::Never("The program claude was not found.".into()));
            }
            if self.not_yet.get() > 0 {
                self.not_yet.set(self.not_yet.get() - 1);
                return Err(if self.not_yet.get().is_multiple_of(2) { NotMade::Soon } else { NotMade::Later("the file changes".into()) });
            }
            self.runs.borrow_mut().entry(id(dir)).or_insert(RunFact::Unclaimed);
            Ok(None)
        }
        fn start(&self, dir: &Path) -> io::Result<()> {
            self.log.borrow_mut().push(format!("start {}", id(dir)));
            self.runs.borrow_mut().insert(id(dir), RunFact::Live(Beat::default()));
            Ok(())
        }
        fn look(&self, dir: &Path) -> RunFact {
            match self.lives(dir) {
                RunFact::Result(..) if self.unseen.get() => RunFact::Unknown("its changes are looked at".into()),
                fact => fact,
            }
        }
        fn lives(&self, dir: &Path) -> RunFact {
            if self.ends.get() && matches!(self.runs.borrow().get(&id(dir)), Some(RunFact::Live(_))) {
                return RunFact::Dead;
            }
            self.runs.borrow().get(&id(dir)).cloned().unwrap_or(RunFact::Void)
        }
        fn void(&self, dir: &Path) -> RunFact {
            self.log.borrow_mut().push(format!("void {}", id(dir)));
            self.runs.borrow_mut().insert(id(dir), RunFact::Void);
            RunFact::Void
        }
        fn never_began(&self, dir: &Path) -> bool {
            self.never.borrow().contains(&id(dir))
        }
        fn kill(&self, dir: &Path) {
            self.log.borrow_mut().push(format!("kill {}", id(dir)));
            // Without a folder there is nothing to end.
            if !self.hangs.get() && self.runs.borrow().contains_key(&id(dir)) {
                self.runs.borrow_mut().insert(id(dir), RunFact::Dead);
            }
        }
        fn save(&self, state: &KeeperState) -> Result<(), WriteError> {
            if self.other_engine.get() {
                return Err(WriteError::Lost);
            }
            if self.save_fails.get() {
                self.log.borrow_mut().push("save failed".into());
                return Err(WriteError::Disk("full".into()));
            }
            self.log.borrow_mut().push("save".into());
            if let Some(last) = self.disk.replace(Some(state.clone())) {
                self.before.replace(Some(last));
            }
            Ok(())
        }
        fn saved(&self) -> Option<[KeeperState; 2]> {
            Some([self.before.borrow().clone()?, self.disk.borrow().clone()?])
        }
        fn apply(&self, effect: &Effect) -> Applied {
            if self.busy.get() {
                *self.tried.borrow_mut().entry(effect.key.clone()).or_default() += 1;
                return Applied::Later("the disk is busy".into());
            }
            if let What::Alert { fold, .. } = &effect.what {
                self.alerts.borrow_mut().push(fold.clone());
            }
            Applied::Done
        }
        fn keep_stop(&self, on: bool) -> Result<(), String> {
            if self.no_stop_file.get() {
                return Err("no disk".into());
            }
            self.stop_file.set(on);
            Ok(())
        }
        fn kept_stop(&self) -> bool {
            self.stop_file.get()
        }
        fn living(&self, _: &Path) -> Vec<String> {
            vec!["77 (claude)".into()]
        }
        fn whose(&self, dir: &Path) -> Option<Whose> {
            self.items.borrow().get(&id(dir)).map(|item| Whose { role: Role::Maker, item: Some(item.clone()), stage: "build".into(), spends: self.starts.borrow().spent.iter().find(|(_, spent)| spent.run == id(dir)).map(|(what, _)| what.clone()).filter(|_| !self.strange.get()).unwrap_or_default() })
        }
        fn starts(&self) -> Result<Starts, String> {
            Ok(self.starts.borrow().clone())
        }
        fn starts_older(&self) -> bool {
            self.older_list.get()
        }
        fn keep_starts(&self, starts: &Starts) -> Result<(), String> {
            *self.starts.borrow_mut() = starts.clone();
            Ok(())
        }
        fn all(&self) -> io::Result<Vec<PathBuf>> {
            if self.unlisted.get() {
                return Err(io::Error::other("no"));
            }
            Ok(self.runs.borrow().keys().map(|id| Path::new("runs").join(id)).collect())
        }
    }

    impl World {
        fn log(&self) -> Vec<String> {
            std::mem::take(&mut *self.log.borrow_mut())
        }
        fn count(&self, what: &str) -> usize {
            self.log.borrow().iter().filter(|line| line.starts_with(what)).count()
        }
    }

    struct Test<'a> {
        world: &'a World,
        factory: Factory<&'a World>,
        facts: Facts,
        clock: Clock,
    }

    fn engine(world: &World) -> Test<'_> {
        let mut file = EngineFile::default();
        file.base.agents.insert("w".into(), AgentSpec { program: "claude".into(), ..AgentSpec::default() });
        file.base.stages.push(StageSpec { id: "build".into(), name: "build".into(), agent: "w".into(), limit: 1, ..StageSpec::default() });
        let items = vec![WorkItem { id: "A".into(), title: "A".into(), class: ItemClass::Goal, goal: Some("AIM".into()), text_hash: "a".into(), ..WorkItem::default() }];
        Test { world, factory: open_with(world, "one"), facts: Facts { file, approved: true, items, ..Facts::default() }, clock: Clock { wall_ms: 1_800_000_000_000, mono_ms: 1_000, offset_min: 0 } }
    }

    fn open_with<'a>(world: &'a World, owner: &str) -> Factory<&'a World> {
        let loaded = world.disk.borrow().clone().map_or(Loaded::None, Loaded::Good);
        Factory::open(Path::new("works/paint-app-1"), loaded, owner, world)
    }

    impl Test<'_> {
        fn tick(&mut self) -> Tick {
            self.clock.wall_ms += 1_000;
            self.clock.mono_ms += 1_000;
            self.factory.tick(Ok(self.facts.clone()), &self.clock)
        }

        /// Ticks until a run started.
        fn started(&mut self) -> String {
            for _ in 0..5 {
                self.tick();
                if let Some(line) = self.world.log.borrow().iter().find(|line| line.starts_with("start ")) {
                    return line[6..].to_owned();
                }
            }
            panic!("nothing started: {:?}", self.world.log());
        }
    }

    #[test]
    fn the_state_is_saved_before_each_act() {
        let world = World::default();
        let mut t = engine(&world);
        let run = t.started();
        let log = world.log();
        assert_eq!(log[log.len() - 2..], ["save".to_owned(), format!("start {run}")]);
        assert!(world.disk.borrow().as_ref().unwrap().runs.contains_key(&run), "the disk knows the run");
        // Nothing but the time moves: the disk rests, and the run is not started twice.
        for _ in 0..3 {
            t.tick();
        }
        world.log();
        for _ in 0..5 {
            t.tick();
        }
        assert_eq!((world.count("save"), world.count("start")), (0, 0), "{:?}", world.log());
        t.clock.mono_ms += SAVE_MS;
        t.tick();
        assert_eq!(world.count("save"), 1);
    }

    #[test]
    fn a_full_disk_starts_nothing() {
        let world = World::default();
        let mut t = engine(&world);
        t.tick();
        world.log();
        let before = t.factory.state().clone();
        world.save_fails.set(true);
        t.factory.act(PersonAct { id: "a1".into(), by: Actor::human(), act: Act::Control(ControlAct::Pause) });
        for _ in 0..4 {
            let tick = t.tick();
            assert!(tick.health[0].starts_with("The state cannot be written. New work waits."), "{tick:?}");
        }
        assert!(world.log().iter().all(|line| line == "save failed"));
        assert_eq!(*t.factory.state(), before);
        assert!(t.factory.knows_its_runs(), "old runs can go: that gives space");
        // What the person did is not lost.
        world.save_fails.set(false);
        t.tick();
        assert!(t.factory.state().acts.contains(&"a1".to_owned()));
    }

    #[test]
    fn a_stop_ends_the_runs_without_a_disk_and_without_the_todos() {
        for (disk, todos) in [(false, true), (true, false), (false, false)] {
            let world = World::default();
            let mut t = engine(&world);
            let run = t.started();
            t.tick();
            world.log();
            world.save_fails.set(!disk);
            let said = t.factory.stop_now(&Actor::human(), &t.clock).unwrap();
            assert!(said.contains("1 runs were ended") && world.log().contains(&format!("kill {run}")), "{said}");
            for _ in 0..3 {
                t.clock.mono_ms += 1_000;
                let facts = if todos { Ok(t.facts.clone()) } else { Err("the todo book cannot be read".to_owned()) };
                t.factory.tick(facts, &t.clock);
            }
            assert_eq!(world.count("start"), 0);
            // A restart knows it, also when the state was not written.
            t.factory = open_with(&world, "two");
            assert!(matches!(t.factory.state().engine, Course::Stopped { .. }), "disk {disk}");
        }
    }

    #[test]
    fn a_stop_that_did_not_happen_is_never_ok() {
        let world = World::default();
        let mut t = engine(&world);
        let run = t.started();
        t.tick();
        world.hangs.set(true);
        let why = t.factory.stop_now(&Actor::human(), &t.clock).unwrap_err();
        assert!(why.contains(&format!("The run {run} still lives")) && why.contains("77 (claude)"), "{why}");
        // It is tried again, also with no facts.
        world.log();
        t.factory.tick(Err("no todos".into()), &t.clock);
        assert_eq!(world.count("kill"), 1);
        world.hangs.set(false);
        world.save_fails.set(true);
        world.no_stop_file.set(true);
        let why = t.factory.stop_now(&Actor::human(), &t.clock).unwrap_err();
        assert!(why.contains("a restart of Atelier would lose it") && !why.contains("still lives"), "{why}");
    }

    #[test]
    fn an_older_state_is_paused() {
        let world = World::default();
        let mut factory = Factory::open(Path::new("x"), Loaded::Previous(KeeperState { version: STATE_VERSION, ..KeeperState::default() }, "cut".into()), "one", &world);
        assert!(matches!(factory.state().engine, Course::Paused { .. }) && !factory.knows_its_runs());
        let t = engine(&world);
        assert!(!factory.tick(Ok(t.facts.clone()), &t.clock).health.is_empty());
        assert!(factory.knows_its_runs(), "a line in Health does not stop the clean-up of old runs");
    }

    #[test]
    fn agents_have_a_limit_for_all_steps_together() {
        let mut starts = Starts::default();
        // 300 in a day, and a busy hour of 50, are normal.
        for n in 0..300 {
            assert_eq!(starts.add(&format!("step S{n}"), &format!("r{n}"), n * 288_000, Some(&StartLimits::default())), Ok(()), "{n}");
        }
        let mut starts = Starts::default();
        for n in 0..60 {
            assert_eq!(starts.add(&format!("step S{n}"), &format!("r{n}"), n * 1_000, Some(&StartLimits::default())), Ok(()), "{n}");
        }
        let why = starts.add("step new", "r900", 100_000, Some(&StartLimits::default())).unwrap_err();
        assert!(why.contains("60 agents in an hour"), "{why}");
        assert!(starts.add("step other", "r901", 30 * DAY_MS, Some(&StartLimits::default())).is_err(), "time does not end it");
        assert_eq!(starts.add("loop links", "r902", 100_000, None), Ok(()), "a program without an agent");
        assert!(starts.release(None));
        assert_eq!(starts.add("step other", "r903", 100_000, Some(&StartLimits::default())), Ok(()));
        // One each two minutes: the day ends it.
        let mut starts = Starts::default();
        let first = (0..).find(|n| starts.add(&format!("step S{n}"), &format!("r{n}"), n * 120_000, Some(&StartLimits::default())).is_err());
        assert_eq!(first, Some(600));
        // A loop with an agent each three minutes.
        let mut starts = Starts::default();
        let first = (0..).find(|n| starts.add("loop look", &format!("r{n}"), n * 180_000, Some(&StartLimits::default())).is_err());
        assert_eq!(first, Some(SLOW_LOOP as u64));
    }

    #[test]
    fn after_a_restart_runs_are_found_again_or_can_never_start() {
        let world = World::default();
        let mut t = engine(&world);
        let run = t.started();
        world.log();
        // The new engine finds the run alive.
        t.factory = open_with(&world, "two");
        for _ in 0..4 {
            t.tick();
        }
        assert_eq!((world.count("start"), world.count("kill")), (0, 0), "{:?}", world.log());
        assert_eq!(world.disk.borrow().as_ref().unwrap().owner, "two");
        // A crash between the state and the start: this run never starts, another one does.
        world.runs.borrow_mut().insert(run.clone(), RunFact::Unclaimed);
        if let Some(rec) = world.disk.borrow_mut().as_mut().unwrap().runs.get_mut(&run) {
            (rec.phase, rec.seen) = (Phase::Intended, false);
        }
        world.log();
        t.factory = open_with(&world, "three");
        assert_ne!(t.started(), run);
        assert_eq!(world.log()[0], format!("void {run}"));
    }

    #[test]
    fn a_run_that_the_state_does_not_know_keeps_its_number_and_its_number_is_not_used_again() {
        let world = World::default();
        world.runs.borrow_mut().insert("r7".into(), RunFact::Dead);
        world.runs.borrow_mut().insert("r9".into(), RunFact::Unclaimed);
        let mut t = engine(&world);
        for _ in 0..5 {
            t.tick();
        }
        // The state is lost, and with it perhaps a pause: a person says go.
        assert_eq!(world.count("start"), 0);
        assert!(matches!(t.factory.state().engine, Course::Paused { .. }));
        t.factory.act(PersonAct { id: "go".into(), by: Actor::human(), act: Act::Control(ControlAct::Resume) });
        t.tick();
        assert!(t.factory.state().runs.contains_key("r10"), "{:?}", t.factory.state().runs);
        let log = world.log();
        assert!(log.contains(&"void r9".to_owned()) && !log.contains(&"kill r7".to_owned()), "{log:?}");
    }

    #[test]
    fn an_effect_that_waits_for_a_moment_is_no_trouble() {
        let world = World::default();
        let mut t = engine(&world);
        let run = t.started();
        world.busy.set(true);
        let report = Report { result: Word::Done, line: "It is blue.".into(), ..Report::default() };
        world.runs.borrow_mut().insert(run, RunFact::Result(Outcome::Good, Some(report), Vec::new()));
        let waits = |tick: Tick| tick.health.iter().any(|line| line.contains("the disk is busy"));
        let told = (0..10).any(|_| waits(t.tick()));
        assert_eq!((told, world.tried.borrow().values().max().copied()), (true, Some(TELL_LATE)));
        world.busy.set(false);
        t.tick();
        assert!(!waits(t.tick()));
    }

    /// What a run changed is forgotten when the state has its end.
    #[test]
    fn a_run_that_ended_stays_over() {
        let world = World::default();
        let mut t = engine(&world);
        let run = t.started();
        world.runs.borrow_mut().insert(run.clone(), RunFact::Result(Outcome::Good, None, Vec::new()));
        t.tick();
        assert!(!t.factory.state().runs[&run].active());
        world.unseen.set(true);
        for _ in 0..3 {
            t.clock.mono_ms += OTHERS_MS;
            t.tick();
        }
        assert!(!world.log().contains(&format!("kill {run}")));
        // Nor does it live when the state has forgotten it.
        let mut state = t.factory.state().clone();
        state.runs.remove(&run);
        *world.disk.borrow_mut() = Some(state);
        t.factory = open_with(&world, "one");
        t.tick();
        let health = t.tick().health;
        assert!(!health.iter().any(|line| line.contains("does not know it")) && !matches!(t.factory.state().engine, Course::Paused { .. }), "{health:?}");
        assert!(!world.log().contains(&format!("kill {run}")));
        // A stop does not wait for it either.
        assert!(t.factory.stop_now(&Actor::human(), &t.clock).is_ok());
    }

    #[test]
    fn what_cannot_be_read_starts_nothing() {
        let world = World::default();
        let mut t = engine(&world);
        world.unlisted.set(true);
        for _ in 0..3 {
            assert!(t.tick().health[0].contains("cannot be listed"));
        }
        assert_eq!(world.log(), Vec::<String>::new());
        world.unlisted.set(false);
        t.started();
        world.log();
        // No todo book is not an empty one: nothing is closed and nothing ends.
        assert!(t.factory.tick(Err("the todo book cannot be read".into()), &t.clock).health[0].contains("todo book"));
        assert_eq!(world.log(), Vec::<String>::new());
        let mut refused = Factory::open(Path::new("x"), Loaded::Refused("newer".into()), "one", &world);
        assert!(refused.tick(Ok(t.facts.clone()), &t.clock).health[0].contains("newer"));
        assert_eq!(world.log(), Vec::<String>::new());
    }

    #[test]
    fn an_engine_that_lost_its_factory_does_nothing_more() {
        let world = World::default();
        let mut t = engine(&world);
        t.started();
        world.log();
        world.other_engine.set(true);
        t.factory.act(PersonAct { id: "a1".into(), by: Actor::human(), act: Act::Control(ControlAct::StopNow) });
        assert!(t.tick().lost);
        world.other_engine.set(false);
        assert!(t.tick().lost);
        assert_eq!(world.log(), Vec::<String>::new());
    }

    #[test]
    fn a_pause_supersedes_a_resume_waiting_for_a_lost_run() {
        let world = World::default();
        world.runs.borrow_mut().insert("r7".into(), RunFact::Live(Beat::default()));
        world.items.borrow_mut().insert("r7".into(), "A".into());
        let mut t = engine(&world);
        t.tick();
        for (id, act) in [("go", ControlAct::Resume), ("pause", ControlAct::Pause)] {
            t.factory.act(PersonAct { id: id.into(), by: Actor::human(), act: Act::Control(act) });
            t.tick();
        }
        assert!(t.factory.state().acts.contains(&"pause".to_owned()));
        world.runs.borrow_mut().insert("r7".into(), RunFact::Dead);
        for _ in 0..70 {
            t.tick();
        }
        assert_eq!(world.count("start"), 0);
        assert!(matches!(t.factory.state().engine, Course::Paused { .. }));
    }

    #[test]
    fn a_stop_supersedes_a_resume_waiting_for_a_lost_run() {
        let world = World::default();
        world.runs.borrow_mut().insert("r7".into(), RunFact::Live(Beat::default()));
        world.items.borrow_mut().insert("r7".into(), "A".into());
        let mut t = engine(&world);
        t.tick();
        t.factory.act(PersonAct { id: "go".into(), by: Actor::human(), act: Act::Control(ControlAct::Resume) });
        t.tick();
        assert!(!t.factory.state().acts.contains(&"go".to_owned()));
        // As in Host::stop_now, the immediate stop is followed by the queued act.
        world.hangs.set(true);
        t.factory.stop_now(&Actor::human(), &t.clock).unwrap_err();
        t.factory.act(PersonAct { id: "stop".into(), by: Actor::human(), act: Act::Control(ControlAct::StopNow) });
        t.tick();
        world.hangs.set(false);
        world.runs.borrow_mut().insert("r7".into(), RunFact::Dead);
        for _ in 0..70 {
            t.tick();
        }
        assert!(matches!(t.factory.state().engine, Course::Stopped { .. }), "{:?}", world.log());
        assert_eq!(world.count("start"), 0);
    }

    #[test]
    fn a_lost_state_does_not_end_live_runs() {
        let world = World::default();
        for (id, item) in [("r7", "A"), ("r8", "B")] {
            world.runs.borrow_mut().insert(id.into(), RunFact::Live(Beat::default()));
            world.items.borrow_mut().insert(id.into(), item.into());
        }
        let mut t = engine(&world);
        for _ in 0..200 {
            t.tick();
        }
        assert_eq!((world.count("start"), world.count("kill"), world.count("void")), (0, 0, 0), "{:?}", world.log());
        let health = t.tick().health;
        assert!(health.iter().any(|line| line.contains("r7 (the todo A, build)") && line.contains("does not know it")), "{health:?}");
        // A resume waits for both of them.
        t.factory.act(PersonAct { id: "go".into(), by: Actor::human(), act: Act::Control(ControlAct::Resume) });
        world.runs.borrow_mut().insert("r7".into(), RunFact::Dead);
        for _ in 0..200 {
            t.tick();
        }
        assert_eq!((world.count("start"), world.count("kill")), (0, 0));
        world.runs.borrow_mut().insert("r8".into(), RunFact::Dead);
        for _ in 0..70 {
            t.tick();
        }
        assert_eq!((world.count("start"), world.count("kill")), (1, 0));
        assert!(!t.tick().health.iter().any(|line| line.contains("Its files are in")));
        let alerts = &t.factory.state().alerts;
        assert!(alerts["stray:r7"].on && alerts["stray:r7"].text.contains("Its files are in"));
        assert!(alerts["stray:r8"].on);
        t.factory.act(PersonAct { id: "seen".into(), by: Actor::human(), act: Act::Control(ControlAct::CloseAlert { run: "r7".into() }) });
        for _ in 0..70 { t.tick(); }
        assert!(!t.factory.state().alerts.contains_key("stray:r7"));
        assert!(world.disk.borrow().as_ref().unwrap().alerts["stray:r8"].on);
        assert_eq!(world.alerts.borrow().iter().filter(|fold| *fold == "stray:r7").count(), 2, "that it works, and that it ended");
    }

    #[test]
    fn the_reports_of_old_runs_are_not_kept_for_each_tick() {
        let world = World::default();
        let mut t = engine(&world);
        t.tick();
        for n in 1..=20 {
            let report = Report { result: Word::Done, line: "a long line ".repeat(50), ..Report::default() };
            world.runs.borrow_mut().insert(format!("r{n}"), RunFact::Result(Outcome::Good, Some(report), vec!["a flag".into()]));
        }
        t.factory.state.next_run = 30;
        t.factory.others_mono_ms = None;
        t.tick();
        let over = |runs: &BTreeMap<String, RunFact>| runs.values().filter(|fact| **fact == RunFact::Result(Outcome::Good, None, Vec::new())).count();
        assert!(std::mem::size_of::<FolderFact>() < std::mem::size_of::<RunFact>() / 2);
        assert!(t.factory.others.values().filter(|fact| matches!(fact, FolderFact::Result(Outcome::Good))).count() >= 19, "{:?}", t.factory.others);
        // A recovery still needs the individual folder facts. Normal ticks
        // only need the largest number and anything still referenced.
        let mut facts = Facts::default();
        t.factory.repaired = false;
        t.factory.run_facts(&mut facts);
        assert!(over(&facts.runs) >= 19);
        t.factory.repaired = true;
        t.factory.state.items.get_mut("A").unwrap().logged = Some(("s1".into(), "r7".into(), "use".into()));
        t.factory.run_facts(&mut facts);
        assert_eq!(facts.last_run, 20);
        assert!(facts.runs.contains_key("r7") && !facts.runs.contains_key("r20"));
        assert_eq!(over(&facts.runs), 1);
        let shown = &t.factory.facts.as_ref().unwrap().runs;
        assert!(shown.iter().all(|(id, fact)| t.factory.state.runs.contains_key(id) || open(fact)));
        assert!(!shown.contains_key("r20"));
    }

    #[test]
    fn work_that_a_lost_state_began_is_named_and_asked_about() {
        // Its folder is there; or only the list of the starts knows it.
        for folder in [true, false] {
            let world = World::default();
            let mut t = engine(&world);
            t.tick();
            let older = world.disk.borrow().clone().unwrap();
            let run = t.started();
            assert!(!older.runs.contains_key(&run));
            world.runs.borrow_mut().clear();
            if folder {
                let report = Report { result: Word::Done, line: "it is merged".into(), hint: LaneHint { publishes: true, ..LaneHint::default() }, ..Report::default() };
                world.runs.borrow_mut().insert(run.clone(), RunFact::Result(Outcome::Good, Some(report), Vec::new()));
                world.items.borrow_mut().insert(run.clone(), "A".into());
            }
            let mut older = older;
            older.items.get_mut("A").unwrap().hint.publishes = true;
            world.log();
            t.factory = Factory::open(Path::new("works/paint-app-1"), Loaded::Previous(older, "it is not whole".into()), "two", &world);
            let health = t.tick().health;
            assert!(health.iter().all(|line| !line.trim().is_empty() && !line.contains("has ended")), "{health:?}");
            assert!(!folder || t.factory.state().alerts[&format!("stray:{run}")].text.contains(&format!("The run {run} (the todo A, build) has ended")));
            assert!(matches!(t.factory.state().engine, Course::Paused { .. }));
            t.factory.act(PersonAct { id: "go".into(), by: Actor::human(), act: Act::Control(ControlAct::Resume) });
            for _ in 0..70 {
                t.tick();
            }
            assert_eq!(world.count("start"), 0, "{:?}", world.log());
            let state = t.factory.state();
            let ask = state.asked.values().next().unwrap_or_else(|| panic!("no question: {:?}", state.items));
            assert!(ask.new.title == "Run this again? A" && ask.new.reason.contains(&run) && ask.new.reason.contains("it is merged") == folder, "{:?}", ask.new);
        }
    }

    /// A step that publishes, and that a person said yes to.
    fn said_yes(t: &mut Test) -> KeeperState {
        t.tick();
        t.factory.state.items.get_mut("A").unwrap().hint.publishes = true;
        t.factory.state.engine = Course::Running;
        for _ in 0..5 {
            t.tick();
            let asked: Vec<_> = t.factory.state().asked.values().map(|ask| ask.new.clone()).collect();
            for new in asked {
                let key = new.key.clone();
                if t.facts.asks.keepers(&key).is_none() {
                    t.facts.asks.add(new, &Actor::bot("factory"), &t.clock).unwrap();
                }
                let ask = t.facts.asks.keepers(&key).unwrap();
                let (id, rev, open) = (ask.id.clone(), ask.rev, ask.answer.is_none());
                if open {
                    t.facts.asks.answer(&id, rev, Some(1), "", &Actor::human(), 1).unwrap();
                    return t.factory.state().clone();
                }
            }
        }
        panic!("no question: {:?}", t.factory.state());
    }

    #[test]
    fn the_runner_checks_the_decision_and_the_spend_as_they_are_at_launch() {
        use crate::works::{last, store, testing::Temp, world::{Store, trust}};
        use canvas_model::works::keeper::{asks::Asks, trust::Approval};

        let world = World::default();
        let mut t = engine(&world);
        let pause = Course::Paused { by: "you".into(), why: String::new(), since_ms: 1 };
        t.factory.state.engine = pause.clone();
        said_yes(&mut t);
        let id = t.started();
        let state = world.disk.borrow().clone().unwrap();
        let run = &state.runs[&id];
        let temp = Temp::new("launch-decision");
        let dir = temp.join("runs").join(&id);
        let last = last::LastLook { todo: "A".into(), text: "a".into(), yes: Some(state.items["A"].yes_id.clone()), ..Default::default() };
        let spec = spawn::RunSpec { id: id.clone(), item: run.item.clone(), stage: run.stage.clone(), role: run.role, spends: run.spends.clone(), last: Some(last), ..Default::default() };
        spawn::prepare(&dir, &spec, "").unwrap();
        spawn::write_task(&dir, &t.facts.items[0]).unwrap();
        trust(&temp).0.change(None, |a| *a = Some(Approval::default())).unwrap();
        Store::<Asks>::open(temp.join("asks.json")).0.change(None, |a| *a = t.facts.asks.clone()).unwrap();
        let starts = Store::<Starts>::open(temp.join("starts.json")).0;
        let save = |s: &KeeperState| store::save(&temp.join("state.json"), s).unwrap();
        save(&state);
        let mut missed = Vec::new();
        if last::permitted(&dir, &spec).is_ok() { missed.push("missing spend"); }
        starts.change(None, |s| {
            *s = world.starts.borrow().clone();
            s.spent.get_mut(&spec.spends).unwrap().order = Some(last::order(&spec, b"").unwrap());
        }).unwrap();
        last::permitted(&dir, &spec).unwrap();
        // A delayed order can carry variables from another target even
        // when the task file and saved decision agree with each other.
        let mut wrong_target = spec.clone();
        wrong_target.env.extend(canvas_common::env::both(canvas_model::works::ENV_TARGET_HEAD, "other"));
        if last::permitted(&dir, &wrong_target).is_ok() { missed.push("different target sent to worker"); }
        let mut wrong_directory = spec.clone();
        wrong_directory.cwd = temp.join("elsewhere").display().to_string();
        if last::permitted(&dir, &wrong_directory).is_ok() { missed.push("different working folder"); }
        // Seed 1146: another device reopens an older question for this
        // same step after preparation. The latest question still says yes.
        let asks = Store::<Asks>::open(temp.join("asks.json")).0;
        let mut previous = t.facts.asks.list[0].clone();
        previous.id = "q0".into();
        previous.new.key = "ask:start:A:0-old".into();
        let mut heard = state.clone();
        heard.heard.insert(previous.new.key.clone(), previous.rev);
        asks.change(None, |a| a.list.insert(0, previous)).unwrap();
        save(&heard);
        last::permitted(&dir, &spec).unwrap();
        asks.change(None, |a| a.reopen("q0", &Actor::human()).unwrap()).unwrap();
        if last::permitted(&dir, &spec).is_ok() { missed.push("another answer taken back"); }
        asks.change(None, |a| *a = t.facts.asks.clone()).unwrap();
        for cause in ["pause", "stop", "emergency", "hold", "aside", "no", "target", "try", "revision"] {
            let mut now = state.clone();
            let item = now.items.get_mut("A").unwrap();
            match cause {
                "pause" => now.engine = pause.clone(),
                "stop" => now.engine = Course::Stopped { by: "you".into(), since_ms: 1 },
                "emergency" => now.emergency = true,
                "hold" => item.hold = Some(Default::default()),
                "aside" => item.aside = Some("not now".into()),
                "no" => item.yes = None,
                "target" => item.thing.target = "replacement".into(),
                "try" => item.yes_free += 1,
                "revision" => item.yes_id.push('0'),
                _ => unreachable!(),
            }
            save(&now);
            if last::permitted(&dir, &spec).is_ok() { missed.push(cause); }
        }
        save(&state);
        // The state and the order still agree if the same faulty decision
        // left out both the yes and its spend. The hard limit is independent.
        let mut bare = state.clone();
        let maker = bare.runs.get_mut(&id).unwrap();
        maker.spends.clear();
        maker.yes = None;
        bare.items.get_mut("A").unwrap().yes = None;
        save(&bare);
        let order = spawn::RunSpec { last: None, spends: String::new(), ..spec.clone() };
        if last::permitted(&dir, &order).is_ok() { missed.push("unfunded outside action"); }
        save(&state);
        let stripped = spawn::RunSpec { last: None, ..spec.clone() };
        if last::permitted(&dir, &stripped).is_ok() { missed.push("missing last look"); }
        let other = dir.with_file_name("r9999");
        if last::permitted(&other, &spec).is_ok() { missed.push("different claim folder"); }
        starts.change(None, |s| s.spent.get_mut(&spec.spends).unwrap().run = "r9999".into()).unwrap();
        if last::permitted(&dir, &spec).is_ok() { missed.push("another run spent it"); }
        assert!(missed.is_empty(), "launched despite {missed:?}");
    }

    #[test]
    fn a_yes_that_the_list_of_the_starts_has_starts_nothing_again() {
        // The state knows the run and nobody saw it; or it does not know it.
        for known in [true, false] {
            let world = World::default();
            let mut t = engine(&world);
            // Not before the question: the first run would take the place.
            t.factory.state.engine = Course::Paused { by: "you".into(), why: String::new(), since_ms: 1 };
            let asked = said_yes(&mut t);
            let run = t.started();
            assert!(world.starts.borrow().spent.values().any(|spent| spent.run == run && spent.item == "A"), "before the program starts");
            let state = if known { world.disk.borrow().clone().unwrap() } else { asked };
            assert_eq!(state.runs.get(&run).map(|run| run.seen), known.then_some(false));
            // It worked and ended, and its folder and its record are gone.
            world.runs.borrow_mut().clear();
            world.log();
            t.factory = Factory::open(Path::new("works/paint-app-1"), Loaded::Good(state), "two", &world);
            for _ in 0..70 {
                t.tick();
            }
            assert_eq!(world.count("start"), 0, "{known}: {:?}", world.log());
            let state = t.factory.state();
            let ask = state.asked.values().next().unwrap_or_else(|| panic!("no question: {:?}", state.items));
            assert!(ask.new.title == "Run this again? A" && ask.new.reason.contains(&run), "{:?}", ask.new);
        }
    }

    #[test]
    fn a_list_of_starts_that_is_older_or_gone_frees_no_yes() {
        // (what became of the list, whether it is known as damaged, whether a
        // saved state saw the entry)
        for (gone, damaged, saw) in [(true, false, true), (false, true, false), (false, false, true), (false, false, false)] {
            let world = World::default();
            let mut t = engine(&world);
            t.factory.state.engine = Course::Paused { by: "you".into(), why: String::new(), since_ms: 1 };
            said_yes(&mut t);
            let before = world.starts.borrow().clone();
            assert!(before.seq > 0, "it is there before the first start");
            let run = t.started();
            if saw {
                t.tick();
            }
            let mut state = world.disk.borrow().clone().unwrap();
            let rec = state.runs.get_mut(&run).unwrap();
            (rec.seen, rec.phase) = (false, Phase::Intended);
            // Its folder is gone, too.
            world.runs.borrow_mut().clear();
            *world.starts.borrow_mut() = if gone { Starts::default() } else { before };
            world.older_list.set(damaged);
            world.log();
            t.factory = Factory::open(Path::new("works/paint-app-1"), Loaded::Good(state), "two", &world);
            for _ in 0..70 {
                t.tick();
            }
            assert_eq!(world.count("start"), 0, "{gone} {damaged} {saw}: {:?}", world.log());
            assert!(t.factory.state().asked.values().any(|ask| ask.new.title == "Run this again? A"), "{gone} {damaged} {saw}: {:?}", t.factory.state().items);
        }
    }

    #[test]
    fn pending_preparation_obeys_a_pause() {
        pending_preparation_obeys(Act::Control(ControlAct::Pause));
    }

    #[test]
    fn pending_preparation_obeys_a_hold() {
        pending_preparation_obeys(Act::Queue { item: "A".into(), act: canvas_model::works::QueueAct::Hold { why: "wait".into(), until_ms: None } });
    }

    fn pending_preparation_obeys(act: Act) {
        let world = World::default();
        let mut t = engine(&world);
        t.factory.state.engine = Course::Paused { by: "you".into(), why: String::new(), since_ms: 1 };
        said_yes(&mut t);
        world.not_yet.set(10);
        t.tick();
        assert!(!t.factory.waiting.is_empty());
        t.factory.act(PersonAct { id: "wait".into(), by: Actor::human(), act });
        world.not_yet.set(0);
        for _ in 0..70 {
            t.tick();
        }
        assert_eq!(world.count("start"), 0, "{:?}", world.log());
    }

    #[test]
    fn pending_preparation_rechecks_the_forge_before_launch() {
        let world = World::default();
        let mut t = engine(&world);
        t.factory.state.engine = Course::Paused { by: "you".into(), why: String::new(), since_ms: 1 };
        t.facts.items[0].thing.pulls.insert("octo/paint#5".into(), "c1".into());
        said_yes(&mut t);
        world.not_yet.set(10);
        t.tick();
        assert!(!t.factory.waiting.is_empty());
        world.not_yet.set(0);
        t.facts.items[0].thing.pulls.clear();
        for _ in 0..5 {
            t.tick();
        }
        assert_eq!(world.count("start"), 0);
        t.facts.items[0].thing.pulls.insert("octo/paint#5".into(), "c1".into());
        t.started();
        assert_eq!(t.facts.asks.list.len(), 1);
    }

    #[test]
    fn a_run_that_this_service_never_started_gives_its_yes_back() {
        let world = World::default();
        let mut t = engine(&world);
        t.factory.state.engine = Course::Paused { by: "you".into(), why: String::new(), since_ms: 1 };
        said_yes(&mut t);
        world.not_yet.set(1_000);
        for _ in 0..5 {
            t.tick();
        }
        assert!(t.factory.state().runs.values().any(|run| run.active() && !run.spends.is_empty()) && world.count("start") == 0, "it waits for its folder");
        t.factory.act(PersonAct { id: "stop".into(), by: Actor::human(), act: Act::Control(ControlAct::StopNow) });
        for _ in 0..5 {
            t.tick();
        }
        assert!(!t.factory.state().runs.values().any(RunRec::active));
        world.not_yet.set(0);
        t.factory.act(PersonAct { id: "go".into(), by: Actor::human(), act: Act::Control(ControlAct::Resume) });
        t.started();
        assert_eq!(t.facts.asks.list.len(), 1);
    }

    #[test]
    fn a_run_without_its_result_and_its_claim_is_asked_about_and_not_started_again() {
        for (never, starts) in [(false, 0), (true, 1)] {
            let world = World::default();
            let mut t = engine(&world);
            t.factory.state.engine = Course::Paused { by: "you".into(), why: String::new(), since_ms: 1 };
            said_yes(&mut t);
            let run = t.started();
            let mut state = world.disk.borrow().clone().unwrap();
            // The state from before its start: the program was fast.
            let rec = state.runs.get_mut(&run).unwrap();
            assert!(!rec.spends.is_empty());
            (rec.phase, rec.seen) = (Phase::Intended, false);
            world.runs.borrow_mut().insert(run.clone(), if never { RunFact::Void } else { RunFact::Unclaimed });
            world.items.borrow_mut().insert(run.clone(), "A".into());
            if never {
                world.never.borrow_mut().insert(run.clone());
            }
            world.log();
            // The second service finds the claim that the first one made.
            for owner in ["two", "three"] {
                t.factory = Factory::open(Path::new("works/paint-app-1"), Loaded::Good(state.clone()), owner, &world);
                for _ in 0..5 {
                    t.tick();
                }
            }
            let asked = t.factory.state().asked.values().filter(|ask| ask.new.title.starts_with("Run this again?")).count();
            assert_eq!((world.count("start") > 0, asked), (starts > 0, usize::from(!never)), "{never}: {:?}", world.log());
        }
    }

    #[test]
    fn the_list_forgets_only_what_the_copies_on_the_disk_do_not_have() {
        use canvas_model::works::keeper::queue::ItemRec;
        let world = World::default();
        let mut t = engine(&world);
        t.tick();
        // The last state was deleted between two saves: the copy before it is
        // still the old one, and this service saw none of it.
        let old = KeeperState { items: [("A".to_owned(), ItemRec { yes_id: "k@1".into(), ..ItemRec::default() })].into(), ..KeeperState::default() };
        world.before.replace(Some(old));
        world.starts.borrow_mut().spend("A|k@1|0", "r50", "A", 0, None).unwrap();
        t.factory.state.runs.insert("r60".into(), RunRec { item: Some("A".into()), spends: "A|z@1|0".into(), ..RunRec::default() });
        t.factory.count("r60", &t.facts, &t.clock, None).unwrap();
        assert!(world.starts.borrow().spent.contains_key("A|k@1|0"));
        // And nothing at all without both.
        world.before.replace(None);
        t.factory.count("r60", &t.facts, &t.clock, None).unwrap();
        assert!(world.starts.borrow().spent.contains_key("A|k@1|0"));
        world.before.replace(Some(KeeperState::default()));
        t.factory.count("r60", &t.facts, &t.clock, None).unwrap();
        assert!(!world.starts.borrow().spent.contains_key("A|k@1|0"));
    }

    #[test]
    fn a_damaged_state_gives_the_pause_of_a_person_its_reason() {
        let world = World::default();
        let state = KeeperState { version: STATE_VERSION, engine: Course::Paused { by: "you".into(), why: String::new(), since_ms: 1 }, ..KeeperState::default() };
        let factory = Factory::open(Path::new("works/paint-app-1"), Loaded::Previous(state, "cut".into()), "two", &world);
        assert!(matches!(&factory.state().engine, Course::Paused { why, .. } if why.contains("was damaged")), "{:?}", factory.state().engine);
    }

    #[test]
    fn a_lost_run_with_a_yes_is_taken_back_when_its_files_say_the_same() {
        for (strange, ended) in [(false, false), (false, true), (true, true)] {
            let world = World::default();
            let mut t = engine(&world);
            t.factory.state.engine = Course::Paused { by: "you".into(), why: String::new(), since_ms: 1 };
            let older = said_yes(&mut t);
            let run = t.started();
            let report = Report { result: Word::Done, line: "it is merged".into(), hint: LaneHint { publishes: true, ..LaneHint::default() }, ..Report::default() };
            let end = RunFact::Result(Outcome::Good, Some(report), Vec::new());
            world.runs.borrow_mut().insert(run.clone(), if ended { end.clone() } else { RunFact::Live(Beat::default()) });
            world.items.borrow_mut().insert(run.clone(), "A".into());
            world.strange.set(strange);
            world.log();
            t.factory = Factory::open(Path::new("works/paint-app-1"), Loaded::Good(older), "two", &world);
            for _ in 0..70 {
                t.tick();
            }
            if !ended {
                assert!(t.factory.state().runs[&run].active());
                world.runs.borrow_mut().insert(run.clone(), end);
                t.tick();
            }
            let state = t.factory.state();
            assert_eq!((world.count("start"), world.count("kill")), (0, 0), "{:?}", world.log());
            assert_eq!((state.runs.get(&run).is_some_and(|run| run.phase == Phase::Ended(Outcome::Good)), state.asked.values().any(|ask| ask.new.title.starts_with("Run this again?"))), (!strange, strange), "{strange} {ended}: {:?}", state.asked);
        }
    }

    #[test]
    fn a_used_yes_is_kept_as_long_as_a_state_can_have_it() {
        let mut starts = Starts::default();
        starts.spend("A|k|0", "r1", "A", 0, None).unwrap();
        starts.spend("B|k|0", "r2", "B", 0, None).unwrap();
        assert!(starts.spend("A|k|0", "r1", "A", 9, None).is_ok(), "the same start again");
        assert!(starts.spend("A|k|0", "r3", "A", 9, None).unwrap_err().contains("the run r1 already used"));
        use canvas_model::works::keeper::queue::ItemRec;
        let with = |yes: &str, run: &str| Uses::of(&KeeperState { items: [("A".to_owned(), ItemRec { yes_id: yes.into(), ..ItemRec::default() })].into(), runs: [(run.to_owned(), RunRec::default())].into(), ..KeeperState::default() });
        starts.spend("A|k@1|0", "r5", "A", 9, None).unwrap();
        assert_eq!(starts.seq, 3);
        // One of the two saved states has it: its run, or the yes.
        starts.forget_spent([&with("k@1", "r9"), &with("other@1", "r2")]);
        assert_eq!(starts.spent.keys().collect::<Vec<_>>(), ["A|k@1|0", "B|k|0"]);
        starts.forget_spent([&with("other@1", "r9"), &with("other@1", "r9")]);
        assert!(starts.spent.is_empty() && starts.seq == 3, "however old it is, only they decide");
    }

    #[test]
    fn an_older_state_does_not_end_the_run_that_it_does_not_know() {
        let world = World::default();
        let mut t = engine(&world);
        t.tick();
        let older = world.disk.borrow().clone();
        world.runs.borrow_mut().insert("r40".into(), RunFact::Live(Beat::default()));
        world.items.borrow_mut().insert("r40".into(), "B".into());
        *world.disk.borrow_mut() = older;
        world.log();
        t.factory = open_with(&world, "two");
        for _ in 0..200 {
            t.tick();
        }
        assert_eq!(world.count("kill r40"), 0, "{:?}", world.log());
        assert!(matches!(t.factory.state().engine, Course::Paused { .. }));
        assert!(!t.factory.knows_its_runs() && t.factory.stray_ids().contains("\"r40\""), "no folder is deleted");
        // A person's stop ends it.
        t.factory.act(PersonAct { id: "stop".into(), by: Actor::human(), act: Act::Control(ControlAct::StopNow) });
        for _ in 0..3 {
            t.tick();
        }
        assert!(world.count("kill r40") > 0);
    }

    #[test]
    fn a_run_whose_step_has_a_newer_run_is_ended() {
        let world = World::default();
        let mut t = engine(&world);
        t.started();
        world.runs.borrow_mut().insert("r0".into(), RunFact::Live(Beat::default()));
        world.items.borrow_mut().insert("r0".into(), "A".into());
        t.factory = open_with(&world, "two");
        for _ in 0..3 {
            t.tick();
        }
        assert!(world.count("kill r0") > 0 && t.factory.state().engine == Course::Running);
    }

    #[test]
    fn a_step_that_ends_at_once_does_not_start_for_ever() {
        let world = World::default();
        let mut t = engine(&world);
        world.ends.set(true);
        // Two hours, and a restart of the engine in the middle.
        for n in 0..7_200 {
            if n == 3_600 {
                t.factory = open_with(&world, "two");
            }
            t.tick();
        }
        let starts = world.log.borrow().iter().filter(|line| line.starts_with("start ")).count();
        assert!((1..=SLOW).contains(&starts), "{starts} starts");
    }

    #[test]
    fn too_many_starts_are_held_until_a_person_says_go() {
        let mut starts = Starts::default();
        for n in 0..QUICK as u64 {
            assert_eq!(starts.add("step A", &format!("r{n}"), 1_000 + n, None), Ok(()));
        }
        assert_eq!(starts.add("step A", "r3", 2_000, None), Ok(()), "the same run again");
        let why = starts.add("step A", "r90", 2_000, None).unwrap_err();
        assert!(why.contains("10 times in 10 minutes"), "{why}");
        // Time does not end it, and others start.
        assert!(starts.add("step A", "r91", 10 * SLOW_MS, None).is_err());
        assert_eq!(starts.add("step B", "r92", 2_000, None), Ok(()));
        assert!(!starts.release(Some("step B")) && starts.release(Some("step A")));
        assert_eq!(starts.add("step A", "r93", 2_000, None), Ok(()));
        // Slowly, for a step.
        for n in 1..SLOW as u64 {
            assert_eq!(starts.add("step A", &format!("s{n}"), 2_000 + n * 11 * 60_000, None), Ok(()), "{n}");
        }
        assert!(starts.add("step A", "s99", 2_000 + 330 * 60_000, None).unwrap_err().contains("6 hours"));
        // A loop each minute is no fault.
        for n in 0..300 {
            assert_eq!(starts.add("loop links", &format!("l{n}"), n * 60_000, None), Ok(()));
        }
    }

    #[test]
    fn a_held_step_starts_after_a_person_resumed_and_the_alert_comes_once() {
        let world = World::default();
        let mut t = engine(&world);
        let mut full = Starts::default();
        (0..QUICK).for_each(|n| full.add("step A", &format!("x{n}"), t.clock.wall_ms, None).unwrap());
        *world.starts.borrow_mut() = full;
        for _ in 0..10 {
            t.tick();
        }
        assert_eq!((world.count("start"), world.alerts.borrow().iter().filter(|fold| *fold == "starts:step A").count()), (0, 1));
        assert!(t.tick().health.iter().any(|line| line.contains("nothing of it starts")));
        t.factory.act(PersonAct { id: "go".into(), by: Actor::human(), act: Act::Control(ControlAct::Resume) });
        t.started();
    }

    #[test]
    fn a_run_whose_folder_and_record_are_gone_is_not_over() {
        let world = World::default();
        let mut t = engine(&world);
        let run = t.started();
        t.tick();
        world.runs.borrow_mut().remove(&run);
        world.log();
        for _ in 0..600 {
            t.tick();
        }
        assert_eq!(world.count("start"), 0, "its worker can still live");
        assert!(t.factory.state().runs[&run].active());
    }

    #[test]
    fn a_run_that_is_made_a_little_later_is_the_same_run() {
        let world = World::default();
        let mut t = engine(&world);
        world.not_yet.set(4);
        for _ in 0..8 {
            t.tick();
        }
        assert_eq!((world.count("start"), t.factory.state().runs.len()), (1, 1), "{:?}", t.factory.state().runs);
    }

    #[test]
    fn a_run_that_cannot_be_made_says_why() {
        let world = World::default();
        let mut t = engine(&world);
        world.no_program.set(true);
        for _ in 0..6 {
            t.tick();
        }
        assert_eq!(world.count("start"), 0);
        let state = t.factory.state();
        assert!(state.runs.values().any(|run| matches!(&run.phase, Phase::Ended(outcome) if format!("{outcome:?}").contains("was not found"))), "{:?}", state.runs);
    }

    #[test]
    fn the_state_file_of_an_engine_survives_a_restart() {
        let temp = crate::works::testing::Temp::new("engine-state");
        let (runs, loaded) = Runs::open(Path::new("atelier"), &temp);
        assert!(matches!(loaded, Loaded::None));
        runs.save(&KeeperState { version: STATE_VERSION, seq: 1, owner: "one".into(), ..KeeperState::default() }).unwrap();
        let (second, loaded) = Runs::open(Path::new("atelier"), &temp);
        assert!(matches!(loaded, Loaded::Good(state) if state.seq == 1));
        second.save(&KeeperState { version: STATE_VERSION, seq: 2, owner: "two".into(), ..KeeperState::default() }).unwrap();
        assert_eq!(runs.save(&KeeperState { version: STATE_VERSION, seq: 2, owner: "one".into(), ..KeeperState::default() }), Err(WriteError::Lost));
        assert_eq!(runs.all().unwrap(), Vec::<PathBuf>::new());
        assert_eq!(runs.look(&temp.join("runs").join("r1")), RunFact::Void, "it has no folder, so nobody can start it");
    }
}
