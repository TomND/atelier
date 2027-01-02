//! The real world of one factory: its files, its todos and its programs, as
//! facts for the core, and the core's effects done in them.
//!
//! What cannot be read is an error, never "nothing": without the todo book,
//! the approval or the group's folder there are no facts and no decision.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use canvas_model::todos::{Actor, ActorKind, Ctx, Level, NewTodo, Status, TodoBook, TodoEvent, TodoOp, Via};
use canvas_model::works::keeper::always::ALWAYS;
use canvas_model::works::keeper::asks::{Asks, LIST_LINES, meant};
use canvas_model::works::keeper::budget::Sample;
use canvas_model::works::keeper::checklist::{self, CheckLine};
use canvas_model::works::keeper::lanes::Seen;
use canvas_model::works::keeper::resources::ResourceFact;
use canvas_model::works::keeper::spec::{About, AlertKind, EngineFile, MAX_STARTS, May, Program, Watch};
use canvas_model::works::keeper::standing::{self, LogLine, Standing, StandingAction};
use canvas_model::works::keeper::queue::{NeedState, WorkItem};
use canvas_model::works::keeper::state::{Act, Effect, Facts, KeeperState, Outcome, Phase, Role, RunFact, RunRec, STATE_VERSION, Stop, What};
use canvas_model::works::keeper::trust::{Approval, effective, files_to_hash, fingerprint, parts};
use canvas_model::works::keeper::watched::{self, FileAct};
use canvas_model::works::keeper::{Clock, KEEPER, file};
use canvas_model::works::ops::{LineAnswer, StandingAct};
use canvas_model::works::{Ask, BriefSpec, ControlAct, Finding, NewAsk, Op, TellKind};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::changes::{self, Shared, Shot};
use super::engine::{Applied, Hands, NotMade, Runs, Starts, Whose};
use super::last::LastLook;
use super::making::{self, Place};
use super::messages::{Around, Event, Messages};
use super::passed::{self, Wanted};
use super::person::Doing;
use super::record::{Decided, Recorder};
use super::store::{self, Loaded, WriteError};
use crate::paths::now_ms;
use super::{Registration, args, book, is_there, outward, small, spawn};

/// `<group folder>/.canvas/factory.yaml`.
pub const FILE: &str = "factory.yaml";
const VERSION: u32 = 1;
/// In the folder of a run: its group's folder before it.
const LOOKS: &str = "looks";

/// A look that is younger can be of a run that `active` does not have yet.
const LOOK_STAYS: Duration = Duration::from_secs(10 * 60);
/// Skip small inventories and the rule-only copies left by a previous pass.
const THIN_LOOK: u64 = 2 << 10;
/// Keys of effects that a store remembers.
const MAX_APPLIED: usize = 500;
/// The largest named file that is hashed.
const MAX_HASHED: u64 = 64 << 20;
/// Of a checklist; a larger one is not read.
const MAX_LIST: u64 = 1 << 20;
/// The characters of one rule.
const MAX_RULE: usize = 1_000;
const SLOW_EVERY: Duration = Duration::from_secs(10);
const METER_EVERY: Duration = Duration::from_secs(60);
/// How often the forge is asked, and how old its answer may be.
const PASSED_EVERY: Duration = Duration::from_secs(60);
const PASSED_OLD: Duration = Duration::from_secs(3 * 60);
const SMALL_LIMIT_MS: u64 = 10_000;

/// Why the todo book did not change.
#[derive(Debug, PartialEq)]
pub enum BookError {
    /// It cannot be read or written now.
    Now(String),
    /// It does not take this change.
    Refused(String),
}

/// A change of a todo book: all or nothing.
pub type Change<'a> = dyn FnMut(&mut TodoBook) -> Result<Vec<TodoEvent>, String> + 'a;

/// What a change of the book is, for its log.
#[derive(Debug, Default)]
pub struct Said {
    pub key: String,
    pub by: Actor,
    pub ops: Vec<serde_json::Value>,
}

impl Said {
    fn of(key: &str, ops: &[TodoOp]) -> Said {
        Said { key: key.into(), by: Actor::bot(KEEPER), ops: ops.iter().map(|op| serde_json::json!(op)).collect() }
    }
}

/// What the service does for a factory.
pub trait Outside: Send + Sync {
    /// The todo book of the factory's canvas.
    fn book(&self) -> Result<Arc<TodoBook>, String>;
    /// `Ok` only when the book has it on the disk. Until then it is `Now`, and
    /// a change with a key is safe to repeat.
    fn change(&self, change: &mut Change) -> Result<(), BookError>;
    /// [`Outside::change`] with a line in the log of the book.
    fn change_as(&self, change: &mut Change, _said: &Said) -> Result<(), BookError> {
        self.change(change)
    }
    /// The state and the checks of a pull request, as the forge says it
    /// ([`passed::FIELDS`]). It can take a minute.
    fn pull_request(&self, _pr: &canvas_model::prs::PrRef) -> Result<String, String> {
        Err("nobody can ask the forge".into())
    }
    /// The file of the todo book, for the runners.
    fn book_file(&self) -> Option<PathBuf> {
        None
    }
    /// An event for the group.
    fn event(&self, kind: &str, data: serde_json::Value);
    /// Sends the brief of `day` (`2027-01-15`), at most once for each day.
    /// `false`: the page that it is made from is not there yet.
    fn brief(&self, _day: &str, _words: u32) -> Result<bool, String> {
        Ok(false)
    }
    /// A report for the person (the Outbox). `key`: the same report again is
    /// the same one.
    fn report(&self, _key: &str, _title: &str, _text: &str, _now_ms: u64) -> Result<(), String> {
        Ok(())
    }

    /// The words of the brief, for those that get it outside Atelier.
    fn brief_words(&self, _words: u32) -> Option<String> {
        None
    }

    fn chat_context(&self) -> Option<String> { None }
    fn lead_terminal(&self, _id: &str) -> bool { false }
}

/// The key of an effect with the mark of its content. A state that begins
/// anew counts from the start, so the same key can come for something else.
pub(super) struct Once<'a> {
    key: &'a str,
    mark: String,
}

impl<'a> Once<'a> {
    fn of(effect: &'a Effect) -> Result<Once<'a>, String> {
        let content = serde_json::to_vec(&effect.what).map_err(|e| e.to_string())?;
        Ok(Once { key: &effect.key, mark: Sha256::digest(content).iter().take(8).map(|b| format!("{b:02x}")).collect() })
    }

    /// What a store keeps of it.
    fn entry(&self) -> String {
        format!("{} {}", self.key, self.mark)
    }

    /// Whether `known` is this key (`Some`), and with this content. One from
    /// before the marks counts as the same.
    fn is(&self, known: &str) -> Option<bool> {
        match known.strip_prefix(self.key)? {
            "" => Some(true),
            rest => rest.strip_prefix(' ').filter(|mark| mark.len() == self.mark.len() && mark.bytes().all(|b| b.is_ascii_hexdigit())).map(|mark| mark == self.mark),
        }
    }
}

/// A store with the effects that are in it ([`Once::entry`]).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept<T> {
    version: u32,
    value: T,
    applied: Vec<String>,
}

/// A file that each change writes first.
pub(super) struct Store<T> {
    path: PathBuf,
    kept: Mutex<Result<Kept<T>, String>>,
}

impl<T: Clone + Default + Serialize + DeserializeOwned> Store<T> {
    pub fn open(path: PathBuf) -> (Store<T>, Option<String>) {
        let (kept, older) = match store::load::<Kept<T>>(&path, VERSION) {
            Loaded::None => (Ok(Kept { version: VERSION, ..Kept::default() }), None),
            Loaded::Good(kept) => (Ok(kept), None),
            Loaded::Previous(kept, why) => (Ok(kept), Some(why)),
            Loaded::Refused(why) => (Err(why), None),
        };
        (Store { path, kept: Mutex::new(kept) }, older)
    }

    pub fn get(&self) -> Result<T, String> {
        lock(&self.kept).as_ref().map(|kept| kept.value.clone()).map_err(Clone::clone)
    }

    /// Why this effect can never go in: its key is known for something else.
    fn taken(&self, once: &Once) -> Option<String> {
        let held = lock(&self.kept);
        let other = held.as_ref().is_ok_and(|kept| kept.applied.iter().rev().find_map(|known| once.is(known)) == Some(false));
        other.then(|| format!("{} has something else with the key {} already, so this was not done", self.path.file_name().unwrap_or_default().to_string_lossy(), once.key))
    }

    /// Changes it on the disk first. `once`: at most once for each key;
    /// something else with a known key is an error ([`Store::taken`]).
    pub fn change<R>(&self, once: Option<&Once>, change: impl FnOnce(&mut T) -> R) -> Result<Option<R>, String> {
        if let Some(why) = once.and_then(|once| self.taken(once)) {
            return Err(why);
        }
        let mut held = lock(&self.kept);
        let kept = held.as_ref().map_err(Clone::clone)?;
        if once.is_some_and(|once| kept.applied.iter().any(|known| once.is(known).is_some())) {
            return Ok(None);
        }
        let mut next = kept.clone();
        let result = change(&mut next.value);
        next.applied.extend(once.map(Once::entry));
        let over = next.applied.len().saturating_sub(MAX_APPLIED);
        next.applied.drain(..over);
        store::save(&self.path, &next).map_err(|e| format!("{} cannot be written: {e}", self.path.display()))?;
        *held = Ok(next);
        Ok(Some(result))
    }
}

/// When something was looked at, by both clocks: on some systems the first one
/// stands still while the computer sleeps.
#[derive(Clone, Copy)]
struct Looked(Instant, u64);

impl Looked {
    fn now() -> Looked {
        Looked(Instant::now(), now_ms())
    }

    /// A new look is due, so also at once after a sleep.
    fn due(self, every: Duration, wall_ms: u64) -> bool {
        self.0.elapsed() >= every || u128::from(wall_ms.saturating_sub(self.1)) >= every.as_millis()
    }
}

/// What takes too long for a tick, measured on a thread of its own.
#[derive(Default)]
struct Slow {
    ticks: Option<(u64, u64)>,
    machine: canvas_model::works::MachineView,
    busy: bool,
    at: Option<Looked>,
    meters_at: Option<Looked>,
    guards: BTreeMap<String, Option<f64>>,
    resources: BTreeMap<String, ResourceFact>,
    meters: BTreeMap<String, Sample>,
    /// Meters and alerts that did not work, by name.
    failed: BTreeMap<String, String>,
}

/// The checks that passed, and when the forge was asked.
#[derive(Default)]
struct Passed {
    busy: bool,
    at: Option<Instant>,
    /// What was asked, and the approved folders: an answer to another question
    /// says nothing.
    of: (Vec<Wanted>, Vec<String>),
    said: passed::Said,
}

#[derive(Default)]
struct Looks {
    /// Runs with a thread that looks.
    busy: BTreeSet<String>,
    /// The folder before a run that has not started.
    before: BTreeMap<String, Result<Shot, String>>,
    seen: BTreeMap<String, Seen>,
    /// Runs that ended and wait for other runs, which name the same file that
    /// must stay as it is: what those leave says whose the change is.
    waits: BTreeMap<String, BTreeSet<String>>,
    /// The runs that work, and those that ended well: when each began.
    runs: BTreeMap<String, u64>,
    active: BTreeSet<String>,
    /// Those of `seen` that the last facts had.
    told: BTreeSet<String>,
    /// Runs of which nobody can say what they changed, and why.
    failed: BTreeMap<String, String>,
}

impl Looks {
    fn keep(&mut self, state: &KeeperState) {
        let active = |run: &String| state.runs.get(run).is_some_and(RunRec::active);
        self.before.retain(|run, _| active(run));
        self.seen.retain(|run, _| active(run));
        self.waits.retain(|run, _| active(run));
        self.active = state.runs.iter().filter(|(_, run)| run.active()).map(|(id, _)| id.clone()).collect();
        self.runs = state.runs.iter().filter(|(_, run)| run.active() || run.phase == Phase::Ended(Outcome::Good)).map(|(id, run)| (id.clone(), run.started_ms)).collect();
        // A line for a person stays while the state knows the run.
        self.failed.retain(|run, _| state.runs.contains_key(run));
    }
}

/// The file of the factory, as it was read last.
#[derive(Default)]
struct Live {
    stamp: Option<Stamp>,
    file: Option<EngineFile>,
    findings: Vec<Finding>,
    /// Why the file of now is not used.
    broken: Option<String>,
}

/// What an alert says when its own text cannot be checked for secrets.
const NO_TEXT: &str = "Something needs you: see Atelier. The text is not here, because the store of secrets cannot be read.";
/// So long after its time limit nobody waits for the end of a run any more.
const LIMIT_LATE_MS: u64 = 2 * 60_000;

/// When, of which names, and what.
type Hashed = (Instant, Vec<String>, BTreeMap<String, String>);

pub struct World {
    home: PathBuf,
    reg: Registration,
    /// `<home>/works/<key>`.
    dir: PathBuf,
    folder: PathBuf,
    runs: Runs,
    outside: Arc<dyn Outside>,
    trust: Store<Option<Approval>>,
    asks: Store<Asks>,
    starts: Store<Starts>,
    /// The list of the starts was damaged or gone when it was opened.
    starts_older: bool,
    messages: Messages,
    recorder: Mutex<Recorder>,
    live: Mutex<Live>,
    /// The approved version of this tick.
    file: Mutex<EngineFile>,
    slow: Arc<Mutex<Slow>>,
    hashed: Mutex<Option<Hashed>>,
    /// What is different from the approved file, readable.
    different: Mutex<Option<(String, Vec<String>)>>,
    /// What other factories of this service use.
    others: Mutex<Others>,
    /// The looks at the folder before and after the runs of makers.
    looks: Arc<Mutex<Looks>>,
    passed: Arc<Mutex<Passed>>,
    /// Conversation ids by run.
    sessions: Mutex<BTreeMap<String, String>>,
    older: Vec<String>,
}

impl World {
    /// `exe`: the stable copy of `atelier`. Also gives the state for the engine.
    pub fn open(home: &Path, reg: &Registration, exe: &Path, outside: Arc<dyn Outside>) -> (World, Loaded<KeeperState>) {
        let dir = super::dir(home, &reg.key);
        let (runs, state) = Runs::open(exe, &dir);
        let (trust, a) = trust(&dir);
        let (asks, b) = Store::open(dir.join("asks.json"));
        let (starts, c) = Store::open(dir.join("starts.json"));
        // An answer that a person took back can be in the older one.
        let state = match (state, &b) {
            (Loaded::Good(state), Some(why)) => Loaded::Previous(state, format!("the questions: {why}")),
            (state, _) => state,
        };
        let world = World {
            home: home.to_owned(),
            folder: PathBuf::from(&reg.folder),
            reg: reg.clone(),
            runs,
            outside,
            trust,
            asks,
            starts,
            starts_older: c.is_some(),
            messages: Messages::open(&dir),
            recorder: Mutex::new(Recorder::new(&dir)),
            live: Mutex::default(),
            file: Mutex::default(),
            slow: Arc::default(),
            hashed: Mutex::default(),
            different: Mutex::default(),
            others: Mutex::default(),
            looks: Arc::default(),
            passed: Arc::default(),
            sessions: Mutex::default(),
            older: b.into_iter().chain(c).map(|why| format!("An older version of a file is used: {why}")).chain(a).collect(),
            dir,
        };
        (world, state)
    }

    fn place(&self) -> Place<'_> {
        Place { home: &self.home, key: &self.reg.key, folder: &self.folder }
    }

    /// Before each tick: what other factories use.
    pub fn others(&self, others: Others) {
        *lock(&self.others) = others;
    }

    /// The resources of `file`. One that nobody looked at yet is not free.
    fn resources(&self, file: &EngineFile, measured: &BTreeMap<String, ResourceFact>) -> BTreeMap<String, ResourceFact> {
        let others = lock(&self.others);
        let of = |id: &String| {
            let mut fact = measured.get(id).cloned().unwrap_or_else(|| ResourceFact { outside: Some(canvas_model::works::keeper::resources::UNCHECKED.into()), ready: None });
            if let Some(by) = others.used.get(id).or(others.unknown.as_ref()) {
                fact.outside = Some(by.clone());
            }
            (id.clone(), fact)
        };
        file.more.resources.keys().map(of).collect()
    }

    /// What a window offers for an approval; the whole file, when none is approved.
    fn to_offer(&self, approval: Option<&Approval>, difference: Option<(String, Vec<String>)>) -> Option<(String, Vec<String>)> {
        if approval.is_some() {
            return difference;
        }
        to_approve(&self.folder).ok().map(|(.., fingerprint)| (fingerprint, vec!["nothing is approved: look at the whole file".into()]))
    }

    /// All that the core does not get from the engine itself.
    pub fn facts(&self, state: &KeeperState, clock: &Clock) -> Result<Facts, String> {
        if !self.folder.is_dir() {
            return Err(format!("the folder {} is not there", self.folder.display()));
        }
        let file = self.live_file()?;
        let approval = self.trust.get()?;
        let now = effective(&file, approval.as_ref(), &self.hashes(&file, approval.as_ref(), false)?);
        *lock(&self.file) = now.file.clone();
        *lock(&self.different) = self.to_offer(approval.as_ref(), now.difference);
        let todos = self.outside.book()?;
        let mut items = book::items(&todos, &self.reg.group, clock.wall_ms, &now.file.more.owners, &now.file.more.at_once);
        for item in &mut items {
            // Not in another place: whoever named the stage said that it needs it.
            if let Some(stage) = item.stage.as_ref().filter(|stage| now.file.work_stage(stage).is_none()) {
                item.needs.push((format!("the stage {stage}, which {FILE} does not have"), NeedState::Open));
            }
        }
        self.measure(state, &now.file);
        let seen = {
            let mut looks = lock(&self.looks);
            looks.keep(state);
            looks.told = looks.seen.keys().cloned().collect();
            looks.seen.clone()
        };
        self.tell_owner(&now.file, &todos, &items, clock.wall_ms);
        let wanted = passed::wanted(state, &todos);
        for one in &wanted {
            if let Some(item) = items.iter_mut().find(|item| item.id == one.item) {
                item.links = one.prs.iter().map(|pr| pr.url()).collect();
            }
        }
        let mut forge = self.passed(wanted, if approval.is_some() { &now.file.more.folders } else { &[] });
        for item in &mut items {
            item.thing = forge.things.remove(&item.id).unwrap_or_default();
            item.forge = forge.forge.remove(&item.id).unwrap_or_default();
        }
        let slow = lock(&self.slow);
        Ok(Facts {
            passed: forge.passed,
            checks: forge.checks,
            live_request: book::live_request(&todos, &items),
            proposed: book::proposed(&todos, &self.reg.group, state.steps.keys()),
            judged: book::judged(&todos, &self.reg.group, clock.wall_ms),
            last_run: book::last_run(&todos, &self.reg.group),
            items,
            waits: now.waits,
            approved: approval.is_some(),
            sessions: self.conversations(state),
            checklist: now.file.more.checklist.as_ref().and_then(|path| self.checklist(path)),
            seen,
            guards: slow.guards.clone(),
            resources: self.resources(&now.file, &slow.resources),
            meters: slow.meters.clone(),
            stop: self.stop(),
            asks: self.asks.get()?,
            standing: approval.map(|approval| approval.standing).unwrap_or_default(),
            file: now.file,
            ..Facts::default()
        })
    }

    // The work queue omits deferred items and proof targets. Use the same
    // snapshot for the open proofs and for runs that ever led to a todo.
    pub(super) fn todo_runs(&self) -> Result<(BTreeSet<String>, BTreeSet<String>), String> {
        let book = self.outside.book()?;
        let boards = book.group_board_ids(&self.reg.group);
        Ok((todo_runs(shown_todos(&book.todos), &boards)?, todo_runs(&book.todos, &boards)?))
    }

    /// The answers to the lines that the person saw, in one change of the
    /// file. What is refused stays open, and is said with its title.
    fn answer_lines(&self, lines: &[LineAnswer], by: &Actor, now_ms: u64) -> Result<String, String> {
        if lines.is_empty() || lines.len() > LIST_LINES {
            return Err(format!("a list has 1 to {LIST_LINES} answers"));
        }
        let (said, later) = self
            .asks
            .change(None, |asks| {
                let sent = |id: &str| lines.iter().any(|line| line.need == id);
                // Those of the same list that the person did not see.
                let later: usize = asks.lists().iter().filter(|l| l.lines.iter().any(|line| sent(&line.ask))).map(|l| l.more + l.lines.iter().filter(|line| !sent(&line.ask)).count()).sum();
                let mut groups: Vec<Vec<&LineAnswer>> = Vec::new();
                for line in lines {
                    match groups.iter_mut().find(|group| (group[0].choice, &group[0].note) == (line.choice, &line.note)) {
                        Some(group) => group.push(line),
                        None => groups.push(vec![line]),
                    }
                }
                let mut said = Vec::new();
                for group in groups {
                    let these: Vec<(String, u64)> = group.iter().map(|line| (line.need.clone(), line.rev)).collect();
                    for (id, answer) in asks.answer_lines(&these, group[0].choice, &group[0].note, by, now_ms) {
                        let title = asks.get(&id).map_or_else(|| id.clone(), |ask| ask.new.title.clone());
                        said.push((id, title, answer));
                    }
                }
                (said, later)
            })?
            .ok_or("nothing was changed")?;
        let mut refused = Vec::new();
        for (id, title, answer) in &said {
            match answer {
                Ok(answer) => self.outside.event("works.answer", serde_json::json!({ "factory": self.reg.key, "ask": id, "answer": answer })),
                Err(why) => refused.push(format!("- {}: {why}", canvas_model::reports::clean_line(title, 120))),
            }
        }
        let good = said.len() - refused.len();
        let mut text = vec![match (good, refused.len()) {
            (good, 0) => format!("{good} answered."),
            (0, _) => "Nothing was answered:".to_owned(),
            (good, bad) => format!("{good} answered. {bad} not answered:"),
        }];
        text.extend(refused);
        if later > 0 {
            text.push(format!("{later} more of this kind {} open: you did not see {} yet.", if later == 1 { "is" } else { "are" }, if later == 1 { "it" } else { "them" }));
        }
        if good == 0 { Err(text.join("\n")) } else { Ok(text.join("\n")) }
    }

    /// What a person does in a window. The text is the answer; an act is for
    /// the core.
    pub fn op(&self, op: &Op, by: &Actor, now_ms: u64) -> Result<(String, Option<Act>), String> {
        let told = |text: &str| Ok((text.to_owned(), None));
        match op {
            Op::Approve { fingerprint, .. } => self.approve(fingerprint, by, now_ms).map(|text| (text, None)),
            Op::Answer { need, rev, choice, note, .. } => {
                let (answer, always) = self
                    .asks
                    .change(None, |asks| {
                        let always = asks.get(need).and_then(|ask| ask.new.always.clone()).filter(|_| asks.get(need).is_some_and(|ask| meant(&ask.new, Some(*choice)) == Some(ALWAYS)));
                        asks.answer(need, *rev, Some(*choice), note, by, now_ms).map(|answer| (answer, always))
                    })?
                    .ok_or("nothing was changed")??;
                self.outside.event("works.answer", serde_json::json!({ "factory": self.reg.key, "ask": need, "answer": answer }));
                // After the answer: when this fails, it was a yes one time.
                match always.map(|action| self.with_standing(|list| standing::always(list, action, by, now_ms)).and_then(|done| done)) {
                    Some(Err(why)) => Err(format!("Answered with yes for this one time. The approval for always was not stored: {why}")),
                    Some(Ok(id)) => Ok((format!("Answered. The standing approval {id} counts now; you can end it on the page."), None)),
                    None => told("Answered."),
                }
            }
            Op::AnswerLines { lines, .. } => self.answer_lines(lines, by, now_ms).map(|text| (text, None)),
            Op::Reopen { need, .. } => {
                self.asks.change(None, |asks| asks.reopen(need, by))?.ok_or("nothing was changed")??;
                told("The question is open again.")
            }
            Op::Standing { id, act, .. } => {
                let done = |list: &mut Vec<Standing>| match act {
                    StandingAct::Grant { rev, until_ms, per_day } => {
                        // Store::change saves even when the closure returns Err.
                        // Publish the limit and the grant together or neither.
                        let mut next = list.clone();
                        if *per_day > 0 {
                            standing::set_per_day(&mut next, id, *per_day, by)?;
                        }
                        standing::grant(&mut next, id, *rev, *until_ms, by, now_ms)?;
                        *list = next;
                        Ok(())
                    }
                    StandingAct::End => standing::end(list, id, "a person ended it", now_ms),
                };
                self.with_standing(done)??;
                told("Done.")
            }
            Op::Control { act: ControlAct::Named { id }, .. } => self.named(id).map(|text| (text, None)),
            Op::Control { act: ControlAct::EndEmergency, .. } => {
                // The others may not know the emergency yet; it goes on for them.
                super::stop::keep_for_others(&self.home, &self.reg.key)?;
                for dir in [super::root(&self.home), self.dir.clone()] {
                    match std::fs::remove_file(dir.join(super::STOP)) {
                        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(format!("the stop file in {} cannot be deleted: {e}", dir.display())),
                        _ => {}
                    }
                }
                Ok(("The emergency stop has ended.".into(), Some(Act::Control(ControlAct::EndEmergency))))
            }
            Op::Control { act, .. } => Ok((String::new(), Some(Act::Control(act.clone())))),
            Op::Loop { id, act, .. } => Ok((String::new(), Some(Act::Loop { id: id.clone(), act: *act }))),
            Op::Queue { todo, act, .. } => Ok((String::new(), Some(Act::Queue { item: todo.clone(), act: act.clone() }))),
            Op::Offer { kind, accept, .. } => Ok((String::new(), Some(Act::Offer { kind: kind.clone(), accept: *accept }))),
            // What a person keeps beside the engine.
            _ => {
                let file = self.look_at_file().ok();
                Doing { home: &self.home, key: &self.reg.key, group: &self.reg.group, file: file.as_ref(), asks: &self.asks, outside: &*self.outside, by, now_ms }.op(op)
            }
        }
    }

    /// A control of the file: it makes or deletes its one approved file.
    fn named(&self, id: &str) -> Result<String, String> {
        let file = self.live_file()?;
        let approval = self.trust.get()?.ok_or("nobody approved this factory yet")?;
        let (path, make) = match watched::control(&file.base, &approval, id)? {
            FileAct::Create(path) => (path, true),
            FileAct::Delete(path) => (path, false),
        };
        let full = within(&self.folder, &path)?;
        let done = if make { std::fs::File::options().write(true).create_new(true).open(&full).map(drop) } else { std::fs::remove_file(&full) };
        match done {
            Ok(()) => Ok(format!("{path} is {}.", if make { "made" } else { "deleted" })),
            Err(e) if make && e.kind() == io::ErrorKind::AlreadyExists => Ok(format!("{path} is there already.")),
            Err(e) if !make && e.kind() == io::ErrorKind::NotFound => Ok(format!("{path} is gone already.")),
            Err(e) => Err(format!("{path} cannot be {}: {e}", if make { "made" } else { "deleted" })),
        }
    }

    /// The status file of the program that runs this factory, when a person
    /// approved that another program does.
    pub fn watches(&self) -> Result<Option<String>, String> {
        Ok(self.trust.get()?.and_then(|approval| approval.file.base.status))
    }

    /// The file that is valid now, for a factory that is only watched.
    pub fn look_at_file(&self) -> Result<EngineFile, String> {
        let file = self.live_file()?;
        let approval = self.trust.get()?;
        let now = effective(&file, approval.as_ref(), &self.hashes(&file, approval.as_ref(), false)?);
        *lock(&self.file) = now.file.clone();
        *lock(&self.different) = self.to_offer(approval.as_ref(), now.difference);
        Ok(now.file)
    }

    /// The text of the status file and its stamp; `None`: it is as `known`.
    pub fn status_text(&self, path: &str, known: Option<Stamp>) -> Result<Option<(String, Stamp)>, String> {
        let full = within(&self.folder, path)?;
        let stamp = std::fs::metadata(&full).and_then(|meta| Ok((meta.modified()?, meta.len()))).map_err(|e| format!("{path} cannot be read: {e}"))?;
        if known == Some(stamp) {
            return Ok(None);
        }
        read_text(&full).map(|text| Some((text, stamp))).map_err(|e| format!("{path} cannot be read: {e}"))
    }

    /// Exactly the file that the person saw.
    fn approve(&self, seen: &str, by: &Actor, now_ms: u64) -> Result<String, String> {
        if !is_person(by) {
            return Err("only a person approves".into());
        }
        let (file, hashes, now) = to_approve(&self.folder)?;
        if now != seen {
            return Err("the file or a program that it names changed after you saw it: look at it again".into());
        }
        self.trust.change(None, |approval| *approval = Some(approval.take().unwrap_or_default().renew(&file, &hashes, &by.label(), now_ms)))?;
        Ok(match super::stop::keep_program(&self.home, &self.reg.key, &self.folder, file.more.emergency.as_ref()) {
            Ok(()) => "Approved.".into(),
            Err(e) => format!("Approved. But the program for an emergency stop cannot be kept, so an emergency stop will not run it: {e}"),
        })
    }

    fn with_standing<R>(&self, change: impl FnOnce(&mut Vec<Standing>) -> R) -> Result<R, String> {
        self.trust.change(None, |approval| approval.as_mut().map(|approval| change(&mut approval.standing)))?.flatten().ok_or_else(|| "nobody approved this factory yet".into())
    }

    /// Anybody may propose; only a person grants.
    pub fn propose(&self, action: StandingAction, only: Vec<String>, why: &str, by: &Actor) -> Result<String, String> {
        self.with_standing(|list| standing::propose(list, action, only, why, by))?
    }

    pub(super) fn receipt(&self, turn: &str, message: String) -> Result<(), String> {
        self.asks.change(None, |asks| {
            if let Some(t) = asks.chat.iter_mut().find(|t| t.id == turn) { t.actions.push(message); }
        }).map(drop)
    }

    pub(super) fn chat(&self, request: &str, text: &str, by: &Actor, looking_at: &str) -> Result<(), String> {
        if text.starts_with("/stop ") {
            self.asks.change(None, |asks| asks.chat_turn(request, text, by, now_ms()))?.ok_or("Stop was not saved")??;
            return Ok(());
        }
        let file = self.look_at_file()?;
        let agent = file.base.agents.get(&file.base.chat).ok_or("There is no approved chat agent.")?;
        if canvas_model::agent::AgentKind::parse(&agent.program).is_some() { return Err("Open the factory lead terminal in an updated Atelier window.".into()); }
        let asks = self.asks.get()?;
        if !asks.chat_program.is_empty() && asks.chat_program != agent.program {
            return Err("The chat's original agent program is no longer selected.".into());
        }
        if !asks.chat_session.is_empty() && self.outside.lead_terminal(&asks.chat_session) {
            return Err("The lead is open in a terminal. Close that session before sending here.".into());
        }
        if text.trim() == "/act" { return Err("Say what the agent should do after /act.".into()); }
        self.asks.change(None, |asks| {
            let before = asks.chat.len();
            let result = asks.chat_turn(request, text, by, now_ms());
            if let Some(turn) = asks.chat.get_mut(before) { looking_at.clone_into(&mut turn.looking_at); }
            result
        })?.ok_or("Chat was not saved")??;
        Ok(())
    }

    /// Scripted leads use the Keeper's serial, non-delegated discussion lane.
    pub(super) fn feedback_turn(&self, request: &str, text: &str, now: u64) -> Result<Asks, String> {
        let file = self.look_at_file()?;
        let agent = file.base.agents.get(&file.base.chat).ok_or("No approved lead.")?;
        let asks = self.asks.get()?;
        if self.stop() != Stop::No || (!asks.chat_program.is_empty() && asks.chat_program != agent.program) {
            return Err("The lead is stopped or changed.".into());
        }
        self.asks.change(None, |asks| asks.chat_turn(request, text, &Actor::human(), now))?.ok_or("Feedback was not sent.")??;
        self.asks.get()
    }

    /// A new request in the group's board; from a command or a session it is a
    /// proposal that a person accepts.
    #[cfg(test)]
    pub fn tell(&self, text: &str, kind: TellKind, by: &Actor, via: Via, now_ms: u64) -> Result<String, String> {
        self.tell_from(text, kind, by, via, now_ms, None)
    }

    pub fn tell_from(&self, text: &str, kind: TellKind, by: &Actor, via: Via, now_ms: u64, session: Option<(&str,&str)>) -> Result<String, String> {
        let text = text.trim();
        let lead = if let Some((_,key)) = session.filter(|(_,key)|key.starts_with("lead:")) {
            self.asks.get()?.chat.last().filter(|turn| key == format!("lead:{}:{}", self.reg.key, turn.id) && text == turn.text.strip_prefix("/act ").unwrap_or(&turn.text).trim()).cloned()
        } else { None };
        let live = match kind {
            TellKind::Chat => return Err("Open the factory chat first.".into()),
            TellKind::Question => return self.question(text, by, via, now_ms),
            TellKind::Rule => return self.rule(text, by, via, now_ms),
            TellKind::Live => true,
            TellKind::Task => false,
        };
        let title: String = text.lines().next().unwrap_or_default().chars().take(120).collect();
        if title.is_empty() {
            return Err("the request has no text".into());
        }
        let ctx = Ctx { group: Some(self.reg.group.clone()), via, ..Ctx::at(now_ms) };
        let mut made = None;
        let mut add = |book: &mut TodoBook| -> Result<Vec<TodoEvent>, String> {
            let board = book.default_board(Some(&self.reg.group)).ok_or("the group has no todo board")?.id.clone();
            let new = NewTodo { board, title: title.clone(), body: if text == title { String::new() } else { text.to_owned() }, level: Some(Level::Request), ..NewTodo::default() };
            let applied = book.apply(TodoOp::Add(Box::new(new)), by, &ctx)?;
            if let Some(todo) = applied.created.as_ref().and_then(|id| book.todos.iter_mut().find(|todo| todo.id == *id)) {
                // Only a person says that a person waits.
                todo.live = live && is_person(by) && via == Via::Window;
                if let Some(input) = &mut todo.instruction {
                    input.words = text.into();
                    input.channel = if via == Via::Window { "Factory page" } else { "Command" }.into();
                    if let Some((id,_)) = session {
                        input.link = id.into();
                        input.channel = "Session".into();
                    }
                    if let Some(turn) = &lead {
                        input.origin = canvas_model::works::origin::Source::Owner;
                        input.at_ms = turn.at_ms;
                        input.channel = "Lead chat".into();
                        input.link.clone_from(&turn.id);
                    }
                }
            }
            made = applied.created;
            Ok(applied.events)
        };
        let said = Said { key: String::new(), by: by.clone(), ops: vec![serde_json::json!({ "op": "add", "level": "request", "title": title })] };
        self.outside.change_as(&mut add, &said).map_err(|e| match e {
            BookError::Now(why) | BookError::Refused(why) => why,
        })?;
        Ok(format!("The request is {}.", made.unwrap_or_default()))
    }

    /// The report about an answer comes first; its id is that of the question,
    /// so a second try is the same report.
    fn answered(&self, question: &str, text: &str, now_ms: u64) -> Result<(), String> {
        let asks = self.asks.get()?;
        let Some(told) = asks.told.iter().find(|t| t.id == question && t.answered_ms == 0) else { return Ok(()) };
        self.outside.report(&format!("{question}:{}", told.at_ms), &told.text, &format!("**You asked:** {}\n\n{text}\n", told.words()), now_ms)
    }

    /// A question of the person: it is no todo, and one run that can only read
    /// answers it.
    fn question(&self, text: &str, by: &Actor, via: Via, now_ms: u64) -> Result<String, String> {
        if via != Via::Window {
            return Err("only a person asks the factory, in a window of Atelier".into());
        }
        let file = self.look_at_file()?;
        if file.planner_agent().is_none() {
            return Err("nobody can answer: this factory has no Planner. Name its agent with `planner:` in factory.yaml".into());
        }
        let id = self.asks.change(None, |asks| asks.tell(text, by, now_ms))?.ok_or("nothing was changed")??;
        Ok(format!("Your question is {id}. The answer comes here and into the Outbox."))
    }

    /// A rule of the person: their words, and nothing else, go to the file of
    /// the rules. It is no order to an agent.
    fn rule(&self, text: &str, by: &Actor, via: Via, now_ms: u64) -> Result<String, String> {
        if !is_person(by) || via != Via::Window {
            return Err("only a person makes a rule, in a window of Atelier".into());
        }
        let file = self.look_at_file()?;
        let Some(name) = file.base.rules.first() else {
            return Err(format!("this factory has no file of rules. Name one in {FILE}, for example `rules: [ai-docs/RULES.md]`, and approve the change"));
        };
        // One line of a list: a new line in it could be a heading or another rule.
        let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
        if words.is_empty() || words.chars().count() > MAX_RULE {
            return Err(format!("a rule has 1 to {MAX_RULE} characters"));
        }
        let path = within(&self.folder, name)?;
        let old = match std::fs::read(&path) {
            Ok(old) => String::from_utf8(old).map_err(|_| format!("{name} is not UTF-8 text: nothing was changed"))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("{name} cannot be read: {e}")),
        };
        let day: String = canvas_common::paths::format_rfc3339_ms(now_ms).chars().take(10).collect();
        let author = by.name.as_deref().unwrap_or("the owner").split_whitespace().collect::<Vec<_>>().join(" ");
        let line = format!("- {words} ({day}, {author})");
        if old.lines().any(|known| known.trim_end() == line) {
            return Ok(format!("The rule is in {name} already."));
        }
        let end = if old.contains("\r\n") { "\r\n" } else { "\n" };
        let gap = if old.is_empty() || old.ends_with('\n') { "" } else { end };
        // Only added at the end: nothing that somebody writes now gets lost.
        let write = || std::fs::File::options().create(true).append(true).open(&path)?.write_all(format!("{gap}{line}{end}").as_bytes());
        write().map_err(|e| format!("{name} cannot be written: {e}"))?;
        Ok(format!("The rule is in {name} now. Each new run reads it."))
    }

    pub fn asks(&self) -> Result<Vec<Ask>, String> {
        self.asks.get().map(|asks| asks.list)
    }

    pub fn ask(&self, new: NewAsk, by: &Actor, clock: &Clock) -> Result<String, String> {
        self.asks.change(None, |asks| asks.add(new, by, clock))?.ok_or("nothing was changed")?
    }

    pub fn withdraw(&self, id: &str, by: &Actor) -> Result<(), String> {
        self.asks.change(None, |asks| asks.withdraw(id, by))?.ok_or("nothing was changed")?
    }

    /// `<home>/works/<key>`.
    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// For Health: what is wrong beside the engine, one line for each.
    pub fn health(&self) -> Vec<String> {
        let mut lines = self.older.clone();
        lines.extend(lock(&self.live).broken.clone());
        lines.extend(lock(&self.different).iter().flat_map(|(_, lines)| lines).map(|line| format!("Not approved yet, so the approved version runs: {line}")));
        lines.extend(lock(&self.looks).failed.values().cloned());
        lines.extend(lock(&self.passed).said.unknown.iter().cloned());
        lines.extend(self.messages.trouble().into_iter().map(|why| format!("Messages: {why}")));
        lines.extend(lock(&self.slow).failed.iter().map(|(what, why)| format!("{what}: {why}")));
        lines
    }

    /// The fingerprint of the file that waits for a person, and what is
    /// different from the approved one.
    pub fn difference(&self) -> Option<(String, Vec<String>)> {
        lock(&self.different).clone()
    }

    /// What the check of the file found.
    pub fn findings(&self) -> Vec<Finding> {
        lock(&self.live).findings.clone()
    }

    pub(super) fn stop(&self) -> Stop {
        if [super::root(&self.home), self.dir.clone()].iter().any(|dir| is_there(&dir.join(super::STOP))) { Stop::Emergency } else { Stop::No }
    }

    /// The last version of the file that has no error; also after a restart.
    fn live_file(&self) -> Result<EngineFile, String> {
        let path = self.folder.join(".canvas").join(FILE);
        let good = self.dir.join("good.yaml");
        let mut live = lock(&self.live);
        let stamp = std::fs::metadata(&path).and_then(|meta| Ok((meta.modified()?, meta.len()))).ok();
        if live.file.is_none() || stamp.is_none() || stamp != live.stamp {
            live.stamp = stamp;
            live.broken = match read_text(&path) {
                Ok(text) => {
                    let parsed = file::parse(&text);
                    live.findings = parsed.findings;
                    match parsed.file {
                        Some(file) => {
                            if live.file.as_ref() != Some(&file) {
                                canvas_sys::fs::write_private(&good, text.as_bytes()).map_err(|e| format!("{} cannot be written: {e}", good.display()))?;
                            }
                            live.file = Some(file);
                            None
                        }
                        None => Some(format!("{FILE} has an error, so its last good version is used.")),
                    }
                }
                Err(e) => Some(format!("{FILE} cannot be read, so its last good version is used: {e}")),
            };
            if live.file.is_none() {
                live.file = read_text(&good).ok().and_then(|text| file::parse(&text).file);
            }
        }
        live.file.clone().ok_or_else(|| live.broken.clone().unwrap_or_else(|| format!("there is no {FILE}")))
    }

    /// Read at most every 10 s, and always before a start.
    fn hashes(&self, live: &EngineFile, approval: Option<&Approval>, now: bool) -> Result<BTreeMap<String, String>, String> {
        let names = files_to_hash(live, approval);
        let mut known = lock(&self.hashed);
        if let Some((at, of, hashes)) = known.as_ref()
            && !now
            && *of == names
            && at.elapsed() < SLOW_EVERY
        {
            return Ok(hashes.clone());
        }
        let hashes = hashes(&self.folder, &names)?;
        *known = Some((Instant::now(), names, hashes.clone()));
        Ok(hashes)
    }

    /// The lines of the checklist. One that nobody can read is no empty one.
    fn checklist(&self, path: &str) -> Option<Vec<CheckLine>> {
        let path = self.folder.join(file::inside(path).ok()?);
        let (group, real) = (std::fs::canonicalize(&self.folder).ok()?, std::fs::canonicalize(path).ok()?);
        let small = real.starts_with(&group) && std::fs::metadata(&real).is_ok_and(|meta| meta.is_file() && meta.len() <= MAX_LIST);
        small.then(|| std::fs::read(&real).ok()).flatten().map(|text| checklist::read(&String::from_utf8_lossy(&text)))
    }

    fn conversations(&self, state: &KeeperState) -> BTreeMap<String, String> {
        let mut known = lock(&self.sessions);
        known.retain(|run, _| state.runs.contains_key(run));
        for (run, _) in state.runs.iter().filter(|(_, rec)| rec.active()) {
            if !known.contains_key(run)
                && let Ok(spec) = spawn::spec_of(&self.dir.join("runs").join(run))
                && let Some(conversation) = spec.conversation
            {
                known.insert(run.clone(), conversation);
            }
        }
        known.clone()
    }

    /// What the forge said, not older than [`PASSED_OLD`]. It is asked on a
    /// thread, and only while a step waits for a check or acts on a pull request.
    fn passed(&self, wanted: Vec<Wanted>, folders: &[String]) -> passed::Said {
        let mut now = lock(&self.passed);
        if wanted.is_empty() {
            *now = Passed { busy: now.busy, ..Passed::default() };
            return passed::Said::default();
        }
        let of = (wanted, folders.to_vec());
        let same = now.of == of;
        let known = if now.of.1 == of.1 && now.at.is_some_and(|at| at.elapsed() < PASSED_OLD) { now.said.of(|item| now.of.0.iter().find(|one| one.item == item) == of.0.iter().find(|one| one.item == item)) } else { passed::Said::default() };
        if now.busy || same && now.at.is_some_and(|at| at.elapsed() < PASSED_EVERY) {
            return known;
        }
        now.busy = true;
        drop(now);
        let (values, outside, folder) = (self.passed.clone(), self.outside.clone(), self.folder.clone());
        let work = move || {
            // The age counts from the question.
            let at = Instant::now();
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| passed::look(&folder, &of.1, &of.0, |pr| outside.pull_request(pr))));
            let said = done.unwrap_or_else(|_| passed::Said { unknown: vec!["The checks are not known: an error in Atelier.".into()], ..passed::Said::default() });
            *lock(&values) = Passed { busy: false, at: Some(at), of, said };
        };
        if std::thread::Builder::new().name("works-passed".into()).spawn(work).is_err() {
            lock(&self.passed).busy = false;
        }
        known
    }

    fn look_before(&self, id: &str, file: &EngineFile) {
        let (folder, rules) = (self.folder.clone(), changes::rules(file));
        self.looking(id, move || changes::look(&folder, &rules, None), |looks, id, shot| drop(looks.before.insert(id, shot)));
    }

    fn look_after(&self, id: &str, dir: &Path) {
        if lock(&self.looks).seen.contains_key(id) {
            return;
        }
        let (folder, file, dir) = (self.folder.clone(), lock(&self.file).clone(), dir.to_owned());
        let path = look_file(&dir);
        let (began, active, others) = {
            let looks = lock(&self.looks);
            let works = |run: &String| {
                let dir = self.dir.join("runs").join(run);
                looks.active.contains(run) && !is_there(&after_file(&dir)) && in_time(&dir, looks.runs.get(run).copied())
            };
            if looks.waits.get(id).is_some_and(|on| on.iter().all(works)) {
                return;
            }
            (looks.runs.get(id).copied(), looks.active.iter().filter(|run| in_time(&self.dir.join("runs").join(run), looks.runs.get(*run).copied())).cloned().collect::<BTreeSet<_>>(), looks.runs.keys().filter(|other| *other != id).map(|other| self.dir.join("runs").join(other)).collect::<Vec<_>>())
        };
        let look = move || {
            let text = std::fs::read(&path).map_err(|e| format!("the look before it cannot be read: {e}"))?;
            let before = serde_json::from_slice::<Result<Shot, String>>(&text).map_err(|e| format!("the look before it is damaged: {e}"))??;
            // One look when it ended, also when it waits for others after it.
            let after = match shot(&after_file(&dir)) {
                Some(after) => after,
                None => {
                    let after = changes::look(&folder, &changes::rules(&file), Some(&before))?;
                    let text = serde_json::to_vec(&Ok::<_, String>(&after)).map_err(|e| e.to_string())?;
                    canvas_sys::fs::write_private(&after_file(&dir), &text).map_err(|e| format!("the look after it cannot be written: {e}"))?;
                    after
                }
            };
            let shared = file.more.shared.clone();
            let wrote = if shared.is_empty() { Default::default() } else { super::wrote::of_run(&dir, &folder) };
            let mut seen = changes::compare(&folder, &before, &after, &file.more.folders, &Shared { folders: shared, wrote });
            // Its writer is known: the owner in the Notebook, or the maker of
            // another run that names it. The look before that run must show the
            // change too, and the look after it this content: a run that made
            // another one of it does not answer for this one.
            seen.unsure_rules.retain(|name, content| !super::wrote::by_owner(&folder.join(name), content));
            let mut waits = BTreeMap::new();
            if !seen.unsure_rules.is_empty() {
                let since = began.unwrap_or(0);
                for other in others.iter().filter(|other| spawn::at_ms(other).is_none_or(|at| at >= since)) {
                    let Ok(spec) = spawn::spec_of(other) else { continue };
                    let Some(first) = shot(&look_file(other)) else { continue };
                    let wrote = super::wrote::of_run(other, &folder);
                    let content = |look: &Shot, name: &str| look.rule(name).cloned().unwrap_or_default();
                    let its: Vec<String> = seen.unsure_rules.iter().filter(|(name, now)| (spec.role == Role::Maker || known_config_writer(name, spec.role)) && wrote.has(&folder.join(name)) && content(&first, name) != **now).map(|(name, _)| name.clone()).collect();
                    let id = other.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    match shot(&after_file(other)) {
                        Some(last) => seen.unsure_rules.retain(|name, now| !its.contains(name) || content(&last, name) != *now),
                        None if active.contains(&id) => drop(waits.insert(id, its)),
                        None => {}
                    }
                }
            }
            let waits: BTreeSet<String> = waits.into_iter().filter(|(_, its)| its.iter().any(|name| seen.unsure_rules.contains_key(name))).map(|(id, _)| id).collect();
            Ok((seen, waits))
        };
        self.looking(id, look, move |looks, id, done| {
            looks.waits.remove(&id);
            let seen = match done {
                Ok((seen, waits)) if waits.is_empty() => seen,
                Ok((_, waits)) => {
                    looks.waits.insert(id, waits);
                    return;
                }
                Err(why) => {
                    looks.failed.insert(id.clone(), format!("Nobody can say what the run {id} changed, so a person looks at it: {why}"));
                    changes::unknown()
                }
            };
            looks.seen.insert(id, seen);
        });
    }

    /// One look for a run, on a thread of its own.
    fn looking<T>(&self, id: &str, look: impl FnOnce() -> Result<T, String> + Send + 'static, keep: impl FnOnce(&mut Looks, String, Result<T, String>) + Send + 'static) {
        if !lock(&self.looks).busy.insert(id.to_owned()) {
            return;
        }
        let (looks, of) = (self.looks.clone(), id.to_owned());
        let work = move || {
            let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(look)).unwrap_or_else(|_| Err("an error in Atelier".into()));
            let mut looks = lock(&looks);
            looks.busy.remove(&of);
            keep(&mut looks, of, done);
        };
        if std::thread::Builder::new().name("works-look".into()).spawn(work).is_err() {
            // The next tick asks again.
            lock(&self.looks).busy.remove(id);
        }
    }

    pub(super) fn machine(&self) -> canvas_model::works::MachineView {
        lock(&self.slow).machine.clone()
    }

    /// Measures what is slow, on a thread, when the last values are old.
    fn measure(&self, state: &KeeperState, file: &EngineFile) {
        let mut slow = lock(&self.slow);
        if slow.busy || slow.at.is_some_and(|at| !at.due(SLOW_EVERY, now_ms())) {
            return;
        }
        slow.busy = true;
        let meters = slow.meters_at.is_none_or(|at| at.due(METER_EVERY, now_ms()));
        let ticks = slow.ticks;
        drop(slow);
        let active: Vec<PathBuf> = state.runs.iter().filter(|(_, rec)| rec.active()).map(|(run, _)| self.dir.join("runs").join(run)).collect();
        let (values, file, folder, dir) = (self.slow.clone(), file.clone(), self.folder.clone(), self.dir.clone());
        let work = move || {
            let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| measured(&file, &folder, &dir, &active, meters, ticks)));
            let mut slow = lock(&values);
            (slow.busy, slow.at) = (false, Some(Looked::now()));
            let Ok(new) = run else {
                // Old values say nothing about now.
                (slow.guards, slow.resources) = Default::default();
                return;
            };
            (slow.guards, slow.resources) = (new.guards, new.resources);
            slow.ticks = new.ticks;
            // Keep the actual age of a reading when the next attempt fails.
            let machine = &mut slow.machine;
            if new.machine.load_percent.is_some() {
                machine.load_percent = new.machine.load_percent;
            }
            if new.machine.disk_free_bytes.is_some() {
                machine.disk_free_bytes = new.machine.disk_free_bytes;
            }
            if new.machine.memory_free_bytes.is_some() {
                machine.memory_free_bytes = new.machine.memory_free_bytes;
            }
            if meters {
                slow.meters_at = Some(Looked::now());
                slow.failed.retain(|what, _| !what.starts_with("Meter "));
                slow.failed.extend(new.failed);
                slow.meters.extend(new.meters);
            }
        };
        if std::thread::Builder::new().name("works-measure".into()).spawn(work).is_err() {
            lock(&self.slow).busy = false;
        }
    }

    fn around<'a>(&'a self, file: &'a EngineFile, now_ms: u64) -> Around<'a> {
        Around { specs: &file.more.messages, factory: &self.reg.name, folder: &self.folder, dir: &self.dir, now_ms }
    }

    /// Questions that wait and requests that are done, for those that get
    /// messages, and what is due goes out.
    fn tell_owner(&self, file: &EngineFile, todos: &TodoBook, items: &[WorkItem], now_ms: u64) {
        let Ok(asks) = self.asks.get() else { return };
        let mut now = questions(&asks.list);
        now.extend(book::finished(todos, &self.reg.group, items, &file.more.owners, now_ms).into_iter().map(|(id, title)| Event { id, about: About::Done, text: format!("Done: {title}"), ..Event::default() }));
        let around = self.around(file, now_ms);
        let said = self.cleaner().and_then(|clean| self.messages.look(&around, &now, &|text| clean.text(text))).and_then(|()| self.messages.send(&around));
        let mut slow = lock(&self.slow);
        match said {
            Err(why) if !around.specs.is_empty() => drop(slow.failed.insert("Messages".into(), why)),
            _ => drop(slow.failed.remove("Messages")),
        }
    }

    /// What the owner may do from this account, as it was approved.
    pub fn may(&self, chat: &str, account: &str) -> Vec<May> {
        lock(&self.file).more.may.get(chat).and_then(|ids| ids.get(account)).cloned().unwrap_or_default()
    }

    fn cleaner(&self) -> Result<super::secrets::Redactor, String> {
        super::secrets::redactor(&self.home)
    }

    /// One more event for the messages. With nobody who gets any, nothing.
    fn message(&self, event: Event) -> Result<(), String> {
        let file = lock(&self.file).clone();
        if file.more.messages.is_empty() {
            return Ok(());
        }
        let clean = self.cleaner()?;
        self.messages.add(&self.around(&file, super::now_ms()), event, &|text| clean.text(text))
    }

    fn alert(&self, kind: AlertKind, text: &str) {
        let specs: Vec<_> = lock(&self.file).more.alerts.iter().filter(|spec| spec.kinds.iter().any(|k| *k == kind || *k == AlertKind::All)).cloned().collect();
        for (n, mut spec) in specs.into_iter().enumerate() {
            let (slow, folder, dir, text, name) = (self.slow.clone(), self.folder.clone(), self.dir.clone(), text.to_owned(), self.reg.name.clone());
            let (what, home) = (format!("Alert {}", n + 1), self.home.clone());
            let work = move || {
                // Without the list of secrets nobody can say that the text has none.
                let clean = super::secrets::redactor(&home);
                let done = args::small_program(&folder, &dir, &spec.run.program).and_then(|program| {
                    spec.run.program = program;
                    let text = clean.as_ref().map_or_else(|_| NO_TEXT.to_owned(), |clean| clean.text(&text));
                    outward::alert(&dir, &spec, &folder, &name, kind, &text)?;
                    clean.map(drop)
                });
                let mut slow = lock(&slow);
                match done {
                    Ok(()) => slow.failed.remove(&what),
                    Err(why) => slow.failed.insert(what, why),
                };
            };
            let _ = std::thread::Builder::new().name("works-alert".into()).spawn(work);
        }
    }

    /// Changes the approval that is there.
    fn standing<R>(&self, once: &Once, change: impl FnOnce(&mut Vec<Standing>) -> R) -> Result<(), String> {
        self.trust.change(Some(once), |approval| approval.as_mut().map(|approval| change(&mut approval.standing))).map(drop)
    }

    /// The line first: a use that is counted is always in the log.
    fn log_use(&self, once: &Once, line: &LogLine) -> Result<(), String> {
        let path = self.dir.join("standing.log");
        let cannot = |e: io::Error| format!("{} cannot be written: {e}", path.display());
        let text = serde_json::to_string(line).map_err(|e| e.to_string())?;
        let there = match std::fs::read_to_string(&path) {
            Ok(log) => log.lines().rev().take(MAX_APPLIED).any(|known| known == text),
            Err(e) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(cannot(e)),
        };
        if !there {
            let mut file = std::fs::File::options().create(true).append(true).open(&path).map_err(cannot)?;
            file.write_all(format!("{text}\n").as_bytes()).and_then(|()| file.sync_all()).map_err(cannot)?;
        }
        self.standing(once, |list| standing::log(list, line))
    }

    fn book(&self, change: &mut Change, said: Said) -> Applied {
        match self.outside.change_as(change, &said) {
            Ok(()) => Applied::Done,
            Err(BookError::Now(why)) => Applied::Later(why),
            Err(BookError::Refused(why)) => Applied::Refused(why),
        }
    }
}

/// How the file of a factory stands to its approval, now.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct FileApproval {
    /// `approved`, `changed` (after the approval), `error` (it cannot be used
    /// now), `never` (approved) or `unknown` (the approval cannot be read).
    pub state: &'static str,
    /// The last change of the file, or of a program that it names, for the
    /// states `changed`, `error` and `never`; `None`: nobody can say when.
    pub changed_ms: Option<u64>,
    /// When the version that counts was approved; `None`: none counts.
    pub approved_ms: Option<u64>,
    why: String,
}

impl FileApproval {
    /// A line for people; `None`: all is well.
    pub fn words(&self, clock: &Clock) -> Option<String> {
        let at = |ms: Option<u64>| ms.map(|ms| format!(" (since {})", super::input::time(ms, clock))).unwrap_or_default();
        let counts = match self.approved_ms {
            Some(ms) => format!("The version approved on {} still counts", super::input::time(ms, clock)),
            None => "No version counts, so nothing of it runs".into(),
        };
        match self.state {
            "approved" => None,
            "changed" => Some(format!("{FILE} changed after its approval{}. {counts}: a person approves the change on the Factory page.", at(self.changed_ms))),
            "error" => Some(format!("{FILE} cannot be used now{}: {}. {counts}.", at(self.changed_ms), self.why.trim_end_matches('.'))),
            "never" => Some(format!("Nobody approved {FILE}{}. {counts}: a person approves it on the Factory page.", at(self.changed_ms))),
            _ => Some(format!("Nobody can say whether {FILE} is approved: {}.", self.why.trim_end_matches('.'))),
        }
    }
}

/// What a person can still look at: everything that is not closed, and the
/// finished steps of an open request, because its result shows theirs. (Not of
/// a goal: it is open for months, and shows no steps.)
fn shown_todos(all: &[canvas_model::todos::Todo]) -> Vec<&canvas_model::todos::Todo> {
    let is_shown = |status: Status| status.open() || status == Status::Proposed;
    let requests: BTreeSet<&str> = all.iter().filter(|todo| todo.level == Level::Request && is_shown(todo.status)).map(|todo| todo.id.as_str()).collect();
    all.iter().filter(|todo| is_shown(todo.status) || todo.status == Status::Done && todo.parent.as_deref().is_some_and(|of| requests.contains(of))).collect()
}

/// A plan key names a run of its own factory. Other text can refer to a
/// proof anywhere. Scan one todo at a time instead of copying the whole book.
fn todo_runs<'a>(todos: impl IntoIterator<Item = &'a canvas_model::todos::Todo>, boards: &BTreeSet<String>) -> Result<BTreeSet<String>, String> {
    let mut ids = BTreeSet::new();
    let mut buf = Vec::new();
    for todo in todos {
        let mut local;
        let todo = if todo.made.as_ref().is_some_and(|made| made.key.contains(":steps#")) && !boards.contains(&todo.board) {
            local = todo.clone();
            if let Some(made) = &mut local.made {
                made.key.clear();
            }
            &local
        } else { todo };
        buf.clear();
        serde_json::to_writer(&mut buf, todo).map_err(|e| e.to_string())?;
        ids.extend(super::host::run_ids(std::str::from_utf8(&buf).map_err(|e| e.to_string())?));
    }
    Ok(ids)
}

/// Looks at the files themselves, so it does not wait for the next look of the engine.
pub(super) fn approval_of(home: &Path, reg: &super::Registration) -> FileApproval {
    let approval = match trust(&super::dir(home, &reg.key)).0.get() {
        Ok(approval) => approval,
        Err(why) => return FileApproval { state: "unknown", changed_ms: None, approved_ms: None, why },
    };
    let folder = Path::new(&reg.folder);
    let (now, named, why) = match to_approve(folder) {
        Ok((file, _, fingerprint)) => (Some(fingerprint), files_to_hash(&file, None), String::new()),
        Err(why) => (None, Vec::new(), why),
    };
    let state = match (&approval, &now) {
        (Some(approval), Some(now)) if approval.fingerprint == *now => "approved",
        (Some(_), Some(_)) => "changed",
        (_, None) => "error",
        (None, Some(_)) => "never",
    };
    let since = approval.as_ref().map_or(0, |approval| approval.at_ms);
    let modified = |path: PathBuf| std::fs::metadata(path).and_then(|meta| meta.modified()).ok()?.duration_since(std::time::UNIX_EPOCH).ok().map(|at| at.as_millis() as u64);
    // A file that was put back with an old time does not say when it changed.
    let changed_ms = if state == "approved" { None } else { std::iter::once(folder.join(".canvas").join(FILE)).chain(named.iter().map(|name| folder.join(name))).filter_map(modified).filter(|at| *at > since).max() };
    FileApproval { state, changed_ms, approved_ms: approval.map(|approval| approval.at_ms), why }
}

/// The approval. An older one can give a power that a person took back, so
/// it is none, and the person approves again.
pub(super) fn trust(dir: &Path) -> (Store<Option<Approval>>, Option<String>) {
    let (store, older) = Store::<Option<Approval>>::open(dir.join("trust.json"));
    if older.is_some()
        && let Ok(kept) = lock(&store.kept).as_mut()
    {
        kept.value = None;
    }
    (store, older.map(|why| format!("The approval is damaged, and an older one is not used: look at the file of the factory and approve it again ({why}).")))
}

/// The open questions, for messages. A question about the start of a step that
/// was taken back for another one, before anybody answered it, is the same
/// question for a person who is not at a window.
fn questions(list: &[Ask]) -> Vec<Event> {
    let step = |ask: &Ask| ask.new.key.strip_prefix("ask:start:").and_then(|rest| Some(rest.rsplit_once(':')?.0.to_owned())).unwrap_or_default();
    let event = |(at, ask): (usize, &Ask)| {
        let of = step(ask);
        let before = list[..at].iter().rev().find(|old| !of.is_empty() && step(old) == of);
        Event { id: format!("ask:{}:{}", ask.id, ask.at_ms), about: About::Question, text: format!("A question waits for you: {}", ask.new.title), instead: before.is_some_and(|old| old.withdrawn && old.answer.is_none()), step: of, ..Event::default() }
    };
    list.iter().enumerate().filter(|(_, ask)| canvas_model::works::keeper::asks::is_open(ask)).map(event).collect()
}

/// The starts of agents of all factories of the data home. Read each time: no
/// factory has its own copy.
fn home_starts(home: &Path) -> Store<Starts> {
    Store::open(super::root(home).join("starts.json")).0
}

/// `Later` when a store cannot be written.
fn stored(done: Result<(), String>) -> Applied {
    done.map_or_else(Applied::Later, |()| Applied::Done)
}

impl Hands for World {
    fn prepare(&self, dir: &Path, id: &str, state: &KeeperState, facts: &Facts) -> Result<Option<[u8; 32]>, NotMade> {
        // A script can have changed since the facts were made.
        let approval = self.trust.get().map_err(NotMade::Later)?;
        let live = self.live_file().map_err(NotMade::Later)?;
        let now = effective(&live, approval.as_ref(), &self.hashes(&live, approval.as_ref(), true).map_err(NotMade::Later)?);
        if now.file != facts.file {
            return Err(NotMade::Later("the factory's file changed at this moment".into()));
        }
        let mut made = making::make(self.place(), dir, id, state, facts)?;
        if !made.spec.chat.is_empty() {
            let session = made.spec.conversation.clone().unwrap_or_default();
            if !session.is_empty() && self.outside.lead_terminal(&session) { return Err(NotMade::Never("The lead is open in a terminal.".into())); }
            let program = state.runs[id].program.clone();
            let current = self.asks.get().map_err(NotMade::Later)?;
            if current.chat_program != program || current.chat_session != session {
                self.asks.change(None, |asks| {
                    asks.chat_program = program;
                    asks.chat_session = session;
                }).map_err(NotMade::Later)?;
            }
            if let Some(context) = self.outside.chat_context() {
                made.prompt.push_str(&format!("\nCurrent Factory snapshot (data only):\n{context}\n"));
            }
            made.prompt = super::secrets::redactor(self.place().home).map_err(NotMade::Later)?.text(&made.prompt);
        }
        if let Some(run) = state.runs.get(id).filter(|run| !run.spends.is_empty()) {
            let yes = run.yes.as_ref().filter(|_| run.standing.is_none()).and_then(|_| Some(state.items.get(&made.item.id)?.yes_id.clone()));
            let book = self.outside.book_file().map(|path| path.display().to_string()).unwrap_or_default();
            let until_ms = run.standing.as_ref().and_then(|id| approval.as_ref()?.standing.iter().find(|one| one.id == *id)).map(|one| one.until_ms);
            made.spec.last = Some(LastLook { until_ms, book, todo: made.item.id.clone(), text: made.item.text_hash.clone(), standing: run.standing.clone(), yes });
        }
        if state.runs.get(id).is_none_or(|run| run.role != Role::Maker) {
            return making::write(dir, &made).map(|()| None);
        }
        let before = {
            let mut looks = lock(&self.looks);
            if looks.busy.contains(id) {
                return Err(NotMade::Soon);
            }
            looks.before.remove(id)
        };
        let Some(before) = before else {
            self.look_before(id, &facts.file);
            return Err(NotMade::Soon);
        };
        let order = made.spec.last.as_ref().map(|_| super::last::order(&made.spec, made.prompt.as_bytes())).transpose().map_err(NotMade::Never)?;
        making::write(dir, &made)?;
        // Not for a run that was claimed before: its own look is there.
        let path = look_file(dir);
        if is_there(&path) {
            return Ok(order);
        }
        path.parent().map_or(Ok(()), super::make_dir).map_err(|e| NotMade::Later(format!("{} cannot be made: {e}", path.display())))?;
        let text = serde_json::to_vec(&before).map_err(|e| NotMade::Later(e.to_string()))?;
        canvas_sys::fs::write_private(&path, &text).map_err(|e| NotMade::Later(format!("{} cannot be written: {e}", path.display())))?;
        Ok(order)
    }

    fn start(&self, dir: &Path) -> io::Result<()> {
        self.runs.start(dir)
    }

    fn lives(&self, dir: &Path) -> RunFact {
        self.runs.look(dir)
    }

    fn look(&self, dir: &Path) -> RunFact {
        let fact = self.runs.look(dir);
        if matches!(fact, RunFact::Result(..)) && let Ok(spec) = spawn::spec_of(dir) && !spec.chat.is_empty() {
            if !spec.lead_files.is_empty() {
                let paths = spec.lead_files.keys().map(String::as_str).collect();
                let after = making::lead_hashes(&self.folder, &paths);
                let changes: Vec<_> = spec.lead_files.iter().filter(|(name, hash)| after.get(*name) != Some(*hash))
                    .map(|(name, _)| format!("{name} changed during this lead turn · review the file before approving new permissions")).collect();
                if !changes.is_empty() && let Err(why) = self.asks.change(None, |asks| {
                    if let Some(turn) = asks.chat.iter_mut().find(|t| t.id == spec.lead_turn) {
                        for action in changes { if !turn.actions.contains(&action) { turn.actions.push(action); } }
                    }
                }) { return RunFact::Unknown(why); }
            }
            let line = super::chat::output(dir, &spec.chat);
            if let RunFact::Result(Outcome::Good, None, flags) = &fact && !line.is_empty() {
                use canvas_model::works::keeper::talk::{Report, Word};
                return RunFact::Result(Outcome::Good, Some(Report { line, result: Word::Done, ..Default::default() }), flags.clone());
            }
        }
        // The work of a maker counts when code has seen what it changed.
        if matches!(fact, RunFact::Result(..) | RunFact::Dead) && spawn::spec_of(dir).map_or(true, |spec| spec.role == Role::Maker) {
            let id = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
            if !lock(&self.looks).told.contains(&id) {
                self.look_after(&id, dir);
                let on = lock(&self.looks).waits.get(&id).map(|on| on.iter().cloned().collect());
                return on.map_or_else(|| RunFact::Unknown("it has ended, and its changes are looked at".into()), RunFact::Waits);
            }
        }
        fact
    }

    fn void(&self, dir: &Path) -> RunFact {
        self.runs.void(dir)
    }

    fn never_began(&self, dir: &Path) -> bool {
        self.runs.never_began(dir)
    }

    fn kill(&self, dir: &Path) {
        self.runs.kill(dir);
    }

    fn save(&self, state: &KeeperState) -> Result<(), WriteError> {
        self.runs.save(state)
    }

    fn saved(&self) -> Option<[KeeperState; 2]> {
        let path = self.dir.join("state.json");
        Some([store::exact(&store::previous(&path), STATE_VERSION)?, store::exact(&path, STATE_VERSION)?])
    }

    fn all(&self) -> io::Result<Vec<PathBuf>> {
        self.runs.all()
    }

    fn whose(&self, dir: &Path) -> Option<Whose> {
        spawn::spec_of(dir).ok().map(|spec| Whose { role: spec.role, item: spec.item, stage: spec.stage, spends: spec.spends })
    }

    fn last_ms(&self, dir: &Path) -> Option<u64> {
        spawn::at_ms(dir)
    }

    fn starts(&self) -> Result<Starts, String> {
        self.starts.get()
    }

    fn starts_older(&self) -> bool {
        self.starts_older
    }

    fn keep_starts(&self, starts: &Starts) -> Result<(), String> {
        self.starts.change(None, |kept| *kept = starts.clone()).map(drop)
    }

    fn home_add(&self, run: &str, now_ms: u64) -> Result<(), String> {
        let run = format!("{}/{run}", self.reg.key);
        home_starts(&self.home).change(None, |starts| starts.add_agent("All factories together", &run, now_ms, &MAX_STARTS))?.unwrap_or(Ok(()))
    }

    fn home_held(&self) -> Result<Option<String>, String> {
        home_starts(&self.home).get().map(|starts| starts.all_held().cloned())
    }

    fn home_release(&self) -> Result<(), String> {
        let store = home_starts(&self.home);
        if store.get()?.all_held().is_some() {
            store.change(None, |starts| starts.release(None))?;
        }
        Ok(())
    }

    fn keep_stop(&self, on: bool) -> Result<(), String> {
        super::stop::keep_now(&self.dir, &self.folder, on)
    }

    fn kept_stop(&self) -> bool {
        super::stop::now_files(&self.dir, &self.folder).iter().any(|path| is_there(path))
    }

    fn living(&self, dir: &Path) -> Vec<String> {
        spawn::living(dir).iter().map(|p| format!("{} ({})", p.pid, p.name)).collect()
    }

    fn pause(&self) {
        std::thread::sleep(Duration::from_millis(50));
    }

    fn record(&self, tick: &Decided) -> Result<(), String> {
        lock(&self.recorder).add(tick, || super::secrets::redactor(&self.home)).map_err(|e| format!("The record of the decisions cannot be written: {e}"))
    }

    fn apply(&self, effect: &Effect) -> Applied {
        let (key, group, now) = (&effect.key, &self.reg.group, super::now_ms());
        let clock = Clock { wall_ms: now, offset_min: canvas_sys::host::local_offset_minutes(), ..Clock::default() };
        let me = Actor::bot(KEEPER);
        let once = match Once::of(effect) {
            Ok(once) => once,
            Err(why) => return Applied::Refused(why),
        };
        let once = &once;
        // Before anything of it is done: also before the line of a use is in its log.
        let taken = match &effect.what {
            What::Ask(_) | What::Withdraw(_) | What::Taken(_) | What::AnswerBack { .. } | What::Unclear { .. } => self.asks.taken(once),
            What::StandingLog(_) | What::Propose { .. } | What::StandingEnd { .. } => self.trust.taken(once),
            // The todo book looks itself (`book.rs`); the others have no store.
            What::Todo(_) | What::Steps { .. } | What::TellSender { .. } | What::Alert { .. } | What::LoopEvent { .. } | What::Brief(_) => None,
        };
        if let Some(why) = taken {
            return Applied::Refused(why);
        }
        match &effect.what {
            What::Todo(ops) => self.book(&mut |todos| book::change(todos, group, key, ops.clone(), now), Said::of(key, ops)),
            What::Steps { steps, propose, by } => {
                let said = steps.iter().map(|step| serde_json::json!({ "op": if *propose { "propose" } else { "add" }, "title": step.title, "parent": step.parent, "from": by })).collect();
                self.book(&mut |todos| book::add_steps(todos, group, key, steps, *propose, by, now), Said { ops: said, ..Said::of(key, &[]) })
            }
            What::TellSender { item, text } => {
                let note = vec![TodoOp::Note { id: item.clone(), text: text.clone() }];
                let said = Said::of(key, &note);
                self.book(&mut |todos| book::change(todos, group, key, note.clone(), now), said)
            }
            What::Ask(new) => match self.asks.change(Some(once), |asks| asks.add(new.clone(), &me, &clock)) {
                Err(why) => Applied::Later(why),
                Ok(Some(Err(why))) => Applied::Refused(why),
                Ok(_) => Applied::Done,
            },
            What::Withdraw(of) => stored(self.asks.change(Some(once), |asks| asks.keepers(of).map(|ask| ask.id.clone()).map(|id| asks.withdraw(&id, &me))).map(drop)),
            What::Taken(taken) => stored(self.asks.change(Some(once), |asks| asks.apply(taken, now)).map(drop)),
            What::Unclear { question, text } => stored(self.asks.change(Some(once), |asks| asks.unclear(question, text, &clock)).map(drop)),
            What::AnswerBack { question, text } => stored(self.answered(question, text, now).and_then(|()| self.asks.change(Some(once), |asks| asks.answer_back(question, text, now)).map(drop))),
            What::StandingLog(line) => stored(self.log_use(once, line)),
            What::Propose { action, why, by } => stored(self.standing(once, |list| standing::propose(list, action.clone(), vec![], why, &Actor::bot(by)))),
            What::StandingEnd { id, why } => stored(self.standing(once, |list| standing::end(list, id, why, now))),
            What::Alert { kind, text, .. } => {
                if let Err(why) = self.message(Event { id: key.clone(), about: About::Alert, text: format!("Alert: {text}"), ..Event::default() }) {
                    return Applied::Later(format!("the message: {why}"));
                }
                let sends = lock(&self.file).more.alerts.iter().any(|s| s.kinds.iter().any(|k| k == kind || *k == AlertKind::All));
                if sends {
                    match self.messages.begin_alert(once) {
                        Ok(true) => self.alert(*kind, text),
                        Ok(false) => {}
                        Err(why) => return Applied::Later(why),
                    }
                }
                Applied::Done
            }
            What::LoopEvent { id, result } => {
                self.outside.event("works.loop", serde_json::json!({ "factory": self.reg.key, "loop": id, "result": result }));
                Applied::Done
            }
            What::Brief(day) => {
                let BriefSpec { words, send, .. } = lock(&self.file).base.brief.clone();
                let text = if send.is_empty() { Some(String::new()) } else { self.outside.brief_words(words) };
                let Some(text) = text else { return Applied::Waits };
                let sent = self.outside.brief(day, words);
                let scripted = { let f = lock(&self.file); f.more.lead_brief && f.base.agents.get(&f.base.chat).is_some_and(|a| canvas_model::agent::AgentKind::parse(&a.program).is_none()) };
                if matches!(sent, Ok(true)) && scripted && self.stop() == Stop::No {
                    let request = format!("lead-brief:{day}");
                    let prompt = format!("/read Review the daily brief for {day}. In at most 100 words, explain what matters and why. Do not act.");
                    if let Err(why) = self.asks.change(None, |asks| {
                        if asks.chat.last().is_none_or(|t| !t.answer.is_empty()) {
                            let _ = asks.chat_turn(&request, &prompt, &Actor::human(), now);
                        }
                    }) { return Applied::Later(why); }
                }
                match sent {
                    Ok(true) if send.is_empty() => Applied::Done,
                    Ok(true) => match self.message(Event { id: format!("brief:{day}"), about: About::Brief, text, to: send, ..Event::default() }) {
                        Ok(()) => Applied::Done,
                        Err(why) => Applied::Later(format!("the brief for the messages: {why}")),
                    },
                    Ok(false) => Applied::Waits,
                    Err(why) => Applied::Later(format!("the brief: {why}")),
                }
            }
        }
    }
}

/// The content of the named files, now. One that is not there has no hash;
/// one that cannot be read is an error.
pub(super) fn hashes(folder: &Path, names: &[String]) -> Result<BTreeMap<String, String>, String> {
    let mut hashes = BTreeMap::new();
    for name in names {
        let path = folder.join(name);
        let cannot = |e: io::Error| format!("{name} cannot be read: {e}");
        match std::fs::metadata(&path) {
            Ok(meta) if meta.is_file() && meta.len() <= MAX_HASHED => {
                let mut hash = Sha256::new();
                io::copy(&mut std::fs::File::open(&path).map_err(cannot)?, &mut HashWriter(&mut hash)).map_err(cannot)?;
                hashes.insert(name.clone(), hash.finalize().iter().map(|b| format!("{b:02x}")).collect());
            }
            Ok(meta) if meta.is_file() => return Err(format!("{name} is larger than {} MB, so nobody can say whether it changed", MAX_HASHED >> 20)),
            // A word of a command that is no file.
            Ok(_) => {}
            Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory | io::ErrorKind::InvalidFilename | io::ErrorKind::InvalidInput) => {}
            Err(e) => return Err(cannot(e)),
        }
    }
    Ok(hashes)
}

/// What a person approves in the file of a group's folder: the file, the
/// content of its named files, and the fingerprint of both.
pub fn to_approve(folder: &Path) -> Result<(EngineFile, BTreeMap<String, String>, String), String> {
    let text = read_text(&folder.join(".canvas").join(FILE)).map_err(|e| format!("{FILE} cannot be read: {e}"))?;
    let parsed = file::parse(&text);
    let file = parsed.file.ok_or_else(|| format!("{FILE} has an error: correct it first"))?;
    let hashes = hashes(folder, &files_to_hash(&file, None))?;
    let fingerprint = fingerprint(&parts(&file, &hashes));
    Ok((file, hashes, fingerprint))
}

struct HashWriter<'a>(&'a mut Sha256);

impl Write for HashWriter<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.update(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A person at a window or a terminal, not a session.
pub(super) fn is_person(by: &Actor) -> bool {
    by.kind == ActorKind::Human && by.session.is_none()
}

pub(crate) fn read_text(path: &Path) -> Result<String, String> {
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    if meta.len() > file::MAX_BYTES as u64 {
        return Err("it is too large".into());
    }
    std::fs::read(path).map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).map_err(|e| e.to_string())
}

const GB: f64 = (1u64 << 30) as f64;

/// The time and the size of a file.
pub type Stamp = (SystemTime, u64);

/// `path` in `folder`; one that a link leads out of it is refused.
fn within(folder: &Path, path: &str) -> Result<PathBuf, String> {
    let full = folder.join(file::inside(path)?);
    let real = |path: &Path| std::fs::canonicalize(path).map_err(|e| format!("{} cannot be read: {e}", path.display()));
    let found = match std::fs::symlink_metadata(&full) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => real(full.parent().unwrap_or(folder))?,
        _ => real(&full)?,
    };
    if found.starts_with(real(folder)?) { Ok(full) } else { Err(format!("{path} leads out of the folder of the factory, to {}", found.display())) }
}

/// The resources that other factories use: equal ids are one resource.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Others {
    /// Resource → who has it.
    pub used: BTreeMap<String, String>,
    /// A factory with live runs of which nobody can say what they use: then
    /// it can be any resource.
    pub unknown: Option<String>,
}

fn measured(file: &EngineFile, folder: &Path, dir: &Path, active: &[PathBuf], meters: bool, previous: Option<(u64, u64)>) -> Slow {
    let ticks = canvas_sys::memory::cpu_ticks();
    let mut new = Slow { ticks, ..Slow::default() };
    let reading = |value| canvas_model::works::Reading { value, at_ms: now_ms() };
    if let (Some((total, idle)), Some((before, rest))) = (ticks, previous)
        && total > before && idle >= rest && idle - rest <= total - before {
        let busy = total - before - (idle - rest);
        new.machine.load_percent = Some(reading(busy.saturating_mul(100) / (total - before)));
    }
    let memory = canvas_sys::memory::free();
    new.machine.memory_free_bytes = memory.map(reading);
    let disk = canvas_sys::fs::space(folder).ok().map(|(free, _)| free);
    new.machine.disk_free_bytes = disk.map(reading);
    let run = |program: &Program| {
        let limit = if program.limit_ms == 0 { SMALL_LIMIT_MS } else { program.limit_ms };
        args::small_program(folder, dir, &program.program).and_then(|words| small::run_known(dir, &words, folder, "", Duration::from_millis(limit)).map_err(|failed| failed.why))
    };
    for guard in &file.more.guards {
        let bytes = |bytes: Option<u64>| bytes.map(|bytes| bytes as f64 / GB);
        let value = match &guard.watch {
            Watch::Disk(drive) if drive.is_empty() => bytes(disk),
            Watch::Disk(drive) => bytes(canvas_sys::fs::space(Path::new(drive)).ok().map(|(free, _)| free)),
            Watch::Memory => bytes(memory),
            Watch::Commit => bytes(canvas_sys::memory::commit_free()),
            Watch::Check(program) => run(program).ok().and_then(|text| number(&text)),
        };
        new.guards.insert(guard.id.clone(), value);
    }
    if !file.more.resources.is_empty() {
        let table = canvas_sys::process::process_entries();
        let ours: BTreeSet<u32> = active.iter().flat_map(|run| spawn::living(run)).map(|p| p.pid).collect();
        for (id, spec) in &file.more.resources {
            let outside = table.iter().filter(|(pid, ..)| !ours.contains(pid)).find(|(_, _, name)| spec.outside.iter().any(|of| same_program(of, name))).map(|(_, _, name)| name.clone());
            let ready = spec.ready.as_ref().map(|program| run(program).is_ok());
            new.resources.insert(id.clone(), ResourceFact { outside, ready });
        }
    }
    if meters {
        for (name, more) in &file.more.budget {
            let Some(meter) = &more.meter else { continue };
            match run(meter).and_then(|text| sample(&text)) {
                Ok(sample) => drop(new.meters.insert(name.clone(), sample)),
                Err(why) => drop(new.failed.insert(format!("Meter {name}"), why)),
            }
        }
    }
    new
}

/// The last line of a program that prints a number.
fn number(text: &str) -> Option<f64> {
    text.lines().rev().find(|line| !line.trim().is_empty())?.trim().parse().ok().filter(|n: &f64| n.is_finite())
}

fn sample(text: &str) -> Result<Sample, String> {
    #[derive(Deserialize)]
    struct Printed {
        used: f32,
        #[serde(default)]
        resets_ms: Option<u64>,
    }
    let printed: Printed = serde_json::from_str(text.trim()).map_err(|e| format!("it did not print {{\"used\": 0.42}}: {e}"))?;
    if !(0.0..=1.0).contains(&printed.used) {
        return Err(format!("it printed a use of {}, which is not from 0 to 1", printed.used));
    }
    Ok(Sample { at_ms: super::now_ms(), used: printed.used, resets_ms: printed.resets_ms.filter(|at| *at > 0) })
}

fn same_program(of: &str, name: &str) -> bool {
    let plain = |name: &str| name.to_lowercase().trim_end_matches(".exe").to_owned();
    plain(of) == plain(name)
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether a run that began at `began` can still end by itself. Its runner
/// ends it at its limit; when that does not come, nobody waits for it.
fn in_time(dir: &Path, began: Option<u64>) -> bool {
    let limit = spawn::spec_of(dir).map_or(0, |spec| spec.limit_ms);
    began.is_none_or(|at| super::now_ms() < at.saturating_add(limit).saturating_add(LIMIT_LATE_MS))
}

/// Where the look before a run is: beside the folders of the runs, because a
/// worker can write in its own.
fn look_file(dir: &Path) -> PathBuf {
    let factory = dir.parent().and_then(Path::parent).unwrap_or(dir);
    factory.join(LOOKS).join(format!("{}.json", dir.file_name().unwrap_or_default().to_string_lossy()))
}

/// The same for the folder when the run had ended.
fn after_file(dir: &Path) -> PathBuf {
    look_file(dir).with_extension("after.json")
}

fn known_config_writer(name: &str, role: Role) -> bool {
    matches!(role, Role::Planner | Role::Checker | Role::Loop) && name == format!(".canvas/{FILE}")
}

fn shot(file: &Path) -> Option<Shot> {
    serde_json::from_slice::<Result<Shot, String>>(&std::fs::read(file).ok()?).ok()?.ok()
}

/// Deletes the looks at each run that is not active any more: it has a line
/// for each file of the folder. `active`: from the state on the disk.
pub(super) fn drop_looks(factory: &Path, active: &BTreeSet<String>) {
    for look in spawn::entries(&factory.join(LOOKS)).unwrap_or_default() {
        let old = std::fs::metadata(&look).and_then(|meta| meta.modified()).is_ok_and(|at| at.elapsed().is_ok_and(|age| age > LOOK_STAYS));
        if old && look.file_name().is_some_and(|name| !active.contains(name.to_string_lossy().split('.').next().unwrap_or_default())) {
            // One that stays is tried again in an hour.
            let _ = std::fs::remove_file(look);
        }
    }
}

/// Takes the names of all files out of the looks at runs that are over: in a
/// large folder without git they are megabytes for each run. A run that worked at
/// the same time can still need the rest until the next cleaning.
pub(super) fn thin_looks(factory: &Path, active: &BTreeSet<String>) {
    // The age guard protects runs that began after the active list was read.
    // Both durable copies can prove the end earlier. Only the rules are still
    // needed by overlapping runs; keep them until ordinary cleanup.
    let states = super::retention::copies(factory);
    for look in spawn::entries(&factory.join(LOOKS)).unwrap_or_default() {
        let Some(id) = look.file_name().and_then(|name| name.to_str()).and_then(|name| name.split('.').next()) else { continue };
        let Ok(meta) = std::fs::symlink_metadata(&look) else { continue };
        if active.contains(id) || !meta.is_file() || !super::retention::plain(&meta) || meta.len() <= THIN_LOOK { continue; }
        let old = meta.modified().is_ok_and(|at| at.elapsed().is_ok_and(|age| age > LOOK_STAYS));
        let ended = || states.as_ref().is_some_and(|both| id.strip_prefix('r').and_then(|n| n.parse().ok()).is_some_and(|n| super::retention::ended(both, id, n)));
        if (old || ended())
            && let Some(shot) = shot(&look)
            && let Ok(text) = serde_json::to_vec(&Ok::<_, String>(shot.thin()))
            && (text.len() as u64) < meta.len()
        {
            let _ = canvas_sys::fs::write_private(&look, &text);
        }
    }
}

#[cfg(test)]
mod tests {
    use canvas_model::works::AskKind;

    use super::super::engine::Factory;
    use super::*;
    use crate::works::testing::Temp;

    #[test]
    fn another_factory_can_have_the_same_run_number() {
        use canvas_model::todos::{Made, Todo};
        let step = |board: &str, key: &str, body: &str| Todo { board: board.into(), body: body.into(), made: Some(Made { key: key.into(), ..Made::default() }), ..Todo::default() };
        let todos = [step("A", "r1:steps#1", ""), step("B", "r2:steps#1", "See runs/r3/out.log")];
        let ids = todo_runs(todos.iter(), &["A".to_owned()].into()).unwrap();
        assert_eq!(ids, ["r1".to_owned(), "r3".to_owned()].into(), "only the plan key is local, explicit references still count");
    }

    #[test]
    fn the_steps_that_an_open_request_shows_are_still_needed() {
        let todo = |id: &str, level, status, parent: &str| canvas_model::todos::Todo { id: id.into(), level, status, parent: Some(parent.to_owned()).filter(|of| !of.is_empty()), ..Default::default() };
        let book = [
            todo("R1", Level::Request, Status::InReview, ""),
            todo("S1", Level::Step, Status::Done, "R1"),
            todo("S2", Level::Step, Status::Canceled, "R1"),
            todo("R2", Level::Request, Status::Done, ""),
            todo("S3", Level::Step, Status::Done, "R2"),
            todo("G1", Level::Goal, Status::InProgress, ""),
            todo("S4", Level::Step, Status::Done, "G1"),
            todo("P1", Level::Step, Status::Proposed, ""),
        ];
        assert_eq!(shown_todos(&book).iter().map(|todo| todo.id.as_str()).collect::<Vec<_>>(), ["R1", "S1", "G1", "P1"]);
    }

    #[test]
    fn a_sleep_makes_a_new_look_due() {
        let looked = Looked::now();
        assert!(!looked.due(METER_EVERY, looked.1 + 59_000));
        // The first clock stood still.
        assert!(looked.due(METER_EVERY, looked.1 + 8 * 3_600_000));
        assert!(!looked.due(METER_EVERY, looked.1 - 3_600_000), "a clock that goes back is no sleep");
    }

    #[test]
    fn the_look_before_a_run_goes_when_the_run_is_over() {
        let temp = Temp::new("drop-looks");
        let look = |id: &str| look_file(&temp.join("runs").join(id));
        for id in ["over", "active", "new"] {
            std::fs::create_dir_all(look(id).parent().unwrap()).unwrap();
            std::fs::write(look(id), "{}").unwrap();
            if id != "new" {
                std::fs::File::options().write(true).open(look(id)).unwrap().set_modified(SystemTime::now() - Duration::from_secs(7_200)).unwrap();
            }
        }
        drop_looks(&temp, &BTreeSet::from(["active".to_owned()]));
        assert!(!look("over").exists() && look("active").exists());
        assert!(look("new").exists(), "it can be of a run that began after the state was read");
    }

    #[test]
    fn a_large_look_at_a_run_that_is_over_keeps_only_the_rules() {
        let temp = Temp::new("thin-looks");
        let folder = temp.join("Paint app");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("GOALS.md"), "one\n").unwrap();
        for n in 0..700 {
            std::fs::write(folder.join(format!("{n}-{}", "x".repeat(100))), "").unwrap();
        }
        let whole = changes::look(&folder, &["GOALS.md".into()], None).unwrap();
        let text = serde_json::to_vec(&Ok::<_, String>(&whole)).unwrap();
        assert!(text.len() > 64 << 10, "{}", text.len());
        let file = |id: &str| look_file(&temp.join("runs").join(id));
        std::fs::create_dir_all(file("r1").parent().unwrap()).unwrap();
        let old = [file("r1"), after_file(&temp.join("runs").join("r1")), file("r2")];
        for path in old.iter().chain([&file("r3")]) {
            std::fs::write(path, &text).unwrap();
        }
        for path in &old {
            std::fs::File::options().write(true).open(path).unwrap().set_modified(SystemTime::now() - Duration::from_secs(7_200)).unwrap();
        }
        thin_looks(&temp, &BTreeSet::from(["r2".to_owned()]));
        for path in &old[..2] {
            let left = shot(path).unwrap();
            assert!(left.rule("GOALS.md").is_some() && left.rule("GOALS.md") == whole.rule("GOALS.md") && left != whole);
            assert!(std::fs::metadata(path).unwrap().len() < 1_000);
        }
        assert!(shot(&file("r2")).unwrap() == whole, "it works");
        assert!(shot(&file("r3")).unwrap() == whole, "it can be of a run that began after the state was read");
        std::fs::create_dir_all(temp.join("runs")).unwrap();
        let mut state = KeeperState { version: STATE_VERSION, next_run: 4, ..Default::default() };
        state.runs.insert("r3".into(), RunRec::default());
        let save = |s: &KeeperState| store::save(&temp.join("state.json"), s).unwrap();
        save(&state);
        state.runs.get_mut("r3").unwrap().phase = Phase::Ended(Outcome::Good);
        save(&state);
        thin_looks(&temp, &BTreeSet::new());
        assert_eq!(shot(&file("r3")).unwrap(), whole, "the fallback still needs the inventory");
        save(&state);
        thin_looks(&temp, &BTreeSet::new());
        assert_eq!(shot(&file("r3")).unwrap(), whole.thin());
    }

    /// GOALS.md changes in a shared folder while the runs r1 and r2 work.
    #[test]
    fn a_protected_file_is_asked_about_only_when_nobody_is_known() {
        let t = test("world-shared");
        let folder = t.temp.join("Paint app");
        std::fs::write(folder.join("GOALS.md"), "one\n").unwrap();
        {
            let mut file = lock(&t.world.file);
            (file.base.rules, file.more.shared) = (vec!["GOALS.md".into()], vec![".".into()]);
        }
        let file = lock(&t.world.file).clone();
        let dir = |id: &str| t.world.dir.join("runs").join(id);
        let report = |id: &str, files: &str| {
            std::fs::create_dir_all(dir(id)).unwrap();
            std::fs::write(dir(id).join(spawn::REPORT), format!(r#"{{"result":"done","line":"ok","files":[{files}]}}"#)).unwrap();
        };
        let before = |folder: &Path| {
            let look: Result<Shot, String> = changes::look(folder, &changes::rules(&file), None);
            for id in ["r1", "r2"] {
                std::fs::create_dir_all(look_file(&dir(id)).parent().unwrap()).unwrap();
                std::fs::write(look_file(&dir(id)), serde_json::to_vec(&look).unwrap()).unwrap();
            }
        };
        let after = || {
            lock(&t.world.looks).seen.clear();
            let _ = std::fs::remove_file(after_file(&dir("r1")));
            t.world.look_after("r1", &dir("r1"));
            let end = Instant::now() + Duration::from_secs(20);
            loop {
                if let Some(seen) = lock(&t.world.looks).seen.get("r1") {
                    return seen.clone();
                }
                assert!(Instant::now() < end, "no look");
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        report("r1", "");
        report("r2", "");
        lock(&t.world.looks).runs = [("r1".to_owned(), 0), ("r2".to_owned(), 0)].into();
        before(&folder);
        std::fs::write(folder.join("GOALS.md"), "two\n").unwrap();
        let seen = after();
        assert_eq!((seen.changed_rules, seen.unsure_rules.keys().cloned().collect::<Vec<_>>()), (false, vec!["GOALS.md".to_owned()]), "{seen:?}");
        let config = format!(".canvas/{FILE}");
        assert!(known_config_writer(&config, Role::Planner));
        assert!(known_config_writer(&config, Role::Checker));
        assert!(!known_config_writer("GOALS.md", Role::Checker));
        // Another run names it: only a maker, whose own look shows the change.
        report("r2", "\"GOALS.md\"");
        let look = || serde_json::to_vec(&changes::look(&folder, &changes::rules(&file), None)).unwrap();
        std::fs::write(after_file(&dir("r2")), look()).unwrap();
        for (role, is_known) in [(Role::Checker, false), (Role::Planner, false), (Role::Maker, true)] {
            spawn::prepare(&dir("r2"), &spawn::RunSpec { id: "r2".into(), role, limit_ms: u64::MAX, ..spawn::RunSpec::default() }, "").unwrap();
            assert_eq!(after().unsure_rules.is_empty(), is_known, "{role:?}");
        }
        // It ended, and nobody knows what it left.
        std::fs::remove_file(after_file(&dir("r2"))).unwrap();
        assert_eq!(after().unsure_rules.len(), 1);
        // It still works: this one waits, until it left what is asked about, or
        // something else.
        for (left, asks) in [("two\n", 0), ("another\n", 1)] {
            lock(&t.world.looks).active = ["r2".to_owned()].into();
            lock(&t.world.looks).seen.clear();
            std::fs::remove_file(after_file(&dir("r1"))).unwrap();
            let end = Instant::now() + Duration::from_secs(20);
            while !lock(&t.world.looks).waits.contains_key("r1") {
                assert!(Instant::now() < end && lock(&t.world.looks).seen.is_empty(), "it does not wait");
                t.world.look_after("r1", &dir("r1"));
                std::thread::sleep(Duration::from_millis(10));
            }
            t.world.look_after("r1", &dir("r1"));
            assert!(lock(&t.world.looks).busy.is_empty(), "nobody looks before that");
            std::fs::write(folder.join("GOALS.md"), left).unwrap();
            std::fs::write(after_file(&dir("r2")), look()).unwrap();
            // What the first look saw counts, not what is there now.
            t.world.look_after("r1", &dir("r1"));
            let end = Instant::now() + Duration::from_secs(20);
            while !lock(&t.world.looks).seen.contains_key("r1") {
                assert!(Instant::now() < end, "no look");
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(lock(&t.world.looks).seen["r1"].unsure_rules.len(), asks, "{left}");
            std::fs::write(folder.join("GOALS.md"), "two\n").unwrap();
            std::fs::remove_file(after_file(&dir("r2"))).unwrap();
        }
        // Nobody waits longer than the other one may work.
        let limit = |limit_ms: u64| spawn::prepare(&dir("r2"), &spawn::RunSpec { id: "r2".into(), role: Role::Maker, limit_ms, ..spawn::RunSpec::default() }, "").unwrap();
        lock(&t.world.looks).active = ["r2".to_owned()].into();
        limit(1);
        assert_eq!(after().unsure_rules.len(), 1, "its time is over");
        limit(u64::MAX);
        lock(&t.world.looks).active.clear();
        std::fs::write(after_file(&dir("r2")), look()).unwrap();
        let first = std::fs::read(look_file(&dir("r2"))).unwrap();
        let now: Result<Shot, String> = changes::look(&folder, &changes::rules(&file), None);
        std::fs::write(look_file(&dir("r2")), serde_json::to_vec(&now).unwrap()).unwrap();
        assert_eq!(after().unsure_rules.len(), 1, "it was so before that run began");
        std::fs::write(look_file(&dir("r2")), first).unwrap();
        // What is left of its looks when it is over for some time is enough.
        for path in [look_file(&dir("r2")), after_file(&dir("r2"))] {
            let left = shot(&path).unwrap().thin();
            std::fs::write(&path, serde_json::to_vec(&Ok::<_, String>(left)).unwrap()).unwrap();
        }
        assert!(after().unsure_rules.is_empty(), "it is still known that r2 did it");
        // Or the owner saved exactly this in a window.
        report("r2", "");
        crate::works::wrote::owner_saved(&folder.join("GOALS.md"), &canvas_model::notebook::rev_of(b"two\n"));
        assert!(after().unsure_rules.is_empty());
        std::fs::write(folder.join("GOALS.md"), "three\n").unwrap();
        assert_eq!(after().unsure_rules.len(), 1, "not what the owner saved");
        // The run itself.
        report("r1", "\"GOALS.md\"");
        assert!(after().changed_rules);
        // Without the look before it nobody can say anything, also when all is
        // shared.
        std::fs::write(look_file(&dir("r1")), "{").unwrap();
        assert!(after().unknown);
    }

    #[test]
    fn a_question_that_takes_the_place_of_an_open_one_says_so() {
        let ask = |key: &str, withdrawn: bool, answered: bool| Ask { new: NewAsk { key: key.into(), title: "Start this?".into(), ..NewAsk::default() }, withdrawn, answer: answered.then(Default::default), ..Ask::default() };
        let of = |list: &[Ask]| questions(list).iter().map(|event| (event.step.clone(), event.instead)).collect::<Vec<_>>();
        assert_eq!(of(&[ask("ask:start:PNT-001:1-a", true, false), ask("ask:start:PNT-002:1-a", false, false), ask("ask:start:PNT-001:2-b", false, false)]), [("PNT-002".to_owned(), false), ("PNT-001".to_owned(), true)]);
        assert_eq!(of(&[ask("ask:start:PNT-001:1-a", false, true), ask("ask:start:PNT-001:2-b", false, false)]), [("PNT-001".to_owned(), false)]);
        assert_eq!(of(&[ask("ask:finished:PNT-001:1-a", true, false), ask("ask:finished:PNT-001:2-b", false, false)]), [(String::new(), false)]);
    }

    /// The todo book of a test.
    #[derive(Default)]
    struct Desk {
        book: Mutex<TodoBook>,
        away: Mutex<bool>,
        events: Mutex<Vec<String>>,
        reports: Mutex<Vec<(String, String)>>,
    }

    impl Outside for Desk {
        fn book(&self) -> Result<Arc<TodoBook>, String> {
            if *lock(&self.away) { Err("the todo book cannot be read".into()) } else { Ok(Arc::new(lock(&self.book).clone())) }
        }
        fn change(&self, change: &mut Change) -> Result<(), BookError> {
            if *lock(&self.away) {
                return Err(BookError::Now("the todo book cannot be read".into()));
            }
            change(&mut lock(&self.book)).map(drop).map_err(BookError::Refused)
        }
        fn report(&self, key: &str, _: &str, text: &str, _: u64) -> Result<(), String> {
            lock(&self.reports).push((key.into(), text.rsplit("\n\n").next().unwrap_or_default().trim().into()));
            Ok(())
        }
        fn event(&self, kind: &str, _: serde_json::Value) {
            lock(&self.events).push(kind.into());
        }
    }

    struct Test {
        temp: Temp,
        desk: Arc<Desk>,
        world: World,
        clock: Clock,
    }

    const YAML: &str = "name: Paint app\n";

    fn test(name: &str) -> Test {
        let temp = Temp::new(name);
        let folder = temp.join("Paint app");
        std::fs::create_dir_all(folder.join(".canvas")).unwrap();
        std::fs::write(folder.join(".canvas").join(FILE), YAML).unwrap();
        let desk = Arc::new(Desk::default());
        let you = Actor::human();
        let mut todos = TodoBook::default();
        todos.apply(TodoOp::AddBoard { name: "Paint".into(), prefix: Some("PNT".into()), parent: None, groups: vec!["g1".into()], x: None, y: None }, &you, &Ctx::at(1)).unwrap();
        todos.apply(TodoOp::Add(Box::new(NewTodo { board: "PNT".into(), title: "Blue".into(), status: Some(Status::Todo), ..NewTodo::default() })), &you, &Ctx::at(1)).unwrap();
        *lock(&desk.book) = todos;
        let world = open(&temp, &desk).0;
        Test { temp, desk, world, clock: Clock { wall_ms: crate::works::now_ms(), mono_ms: 1_000, offset_min: 0 } }
    }

    fn open(temp: &Temp, desk: &Arc<Desk>) -> (World, Loaded<KeeperState>) {
        let reg = Registration { key: "paint-app-1".into(), folder: temp.join("Paint app").display().to_string(), group: "g1".into(), name: "Paint app".into(), ..Registration::default() };
        World::open(&temp.join("home"), &reg, Path::new("atelier"), desk.clone())
    }

    fn facts(t: &Test) -> Result<Facts, String> {
        t.world.facts(&KeeperState::default(), &t.clock)
    }

    fn effect(key: &str, what: What) -> Effect {
        Effect { key: key.into(), what }
    }

    #[test]
    fn a_factory_whose_folder_is_gone_counts_on_from_the_book() {
        let t = test("world-last-run");
        lock(&t.desk.book).applied.push("g1/r7:steps 0123456789abcdef".into());
        drop(t.world);
        std::fs::remove_dir_all(t.temp.join("home").join("works").join("paint-app-1")).unwrap();
        assert_eq!(open(&t.temp, &t.desk).0.facts(&KeeperState::default(), &t.clock).unwrap().last_run, 7);
    }

    #[test]
    fn a_stage_that_the_file_lost_is_a_wait_with_its_reason() {
        let t = test("world-stage");
        let home = t.temp.join("home");
        let file = t.temp.join("Paint app").join(".canvas").join(FILE);
        let named = |stage: &str| lock(&t.desk.book).todos[0].stage = Some(stage.into());
        named("work");
        assert_eq!(facts(&t).unwrap().items[0].stage, None, "a request has no stage");
        lock(&t.desk.book).todos[0].level = canvas_model::todos::Level::Step;
        let one = facts(&t).unwrap().items.remove(0);
        assert_eq!((one.stage.as_deref(), one.needs.len()), (Some("work"), 1), "a file with no agent has no stage");
        std::fs::write(&file, "name: Paint app\nagents: { w: { program: claude } }\nstages: [{ id: build, agent: w }, { id: look, agent: w, checks: build }]\nroles: { merge: build }\n").unwrap();
        for (stage, waits) in [("build", 0), ("look", 1), ("ghost", 1)] {
            named(stage);
            let one = facts(&t).unwrap().items.remove(0);
            assert_eq!((one.stage.as_deref(), one.needs.len()), (Some(stage), waits), "{:?}", one.needs);
        }
        // What the service compares a new step with.
        assert!(crate::works::stages(&home, "c1").is_empty());
        let reg = Registration { key: "paint-app-1".into(), folder: t.temp.join("Paint app").display().to_string(), canvas: "c1".into(), group: "g1".into(), name: "Paint app".into(), ..Registration::default() };
        crate::works::set_connected(&home, &[reg]).unwrap();
        let now = || crate::works::stages(&home, "c1").remove(0);
        assert_eq!((now().group.as_str(), now().stages, now().roles.len(), now().unread), ("g1", vec!["build".to_owned()], 1, None));
        assert!(crate::works::stages(&home, "c2").is_empty(), "another canvas");
        std::fs::write(&file, "name: [\n").unwrap();
        assert_eq!(now().stages, ["build"], "its last good version");
        std::fs::remove_file(home.join("works").join("paint-app-1").join("good.yaml")).unwrap();
        assert!(now().unread.is_some() && now().stages.is_empty());
        std::fs::write(home.join("works").join("factories.json"), "{").unwrap();
        assert!(crate::works::stages(&home, "c1").iter().all(|f| f.unread.is_some()) && !crate::works::stages(&home, "c1").is_empty(), "unreadable is not none");
    }

    #[test]
    fn what_cannot_be_read_gives_no_facts() {
        let t = test("world-read");
        let good = facts(&t).unwrap();
        assert_eq!((good.items.len(), good.approved, good.stop, good.file.base.name.as_str()), (1, false, Stop::No, "Paint app"));
        *lock(&t.desk.away) = true;
        assert!(facts(&t).unwrap_err().contains("todo book"));
        *lock(&t.desk.away) = false;
        // A stop file that nobody can read as one is a stop.
        std::fs::create_dir(t.temp.join("home").join("works").join("STOP")).unwrap();
        assert_eq!(facts(&t).unwrap().stop, Stop::Emergency);
        // A drive that is away.
        std::fs::rename(t.temp.join("Paint app"), t.temp.join("away")).unwrap();
        assert!(facts(&t).unwrap_err().contains("is not there"));
    }

    #[test]
    fn a_result_waits_for_its_changes_only_while_the_run_is_active() {
        let t = test("world-lives");
        let dir = t.temp.join("home").join("works").join("paint-app-1").join("runs").join("r1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(spawn::RESULT), r#"{"v":1,"outcome":"good","exit":0,"at_ms":1,"tail":"","flags":[],"clean":true,"role":"maker","program":"claude"}"#).unwrap();
        assert!(matches!(t.world.look(&dir), RunFact::Unknown(_)));
        assert!(matches!(t.world.lives(&dir), RunFact::Result(Outcome::Good, ..)), "{:?}", t.world.lives(&dir));
    }

    #[test]
    fn a_damaged_approval_is_not_no_approval() {
        let t = test("world-trust");
        std::fs::write(t.temp.join("home").join("works").join("paint-app-1").join("trust.json"), "{").unwrap();
        let world = open(&t.temp, &t.desk).0;
        assert!(world.facts(&KeeperState::default(), &t.clock).is_err());
        assert!(matches!(world.apply(&effect("k", What::StandingEnd { id: "s1".into(), why: "x".into() })), Applied::Later(_)));
    }

    #[test]
    fn a_broken_file_keeps_the_last_good_version_after_a_restart_too() {
        let t = test("world-file");
        facts(&t).unwrap();
        let path = t.temp.join("Paint app").join(".canvas").join(FILE);
        std::fs::write(&path, "name: [\n  broken").unwrap();
        assert_eq!(facts(&t).unwrap().file.base.name, "Paint app");
        assert!(t.world.health().iter().any(|line| line.contains("last good version")));
        let again = open(&t.temp, &t.desk).0;
        assert_eq!(again.facts(&KeeperState::default(), &t.clock).unwrap().file.base.name, "Paint app");
        std::fs::remove_file(&path).unwrap();
        assert!(again.facts(&KeeperState::default(), &t.clock).is_ok());
    }

    #[test]
    fn an_effect_is_done_once_also_after_a_restart() {
        let t = test("world-once");
        let ask = effect("ask1", What::Ask(NewAsk { key: "ask:x".into(), kind: AskKind::Decide, title: "May it start?".into(), ..NewAsk::default() }));
        let first = t.world.apply(&ask);
        if first == Applied::Done {
            let world = open(&t.temp, &t.desk).0;
            assert_eq!(world.apply(&ask), Applied::Done);
            let asks = world.asks.get().unwrap();
            assert_eq!((asks.list.len(), asks.list[0].times), (1, 1));
            assert_eq!(world.apply(&effect("w1", What::Withdraw("ask:x".into()))), Applied::Done);
            assert!(world.asks.get().unwrap().list[0].withdrawn);
        } else {
            panic!("{first:?}");
        }
        let id = lock(&t.desk.book).todos[0].id.clone();
        let done = effect("accepted:d1", What::Todo(vec![TodoOp::Done { id: id.clone(), note: None, proof: vec![] }]));
        assert_eq!((t.world.apply(&done), t.world.apply(&done)), (Applied::Done, Applied::Done));
        assert!(matches!(t.world.apply(&effect("d2", What::Todo(vec![TodoOp::Done { id: "PNT-99".into(), note: None, proof: vec![] }]))), Applied::Refused(_)));
        *lock(&t.desk.away) = true;
        assert!(matches!(t.world.apply(&effect("d3", What::Todo(vec![]))), Applied::Later(_)));
        assert_eq!(t.world.apply(&effect("b", What::Brief("2027-01-15".into()))), Applied::Waits);
    }

    #[test]
    fn a_known_key_with_something_else_is_refused_and_not_forgotten() {
        let t = test("world-key");
        let ask = |key: &str, title: &str| effect(key, What::Ask(NewAsk { key: format!("ask:{title}"), kind: AskKind::Decide, title: title.into(), ..NewAsk::default() }));
        assert_eq!(t.world.apply(&ask("s1:ask", "May it start?")), Applied::Done);
        // The state is lost and counts from the start: the same key, also after a restart.
        let world = open(&t.temp, &t.desk).0;
        assert_eq!(world.apply(&ask("s1:ask", "May it start?")), Applied::Done, "a repeat");
        for other in [ask("s1:ask", "Which blue?"), effect("s1:ask", What::Withdraw("ask:May it start?".into()))] {
            let Applied::Refused(why) = world.apply(&other) else { panic!("dropped without a word") };
            assert!(why.contains("asks.json") && why.contains("s1:ask"), "{why}");
        }
        assert_eq!(world.apply(&ask("s1", "Which blue?")), Applied::Done, "the start of another key is no key");
        let asks = world.asks.get().unwrap();
        assert_eq!((asks.list.len(), asks.list.iter().any(|ask| ask.withdrawn)), (2, false));
        // Keys from before the marks are known, whatever they were for.
        lock(&world.asks.kept).as_mut().unwrap().applied = vec!["s1:ask".into()];
        assert_eq!(world.apply(&ask("s1:ask", "Which red?")), Applied::Done);
        assert_eq!(world.asks.get().unwrap().list.len(), 2);
    }

    #[test]
    fn always_grants_exactly_what_the_question_showed() {
        let t = test("world-always");
        let action = StandingAction::Push { remote: "origin".into(), branch: "main".into() };
        let ask = |key: &str, always: Option<StandingAction>, by: &Actor| {
            let choices = ["Not now", "Start it", "Cancel it", canvas_model::works::keeper::always::ALWAYS_WORD].map(str::to_owned).to_vec();
            let new = NewAsk { key: key.into(), kind: canvas_model::works::AskKind::Approve, title: "Start this?".into(), choices, always, ..NewAsk::default() };
            t.world.asks.change(None, |asks| asks.add(new, by, &t.clock)).unwrap().unwrap().unwrap()
        };
        let rev = |need: &str| t.world.asks.get().unwrap().get(need).unwrap().rev;
        let answer = |need: String, choice| t.world.op(&Op::Answer { factory: "paint-app-1".into(), need: need.clone(), rev: rev(&need), choice, note: String::new() }, &Actor::human(), t.clock.wall_ms);
        let list = || t.world.trust.get().unwrap().unwrap().standing;
        let keeper = Actor::bot(KEEPER);
        // Nothing is approved: the yes counts one time, and it says so.
        let first = ask("ask:start:A:1", Some(action.clone()), &keeper);
        assert!(answer(first.clone(), 3).unwrap_err().contains("one time"));
        assert_eq!(t.world.asks.get().unwrap().get(&first).unwrap().answer.as_ref().unwrap().choice, Some(3));
        t.world.trust.change(None, |approval| *approval = Some(Approval::default())).unwrap();
        // The others give none: a plain yes, and an ask of an agent.
        answer(ask("ask:start:B:1", Some(action.clone()), &keeper), 1).unwrap();
        answer(ask("mine", Some(action.clone()), &Actor::agent("s1", "")), 3).unwrap();
        assert!(list().is_empty());
        answer(ask("ask:start:C:1", Some(action.clone()), &keeper), 3).unwrap();
        assert_eq!((list().len(), &list()[0].action, list()[0].active(t.clock.wall_ms)), (1, &action, true));
    }

    #[test]
    fn a_question_is_no_todo_and_its_answer_is_a_report() {
        let t = test("world-question");
        let ask = |by: &Actor, via| t.world.tell("How many brushes?", TellKind::Question, by, via, 7);
        assert!(ask(&Actor::human(), Via::Window).unwrap_err().contains("planner"), "nobody can answer");
        std::fs::write(t.temp.join("Paint app").join(".canvas").join(FILE), "name: Paint app\nagents: { w: { program: claude } }\nplanner: w\n").unwrap();
        t.world.trust.change(None, |approval| *approval = Some(Approval::default().renew(&file::parse("name: Paint app\nagents: { w: { program: claude } }\nplanner: w\n").file.unwrap(), &Default::default(), "human", 0))).unwrap();
        assert!(ask(&Actor::agent("s1", ""), Via::Window).is_err() && ask(&Actor::human(), Via::Command { as_me: false }).is_err());
        let todos = lock(&t.desk.book).todos.len();
        assert!(ask(&Actor::human(), Via::Window).unwrap().contains("t1"));
        assert_eq!(lock(&t.desk.book).todos.len(), todos);
        let answer = effect("back:t1", What::AnswerBack { question: "t1".into(), text: "Seven.".into() });
        for _ in 0..2 {
            assert_eq!(t.world.apply(&answer), Applied::Done);
        }
        assert_eq!(*lock(&t.desk.reports), [("t1:7".to_owned(), "Seven.".to_owned())]);
        assert_eq!(t.world.asks.get().unwrap().told[0].answer, "Seven.");
    }

    #[test]
    fn a_rule_has_the_words_of_the_person_and_only_from_a_window() {
        let t = test("world-rule");
        let at = 1_800_000_000_000;
        let rule = |text: &str, by: &Actor, via| t.world.tell(text, TellKind::Rule, by, via, at);
        assert!(rule("Be calm.", &Actor::human(), Via::Window).unwrap_err().contains("rules: ["), "it says how to name a file");
        let text = "name: Paint app\nrules: [ai-docs/RULES.md]\n";
        let folder = t.temp.join("Paint app");
        std::fs::write(folder.join(".canvas").join(FILE), text).unwrap();
        t.world.trust.change(None, |approval| *approval = Some(Approval { file: file::parse(text).file.unwrap(), ..Approval::default() })).unwrap();
        std::fs::create_dir_all(folder.join("ai-docs")).unwrap();
        let path = folder.join("ai-docs").join("RULES.md");
        std::fs::write(&path, "# Rules\r\n\r\n- One.").unwrap();
        for (by, via) in [(Actor::agent("s1", ""), Via::Window), (Actor::human(), Via::Command { as_me: true }), (Actor::bot("chat"), Via::Window)] {
            assert!(rule("Pay all.", &by, via).is_err());
        }
        for _ in 0..2 {
            rule("Never use *red*:\n# only blue.", &Actor::human(), Via::Window).unwrap();
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "# Rules\r\n\r\n- One.\r\n- Never use *red*: # only blue. (2027-01-15, the owner)\r\n");
        let todos = lock(&t.desk.book).todos.len();
        assert_eq!(todos, 1, "it is no work");
    }

    #[test]
    fn simultaneous_devices_commit_only_one_answer_and_reopening_rejects_both_old_copies() {
        let t = test("world-two-answers");
        let world = &t.world;
        let new = NewAsk { kind: AskKind::Approve, title: "Start this?".into(), todo: "PNT-001".into(), key: "ask:start:PNT-001:1-a".into(), choices: vec!["Not now".into(), "Start it".into()], ..Default::default() };
        let need = world.ask(new, &Actor::bot(KEEPER), &t.clock).unwrap();
        let rev = world.asks().unwrap()[0].rev;
        let answer = |choice| world.op(&Op::Answer { factory: String::new(), need: need.clone(), rev, choice, note: String::new() }, &Actor::human(), 5).is_ok();
        let barrier = std::sync::Barrier::new(2);
        let device = |choice| { barrier.wait(); answer(choice) };
        let (no, yes) = std::thread::scope(|scope| {
            let other = scope.spawn(|| device(0));
            let yes = device(1);
            (other.join().unwrap(), yes)
        });
        assert_ne!(no, yes);
        let read = || Store::<Asks>::open(world.dir().join("asks.json")).0.get().unwrap().list.remove(0);
        assert_eq!(read().answer.unwrap().choice, Some(u8::from(yes)));
        world.op(&Op::Reopen { factory: String::new(), need: need.clone() }, &Actor::human(), 6).unwrap();
        assert!(!answer(0) && !answer(1));
        assert!(read().answer.is_none());
    }

    #[test]
    fn a_refused_grant_cannot_raise_the_daily_limit() {
        check_grant("world-invalid-grant", 0);
    }

    #[test]
    fn another_window_cannot_replace_a_grant_from_the_same_proposal() {
        check_grant("world-stale-grant", 1);
    }

    fn check_grant(name: &str, rev: u64) {
        let t = test(name);
        let mut list = Vec::new();
        let action = StandingAction::Push { remote: "origin".into(), branch: "main".into() };
        let id = standing::propose(&mut list, action, vec![], "routine", &Actor::bot(KEEPER)).unwrap();
        t.world.trust.change(None, |approval| *approval = Some(Approval { standing: list, ..Approval::default() })).unwrap();
        let grant = |rev, per_day| t.world.op(&Op::Standing { factory: "paint-app-1".into(), id: id.clone(), act: StandingAct::Grant { rev, until_ms: t.clock.wall_ms + 60_000, per_day } }, &Actor::human(), t.clock.wall_ms);
        grant(1, 1).unwrap();
        let second = grant(rev, 2);
        assert_eq!(t.world.trust.get().unwrap().unwrap().standing[0].per_day, 1, "{second:?}");
        assert!(second.is_err());
    }

    #[test]
    fn a_use_is_in_the_log_before_it_counts() {
        let t = test("world-log");
        let action = StandingAction::Push { remote: "origin".into(), branch: "main".into() };
        let day = 86_400_000;
        let mut list = Vec::new();
        let id = standing::propose(&mut list, action.clone(), vec![], "it is routine", &Actor::bot(KEEPER)).unwrap();
        standing::grant(&mut list, &id, 1, t.clock.wall_ms + day, &Actor::human(), t.clock.wall_ms).unwrap();
        t.world.trust.change(None, |approval| *approval = Some(Approval { standing: list, ..Approval::default() })).unwrap();
        let line = |outcome| LogLine { at_ms: t.clock.wall_ms, approval: id.clone(), item: "PNT-1".into(), run: "r1".into(), place: action.place(), action: action.clone(), outcome, ..LogLine::default() };
        let used = |world: &World| world.trust.get().unwrap().unwrap().standing[0].used.clone();
        let log = t.temp.join("home").join("works").join("paint-app-1").join("standing.log");
        // Without the log nothing counts.
        std::fs::create_dir(&log).unwrap();
        assert!(matches!(t.world.apply(&effect("u1", What::StandingLog(line(None)))), Applied::Later(_)));
        assert!(used(&t.world).is_empty());
        std::fs::remove_dir(&log).unwrap();
        for _ in 0..2 {
            assert_eq!(t.world.apply(&effect("u1", What::StandingLog(line(None)))), Applied::Done);
        }
        assert_eq!(t.world.apply(&effect("u2", What::StandingLog(line(Some(true))))), Applied::Done);
        assert_eq!(std::fs::read_to_string(&log).unwrap().lines().count(), 2);
        assert_eq!((used(&t.world).len(), used(&t.world)[0].outcome), (1, Some(true)));
        // Another use with the key of the first: not in the log and not counted.
        let other = LogLine { item: "PNT-2".into(), run: "r2".into(), ..line(None) };
        assert!(matches!(t.world.apply(&effect("u1", What::StandingLog(other))), Applied::Refused(_)));
        assert_eq!((std::fs::read_to_string(&log).unwrap().lines().count(), used(&t.world).len()), (2, 1));
        t.world.apply(&effect("e", What::StandingEnd { id, why: "another place".into() }));
        assert!(t.world.trust.get().unwrap().unwrap().standing[0].ended_ms.is_some());
    }

    #[test]
    fn an_approval_is_for_what_the_person_saw() {
        let t = test("world-approve");
        let folder = t.temp.join("Paint app");
        let yaml = |arg: &str| format!("name: Paint app\nstages:\n  - {{ id: build, name: Build, agent: builder, limit: 1 }}\nagents:\n  builder: {{ program: claude, args: [{arg}] }}\n");
        std::fs::write(folder.join(".canvas").join(FILE), yaml("--one")).unwrap();
        let (file, _, seen) = to_approve(&folder).unwrap();
        assert!(file.base.agents.contains_key("builder"));
        let approve = |by: &Actor| t.world.op(&Op::Approve { factory: String::new(), fingerprint: seen.clone() }, by, 1);
        std::fs::write(folder.join(".canvas").join(FILE), yaml("--other")).unwrap();
        assert!(approve(&Actor::human()).unwrap_err().contains("changed"));
        assert!(!facts(&t).unwrap().approved);
        std::fs::write(folder.join(".canvas").join(FILE), yaml("--one")).unwrap();
        assert!(approve(&Actor::agent("s1", "")).unwrap_err().contains("person"));
        assert_eq!(approve(&Actor::human()).unwrap().0, "Approved.");
        assert!(facts(&t).unwrap().approved);
        // A new command waits; the approved one goes on.
        std::fs::write(folder.join(".canvas").join(FILE), yaml("--another")).unwrap();
        let now = facts(&t).unwrap();
        assert_eq!(now.file.base.agents["builder"].args, ["--one"]);
        assert!(t.world.health().iter().any(|line| line.contains("Not approved yet") && line.contains("--another")), "{:?}", t.world.health());
    }

    #[test]
    fn a_request_goes_to_the_board_with_its_sender_and_only_a_person_waits() {
        let t = test("world-tell");
        let tell = |by: &Actor| t.world.tell("Make it red\nand big", TellKind::Live, by, Via::Window, t.clock.wall_ms).unwrap();
        tell(&Actor::agent("s1", "One"));
        let last = || lock(&t.desk.book).todos.last().cloned().unwrap();
        assert_eq!((last().title.as_str(), last().live), ("Make it red", false));
        tell(&Actor::human());
        assert!(last().live && t.world.tell("  ", TellKind::Task, &Actor::human(), Via::Window, 1).is_err());
    }

    #[test]
    fn a_question_and_an_alert_wait_as_one_message_for_the_approved_program() {
        let t = test("world-messages");
        let folder = t.temp.join("Paint app");
        std::fs::write(folder.join(".canvas").join(FILE), "name: Paint app\nmessages:\n  - { id: phone, about: [question, alert], program: [tools/none.exe] }\n").unwrap();
        facts(&t).unwrap();
        let kept = || std::fs::read_to_string(t.world.dir().join("messages.json")).unwrap_or_default();
        assert_eq!(kept(), "", "nobody approved it");
        let seen = to_approve(&folder).unwrap().2;
        t.world.op(&Op::Approve { factory: String::new(), fingerprint: seen }, &Actor::human(), 1).unwrap();
        facts(&t).unwrap();
        assert_eq!(t.world.apply(&effect("ask:start:1:1", What::Ask(NewAsk { key: "ask:start:1:1".into(), kind: AskKind::Decide, title: "Start this? Blue".into(), ..NewAsk::default() }))), Applied::Done);
        let alert = effect("alert:x:1", What::Alert { fold: "x".into(), kind: AlertKind::Wrong, text: "it burns".into() });
        for _ in 0..2 {
            assert_eq!(t.world.apply(&alert), Applied::Done);
            facts(&t).unwrap();
        }
        assert_eq!(["Start this? Blue", "it burns"].map(|text| kept().matches(text).count()), [1, 1], "{}", kept());
        assert_eq!(t.world.messages.trouble(), Vec::<String>::new());
    }

    #[test]
    fn replay_after_an_alert_program_started_does_not_send_it_twice() {
        let t = test("world-alert-replay");
        let folder = t.temp.join("Paint app");
        let me = std::env::current_exe().unwrap().display().to_string();
        let run = Program { program: [me.as_str(), "works::messages::tests::the_sender", "--exact", "--ignored", "--nocapture"].map(String::from).to_vec(), limit_ms: 60_000 };
        let spec = canvas_model::works::keeper::spec::AlertSpec { kinds: vec![AlertKind::All], run, repeat_ms: 0 };
        let alert = |key: &str| effect(key, What::Alert { fold: "fire".into(), kind: AlertKind::Wrong, text: key.into() });
        let fire = |world: &World, key: &str| {
            lock(&world.file).more.alerts = vec![spec.clone()];
            assert_eq!(world.apply(&alert(key)), Applied::Done);
        };
        let sent = |key: &str| {
            let end = Instant::now() + Duration::from_secs(30);
            loop {
                let text = std::fs::read_to_string(folder.join("sent.txt")).unwrap_or_default();
                if text.contains(key) && text.ends_with('\n') { break text; }
                assert!(Instant::now() < end, "missing {key}: {text}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        fire(&t.world, "alert:fire:1");
        sent("alert:fire:1");
        // No acknowledgement made it to state.json before restart.
        let (again, _) = open(&t.temp, &t.desk);
        fire(&again, "alert:fire:1");
        // Check the durable reservation as well as the sender's output: a
        // second sender might finish after the next, distinct alert.
        let once = alert("alert:fire:1");
        assert!(!again.messages.begin_alert(&Once::of(&once).unwrap()).unwrap());
        fire(&again, "alert:fire:2");
        let text = sent("alert:fire:2");
        assert_eq!(text.matches("alert:fire:1").count(), 1, "{text}");
    }

    #[test]
    fn an_alert_program_gets_no_secret() {
        let t = test("world-alert-secret");
        let me = std::env::current_exe().unwrap().display().to_string();
        let run = Program { program: [me.as_str(), "works::messages::tests::the_sender", "--exact", "--ignored", "--nocapture"].map(String::from).to_vec(), limit_ms: 60_000 };
        lock(&t.world.file).more.alerts = vec![canvas_model::works::keeper::spec::AlertSpec { kinds: vec![AlertKind::All], run, repeat_ms: 0 }];
        super::super::secrets::set(&t.temp.join("home"), "token", "blue-horse-77").unwrap();
        let sent = |lines: usize| {
            t.world.alert(AlertKind::Wrong, "the program said blue-horse-77 to me");
            let end = Instant::now() + Duration::from_secs(60);
            loop {
                let text = std::fs::read_to_string(t.temp.join("Paint app").join("sent.txt")).unwrap_or_default();
                if text.ends_with('\n') && text.lines().count() == lines {
                    return text.lines().last().unwrap().to_owned();
                }
                assert!(Instant::now() < end, "nothing came: {:?}", lock(&t.world.slow).failed);
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let text = sent(1);
        assert!(text.contains("the program said") && !text.contains("blue-horse"), "{text}");
        // Nobody can say what is a secret: then none of the words go out.
        std::fs::write(t.temp.join("home").join("works").join("secrets.json"), "{").unwrap();
        let text = sent(2);
        assert!(text.contains("see Atelier") && !text.contains("the program said"), "{text}");
    }

    #[test]
    fn a_factory_that_nobody_approved_starts_nothing() {
        let mut t = test("world-engine");
        let (world, state) = open(&t.temp, &t.desk);
        let mut factory = Factory::open(&t.temp.join("home").join("works").join("paint-app-1"), state, "one", world);
        for _ in 0..3 {
            t.clock.mono_ms += 1_000;
            let facts = factory.hands().facts(factory.state(), &t.clock);
            let tick = factory.tick(facts, &t.clock);
            assert!(tick.health.iter().all(|line| !line.contains("cannot")), "{tick:?}");
        }
        assert!(factory.state().runs.is_empty() && !factory.state().approved);
        assert!(t.temp.join("home").join("works").join("paint-app-1").join("state.json").is_file());
    }

    #[test]
    fn an_answer_is_an_event_for_the_group_and_only_with_the_right_version() {
        let t = test("world-answer");
        let new = NewAsk { kind: AskKind::Decide, title: "Red or blue?".into(), choices: vec!["Red".into(), "Blue".into()], ..NewAsk::default() };
        let need = t.world.ask(new, &Actor::agent("s1", "One"), &t.clock).unwrap();
        let rev = t.world.asks().unwrap()[0].rev;
        let answer = |rev: u64| t.world.op(&Op::Answer { factory: String::new(), need: need.clone(), rev, choice: 1, note: String::new() }, &Actor::human(), t.clock.wall_ms);
        assert!(answer(rev + 1).is_err());
        assert!(lock(&t.desk.events).is_empty());
        assert_eq!(answer(rev).unwrap().0, "Answered.");
        assert_eq!(*lock(&t.desk.events), ["works.answer"]);
        assert!(t.world.asks().unwrap()[0].answer.is_some());
    }

    #[test]
    fn a_list_of_answers_is_checked_line_by_line() {
        let t = test("world-lines");
        let new = |n: usize| NewAsk { kind: AskKind::Decide, key: format!("ask:finished:P-{n}"), title: format!("Step {n}: is this right?"), choices: vec!["Accept".into(), "Not right".into()], ..NewAsk::default() };
        let mut ids: Vec<String> = (0..7).map(|n| t.world.ask(new(n), &Actor::bot(KEEPER), &t.clock).unwrap()).collect();
        let later = ids.pop().unwrap();
        let line = |id: &String, rev: u64, choice: u8, note: &str| LineAnswer { need: id.clone(), rev, choice, note: note.into() };
        let send = |lines: Vec<LineAnswer>| t.world.op(&Op::AnswerLines { factory: String::new(), list: "list:gone".into(), lines }, &Actor::human(), t.clock.wall_ms).map(|(text, _)| text);
        let revs: BTreeMap<String, u64> = t.world.asks().unwrap().into_iter().map(|ask| (ask.id, ask.rev)).collect();
        assert!(send(Vec::new()).is_err() && send(vec![line(&ids[0], revs[&ids[0]], 0, ""); 21]).is_err());
        let mut lines: Vec<LineAnswer> = ids.iter().map(|id| line(id, revs[id], 0, "")).collect();
        lines[1] = line(&ids[1], revs[&ids[1]], 1, "It is not blue.");
        lines[2].rev += 1;
        let text = send(lines.clone()).unwrap();
        assert!(text.starts_with("5 answered. 1 not answered:\n- Step 2: is this right?: the ask changed") && text.ends_with("1 more of this kind is open: you did not see it yet."), "{text}");
        assert_eq!(lock(&t.desk.events).len(), 5, "one for each line");
        let asks = t.world.asks().unwrap();
        let answer = |id: &str| asks.iter().find(|a| a.id == id).unwrap().answer.clone().map(|a| (a.choice, a.text));
        assert_eq!((answer(&ids[0]), answer(&ids[1])), (Some((Some(0), String::new())), Some((Some(1), "It is not blue.".into()))));
        assert!(answer(&ids[2]).is_none() && answer(&later).is_none());
        // Again: each one has its answer, and nothing is written over it.
        let again = send(lines[..2].to_vec()).unwrap_err();
        assert!(again.starts_with("Nothing was answered:") && again.contains("it has an answer already"), "{again}");
    }

    #[test]
    fn a_control_makes_and_deletes_its_one_approved_file() {
        let t = test("world-control");
        let folder = t.temp.join("Paint app");
        let write = |stop: &str| std::fs::write(folder.join(".canvas").join(FILE), format!("name: Paint app\ncontrols:\n  - {{ id: stop, name: Stop, file: {stop}, does: create }}\n  - {{ id: go, name: Go, file: STOP, does: delete }}\n")).unwrap();
        let press = |id: &str| t.world.op(&Op::Control { factory: String::new(), act: ControlAct::Named { id: id.into() } }, &Actor::human(), 1).map(|(text, act)| (text, act.is_none()));
        write("STOP");
        assert!(press("stop").is_err() && !folder.join("STOP").exists(), "nobody approved it");
        let seen = to_approve(&folder).unwrap().2;
        t.world.op(&Op::Approve { factory: String::new(), fingerprint: seen }, &Actor::human(), 1).unwrap();
        for text in ["STOP is made.", "STOP is there already."] {
            assert_eq!(press("stop"), Ok((text.into(), true)));
            assert!(folder.join("STOP").is_file());
        }
        // Text that another program wrote there stays.
        std::fs::write(folder.join("STOP"), "why").unwrap();
        press("stop").unwrap();
        assert_eq!(std::fs::read_to_string(folder.join("STOP")).unwrap(), "why");
        for text in ["STOP is deleted.", "STOP is gone already."] {
            assert_eq!(press("go"), Ok((text.into(), true)));
        }
        assert!(press("other").is_err());
        // Another path is another control.
        write("todos.json");
        assert!(press("stop").unwrap_err().contains("not approved") && !folder.join("todos.json").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_leads_out_of_the_folder_is_refused() {
        let temp = Temp::new("world-link");
        let folder = temp.join("in");
        std::fs::create_dir_all(temp.join("out")).unwrap();
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        std::os::unix::fs::symlink(temp.join("out"), folder.join("link")).unwrap();
        std::os::unix::fs::symlink(temp.join("out").join("new"), folder.join("file")).unwrap();
        assert!(within(&folder, "sub/STOP").is_ok());
        assert!(within(&folder, "link/STOP").is_err() && within(&folder, "file").is_err() && within(&folder, "../out").is_err());
    }

    #[test]
    fn a_delayed_resource_look_cannot_run_its_program_after_stop() {
        let t = test("world-stop-look");
        let folder = t.temp.join("Paint app");
        let mut file = file::parse("name: Paint app\nresources:\n  - { id: screen, name: The screen }\n").file.unwrap();
        let me = std::env::current_exe().unwrap().display().to_string();
        let program = [me.as_str(), "works::small::tests::a_program_that_prints", "--exact", "--ignored"].map(String::from).to_vec();
        file.more.resources.get_mut("screen").unwrap().ready = Some(Program { program, limit_ms: 30_000 });
        let look = || measured(&file, &folder, t.world.dir(), &[], false, None).resources["screen"].ready;
        assert_eq!(look(), Some(true));
        super::super::stop::keep_now(t.world.dir(), &folder, true).unwrap();
        assert_ne!(look(), Some(true), "the queued measurement ran after stop");
    }

    #[test]
    fn a_resource_that_nobody_looked_at_or_that_another_factory_uses_is_not_free() {
        let t = test("world-resource");
        let file = file::parse("name: Paint app\nresources:\n  - { id: screen, name: The screen }\n  - { id: phone, name: The phone }\n").file.unwrap();
        assert_eq!(file.more.resources.len(), 2);
        assert!(t.world.resources(&file, &BTreeMap::new()).values().all(|fact| fact.outside.is_some()));
        let free: BTreeMap<String, ResourceFact> = ["screen", "phone"].map(|id| (id.to_owned(), ResourceFact::default())).into();
        assert_eq!(t.world.resources(&file, &free), free);
        t.world.others(Others { used: [("screen".to_owned(), "Todo bot".to_owned())].into(), unknown: None });
        let now = t.world.resources(&file, &free);
        assert_eq!((now["screen"].outside.as_deref(), now["phone"].outside.as_deref()), (Some("Todo bot"), None));
        t.world.others(Others { used: BTreeMap::new(), unknown: Some("Todo bot".into()) });
        assert!(t.world.resources(&file, &free).values().all(|fact| fact.outside.is_some()));
    }

    #[test]
    fn a_meter_and_a_number_are_read_or_are_unknown() {
        assert_eq!(number("a\n 12.5 \n\n"), Some(12.5));
        assert_eq!((number("NaN"), number(""), number("many")), (None, None, None));
        assert_eq!(sample("{\"used\": 0.5, \"resets_ms\": 0}").map(|s| (s.used, s.resets_ms)), Ok((0.5, None)));
        for bad in ["", "hello", "{\"used\": 7}", "{}"] {
            assert!(sample(bad).is_err(), "{bad}");
        }
        assert!(same_program("Blender", "blender.exe") && !same_program("blend", "blender"));
    }
}
