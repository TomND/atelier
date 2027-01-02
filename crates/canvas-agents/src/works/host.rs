//! All factories of one service: which are connected, who may do what, and
//! one tick for each. One thread owns the [`Host`]; the service gives it
//! what people, sessions and events say.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use canvas_model::rights::{self, Right};
use canvas_model::todos::{self, Actor};
use canvas_model::works::keeper::Clock;
use canvas_model::works::keeper::queue::{self, WorkItem};
use canvas_model::works::keeper::spec::{EngineFile, May};
use canvas_model::works::keeper::trust::Approval;
use canvas_model::works::keeper::watched;
use canvas_model::works::keeper::asks::{Asks, is_open};
use canvas_model::works::keeper::standing::StandingAction;
use canvas_model::works::keeper::state::{Act, Engine as Course, Facts, KeeperState, PersonAct, RunFact, RunRec, Stop};
use canvas_model::works::ops::QUEUE_MANY;
use canvas_model::works::{Ask, ControlAct, Finding, NewAsk, Op, QueueAct, RunState, TellKind, WatchedStatus, key};
use serde_json::{Value, json};

use super::engine::{Factory, Tick};
use super::lock::{Engine, Held, Owner};
use super::keepalive;
use super::outward::StatusFile;
use super::person::without_factory;
use super::world::{FileApproval, approval_of, Others, Outside, Stamp, Store, World, to_approve};
use super::{Registration, connected, dir, now_ms, root, set_connected, spawn};

/// Requests whose answers are kept.
const MAX_ANSWERS: usize = 500;
/// A factory that could not be opened is tried again after this time.
const AGAIN_MS: u64 = 60_000;
/// It is no fault, so Health does not list it.
const STARTS: &str = "It starts.";

/// Where an operation comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Via {
    Window,
    /// A command without a session. Nobody can say who gave it: a worker can
    /// delete the variable that names its session.
    Terminal,
    /// A session, or a run of a factory.
    Agent(String),
    /// A connection over TCP with the common token: nobody can say which
    /// program it is.
    Network,
}

/// What a connection without a name is told.
pub const WHERE: &str = "This connection does not say which program it is, so it cannot give power or decide for you. Do it in a window on the computer where Atelier runs, or on a device that you paired (`atelier remote pair`). Nothing was changed.";

/// Where a person does what a command cannot.
const ONLY_WINDOW: &str = "decide this in a window of Atelier or from a named session";

/// Whether `op` may come from there: what gives power, and what a person
/// decides, only from a window. Less work is always allowed.
pub fn allowed(op: &Op, via: &Via) -> Result<(), String> {
    if matches!(op, Op::Feedback { .. } | Op::FeedbackRead { .. }) && !matches!(via, Via::Window) {
        return Err("Only the owner's window can read or post feedback here.".into());
    }
    if matches!(op, Op::FeedbackAnswer { .. }) && !matches!(via, Via::Agent(_)) {
        return Err("Only the factory lead can answer feedback.".into());
    }
    if matches!(op, Op::Tell { kind: TellKind::Chat, .. }) && !matches!(via, Via::Window) {
        return Err("Only the owner's window can send a chat turn.".into());
    }
    match (rights::factory(op), via) {
        (Right::Person, Via::Agent(id)) if !id.trim().is_empty() => Ok(()),
        (Right::Person, Via::Window) | (Right::Reduce | Right::Proposal, _) => Ok(()),
        (Right::Refused, _) => Err("this version does not know that operation".into()),
        (_, Via::Network) => Err(WHERE.into()),
        _ if matches!(op, Op::Control { act: ControlAct::Resume, .. }) => Err(format!("{ONLY_WINDOW}. The approved file can also let your account in a chat do it (`may: [resume]`)")),
        _ => Err(ONLY_WINDOW.into()),
    }
}

/// What the host needs of the service.
pub trait Service: Send + Sync {
    /// The todos and events of a factory.
    fn outside(&self, reg: &Registration) -> Arc<dyn Outside>;
    /// The folder and the name of a group of the open canvas.
    fn group(&self, canvas: &str, group: &str) -> Option<(PathBuf, String)>;
    /// The group of the open canvas that has this key.
    fn registration(&self, _canvas: &str, _key: &str) -> Option<Registration> {
        None
    }
    /// The list of factories changed.
    fn connected(&self);
    fn log(&self, line: &str);
}

/// What a request gets back.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Reply {
    pub ok: bool,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl From<Result<String, String>> for Reply {
    fn from(result: Result<String, String>) -> Reply {
        let (ok, message) = result.map_or_else(|why| (false, why), |text| (true, text));
        Reply { ok, message, data: None }
    }
}

fn no(why: impl Into<String>) -> Reply {
    Reply { ok: false, message: why.into(), data: None }
}

struct Open {
    factory: Factory<World>,
    status: StatusFile,
    tick: Tick,
    /// Why the facts of the last tick could not be read.
    unread: String,
    cleanup: super::retention::Schedule,
    /// For the large looks at finished runs.
    looks: super::retention::Schedule,
    /// What is wrong with its helper programs, for the next decision.
    helpers: BTreeMap<String, String>,
    /// A person resumed it: helpers that reached their limit start again.
    resumed: bool,
    /// The right to run it, until the last use of the rest.
    _lock: Engine,
}

/// A factory that another program runs: its status file is read, and nothing
/// starts here.
struct Watching {
    world: World,
    file: Option<Arc<EngineFile>>,
    /// The last good status, and the stamp of the file that was read last.
    last: Option<Arc<WatchedStatus>>,
    stamp: Option<Stamp>,
    /// Why the file of now is not a good status.
    problem: Option<String>,
}

enum One {
    Runs(Box<Open>),
    Watches(Box<Watching>),
    /// Why it does not run, and when it was tried.
    Held { why: String, at_ms: u64 },
}

pub struct Host {
    home: PathBuf,
    /// The stable copy of `atelier`.
    exe: PathBuf,
    instance: String,
    service: Arc<dyn Service>,
    factories: BTreeMap<String, (Registration, One)>,
    /// The last known use of resources of each factory: id → until (0: until its run ends).
    uses: BTreeMap<String, BTreeMap<String, u64>>,
    /// Why the list cannot be read: then nothing runs.
    unlisted: Option<(String, u64)>,
    answers: Store<Vec<(String, Reply)>>,
    /// What is wrong with the entry that starts Atelier again (empty: nothing).
    pub watch: String,
    /// A factory works, so the service stays.
    pub busy: Arc<AtomicBool>,
    started: Instant,
}

impl Host {
    pub fn new(home: &Path, exe: &Path, instance: &str, service: Arc<dyn Service>) -> Host {
        let (answers, _) = Store::open(root(home).join("answers.json"));
        let mut host = Host { home: home.to_owned(), exe: exe.to_owned(), instance: instance.to_owned(), service, factories: BTreeMap::new(), uses: BTreeMap::new(), unlisted: None, answers, watch: String::new(), busy: Arc::default(), started: Instant::now() };
        host.list();
        host
    }

    fn clock(&self) -> Clock {
        // Not from 0: 0 is "never" for a duration.
        Clock { wall_ms: now_ms(), mono_ms: 1_000 + canvas_common::clock::mono_ms(self.started), offset_min: canvas_sys::host::local_offset_minutes() }
    }

    fn list(&mut self) {
        match connected(&self.home) {
            Ok(all) => {
                self.unlisted = None;
                for reg in all {
                    self.factories.entry(reg.key.clone()).or_insert_with(|| (reg, One::Held { why: STARTS.into(), at_ms: 0 }));
                }
            }
            Err(e) => {
                let why = format!("The list of factories cannot be read, and none runs: {e}");
                self.service.log(&why);
                self.unlisted = Some((why, now_ms()));
            }
        }
        self.mark();
    }

    /// Whether [`Host::tick`] has something to do.
    pub fn any(&self) -> bool {
        !self.factories.is_empty() || self.unlisted.is_some()
    }

    fn mark(&self) {
        let works = |one: &One| match one {
            One::Runs(open) => {
                let state = open.factory.state();
                !state.emergency && !matches!(state.engine, Course::Stopped { .. } | Course::HandedOver { .. }) || state.runs.values().any(RunRec::active)
            }
            One::Watches(_) => false,
            One::Held { .. } => true,
        };
        self.busy.store(self.unlisted.is_some() || self.factories.values().any(|(_, one)| works(one)), Ordering::Relaxed);
    }

    /// The world of a factory without its engine and without its lock: only
    /// for one that another program runs.
    fn watch(&self, reg: &Registration) -> Box<Watching> {
        let world = World::open(&self.home, reg, &self.exe, self.service.outside(reg)).0;
        Box::new(Watching { world, file: None, last: None, stamp: None, problem: None })
    }

    /// Whether a person approved that another program runs it.
    fn is_watched(&self, reg: &Registration) -> Result<bool, String> {
        approval(&self.home, &reg.key).map(|approval| approval.is_some_and(|approval| approval.file.base.status.is_some()))
    }

    fn start(&self, reg: &Registration) -> Result<One, String> {
        if self.is_watched(reg)? { Ok(One::Watches(self.watch(reg))) } else { self.open(reg).map(One::Runs) }
    }

    fn open(&self, reg: &Registration) -> Result<Box<Open>, String> {
        let owner = Owner::new(&reg.key, &self.instance);
        let lock = Engine::take(&self.home, Path::new(&reg.folder), &owner).map_err(|held| match held {
            Held::Busy(by) => format!("Another engine runs this factory: {} on {}.", by.instance, by.machine),
            Held::OtherMachine(by) => format!("The computer {} ran this factory last. Disconnect it there first.", by.machine),
            Held::Io(why) => format!("Nobody can say whether another engine runs this factory: {why}"),
        })?;
        let (world, state) = World::open(&self.home, reg, &self.exe, self.service.outside(reg));
        let dir = dir(&self.home, &reg.key);
        Ok(Box::new(Open { factory: Factory::open(&dir, state, &lock.owner.id, world), status: StatusFile::new(&dir), tick: Tick::default(), unread: String::new(), cleanup: Default::default(), looks: Default::default(), helpers: BTreeMap::new(), resumed: false, _lock: lock }))
    }

    pub fn tick(&mut self) {
        if self.unlisted.as_ref().is_some_and(|(_, at)| now_ms().abs_diff(*at) >= AGAIN_MS) {
            self.list();
        }
        let keys: Vec<String> = self.factories.keys().cloned().collect();
        for key in keys {
            self.tick_one(&key);
        }
        self.mark();
    }

    /// A panic in one factory ends that one for a minute, and no other.
    fn tick_one(&mut self, key: &str) {
        let clock = self.clock();
        let Some((reg, mut one)) = self.factories.remove(key) else { return };
        // A person approved that another program runs it now, or none any more.
        let other = match &one {
            One::Runs(open) => matches!(open.factory.hands().watches(), Ok(Some(_))) && !open.factory.state().runs.values().any(RunRec::active) && matches!(keepalive::stop_all(&dir(&self.home, key)), Ok(true)),
            One::Watches(watching) => matches!(watching.world.watches(), Ok(None)),
            One::Held { .. } => false,
        };
        if other {
            // The lock goes back before the next one is taken.
            one = One::Held { why: String::new(), at_ms: 0 };
        }
        if let One::Held { at_ms, .. } = &one {
            if clock.wall_ms.abs_diff(*at_ms) < AGAIN_MS {
                self.factories.insert(key.to_owned(), (reg, one));
                return;
            }
            one = match catch_unwind(AssertUnwindSafe(|| self.start(&reg))) {
                Ok(Ok(one)) => one,
                Ok(Err(why)) => One::Held { why, at_ms: clock.wall_ms },
                Err(_) => One::Held { why: "It could not be opened: an error in Atelier.".into(), at_ms: clock.wall_ms },
            };
            if let One::Held { why, .. } = &one {
                self.service.log(&format!("factory {key}: {why}"));
            }
        }
        if let One::Runs(mut open) = one {
            open.factory.hands().others(self.others(clock.wall_ms));
            let ran = catch_unwind(AssertUnwindSafe(|| {
                step(&self.home, &self.exe, &reg, &mut open, &clock);
                open
            }));
            one = match ran {
                Ok(open) if open.tick.lost => One::Held { why: "Another engine runs this factory now.".into(), at_ms: clock.wall_ms },
                Ok(open) => One::Runs(open),
                // It opens again from what is on the disk.
                Err(_) => One::Held { why: "It ended with an error in Atelier. It starts again in a minute.".into(), at_ms: clock.wall_ms },
            };
            if let One::Held { why, .. } = &one {
                self.service.log(&format!("factory {key}: {why}"));
            }
        }
        if let One::Watches(mut watching) = one {
            let looked = catch_unwind(AssertUnwindSafe(|| {
                watching.look();
                watching
            }));
            one = looked.map_or_else(|_| One::Held { why: "It ended with an error in Atelier. It starts again in a minute.".into(), at_ms: clock.wall_ms }, One::Watches);
        }
        match &one {
            One::Runs(open) => drop(self.uses.insert(key.to_owned(), uses(open.factory.state()))),
            One::Watches(_) => drop(self.uses.insert(key.to_owned(), BTreeMap::new())),
            // It keeps what it had: its runs can still live.
            One::Held { .. } => {}
        }
        self.factories.insert(key.to_owned(), (reg, one));
    }

    /// What the factories use that are in the list now (the one that asks is not).
    fn others(&self, now_ms: u64) -> Others {
        let mut others = Others::default();
        for (key, (reg, _)) in &self.factories {
            match self.uses.get(key) {
                Some(uses) => others.used.extend(uses.iter().filter(|(_, until)| **until == 0 || **until > now_ms).map(|(id, _)| (id.clone(), format!("the factory {}", reg.name)))),
                // It did not run in this service yet.
                None if spawn::may_live(&dir(&self.home, key)) => others.unknown = Some(format!("the factory {}, perhaps", reg.name)),
                None => {}
            }
        }
        others
    }

    /// An event on the bus, for the loops of its group.
    pub fn event(&mut self, canvas: &str, group: &str, kind: &str) {
        for (reg, one) in self.factories.values_mut() {
            if let One::Runs(open) = one
                && reg.canvas == canvas
                && reg.group == group
            {
                open.factory.event(kind);
            }
        }
    }

    /// Keep an attributed CLI outcome beside the turn that requested it.
    pub(crate) fn receipt(&self, factory: &str, turn: &str, text: String) {
        if let Err(why) = self.world(factory).and_then(|world| world.receipt(turn, text)) {
            self.service.log(&format!("Factory chat receipt: {why}"));
        }
    }

    /// An operation, once for each request id.
    pub fn op(&mut self, request: &str, op: &Op, via: &Via, by: &Actor, canvas: &str) -> Reply {
        self.op_with_context(request, op, via, by, canvas, "")
    }

    pub(crate) fn op_with_context(&mut self, request: &str, op: &Op, via: &Via, by: &Actor, canvas: &str, looking_at: &str) -> Reply {
        if request.is_empty() {
            return no("the request has no id");
        }
        // A saved reply belongs to an authorized retry. Refusals do not
        // consume the person's request id or displace a previous answer.
        if let Err(why) = allowed(op, via) {
            return no(why);
        }
        // A private read neither consumes a request ID nor enters answers.json.
        if let Op::FeedbackRead { factory, id, rev } = op {
            if self.factories.get(factory).is_none_or(|(reg, _)| reg.canvas != canvas) { return no("Choose a factory on this canvas."); }
            return super::feedback::show(&self.home, factory, id).and_then(|thread| {
                if thread.rev != *rev { return Err("Feedback changed. Open the latest thread.".into()); }
                let text = serde_json::to_string(&thread).map_err(|e| e.to_string())?;
                if text.len() > 512 * 1024 { return Err(format!("Read the full history with atelier factory feedback show {id}")); }
                Ok(text)
            }).into();
        }
        // The engine accepts an owner decision, not arbitrary worker output.
        // Attribute it here, after checking the caller and before looking up a retry.
        let delegate;
        let by = if let Via::Agent(id) = via {
            if !by.is_agent() || by.session.as_ref() != Some(id) || id.trim().is_empty() {
                return no("the session does not match this operation");
            }
            delegate = by.owner_decision();
            &delegate
        } else { by };
        match self.answers.get() {
            Ok(known) => {
                if let Some((_, reply)) = known.iter().find(|(id, _)| id == request) {
                    return reply.clone();
                }
            }
            Err(why) => self.service.log(&format!("the answers to requests: {why}")),
        }
        let reply = Reply::from(self.done(request, op, via, by, canvas, looking_at));
        let kept = self.answers.change(None, |known| {
            known.push((request.to_owned(), reply.clone()));
            let over = known.len().saturating_sub(MAX_ANSWERS);
            known.drain(..over);
        });
        if let Err(why) = kept {
            self.service.log(&why);
        }
        reply
    }

    fn done(&mut self, request: &str, op: &Op, via: &Via, by: &Actor, canvas: &str, looking_at: &str) -> Result<String, String> {
        match op {
            Op::Connect { group, fingerprint } => return self.connect(canvas, group, fingerprint, by),
            Op::Disconnect { factory } => return self.disconnect(factory),
            Op::TakeOver { factory, handover } => return self.take_over(factory, handover),
            // Before everything that can fail.
            Op::Control { factory, act: ControlAct::StopNow } => return self.stop_now(request, factory, by),
            _ => {}
        }
        let key = factory_of(op).unwrap_or_default().to_owned();
        if matches!(op, Op::Feedback { .. } | Op::FeedbackAnswer { .. }) {
            if self.factories.get(&key).is_none_or(|(reg, _)| reg.canvas != canvas) {
                return Err("Choose a factory on this canvas.".into());
            }
            self.world(&key)?;
            let post = match op {
                Op::Feedback { post, .. } => super::feedback::owner(&key, *post.clone()),
                Op::FeedbackAnswer { id, rev, acted, text, .. } => {
                    let Via::Agent(session) = via else { return Err(ONLY_WINDOW.into()) };
                    let views = self.views();
                    let view = views.iter().find(|v| v.reg.key == key).ok_or("Factory unavailable.")?;
                    if !super::feedback::is_lead(view, session) { return Err("Only this factory's lead can reply.".into()); }
                    super::feedback::Post::Lead { id: id.clone(), rev: *rev, acted: *acted, text: text.clone() }
                }
                _ => unreachable!(),
            };
            let id = super::feedback::write(&self.home, &key, post, now_ms())?;
            return Ok(format!("Feedback saved: {id}"));
        }
        if let Op::Tell { kind: TellKind::Chat, text, .. } = op {
            if self.factories.get(&key).is_none_or(|(reg, _)| reg.canvas != canvas) {
                return Err("Choose a factory on this canvas.".into());
            }
            let open = self.runs(&key)?;
            let state = open.factory.state();
            if state.emergency || matches!(state.engine, Course::Stopped { .. } | Course::HandedOver { .. }) || open.factory.hands().stop() != Stop::No {
                return Err("The factory is stopped.".into());
            }
            open.factory.hands().chat(request, text, by, looking_at)?;
            self.tick_one(&key);
            return Ok(String::new());
        }
        if let Op::Tell { kind, text, .. } = op {
            let from = if matches!(via, Via::Window | Via::Agent(_)) { todos::Via::Window } else { todos::Via::Command { as_me: false } };
            let session = match via { Via::Agent(id) => Some((id.as_str(),request)), _ => None };
            return self.world(&key)?.tell_from(text, *kind, by, from, now_ms(), session);
        }
        // A group without a factory has questions and rounds too. One that is
        // connected and does not run has another owner of them.
        if !self.factories.contains_key(&key)
            && self.unlisted.is_none()
            && let Some(reg) = self.service.registration(canvas, &key)
        {
            return without_factory(&self.home, &reg, &*self.service.outside(&reg), op, by, now_ms());
        }
        match self.factories.get(&key) {
            Some((_, One::Watches(_))) if matches!(op, Op::Queue { .. } | Op::QueueMany { .. } | Op::Loop { .. } | Op::Offer { .. } | Op::Control { .. }) && !matches!(op, Op::Control { act: ControlAct::Named { .. }, .. }) => {
                return Err("another program runs this factory: use the controls that its file names".into());
            }
            Some((reg, One::Runs(open))) if matches!(op, Op::Approve { .. }) && open.factory.state().runs.values().any(RunRec::active) && to_approve(Path::new(&reg.folder))?.0.base.status.is_some() => {
                return Err("workers still run, and with this file another program runs the factory: wait for their end, or stop them".into());
            }
            _ => {}
        }
        if let Op::QueueMany { todos, act, .. } = op {
            return self.queue_many(request, &key, todos, act, by);
        }
        if let Op::Control { act: act @ ControlAct::CloseAlert { run }, .. } = op {
            let fold = format!("stray:{run}");
            if !self.runs(&key)?.factory.state().alerts.get(&fold).is_some_and(|a| a.on) {
                return Err(format!("No open recovery alert for {run}."));
            }
            self.give(request, &key, by, Act::Control(act.clone()), String::new())?;
            if self.runs(&key)?.factory.state().alerts.contains_key(&fold) { return Err("Alert is still open.".into()); }
            return Ok(format!("Closed the recovery alert for {run}."));
        }
        if let Op::Control { act: act @ (ControlAct::ClaimNow { .. } | ControlAct::Release { .. }), .. } = op {
            let ids = match act {
                ControlAct::ClaimNow { resources } => resources.as_slice(),
                ControlAct::Release { resource } => std::slice::from_ref(resource),
                _ => unreachable!(),
            };
            let open = self.runs(&key)?;
            let facts = open.factory.facts().ok_or("Resource state unavailable. Check factory status.")?;
            if ids.is_empty() || ids.len() > 128 { return Err("Name 1 to 128 resources.".into()); }
            for id in ids {
                if !facts.file.more.resources.contains_key(id) { return Err(format!("Unknown resource {id}. Nothing changed. Check factory status --format json.")); }
            }
            self.give(request, &key, by, Act::Control(act.clone()), String::new())?;
            let state = self.runs(&key)?.factory.state();
            let claim = matches!(act, ControlAct::ClaimNow { .. });
            let expected = claim.then_some(u64::MAX);
            if ids.iter().any(|id| state.resources.get(id).and_then(|r| r.owner_until_ms) != expected) {
                return Err("Resource change not confirmed. Check factory status.".into());
            }
            if !claim { return Ok(format!("Released {}. Normal start checks apply.", ids[0])); }
            let stopping: Vec<_> = state.runs.iter().filter(|(_, r)| r.active() && r.uses.iter().any(|id| ids.contains(id))).map(|(id, _)| id.clone()).collect();
            let users = if stopping.is_empty() { "No matching runs remain.".into() } else { format!("Stopping {}. Check factory status --format json for exit.", stopping.join(", ")) };
            return Ok(format!("Claimed {} until release. {users}", ids.join(", ")));
        }
        let (message, act) = self.world(&key)?.op(op, by, now_ms())?;
        let Some(act) = act else { return Ok(message) };
        if matches!(act, Act::Nothing) {
            return Ok(message);
        }
        self.give(request, &key, by, act, message)
    }

    /// Gives the core what a person does, and looks whether it is kept.
    fn give(&mut self, request: &str, key: &str, by: &Actor, act: Act, message: String) -> Result<String, String> {
        let resumes = matches!(act, Act::Control(ControlAct::Resume));
        self.runs(key)?.factory.act(PersonAct { id: request.to_owned(), by: by.clone(), act });
        self.runs(key)?.resumed |= resumes;
        self.tick_one(key);
        self.mark();
        let open = self.runs(key)?;
        if open.factory.state().acts.iter().any(|id| id == request) {
            return Ok(if message.is_empty() { words(open.factory.state(), &open.tick).1 } else { message });
        }
        // It stays in the queue of the engine; a restart would lose it.
        Err(format!("this is not done yet. It is tried again, but a restart of Atelier would lose it. {}", open.tick.health.join(" ")).trim().to_owned())
    }

    /// One act for many todos: what is allowed is kept in one write, or
    /// nothing is. The others are named, with the reason.
    fn queue_many(&mut self, request: &str, key: &str, todos: &[String], act: &QueueAct, by: &Actor) -> Result<String, String> {
        if todos.len() > QUEUE_MANY {
            return Err(format!("these are {} todos, and one request takes at most {QUEUE_MANY}. Nothing was changed.", todos.len()));
        }
        let (now, state) = (now_ms(), self.runs(key)?.factory.state());
        let mut refused: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        let mut items = Vec::new();
        for id in todos.iter().collect::<BTreeSet<_>>() {
            let may = state.items.get(id).ok_or_else(|| "not in the queue".to_owned()).and_then(|rec| queue::act(&mut rec.clone(), act, by, now));
            match may {
                Ok(()) => items.push(id.clone()),
                Err(why) => refused.entry(why).or_default().push(id),
            }
        }
        let no: Vec<String> = refused.iter().map(|(why, ids)| format!("Refused for {}, because {why}: {}.", ids.len(), ids.join(", "))).collect();
        if items.is_empty() {
            return Err(format!("Nothing was changed. {}", no.join(" ")).trim().to_owned());
        }
        let done = format!("Done for {} {}. {}", items.len(), if items.len() == 1 { "todo" } else { "todos" }, no.join(" "));
        self.give(request, key, by, Act::QueueMany { items, act: act.clone() }, done.trim().to_owned())
    }

    /// Ends the runs of a factory and starts none, also when its todos, its
    /// file or its disk cannot be used. `Err` names what is not stopped.
    fn stop_now(&mut self, request: &str, key: &str, by: &Actor) -> Result<String, String> {
        let clock = self.clock();
        let said = match self.factories.get_mut(key) {
            Some((_, One::Runs(open))) => {
                let said = and_helpers(open.factory.stop_now(by, &clock), &dir(&self.home, key));
                open.factory.act(PersonAct { id: request.to_owned(), by: by.clone(), act: Act::Control(ControlAct::StopNow) });
                said
            }
            Some((_, One::Watches(_))) => return Err("another program runs this factory: use the controls that its file names".into()),
            Some((reg, One::Held { .. })) => match Engine::take(&self.home, Path::new(&reg.folder), &Owner::new(key, &self.instance)) {
                Err(Held::Busy(_) | Held::OtherMachine(_)) => return Err("another engine runs this factory: stop it there".into()),
                _ => {
                    let kept = super::stop::keep_now(&dir(&self.home, key), Path::new(&reg.folder), true);
                    let report = super::stop::end_runs(&self.home, key);
                    let wrong: Vec<String> = report.failed.into_iter().chain(keepalive::end_all(&dir(&self.home, key), HELPERS_END).err()).chain(kept.err().map(|why| format!("No disk keeps the stop: {why}"))).collect();
                    if wrong.is_empty() { Ok(format!("Stopped. {} runs were ended.", report.stopped)) } else { Err(format!("Not all is stopped. {}", wrong.join(" "))) }
                }
            },
            None => return Err(self.world(key).err().unwrap_or_default()),
        };
        self.tick_one(key);
        self.mark();
        said
    }

    /// Takes a factory over from another engine: it overwrites its tries and
    /// holds, so only a person does it.
    fn take_over(&mut self, key: &str, given: &Value) -> Result<String, String> {
        let clock = self.clock();
        let open = self.runs(key)?;
        if !open.unread.is_empty() {
            return Err(open.unread.clone());
        }
        let given = serde_json::from_value(given.clone()).map_err(|e| format!("the handover is not readable: {e}"))?;
        let said = open.factory.take_over(given, &clock);
        self.mark();
        Ok([vec!["The factory is taken over and paused. Look at it, then resume it.".to_owned()], said?].concat().join("\n"))
    }

    fn world(&self, key: &str) -> Result<&World, String> {
        match self.factories.get(key) {
            Some((_, One::Runs(open))) => Ok(open.factory.hands()),
            Some((_, One::Watches(watching))) => Ok(&watching.world),
            Some((_, One::Held { why, .. })) => Err(format!("the factory does not run: {why}")),
            None => Err(match &self.unlisted {
                Some((why, _)) => why.clone(),
                None => "there is no such factory".into(),
            }),
        }
    }

    fn runs(&mut self, key: &str) -> Result<&mut Open, String> {
        match self.factories.get_mut(key) {
            Some((_, One::Runs(open))) => Ok(open),
            Some((_, One::Watches(_))) => Err("another program runs this factory".into()),
            Some((_, One::Held { why, .. })) => Err(format!("the factory does not run: {why}")),
            None => Err(match &self.unlisted {
                Some((why, _)) => why.clone(),
                None => "there is no such factory".into(),
            }),
        }
    }

    /// Connects a group's file, as the person saw it.
    fn connect(&mut self, canvas: &str, group: &str, seen: &str, by: &Actor) -> Result<String, String> {
        if let Some((why, _)) = &self.unlisted {
            return Err(why.clone());
        }
        let key = key(canvas, group);
        if self.factories.contains_key(&key) {
            return Err("it is connected already".into());
        }
        let (folder, name) = self.service.group(canvas, group).ok_or("the group has no folder")?;
        // Before anything is written.
        let (file, _, now) = to_approve(&folder)?;
        if now != seen {
            return Err("the file or a program that it names changed after you saw it: look at it again".into());
        }
        let reg = Registration { key: key.clone(), folder: folder.display().to_string(), canvas: canvas.into(), group: group.into(), name, connected_ms: now_ms() };
        let one = if file.base.status.is_some() { One::Watches(self.watch(&reg)) } else { One::Runs(self.open(&reg)?) };
        let world = match &one {
            One::Runs(open) => open.factory.hands(),
            One::Watches(watching) => &watching.world,
            One::Held { why, .. } => return Err(why.clone()),
        };
        let approve = Op::Approve { factory: key.clone(), fingerprint: seen.to_owned() };
        let (message, _) = world.op(&approve, by, now_ms())?;
        let all: Vec<Registration> = self.factories.values().map(|(reg, _)| reg.clone()).chain([reg.clone()]).collect();
        set_connected(&self.home, &all).map_err(|e| format!("the list of factories cannot be written: {e}"))?;
        self.factories.insert(key, (reg, one));
        self.mark();
        self.service.connected();
        Ok(format!("Connected. {message}"))
    }

    /// Its files stay, so that it can be connected again. Nothing is ended.
    fn disconnect(&mut self, key: &str) -> Result<String, String> {
        let mut told = "Disconnected.";
        match self.factories.get(key) {
            Some((_, One::Watches(_))) => {}
            Some((reg, One::Held { .. })) => match Engine::take(&self.home, Path::new(&reg.folder), &Owner::new(key, &self.instance)) {
                // The other engine keeps the factory and its workers.
                Err(Held::Busy(_) | Held::OtherMachine(_)) => told = "Disconnected here. The other engine goes on.",
                // Nobody else has it, so what lives is of this one.
                Ok(_) | Err(Held::Io(_)) if spawn::may_live(&dir(&self.home, key)) => return Err("workers of this factory can still run, and nobody can ask its engine: use the emergency stop first".into()),
                Ok(_) | Err(Held::Io(_)) => keepalive::end_all(&dir(&self.home, key), HELPERS_END)?,
            },
            _ => {
                if self.runs(key)?.factory.state().runs.values().any(RunRec::active) {
                    return Err("workers still run: stop the factory first".into());
                }
                // Before the lock goes back.
                keepalive::end_all(&dir(&self.home, key), HELPERS_END)?;
            }
        }
        let all: Vec<Registration> = self.factories.iter().filter(|(k, _)| *k != key).map(|(_, (reg, _))| reg.clone()).collect();
        set_connected(&self.home, &all).map_err(|e| format!("the list of factories cannot be written: {e}"))?;
        self.factories.remove(key);
        self.uses.remove(key);
        self.mark();
        self.service.connected();
        Ok(told.into())
    }

    /// Use the same last good file as the page. Keep the registered group name as an alias.
    fn factory_name(&self, reg: &Registration, one: &One) -> String {
        let name = match one {
            One::Runs(open) => open.factory.facts().map(|f| f.file.base.name.clone()),
            One::Watches(watching) => watching.file.as_ref().map(|f| f.base.name.clone()),
            One::Held { .. } => None,
        };
        name.filter(|n| !n.trim().is_empty()).or_else(|| super::named_file(&self.home, reg).ok().map(|file| file.base.name)).unwrap_or_else(|| reg.name.clone())
    }

    /// The factory that a request names by key or name, or that of its group.
    pub(crate) fn named(&self, data: &Value, canvas: &str, group: &str) -> Result<String, String> {
        let wanted = data["factory"].as_str().unwrap_or_default().trim();
        if self.factories.contains_key(wanted) {
            return Ok(wanted.to_owned());
        }
        let hand = data["handover"]["factory"].as_str().unwrap_or_default().trim();
        let fits = |reg: &Registration, one: &One| {
            if !wanted.is_empty() {
                reg.name.eq_ignore_ascii_case(wanted) || self.factory_name(reg, one).eq_ignore_ascii_case(wanted)
            } else if !hand.is_empty() {
                reg.canvas == canvas && self.factory_name(reg, one).eq_ignore_ascii_case(hand)
            } else {
                group.is_empty() || reg.canvas == canvas && reg.group == group
            }
        };
        let found: Vec<&String> = self.factories.iter().filter(|(_, (reg, one))| fits(reg, one)).map(|(key, _)| key).collect();
        match found[..] {
            [one] => Ok(one.clone()),
            [] => Err("no matching factory: run `atelier factory status` and use --factory KEY".into()),
            _ => Err(format!("choose one with --factory KEY: {}", found.iter().map(|key| key.as_str()).collect::<Vec<_>>().join(", "))),
        }
    }

    /// A command or a session (`works.<verb>`). `group`: of the session.
    pub fn request(&mut self, verb: &str, data: &Value, via: &Via, by: &Actor, canvas: &str, group: &str) -> Reply {
        let right = rights::command("works", verb);
        let text = |field: &str| data[field].as_str().unwrap_or_default().trim().to_owned();
        let chat = !text("account").is_empty() || !text("source").is_empty();
        if chat && !matches!(verb, "pause" | "resume") {
            return no("an account of a chat can only pause and resume; its requests come with `atelier intake add`");
        }
        match right {
            Right::Command if verb == "inspect" => {
                let Some((folder, _)) = self.service.group(canvas, &text("group")) else { return no("the group has no folder") };
                return match to_approve(&folder) {
                    Ok((_, hashes, fingerprint)) => Reply { ok: true, message: format!("{fingerprint}\n{hashes:#?}"), data: Some(json!({"fingerprint": fingerprint, "files": hashes})) },
                    Err(why) => no(why),
                };
            }
            Right::Command => return self.status(data, verb == "metrics"),
            Right::Export if matches!(via, Via::Network) => return no(WHERE),
            Right::Person if !matches!(via, Via::Agent(_) | Via::Window) => return no(ONLY_WINDOW),
            Right::Person | Right::Export | Right::Proposal | Right::Reduce | Right::ChatControl => {}
            _ => return no(format!("this version does not know works.{verb}")),
        }
        if verb == "connect" {
            let op = Op::Connect { group: text("group"), fingerprint: text("fingerprint") };
            return self.op(&text("request"), &op, via, by, canvas);
        }
        let key = match self.named(data, canvas, group) {
            Ok(key) => key,
            Err(why) => return no(why),
        };
        if right == Right::Export {
            return self.hand(&key, data);
        }
        if chat {
            let may = match verb {
                "pause" => (May::Pause, ControlAct::Pause),
                "resume" => (May::Resume, ControlAct::Resume),
                _ => return no("an account of a chat can only pause and resume; its requests come with `atelier intake add`"),
            };
            return match self.owner_of_chat(&key, may.0, &text("source"), &text("account"), via) {
                Ok(owner) => self.op(&text("request"), &Op::Control { factory: key, act: may.1 }, &Via::Window, &owner, canvas),
                Err(why) => no(why),
            };
        }
        let control = |act| Op::Control { factory: key.clone(), act };
        if matches!(verb, "view-set" | "view-undo") {
            if !matches!(via, Via::Agent(id) if !id.is_empty() && by.is_agent() && by.session.as_ref() == Some(id)) {
                return no("Changing views needs a named factory agent.");
            }
            let Some((reg, One::Runs(open))) = self.factories.get(&key).filter(|(r,_)| r.canvas == canvas && r.group == group) else { return no("Select the factory of this group.") };
            let Some(facts) = open.factory.facts() else { return no("Factory file unavailable.") };
            let views = text("views");
            return super::views::change(Path::new(&reg.folder), &dir(&self.home, &key), &facts.file.base.page, (verb == "view-set").then_some(views.as_str())).into();
        }
        if verb == "feedback" {
            if !matches!(via, Via::Agent(id) if !id.is_empty() && by.is_agent() && by.session.as_ref() == Some(id)) {
                return no("Feedback needs a named agent session.");
            }
            let Some((reg,_)) = self.factories.get(&key).filter(|(r,_)|r.canvas == canvas && (group.is_empty() || group == r.group)) else { return no("Choose a factory in this group.") };
            if data.get("post").is_none() {
                return match super::feedback::read(&self.home,&key) {
                    Ok(threads) => Reply { ok:true, message:serde_json::to_string(&threads).unwrap_or_default(), data:Some(json!(threads)) },
                    Err(why) => no(why),
                };
            }
            return super::feedback::command(&self.home,&key,&reg.group,by.session.as_deref().unwrap_or_default(),data["post"].clone(),now_ms()).into();
        }
        let op = match verb {
            "approve" => Op::Approve { factory: key.clone(), fingerprint: text("fingerprint") },
            "import" => Op::TakeOver { factory: key.clone(), handover: data["handover"].clone() },
            "end-emergency" => control(ControlAct::EndEmergency),
            "pin" | "unpin" => Op::PinTile { factory: key.clone(), tile: text("tile"), on: verb == "pin" },
            "loop-up" | "loop-down" | "loop-keep" => {
                use canvas_model::works::LoopAct;
                let act = match verb { "loop-up" => LoopAct::Up, "loop-down" => LoopAct::Down, _ => LoopAct::Keep };
                Op::Loop { factory: key.clone(), id: text("id"), act }
            }
            "decide" => {
                let mut value = data["decision"].clone();
                if !value.is_object() { return no("expected a Factory page operation"); }
                value["factory"] = key.clone().into();
                match serde_json::from_value::<Op>(value) {
                    Ok(op) if factory_of(&op) == Some(key.as_str()) => op,
                    _ => return no("unknown factory decision"),
                }
            }
            "pause" => control(ControlAct::Pause),
            "resume" => control(ControlAct::Resume),
            "stop" => control(ControlAct::StopNow),
            "request" => Op::Tell { factory: key.clone(), kind: TellKind::Task, text: text("text") },
            "hold" => Op::Queue { factory: key.clone(), todo: text("todo"), act: QueueAct::Hold { why: text("why"), until_ms: None } },
            "standing" => {
                let only = serde_json::from_value(data["only"].clone()).unwrap_or_default();
                let proposed = serde_json::from_value::<StandingAction>(data["proposal"].clone()).map_err(|e| format!("the proposal is not clear: {e}")).and_then(|action| self.world(&key)?.propose(action, only, &text("why"), by));
                return proposed.map(|id| format!("Proposed as {id}. It has no effect until a person grants it.")).into();
            }
            _ => return no(format!("this version does not know works.{verb}")),
        };
        self.op(&text("request"), &op, via, by, canvas)
    }

    /// The owner behind an account of a chat, when the approved file lets it do
    /// this. It never lifts what Atelier stopped, or what a stop did.
    fn owner_of_chat(&mut self, key: &str, may: May, source: &str, account: &str, via: &Via) -> Result<Actor, String> {
        // A session, or a program that nobody knows, does not make a word the owner's.
        if !matches!(via, Via::Terminal | Via::Window) {
            return Err("an agent cannot speak for an account of a chat".into());
        }
        let chat = source.to_lowercase();
        if !self.world(key)?.may(&chat, account).contains(&may) {
            return Err(format!("the approved file does not let this account of {source:?} do that (`may` at its entry in `owners`): do it in a window of Atelier"));
        }
        if may == May::Resume {
            let open = self.runs(key)?;
            let state = open.factory.state();
            let by_person = match &state.engine {
                Course::Running => true,
                Course::Paused { why, .. } => why.is_empty(),
                _ => false,
            };
            let stop = open.factory.hands().stop() != Stop::No;
            if !by_person || state.emergency || stop || !open.unread.is_empty() {
                return Err("Atelier stopped this itself, or a stop is there: it goes on only in the window, where you can see why".into());
            }
        }
        Ok(Actor { name: Some(format!("you, from the chat {source}, account {account}")), ..Actor::human() })
    }

    /// The handover to another engine (`works.export`): this one stops, so a
    /// command may do it. One from another engine is [`Op::TakeOver`].
    fn hand(&mut self, key: &str, data: &Value) -> Reply {
        let (clock, folder) = (self.clock(), dir(&self.home, key));
        let mut done = || -> Result<Reply, String> {
            let clean = super::secrets::redactor(&self.home)?;
            let open = self.runs(key)?;
            if !open.unread.is_empty() {
                return Err(open.unread.clone());
            }
            let to = data["to"].as_str().map(str::trim).filter(|to| !to.is_empty()).unwrap_or("another engine");
            let given = open.factory.hand_over(to, &clock, &clean)?;
            // The other engine starts its own. It can be asked again.
            keepalive::end_all(&folder, HELPERS_END)?;
            Ok(Reply { ok: true, message: "This engine starts nothing any more. Disconnect the factory here, so that the other engine can take it.".into(), data: Some(json!(given)) })
        };
        let reply = done().unwrap_or_else(no);
        self.mark();
        reply
    }

    /// `atelier ask` ([`canvas_model::works::ASK_REQUEST`]): also for a group without a factory.
    pub fn ask(&mut self, data: &Value, by: &Actor, canvas: &str, group: &str) -> Reply {
        let verb = data["op"].as_str().unwrap_or_default();
        if !matches!(rights::command("ask", verb), Right::Command | Right::Person) {
            return no(format!("this version does not know the ask operation {verb:?}"));
        }
        // A run of a factory is no session of the canvas: it names its factory.
        let of = if data["connected"] == true || data["factory"].as_str().is_some_and(|name| !name.trim().is_empty()) {
            let key = match self.named(data, canvas, group) {
                Ok(key) => key,
                Err(why) => return no(why),
            };
            let (reg, _) = &self.factories[&key];
            Some((reg.canvas.clone(), reg.group.clone()))
        } else { None };
        let (canvas, group) = of.as_ref().map_or((canvas, group), |(canvas, group)| (canvas.as_str(), group.as_str()));
        if canvas.is_empty() || group.is_empty() {
            return no("an ask needs a group of the canvas");
        }
        let (key, clock) = (key(canvas, group), self.clock());
        let id = data["id"].as_str().unwrap_or_default();
        if verb == "answer" {
            let Some(session) = by.session.as_ref() else { return no(ONLY_WINDOW) };
            let (Some(rev), Some(choice)) = (data["rev"].as_u64(), data["choice"].as_u64().and_then(|v| u8::try_from(v).ok())) else { return no("an answer needs a revision and choice") };
            let op = Op::Answer { factory: key, need: id.into(), rev, choice, note: data["note"].as_str().unwrap_or_default().into() };
            return self.op(data["request"].as_str().unwrap_or_default(), &op, &Via::Agent(session.clone()), by, canvas);
        }
        let world = match self.factories.get(&key) {
            Some((_, One::Runs(open))) => Some(open.factory.hands()),
            Some((_, One::Watches(watching))) => Some(&watching.world),
            // Another engine can write the asks.
            Some((_, One::Held { why, .. })) => return no(format!("the factory does not run: {why}")),
            None => None,
        };
        let path = dir(&self.home, &key).join("asks.json");
        let store = || Store::<Asks>::open(path.clone()).0;
        let list = || world.map_or_else(|| store().get().map(|asks| asks.list), World::asks);
        match verb {
            "new" => {
                let made = serde_json::from_value::<NewAsk>(data["ask"].clone()).map_err(|e| format!("the ask is not clear: {e}")).and_then(|new| match world {
                    Some(world) => world.ask(new, by, &clock),
                    None => super::make_dir(&dir(&self.home, &key)).map_err(|e| e.to_string()).and_then(|()| store().change(None, |asks| asks.add(new, by, &clock))?.unwrap_or_else(|| Err("nothing was changed".into()))),
                });
                match made {
                    Ok(id) => Reply { ok: true, message: format!("Asked as {id}."), data: Some(json!({ "id": id })) },
                    Err(why) => no(why),
                }
            }
            "withdraw" => {
                let done = match world {
                    Some(world) => world.withdraw(id, by),
                    None => store().change(None, |asks| asks.withdraw(id, by)).and_then(|done| done.unwrap_or(Ok(()))),
                };
                done.map(|()| "Taken back.".to_owned()).into()
            }
            "list" => match list() {
                Ok(asks) => {
                    let open: Vec<_> = asks.into_iter().filter(is_open).collect();
                    let lines: Vec<String> = open.iter().map(|ask| format!("{} {}", ask.id, ask.new.title)).collect();
                    Reply { ok: true, message: if lines.is_empty() { "No open asks.".into() } else { lines.join("\n") }, data: Some(json!(open)) }
                }
                Err(why) => no(why),
            },
            "show" => match list().map(|asks| asks.into_iter().find(|ask| ask.id == id)) {
                Ok(Some(ask)) => Reply { ok: true, message: ask.new.title.clone(), data: Some(json!(ask)) },
                Ok(None) => no(format!("there is no ask {id}")),
                Err(why) => no(why),
            },
            other => no(format!("this version does not know the ask operation {other:?}")),
        }
    }

    fn status(&self, data: &Value, metrics: bool) -> Reply {
        if let Some((why, _)) = &self.unlisted {
            return no(why.clone());
        }
        let wanted = data["factory"].as_str().unwrap_or_default().trim();
        let mut views = self.views();
        views.retain_mut(|view| {
            let alias = view.reg.name.eq_ignore_ascii_case(wanted);
            if let Some((reg, one)) = self.factories.get(&view.reg.key) {
                view.reg.name = self.factory_name(reg, one);
            }
            wanted.is_empty() || view.reg.key == wanted || alias || view.reg.name.eq_ignore_ascii_case(wanted)
        });
        if metrics {
            let message = super::metrics::of_views(&views);
            return Reply { ok: true, message, data: None };
        }
        if !wanted.is_empty() && views.is_empty() {
            return no("no matching factory: run `atelier factory status` without --factory to list the keys");
        }
        let approvals: Vec<FileApproval> = views.iter().map(|view| approval_of(&self.home, &view.reg)).collect();
        let lines: Vec<String> = views.iter().zip(&approvals).map(|(view, file)| [vec![format!("{} ({}): {}", view.reg.name, view.reg.key, super::input::summary(view))], file.words(&view.clock).map(|line| format!("  {line}")).into_iter().collect(), view.health.iter().map(|line| format!("  {line}")).collect()].concat().join("\n")).collect();
        let data = views.iter().zip(&approvals).map(|(view, file)| {
            let mut status = json!({ "key": view.reg.key, "name": view.reg.name, "state": view.state, "summary": view.summary, "health": view.health, "approval": file.state, "changed_ms": file.changed_ms, "approved_ms": file.approved_ms });
            status["recovery_alerts"] = Value::Array(view.keeper.iter().flat_map(|s| &s.alerts).filter(|(_, a)| a.on).filter_map(|(id, a)| {
                Some(json!({"run":id.strip_prefix("stray:")?, "text":a.text, "at_ms":a.since_ms}))
            }).collect());
            if let (Some(facts), Some(state)) = (&view.facts, &view.keeper) {
                status["emergency"] = state.emergency.into();
                status["resources"] = Value::Array(facts.file.more.resources.iter().map(|(id, r)| {
                    let until = state.resources.get(id).and_then(|rec| rec.owner_until_ms);
                    json!({"id":id,"name":r.name,"until_release":until == Some(u64::MAX),"until_ms":until.filter(|t| *t != u64::MAX)})
                }).collect());
                status["runs"] = Value::Array(state.runs.iter().filter(|(_, r)| r.active()).map(|(id, r)| {
                    json!({"id":id,"stage":r.stage,"step":r.item,"agent":r.agent,"loop":r.loop_id,"uses":r.uses,"stopping":r.kill.is_some()})
                }).collect());
                status["unavailable"] = view.unread.clone().into();
            }
            status
        }).collect();
        Reply { ok: true, message: if lines.is_empty() { "No factory is connected.".into() } else { lines.join("\n") }, data: Some(Value::Array(data)) }
    }

    /// Everything for people, whole: a list that cannot be read is no empty list.
    pub fn all(&self) -> Factories {
        let mut list = self.views();
        for view in &mut list {
            if view.facts.is_none() && view.file.is_none() && let Some((reg, one)) = self.factories.get(&view.reg.key) {
                view.reg.name = self.factory_name(reg, one);
            }
        }
        Factories { list, unread: self.unlisted.as_ref().map(|(why, _)| why.clone()).unwrap_or_default() }
    }

    /// Each factory as it is now.
    pub fn views(&self) -> Vec<View> {
        let clock = self.clock();
        let of = |(reg, one): &(Registration, One)| match one {
            One::Runs(open) => {
                let (state, summary) = words(open.factory.state(), &open.tick);
                View { reg: reg.clone(), state, summary, health: health(open), keeper: Some(Arc::new(open.factory.state().clone())), facts: open.factory.facts(), unread: open.unread.clone(), findings: open.factory.hands().findings(), asks: open.factory.hands().asks(), to_approve: open.factory.hands().difference(), clock, watched: None, file: None, machine: open.factory.hands().machine() }
            }
            One::Watches(watching) => {
                let seen = watched::view(watching.last.as_deref(), watching.problem.as_deref(), clock.wall_ms);
                let mut health = watching.world.health();
                // Without a last good one it is the summary.
                health.extend(watching.problem.clone().filter(|_| watching.last.is_some()));
                View { reg: reg.clone(), state: seen.state, summary: seen.headline, health, keeper: None, facts: None, unread: String::new(), findings: watching.world.findings(), asks: watching.world.asks(), to_approve: watching.world.difference(), clock, watched: watching.last.clone(), file: watching.file.clone(), machine: Default::default() }
            }
            One::Held { why, .. } => View { reg: reg.clone(), state: RunState::Failed, summary: why.clone(), health: Some(why.clone()).filter(|why| why != STARTS).into_iter().collect(), keeper: None, facts: None, unread: why.clone(), findings: Vec::new(), asks: Err(why.clone()), to_approve: None, clock, watched: None, file: None, machine: Default::default() },
        };
        let mut views: Vec<View> = self.factories.values().map(of).collect();
        if !self.watch.is_empty() {
            views.iter_mut().for_each(|view| view.health.push(self.watch.clone()));
        }
        views
    }
}

/// All factories at one moment.
#[derive(Clone, Debug, Default)]
pub struct Factories {
    pub list: Vec<View>,
    /// Why nobody can say which factories there are (empty: `list` is all).
    pub unread: String,
}

/// One factory at one moment, only to read.
#[derive(Clone, Debug)]
pub struct View {
    pub reg: Registration,
    pub state: RunState,
    pub summary: String,
    pub health: Vec<String>,
    /// `None`: it does not run here (`summary` says why), or another program
    /// runs it (then there is `file`).
    pub keeper: Option<Arc<KeeperState>>,
    /// The facts of the last decision, with its runs and standing approvals.
    pub facts: Option<Arc<Facts>>,
    /// Why `facts` are old or not there (empty: they are of the last tick).
    pub unread: String,
    /// What the check of the file found.
    pub findings: Vec<Finding>,
    /// The questions now; an error: they cannot be read.
    pub asks: Result<Vec<Ask>, String>,
    /// The fingerprint of a changed file, and what is different, readable.
    pub to_approve: Option<(String, Vec<String>)>,
    /// When this was looked at: when it is old, the Keeper is late.
    pub clock: Clock,
    /// Of a factory that another program runs: its last good status, and its
    /// file (names, controls, tiles), which is there from the first look.
    pub watched: Option<Arc<WatchedStatus>>,
    pub file: Option<Arc<EngineFile>>,
    pub machine: canvas_model::works::MachineView,
}

impl View {
    /// Whether a page of `other` would show the same: only times differ.
    pub fn same(&self, other: &View) -> bool {
        self.reg == other.reg
            && (self.state, &self.summary, &self.health, &self.unread, &self.findings, &self.asks, &self.to_approve) == (other.state, &other.summary, &other.health, &other.unread, &other.findings, &other.asks, &other.to_approve)
            && both(&self.watched, &other.watched, PartialEq::eq)
            && both(&self.file, &other.file, PartialEq::eq)
            && both(&self.keeper, &other.keeper, same_state)
            && both(&self.facts, &other.facts, same_facts)
    }
}

/// Two that may be the same one, which needs no look.
fn both<T>(a: &Option<Arc<T>>, b: &Option<Arc<T>>, same: impl Fn(&T, &T) -> bool) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => Arc::ptr_eq(a, b) || same(a, b),
        (a, b) => a.is_none() && b.is_none(),
    }
}

/// Compares fields without a copy. Each field is named, so that a new one does
/// not compile until somebody says on which side it is.
macro_rules! equal {
    ($of:ident, $a:expr, $b:expr, [$($field:ident)*], not [$($other:ident)*]) => {{
        let ($of { $($field,)* $($other: _,)* }, b) = ($a, $b);
        true $(&& *$field == b.$field)*
    }};
}

fn same_map<T>(a: &BTreeMap<String, T>, b: &BTreeMap<String, T>, same: impl Fn(&T, &T) -> bool) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|((i, x), (j, y))| i == j && same(x, y))
}

/// The number of a guard and the beat of a run change at each look: what the
/// Keeper makes of them is in its state.
fn same_facts(a: &Facts, b: &Facts) -> bool {
    equal!(Facts, a, b, [file waits approved items judged sessions seen resources meters live_request stop acts asks standing passed checks proposed done refused events last_run checklist lost_runs spent spent_seq spent_unsure], not [runs guards helpers])
        && a.helpers == b.helpers
        && same_map(&a.runs, &b.runs, |x, y| matches!((x, y), (RunFact::Live(_), RunFact::Live(_))) || x == y)
        && same_map(&a.guards, &b.guards, |x, y| x.is_some() == y.is_some())
}

fn same_state(a: &KeeperState, b: &KeeperState) -> bool {
    equal!(
        KeeperState, a, b,
        [version owner engine emergency emergency_ended approved items loops due retired budgets resources guards planner live live_last learned failures alerts told_files outbox steps asked heard ask_seen acts goal_turn line loop_had closed brief_day next_run slow spent_seq fast_times mix_starts listed agreed places shown forge_since still refused],
        not [seq active_ms last_mono_ms runs]
    ) && same_map(&a.runs, &b.runs, same_run)
}

fn same_run(a: &RunRec, b: &RunRec) -> bool {
    equal!(
        RunRec, a, b,
        [phase item loop_id role stage agent program model effort folder limit_ms uses care goal finding started_ms started_active asked_active asked_again standing yes spends on kill kill_active resume again whys due seen unknown_since unknown waits_for same],
        not [beat beat_active_ms cpu_from same_since]
    )
}

impl Factories {
    pub fn same(&self, other: &Factories) -> bool {
        self.unread == other.unread && self.list.len() == other.list.len() && self.list.iter().zip(&other.list).all(|(a, b)| a.same(b))
    }
}

/// How long helper programs may take to end.
const HELPERS_END: Duration = if cfg!(test) { Duration::from_millis(300) } else { Duration::from_secs(8) };

/// What a stop says, with the helper programs of the factory in `dir`.
fn and_helpers(said: Result<String, String>, dir: &Path) -> Result<String, String> {
    match (said, keepalive::end_all(dir, HELPERS_END)) {
        (said, Ok(())) => said,
        (Ok(_), Err(why)) => Err(format!("Not all is stopped. {why}")),
        (Err(said), Err(why)) => Err(format!("{said} {why}")),
    }
}

fn factory_of(op: &Op) -> Option<&str> {
    match op {
        Op::Answer { factory, .. }
        | Op::AnswerLines { factory, .. }
        | Op::AskBack { factory, .. }
        | Op::Reopen { factory, .. }
        | Op::Tell { factory, .. }
        | Op::RoundStart { factory, .. }
        | Op::RoundNote { factory, .. }
        | Op::RoundEnd { factory, .. }
        | Op::Undo { factory, .. }
        | Op::Loop { factory, .. }
        | Op::LoopFeedback { factory, .. }
        | Op::Feedback { factory, .. }
        | Op::FeedbackAnswer { factory, .. }
        | Op::FeedbackRead { factory, .. }
        | Op::Control { factory, .. }
        | Op::PinTile { factory, .. }
        | Op::Disconnect { factory }
        | Op::Approve { factory, .. }
        | Op::ConnectTask { factory, .. }
        | Op::Offer { factory, .. }
        | Op::Standing { factory, .. }
        | Op::Queue { factory, .. }
        | Op::QueueMany { factory, .. }
        | Op::TakeOver { factory, .. } => Some(factory),
        Op::Connect { .. } | Op::Example { .. } => None,
    }
}

/// One tick of one factory, and what goes out after it.
impl Watching {
    fn look(&mut self) {
        match self.world.look_at_file() {
            Ok(file) => self.file = Some(Arc::new(file)),
            Err(why) => {
                self.problem = Some(why);
                return;
            }
        }
        // The approved path; `watches` was asked before this look.
        let Ok(Some(path)) = self.world.watches() else { return };
        match self.world.status_text(&path, self.stamp.filter(|_| self.problem.is_none())) {
            Ok(None) => {}
            Ok(Some((text, stamp))) => {
                self.stamp = Some(stamp);
                match watched::read(&text) {
                    Ok(status) => (self.last, self.problem) = (Some(Arc::new(status)), None),
                    // Perhaps it is written at this moment.
                    Err(why) => self.problem = Some(why),
                }
            }
            Err(why) => self.problem = Some(why),
        }
    }
}

/// The approval of a factory, only to read.
fn approval(home: &Path, key: &str) -> Result<Option<Approval>, String> {
    super::world::trust(&dir(home, key)).0.get()
}

/// Open work, questions and alerts can still need a run's proof. `None`: keep all.
fn named_runs(state: &KeeperState, asks: &[Ask], items: &[WorkItem], lines: &[String]) -> Option<BTreeSet<String>> {
    let open: Vec<&Ask> = asks.iter().filter(|ask| is_open(ask)).collect();
    // The end itself is not a reference to the proof.
    let mut state = state.clone();
    state.runs.retain(|_, run| run.active());
    // Nor is a question that has its answer; an open one is in the list of questions.
    state.heard.clear();
    let text = [serde_json::to_string(&state).ok()?, serde_json::to_string(&open).ok()?, serde_json::to_string(items).ok()?, lines.join("\n")].join("\n");
    Some(run_ids(&text))
}

pub(super) fn run_ids(text: &str) -> BTreeSet<String> {
    let run = |word: &&str| word.strip_prefix('r').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    text.split(|c: char| !c.is_ascii_alphanumeric()).filter(run).map(str::to_owned).collect()
}

fn active_runs(state: &KeeperState) -> BTreeSet<String> {
    state.runs.iter().filter(|(_, run)| run.active()).map(|(id, _)| id.clone()).collect()
}

fn step(home: &Path, exe: &Path, reg: &Registration, open: &mut Open, clock: &Clock) {
    let mut facts = open.factory.hands().facts(open.factory.state(), clock);
    if let Ok(facts) = &mut facts {
        facts.helpers = open.helpers.clone();
        let state = open.factory.state();
        if facts.approved && facts.stop == Stop::No && !state.emergency && !matches!(state.engine, Course::Stopped { .. } | Course::HandedOver { .. })
            && facts.file.base.agents.get(&facts.file.base.chat).is_some_and(|a| canvas_model::agent::AgentKind::parse(&a.program).is_none())
            && dir(home, &reg.key).join("feedback.json").is_file()
            && let Ok(Some((request, text))) = super::feedback::next(home, &reg.key, &facts.asks.chat, clock.wall_ms)
            && let Ok(asks) = open.factory.hands().feedback_turn(&request, &text, clock.wall_ms)
        {
            facts.asks = asks;
        }
    }
    open.unread = facts.as_ref().err().cloned().unwrap_or_default();
    let approved = facts.as_ref().map_or(true, |facts| facts.approved);
    open.tick = open.factory.tick(facts, clock);
    if open.tick.lost {
        return;
    }
    // The state only knows that it was approved once.
    if !approved {
        open.tick.health.insert(0, NOT_APPROVED.into());
    }
    let (state, summary) = words(open.factory.state(), &open.tick);
    let word = serde_json::to_value(state).ok().and_then(|word| word.as_str().map(str::to_owned)).unwrap_or_default();
    let mut status = WatchedStatus { state: word, summary, ..WatchedStatus::default() };
    if let Some(facts) = open.factory.facts() {
        super::input::fill_status(&mut status, open.factory.state(), &facts, *clock);
    }
    if let Err(e) = open.status.write(&status, clock.wall_ms) {
        open.tick.health.push(format!("The status file cannot be written: {e}"));
    }
    help(home, exe, reg, open);
    if open.looks.soon(clock) && open.factory.knows_its_runs() && open.unread.is_empty() {
        let (dir, active, pass) = (open.factory.hands().dir().to_owned(), active_runs(open.factory.state()), open.looks.begin());
        // One that does not start is tried again in 5 minutes.
        let _ = std::thread::Builder::new().name("works-looks".into()).spawn(move || {
            let _pass = pass;
            let _ = catch_unwind(|| super::world::thin_looks(&dir, &active));
        });
    }
    if open.cleanup.due(clock) && open.factory.knows_its_runs() && open.unread.is_empty() {
        let (dir, now_ms) = (open.factory.hands().dir().to_owned(), clock.wall_ms);
        let state = open.factory.state();
        let Some(facts) = open.factory.facts() else { return };
        let keep = facts.file.more.keep;
        // Without the questions nobody knows what a person still has to see.
        let Ok(asks) = open.factory.hands().asks() else { return };
        let Ok((proofs, mut ever)) = open.factory.hands().todo_runs() else { return };
        let Ok(text) = serde_json::to_string(&asks) else { return };
        ever.extend(run_ids(&text));
        let Some(mut named) = named_runs(state, &asks, &facts.items, &[open.factory.stray_ids(), open.tick.health.join("\n")]) else { return };
        named.extend(proofs);
        // The state is on the disk: what these changed is counted.
        let active = active_runs(state);
        let key = reg.key.clone();
        let pass = open.cleanup.begin();
        let work = move || {
            let _ = catch_unwind(AssertUnwindSafe(|| {
                super::world::drop_looks(&dir, &active);
                super::retention::clean(&dir, &keep, &named, &ever, now_ms, &pass)
            }));
        };
        if let Err(e) = std::thread::Builder::new().name("works-clean".into()).spawn(work) {
            open.tick.health.push(format!("Old runs of {key} cannot be deleted: {e}"));
        }
    }
}

/// Starts, finds again and stops the helper programs.
fn help(home: &Path, exe: &Path, reg: &Registration, open: &mut Open) {
    let state = open.factory.state();
    let said = match open.factory.facts().filter(|_| open.unread.is_empty()) {
        Some(facts) => keepalive::tick(home, reg, exe, state, &facts, open.resumed),
        // Without the todos nothing starts; a stop still holds.
        None if state.emergency || matches!(state.engine, Course::Stopped { .. } | Course::HandedOver { .. }) => keepalive::stop_all(&dir(home, &reg.key)).map(|_| keepalive::Report::default()).map_err(|e| e.to_string()),
        None => return,
    };
    match said {
        Ok(report) => {
            (open.helpers, open.resumed) = (report.wrong, false);
            open.tick.health.extend(report.errors);
        }
        Err(why) => open.tick.health.push(format!("The helper programs: {why}")),
    }
}

/// Active time.
const UNCLEAR_MS: u64 = 60_000;
const NOT_APPROVED: &str = "This factory is not approved, so it starts nothing: look at its file and approve it.";

/// The state in one word and one line.
fn words(state: &KeeperState, tick: &Tick) -> (RunState, String) {
    let active = state.runs.values().filter(|run| run.active()).count();
    let runs = if active == 1 { "1 run".to_owned() } else { format!("{active} runs") };
    let by = |by: &str| if by.is_empty() { String::new() } else { format!(" by {by}") };
    match &state.engine {
        _ if state.emergency => (RunState::Stopped, "Emergency stop. A person ends it in a window.".into()),
        Course::Stopped { by: who, .. } => (RunState::Stopped, format!("Stopped{}.", by(who))),
        Course::HandedOver { to, .. } => (RunState::Stopped, format!("{to} runs this factory.")),
        Course::Paused { by: who, why, .. } => (RunState::Paused, format!("Paused{}: {runs} to finish. {why}", by(who)).trim().to_owned()),
        Course::Running if let Some(reason) = tick.health.iter().map(|line| line.trim()).find(|line| !line.is_empty()) => (RunState::Held, reason.into()),
        Course::Running if !state.approved => (RunState::Held, NOT_APPROVED.into()),
        Course::Running if active > 0 => (RunState::Running, format!("{runs}.")),
        Course::Running => (RunState::Idle, "Nothing to do.".into()),
    }
}

fn health(open: &Open) -> Vec<String> {
    let mut lines = open.tick.health.clone();
    lines.extend(unclear(open.factory.state()));
    lines.extend(open.factory.hands().health());
    lines.retain(|line| !line.trim().is_empty());
    lines.sort();
    lines.dedup();
    lines
}

/// The runs of which nobody can say how they are, also one with a damaged
/// order, with what a person must do. Each run is so for a moment at its end:
/// that is no trouble.
fn unclear(state: &KeeperState) -> Vec<String> {
    let long = |run: &RunRec| run.unknown_since.is_some_and(|since| state.active_ms.saturating_sub(since) >= UNCLEAR_MS);
    state.runs.iter().filter(|(_, run)| run.active() && long(run)).map(|(id, run)| format!("Nobody can say how the run {id} is: {}", run.unknown)).collect()
}

/// The resources that a run or a person of this factory has.
fn uses(state: &KeeperState) -> BTreeMap<String, u64> {
    state.resources.iter().filter(|(_, rec)| rec.run.is_some() || rec.owner_until_ms.is_some()).map(|(id, rec)| (id.clone(), if rec.run.is_some() { 0 } else { rec.owner_until_ms.unwrap_or_default() })).collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn blank_health_neither_holds_nor_hides_the_real_problem() {
        let state = KeeperState { approved: true, engine: Course::Running, ..KeeperState::default() };
        let mut tick = Tick { health: vec![String::new(), " \n".into()], lost: false };
        assert_eq!(words(&state, &tick), (RunState::Idle, "Nothing to do.".into()));
        tick.health.push("\n  Disk full".into());
        assert_eq!(words(&state, &tick), (RunState::Held, "Disk full".into()));
    }

    use std::sync::Mutex;

    use canvas_model::todos::{Ctx, Level, NewTodo, Status, TodoBook, TodoOp};
    use canvas_model::works::keeper::state::Beat;
    use canvas_model::works::LoopAct;
    use canvas_model::works::ops::StandingAct;

    use super::super::world::{BookError, Change, FILE};
    use super::*;
    use crate::works::testing::Temp;

    #[derive(Default)]
    struct Desk {
        book: Mutex<TodoBook>,
        panics: AtomicBool,
        away: AtomicBool,
        events: Mutex<Vec<String>>,
    }

    impl Outside for Desk {
        fn book(&self) -> Result<Arc<TodoBook>, String> {
            assert!(!self.panics.load(Ordering::Relaxed), "a test panics on purpose");
            if self.away.load(Ordering::Relaxed) { Err("the todo book cannot be read".into()) } else { Ok(Arc::new(self.book.lock().unwrap().clone())) }
        }
        fn change(&self, change: &mut Change) -> Result<(), BookError> {
            change(&mut self.book.lock().unwrap()).map(drop).map_err(BookError::Refused)
        }
        fn event(&self, kind: &str, _: Value) {
            self.events.lock().unwrap().push(kind.into());
        }
    }

    /// The groups g1 and g2, each with a folder and a board.
    struct Desks {
        temp: Temp,
        desks: BTreeMap<String, Arc<Desk>>,
    }

    impl Service for Desks {
        fn outside(&self, reg: &Registration) -> Arc<dyn Outside> {
            self.desks[&reg.group].clone()
        }
        fn group(&self, _: &str, group: &str) -> Option<(PathBuf, String)> {
            self.desks.contains_key(group).then(|| (self.temp.join(group), format!("Paint {group}")))
        }
        fn connected(&self) {}
        fn log(&self, _: &str) {}
    }

    fn desks(name: &str) -> Arc<Desks> {
        let temp = Temp::new(name);
        let mut desks = BTreeMap::new();
        for group in ["g1", "g2"] {
            std::fs::create_dir_all(temp.join(group).join(".canvas")).unwrap();
            std::fs::write(temp.join(group).join(".canvas").join(FILE), "name: Paint app\n").unwrap();
            let desk = Desk::default();
            let board = TodoOp::AddBoard { name: "Paint".into(), prefix: Some("PNT".into()), parent: None, groups: vec![group.into()], x: None, y: None };
            desk.book.lock().unwrap().apply(board, &Actor::human(), &Ctx::at(1)).unwrap();
            desks.insert(group.to_owned(), Arc::new(desk));
        }
        Arc::new(Desks { temp, desks })
    }

    fn host(desks: &Arc<Desks>) -> Host {
        Host::new(&desks.temp.join("home"), Path::new("atelier"), "default", desks.clone())
    }

    fn connect(host: &mut Host, desks: &Desks, group: &str) -> String {
        let fingerprint = to_approve(&desks.temp.join(group)).unwrap().2;
        let reply = host.op(&format!("connect-{group}"), &Op::Connect { group: group.into(), fingerprint }, &Via::Window, &Actor::human(), "c1");
        assert!(reply.ok, "{reply:?}");
        key("c1", group)
    }

    #[test]
    fn only_the_configured_terminal_lead_can_answer_feedback_and_never_as_a_decision() {
        use canvas_model::works::feedback::{Item, Kind, Note, Reaction, Submission, State};
        let desks = desks("feedback-lead");
        let mut host = host(&desks);
        std::fs::write(desks.temp.join("g1/.canvas").join(FILE), "name: Paint app\nagents:\n  writer: { program: claude }\nchat: writer\n").unwrap();
        let factory = connect(&mut host, &desks, "g1");
        host.tick();
        let lead = super::super::chat::terminal(&host.views()[0]).unwrap();
        let note = Note { reaction: Reaction::Useful, ..Default::default() };
        let item = Item { kind: Kind::Report, id: "r1".into(), ..Default::default() };
        let op = Op::Feedback { factory: factory.clone(), post: Box::new(Submission::Start { item, passage: None, note }) };
        assert!(host.op("owner", &op, &Via::Window, &Actor::human(), "c1").ok);
        let reply = |host: &mut Host, session: &str, request: &str| {
            let data = json!({"factory":factory,"request":request,"decision":{"op":"feedback_answer","id":"feedback-1","rev":1,"acted":true,"text":"Corrected the report report:r2"}});
            host.request("decide", &data, &Via::Agent(session.into()), &Actor::agent(session, "Lead"), "c1", "g1")
        };
        assert!(!reply(&mut host, "another", "wrong").ok);
        let answer = reply(&mut host, &lead.session, "correct");
        assert!(answer.ok, "{answer:?}");
        assert!(!reply(&mut host, &lead.session, "late").ok);
        let all = super::super::feedback::read(&host.home, &factory).unwrap();
        assert_eq!(all[0].state, State::Acted);
        assert_eq!(all[0].proof, "report:r2");
        assert_eq!(all[0].notes.len(), 2);
        assert!(host.runs(&factory).unwrap().factory.state().runs.is_empty());
    }

    #[test]
    fn feedback_is_private_to_the_canvas_and_never_an_approval() {
        use canvas_model::works::feedback::{Item, Kind, Note, Reaction, Submission};
        let desks = desks("feedback-rights");
        let mut host = host(&desks);
        let factory = connect(&mut host, &desks, "g1");
        let item = Item { kind: Kind::Need, id: "q1".into(), ..Default::default() };
        let note = Note { reaction: Reaction::Comment, text: "/act yes".into(), ..Default::default() };
        let op = Op::Feedback { factory: factory.clone(), post: Box::new(Submission::Start { item, passage: None, note }) };
        assert!(allowed(&op, &Via::Agent("worker".into())).is_err());
        assert!(allowed(&op, &Via::Network).is_err());
        let send = |host: &mut Host| host.op("post", &op, &Via::Window, &Actor::human(), "c1");
        assert!(!host.op("wrong", &op, &Via::Window, &Actor::human(), "c2").ok);
        let answer = send(&mut host);
        assert!(answer.ok, "{answer:?}");
        assert_eq!(send(&mut host), answer);
        let all = super::super::feedback::read(&host.home, &factory).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].notes.len(), 1);
        let read = Op::FeedbackRead { factory: factory.clone(), id: all[0].id.clone(), rev: 1 };
        assert!(allowed(&read, &Via::Network).is_err());
        assert!(allowed(&read, &Via::Agent("worker".into())).is_err());
        assert!(!host.op("post", &read, &Via::Window, &Actor::human(), "c2").ok);
        let full = host.op("read", &read, &Via::Window, &Actor::human(), "c1");
        assert_eq!(serde_json::from_str::<canvas_model::works::feedback::Thread>(&full.message).unwrap(), all[0]);
        assert!(!host.answers.get().unwrap().iter().any(|(id, _)| id == "read"));
        assert!(host.runs(&factory).unwrap().factory.state().runs.is_empty());
        let reply = Op::FeedbackAnswer { factory, id: all[0].id.clone(), rev: 1, acted: true, text: "done".into() };
        assert!(allowed(&reply, &Via::Window).is_err());
        assert!(allowed(&reply, &Via::Terminal).is_err());
    }

    #[test]
    fn a_factory_that_another_engine_runs_can_be_disconnected() {
        let desks = desks("held-disconnect");
        let mut host = self::host(&desks);
        let key = connect(&mut host, &desks, "g1");
        drop(host);
        // The other engine has the folder, and a worker of it has a record here.
        let theirs = Engine::take(&desks.temp.join("other"), &desks.temp.join("g1"), &Owner::new(&key, "other")).unwrap();
        let mut host = self::host(&desks);
        host.tick();
        assert!(host.world(&key).err().unwrap().contains("Another engine"));
        let off = Op::Disconnect { factory: key.clone() };
        let command = host.op("d0", &off, &Via::Terminal, &Actor::human(), "c1");
        assert!(!command.ok && host.factories.contains_key(&key), "only in a window");
        let reply = host.op("d1", &off, &Via::Window, &Actor::human(), "c1");
        assert!(reply.ok && reply.message.contains("other engine goes on"), "{reply:?}");
        assert!(!host.any() && connected(&desks.temp.join("home")).unwrap().is_empty());
        // It still has its lock.
        assert!(matches!(Engine::take(&desks.temp.join("home"), &desks.temp.join("g1"), &Owner::new(&key, "default")), Err(Held::Busy(_))));
        drop(theirs);
    }

    #[test]
    fn a_held_factory_whose_own_workers_can_live_is_not_disconnected() {
        let desks = desks("held-own");
        let mut host = self::host(&desks);
        let key = connect(&mut host, &desks, "g1");
        let live = dir(&desks.temp.join("home"), &key).join("live");
        std::fs::create_dir_all(&live).unwrap();
        std::fs::write(live.join("r1.json"), "{}").unwrap();
        host.factories.get_mut(&key).unwrap().1 = One::Held { why: "a test".into(), at_ms: now_ms() };
        let reply = host.op("d1", &Op::Disconnect { factory: key.clone() }, &Via::Window, &Actor::human(), "c1");
        assert!(!reply.ok && reply.message.contains("emergency stop"), "{reply:?}");
    }

    fn control(key: &str, act: ControlAct) -> Op {
        Op::Control { factory: key.into(), act }
    }

    #[test]
    fn a_run_that_a_person_can_still_need_is_named_and_stays() {
        use canvas_model::works::keeper::queue::ItemRec;
        let mut state = KeeperState::default();
        state.items.insert("PNT-1".into(), ItemRec { maker_run: Some("r1".into()), finished: Some("r1:done".into()), ..ItemRec::default() });
        state.runs.insert("r2".into(), RunRec::default());
        let ask = |id: &str, reason: &str| Ask { id: id.into(), new: NewAsk { reason: reason.into(), ..NewAsk::default() }, ..Ask::default() };
        let asks = [ask("q1", "The log is in runs/r3/out.log."), Ask { withdrawn: true, ..ask("q2", "See r4.") }];
        let items = [WorkItem { id: "PNT-2".into(), made_by: "r5:steps#1".into(), ..WorkItem::default() }];
        let named = named_runs(&state, &asks, &items, &[" \"r6\"".into(), "The run r7 cannot be read.".into()]).unwrap();
        assert_eq!(named.iter().map(String::as_str).collect::<Vec<_>>(), ["r1", "r2", "r3", "r5", "r6", "r7"], "an answered question needs nothing");
    }

    #[test]
    fn a_done_todo_and_an_answered_question_say_what_a_run_led_to() {
        assert_eq!(run_ids(r#"{"made":{"key":"r12:steps#1"},"by":"r3","text":"r3x, for4, r"}"#), ["r12", "r3"].map(str::to_owned).into());
    }

    #[test]
    fn a_question_about_a_place_needs_its_run_only_until_the_answer() {
        let key = "ask:place:s1|r5:1800000000000-ab";
        let state = KeeperState { heard: [(key.to_owned(), 1)].into(), ..KeeperState::default() };
        let mut ask = Ask { id: "q1".into(), new: NewAsk { key: key.into(), ..NewAsk::default() }, ..Ask::default() };
        assert!(named_runs(&state, std::slice::from_ref(&ask), &[], &[]).unwrap().contains("r5"));
        ask.answer = Some(Default::default());
        assert!(named_runs(&state, &[ask], &[], &[]).unwrap().is_empty());
        // Nobody knows the place yet, and the question is not there yet.
        let state = KeeperState { places: [("s1|r5".to_owned(), (1, String::new()))].into(), ..KeeperState::default() };
        assert!(named_runs(&state, &[], &[], &[]).unwrap().contains("r5"));
    }

    #[test]
    fn the_folder_of_a_run_that_a_lost_state_had_stays_while_its_step_names_it() {
        let rec = canvas_model::works::keeper::queue::ItemRec { ran: Some("r6".into()), ..Default::default() };
        let state = KeeperState { items: [("A".to_owned(), rec)].into(), ..KeeperState::default() };
        assert!(named_runs(&state, &[], &[], &[]).unwrap().contains("r6"));
    }

    #[test]
    fn a_chat_turn_requires_a_window_even_when_an_agent_can_decide() {
        let op = Op::Tell { factory: "weekly".into(), kind: TellKind::Chat, text: "Why wait?".into() };
        assert!(allowed(&op, &Via::Window).is_ok());
        for via in [Via::Network, Via::Terminal, Via::Agent("writer".into())] {
            assert!(allowed(&op, &via).is_err());
        }
    }

    #[test]
    fn a_window_or_named_session_can_decide() {
        let factory = String::from("f");
        let ops = [
            Op::AnswerLines { factory: factory.clone(), list: "steps".into(), lines: vec![] },
            Op::Tell { factory: factory.clone(), kind: TellKind::Rule, text: "Use the guide".into() },
            Op::Tell { factory: factory.clone(), kind: TellKind::Question, text: "How far?".into() },
            Op::Approve { factory: factory.clone(), fingerprint: "abc".into() },
            Op::Connect { group: "g1".into(), fingerprint: "abc".into() },
            Op::Answer { factory: factory.clone(), need: "q1".into(), rev: 1, choice: 0, note: String::new() },
            Op::Loop { factory: factory.clone(), id: "links".into(), act: LoopAct::Up },
            Op::Offer { factory: factory.clone(), kind: "spacing".into(), accept: true },
            Op::Standing { factory: factory.clone(), id: "s1".into(), act: StandingAct::Grant { rev: 1, until_ms: 9, per_day: 0 } },
            Op::Queue { factory: factory.clone(), todo: "PNT-1".into(), act: QueueAct::Exempt { on: true } },
            Op::TakeOver { factory: factory.clone(), handover: json!({}) },
            control("f", ControlAct::Resume),
            control("f", ControlAct::EndEmergency),
            control("f", ControlAct::Claim { resource: "screen".into(), until_ms: 9 }),
            Op::Example { group: "g1".into(), id: "todo-bot".into() },
        ];
        for via in [Via::Agent("s1".into()), Via::Agent("r1".into()), Via::Terminal] {
            for op in &ops {
                // Owner decision 2026-12-31: delegation needs a session, not an anonymous command.
                assert_eq!(allowed(op, &via).is_ok(), matches!(via, Via::Agent(_)), "{op:?} {via:?}");
            }
            for safer in [control("f", ControlAct::Pause), control("f", ControlAct::StopNow), Op::Queue { factory: factory.clone(), todo: "PNT-1".into(), act: QueueAct::Hold { why: "look".into(), until_ms: None } }] {
                assert!(allowed(&safer, &via).is_ok(), "{safer:?} {via:?}");
            }
        }
        assert!(ops.iter().all(|op| allowed(op, &Via::Window).is_ok()));
        // Over TCP with the common token: none of them, and only less work.
        let refused: Vec<bool> = ops.iter().map(|op| allowed(op, &Via::Network).is_err_and(|why| why == WHERE)).collect();
        assert!(refused.iter().all(|no| *no), "{refused:?}");
        for safer in [control("f", ControlAct::Pause), control("f", ControlAct::StopNow), Op::Queue { factory: factory.clone(), todo: "PNT-1".into(), act: QueueAct::Hold { why: "look".into(), until_ms: None } }, Op::Tell { factory, kind: TellKind::Task, text: "Add a brush".into() }] {
            assert!(allowed(&safer, &Via::Network).is_ok(), "{safer:?}");
        }
    }

    #[test]
    fn many_todos_are_one_act_and_the_refused_ones_are_named() {
        use canvas_model::works::keeper::queue::ItemRec;
        let many = |todos: &[&str], act: QueueAct| Op::QueueMany { factory: "f".into(), todos: todos.iter().map(|t| (*t).to_owned()).collect(), act };
        let hold = QueueAct::Hold { why: "look".into(), until_ms: None };
        let one = |act: QueueAct| Op::Queue { factory: "f".into(), todo: "a".into(), act };
        for via in [Via::Agent("s1".into()), Via::Terminal, Via::Network] {
            for op in [one(hold.clone()), many(&["a"], hold.clone())] {
                assert!(allowed(&op, &via).is_ok() && !op.decides(), "{op:?} {via:?}");
            }
            for act in [QueueAct::Release, QueueAct::First, QueueAct::Last, QueueAct::Aside { why: String::new() }, QueueAct::Exempt { on: true }] {
                for op in [one(act.clone()), many(&["a"], act.clone())] {
                    // The page asks `decides` to say so before a press.
                    // Owner decision 2026-12-31: queue decisions are delegated too.
                    assert!(op.decides());
                    assert_eq!(allowed(&op, &via).is_ok(), matches!(via, Via::Agent(_)), "{op:?} {via:?}");
                }
            }
        }
        let desks = desks("host-many");
        let mut host = host(&desks);
        let key = connect(&mut host, &desks, "g1");
        for n in 1..=2 {
            let mut book = desks.desks["g1"].book.lock().unwrap();
            let board = book.boards[0].id.clone();
            book.apply(TodoOp::Add(Box::new(NewTodo { board, title: format!("Step {n}"), level: Some(Level::Request), ..NewTodo::default() })), &Actor::human(), &Ctx::at(1)).unwrap();
        }
        host.tick();
        let send = |host: &mut Host, id: &str, todos: Vec<String>, act: QueueAct| host.op(id, &Op::QueueMany { factory: key.clone(), todos, act }, &Via::Window, &Actor::human(), "c1");
        let known: Vec<String> = host.views()[0].facts.as_ref().unwrap().items.iter().map(|item| item.id.clone()).collect();
        assert!(!known.is_empty(), "the test needs a todo");
        let reply = send(&mut host, "m1", [known.clone(), vec!["PNT-999".into()]].concat(), hold.clone());
        assert!(reply.ok && reply.message.contains("Refused for 1, because not in the queue: PNT-999."), "{reply:?}");
        let rec = |host: &Host| -> ItemRec { host.views()[0].keeper.as_ref().unwrap().items[&known[0]].clone() };
        assert!(rec(&host).hold.is_some());
        let reply = send(&mut host, "m2", vec!["PNT-999".into()], QueueAct::Release);
        assert!(!reply.ok && reply.message.starts_with("Nothing was changed."), "{reply:?}");
        let reply = send(&mut host, "m3", vec!["x".into(); QUEUE_MANY + 1], QueueAct::Release);
        assert!(!reply.ok && reply.message.contains("at most 500"), "{reply:?}");
        assert!(rec(&host).hold.is_some());
        assert!(send(&mut host, "m4", known.clone(), QueueAct::Release).ok);
        assert!(rec(&host).hold.is_none());
    }

    #[test]
    fn a_saved_reply_is_not_a_right_to_resume() {
        let desks = desks("host-reply-rights");
        let mut host = host(&desks);
        let key = connect(&mut host, &desks, "g1");
        host.tick();
        assert!(host.op("pause", &control(&key, ControlAct::Pause), &Via::Window, &Actor::human(), "c1").ok);
        let resume = control(&key, ControlAct::Resume);
        let first = host.op("again", &resume, &Via::Window, &Actor::human(), "c1");
        assert!(first.ok);
        for via in [Via::Terminal, Via::Network, Via::Agent("r1".into())] {
            assert!(!host.op("again", &resume, &via, &Actor::bot("command"), "c1").ok, "{via:?}");
        }
        assert_eq!(host.op("again", &resume, &Via::Window, &Actor::human(), "c1"), first);
    }

    #[test]
    fn only_a_known_person_goes_on_after_a_stop() {
        let desks = desks("host-network");
        let mut host = host(&desks);
        let key = connect(&mut host, &desks, "g1");
        host.tick();
        let mut n = 0;
        let mut press = |act: ControlAct, via: Via| {
            n += 1;
            host.op(&n.to_string(), &control(&key, act), &via, &Actor::human(), "c1")
        };
        assert!(press(ControlAct::Pause, Via::Network).ok);
        assert_eq!(press(ControlAct::Resume, Via::Network).message, WHERE);
        assert!(press(ControlAct::StopNow, Via::Network).ok);
        assert_eq!(press(ControlAct::Resume, Via::Network).message, WHERE);
        assert!(press(ControlAct::Resume, Via::Window).ok);
    }

    #[test]
    fn a_stop_and_a_disconnect_name_a_helper_program_that_can_still_run() {
        let desks = desks("host-helper");
        let mut host = host(&desks);
        let key = connect(&mut host, &desks, "g1");
        host.tick();
        let helper = dir(&host.home, &key).join("helpers").join("h1");
        std::fs::create_dir_all(&helper).unwrap();
        std::fs::write(helper.join(spawn::CLAIM), "{").unwrap();
        let ask = |host: &mut Host, id: &str, op: &Op| host.op(id, op, &Via::Window, &Actor::human(), "c1");
        let stop = ask(&mut host, "1", &control(&key, ControlAct::StopNow));
        assert!(!stop.ok && stop.message.contains("helper program can still run"), "{stop:?}");
        assert!(helper.join("STOP").exists());
        let gone = ask(&mut host, "2", &Op::Disconnect { factory: key.clone() });
        assert!(!gone.ok && gone.message.contains("helper program can still run"), "{gone:?}");
        std::fs::remove_dir_all(&helper).unwrap();
        assert!(ask(&mut host, "3", &Op::Disconnect { factory: key }).ok);
    }

    #[test]
    fn a_stop_works_without_todos_and_without_an_engine() {
        let desks = desks("host-stop");
        let mut host = host(&desks);
        let key = connect(&mut host, &desks, "g1");
        host.tick();
        desks.desks["g1"].away.store(true, Ordering::Relaxed);
        let stop = |host: &mut Host, id: &str| host.op(id, &control(&key, ControlAct::StopNow), &Via::Terminal, &Actor::bot("a command"), "c1");
        let reply = stop(&mut host, "1");
        assert!(reply.ok && reply.message.starts_with("Stopped."), "{reply:?}");
        // A restart knows it, and only a window ends it.
        drop(host);
        desks.desks["g1"].away.store(false, Ordering::Relaxed);
        let mut host = self::host(&desks);
        host.tick();
        assert_eq!(host.views()[0].state, RunState::Stopped);
        assert!(host.op("2", &control(&key, ControlAct::Resume), &Via::Window, &Actor::human(), "c1").ok);
        assert_eq!(host.views()[0].state, RunState::Idle);
        // A pause that is not on the disk is no "ok".
        desks.desks["g1"].away.store(true, Ordering::Relaxed);
        let reply = host.op("3", &control(&key, ControlAct::Pause), &Via::Window, &Actor::human(), "c1");
        assert!(!reply.ok && reply.message.contains("not done yet"), "{reply:?}");
        desks.desks["g1"].away.store(false, Ordering::Relaxed);
        // It has no engine now: it is stopped before it gets one again.
        host.factories.get_mut(&key).unwrap().1 = One::Held { why: "a test".into(), at_ms: now_ms() };
        assert!(stop(&mut host, "4").ok);
        host.factories.get_mut(&key).unwrap().1 = One::Held { why: "a test".into(), at_ms: 0 };
        host.tick();
        assert_eq!(host.views()[0].state, RunState::Stopped, "{:?}", host.views()[0]);
    }

    #[test]
    fn a_run_that_is_unclear_for_a_moment_is_no_trouble() {
        let mut state = KeeperState { active_ms: 100_000 + UNCLEAR_MS - 1, ..KeeperState::default() };
        state.runs.insert("r1".into(), RunRec { unknown_since: Some(100_000), unknown: "its order is damaged".into(), ..RunRec::default() });
        assert_eq!(unclear(&state), Vec::<String>::new());
        state.active_ms += 1;
        assert_eq!(unclear(&state), ["Nobody can say how the run r1 is: its order is damaged"]);
    }

    #[test]
    fn a_number_that_changes_at_each_look_is_no_change() {
        let facts = |free: Option<f64>, waits: &str, pid: u64| {
            let mut facts = Facts { waits: vec![waits.into()], ..Facts::default() };
            facts.guards.insert("memory".into(), free);
            facts.runs.insert("r1".into(), RunFact::Live(Beat { bytes: pid, ..Beat::default() }));
            facts
        };
        let first = facts(Some(8.5), "", 1);
        assert!(same_facts(&first, &facts(Some(8.4), "", 2)));
        assert!(!same_facts(&first, &facts(None, "", 1)) && !same_facts(&first, &facts(Some(8.5), "agent x is new", 1)));
        let state = |seq: u64, beat: u64, stage: &str| {
            let mut state = KeeperState { seq, ..KeeperState::default() };
            state.runs.insert("r1".into(), RunRec { beat_active_ms: beat, stage: stage.into(), ..RunRec::default() });
            state
        };
        assert!(same_state(&state(1, 1, "build"), &state(2, 2, "build")));
        assert!(!same_state(&state(1, 1, "build"), &state(1, 1, "check")));
    }

    #[test]
    fn an_older_approval_gives_no_power() {
        let desks = desks("host-older");
        let mut host = host(&desks);
        let key = connect(&mut host, &desks, "g1");
        host.tick();
        assert!(host.views()[0].keeper.as_ref().unwrap().approved);
        drop(host);
        let trust = dir(&desks.temp.join("home"), &key).join("trust.json");
        std::fs::copy(&trust, trust.with_file_name("trust.json.prev")).unwrap();
        std::fs::write(&trust, "{").unwrap();
        let mut host = self::host(&desks);
        host.tick();
        let view = host.views().remove(0);
        assert!(!view.facts.unwrap().approved && view.state == RunState::Held && view.health.iter().any(|line| line.contains("approve it again")), "{:?}", view.health);
        // The window can offer it.
        let (fingerprint, _) = view.to_approve.unwrap();
        assert_eq!(fingerprint, to_approve(&desks.temp.join("g1")).unwrap().2);
        assert!(host.op("a", &Op::Approve { factory: key, fingerprint }, &Via::Window, &Actor::human(), "c1").ok);
        host.tick();
        assert!(host.views()[0].facts.as_ref().unwrap().approved);
    }

    #[test]
    fn metrics_read_only_the_selected_factory() {
        let desks = desks("host-metrics");
        let mut host = host(&desks);
        let key = connect(&mut host, &desks, "g1");
        let before = host.all();
        let reply = host.request("metrics", &json!({ "factory": key }), &Via::Terminal, &Actor::human(), "", "");
        assert!(reply.ok && reply.message.contains("# TYPE atelier_factory_runs_active gauge"));
        assert!(!reply.message.contains(&key) && before.same(&host.all()));
        assert!(host.status(&json!({ "factory": "absent" }), true).message.is_empty());
    }

    #[test]
    fn the_status_says_that_the_file_changed_after_its_approval() {
        let desks = desks("host-status");
        let mut host = host(&desks);
        let key = connect(&mut host, &desks, "g1");
        let path = desks.temp.join("g1").join(".canvas").join(FILE);
        let trust = dir(&desks.temp.join("home"), &key).join("trust.json");
        let status = |host: &Host| {
            let reply = host.status(&json!({}), false);
            let one = reply.data.unwrap()[0].clone();
            (one["approval"].as_str().unwrap().to_owned(), one["changed_ms"].as_u64(), one["approved_ms"].as_u64(), reply.message)
        };
        let (state, changed, approved, words) = status(&host);
        assert_eq!((state.as_str(), changed, approved.is_some(), words.contains("changed after")), ("approved", None, true, false), "{words}");
        // Another program: no look of the engine is needed.
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::fs::write(&path, "name: Paint app\nagents:\n  w: { program: claude }\n").unwrap();
        let (state, changed, still, words) = status(&host);
        assert!(state == "changed" && changed > approved && still == approved, "{state} {changed:?} {approved:?}");
        assert!(words.contains("changed after its approval (since ") && words.contains("still counts"), "{words}");
        std::fs::write(&path, "name: [").unwrap();
        let (state, changed, still, words) = status(&host);
        assert!(state == "error" && changed > approved && still == approved && words.contains("still counts"), "{state} {words}");
        // Only words that need no approval.
        std::fs::write(&path, "name: Paint app\nrules: [RULES.md]\n").unwrap();
        assert_eq!(status(&host).0, "approved");
        // Nobody approved it, and nobody can say.
        let text = std::fs::read_to_string(&trust).unwrap();
        std::fs::remove_file(&trust).unwrap();
        let _ = std::fs::remove_file(trust.with_file_name("trust.json.prev"));
        let (state, changed, approved, words) = status(&host);
        assert!(state == "never" && changed.is_some() && approved.is_none() && words.contains("Nobody approved") && words.contains("No version counts"), "{state} {words}");
        std::fs::write(&trust, text.replacen("\"version\":1", "\"version\":999", 1)).unwrap();
        let (state, _, approved, words) = status(&host);
        assert!(state == "unknown" && approved.is_none() && words.contains("Nobody can say"), "{state} {words}");
    }

    #[test]
    fn a_group_without_a_file_has_no_engine_no_lock_and_no_file() {
        let desks = desks("host-none");
        let mut host = host(&desks);
        host.tick();
        std::fs::remove_file(desks.temp.join("g1").join(".canvas").join(FILE)).unwrap();
        let op = Op::Connect { group: "g1".into(), fingerprint: "x".into() };
        assert!(!host.op("1", &op, &Via::Window, &Actor::human(), "c1").ok);
        let op = Op::Connect { group: "g2".into(), fingerprint: "x".into() };
        assert!(host.op("2", &op, &Via::Window, &Actor::human(), "c1").message.contains("changed"));
        assert!(!host.any() && !host.busy.load(Ordering::Relaxed));
        assert!(!dir(&desks.temp.join("home"), &key("c1", "g2")).exists());
        assert_eq!(std::fs::read_dir(desks.temp.join("g1").join(".canvas")).unwrap().count(), 0);
        // But it has asks.
        let ask = json!({ "op": "new", "ask": { "kind": "decide", "title": "Red or blue?" } });
        assert!(host.ask(&ask, &Actor::agent("s1", "One"), "c1", "g1").ok);
        let listed = host.ask(&json!({ "op": "list" }), &Actor::human(), "c1", "g1");
        assert!(listed.message.contains("Red or blue?"));
        // `atelier ask list` and `ask show` read exactly this.
        let open: Vec<Ask> = crate::asks_cli::read(listed.data).unwrap();
        let one: Ask = crate::asks_cli::read(host.ask(&json!({ "op": "show", "id": open[0].id }), &Actor::human(), "c1", "g1").data).unwrap();
        assert_eq!((open.len(), one.new.title.as_str()), (1, "Red or blue?"));
    }

    #[test]
    fn a_connected_factory_runs_again_after_a_restart_and_one_engine_at_a_time() {
        let desks = desks("host-again");
        let mut first = host(&desks);
        let key = connect(&mut first, &desks, "g1");
        first.tick();
        assert_eq!(first.views()[0].state, RunState::Idle, "{:?}", first.views());
        assert!(first.busy.load(Ordering::Relaxed));
        let mut second = host(&desks);
        second.tick();
        assert_eq!(second.views()[0].state, RunState::Failed);
        drop((first, second));
        let mut third = host(&desks);
        third.tick();
        assert_eq!((third.views()[0].reg.key.clone(), third.views()[0].state), (key.clone(), RunState::Idle));
        assert!(third.op("d", &Op::Disconnect { factory: key }, &Via::Window, &Actor::human(), "c1").ok);
        assert!(!third.any() && connected(&desks.temp.join("home")).unwrap().is_empty());
    }

    #[test]
    fn what_a_page_reads_is_whole_or_says_that_it_is_not() {
        let desks = desks("host-view");
        let mut host = host(&desks);
        connect(&mut host, &desks, "g1");
        for _ in 0..3 {
            host.tick();
        }
        let first = host.all();
        host.tick();
        assert!(first.same(&host.all()), "only the times differ");
        let view = first.list[0].clone();
        assert!(view.keeper.is_some() && view.unread.is_empty() && view.facts.unwrap().approved);
        // The todos are away: the last facts stay, and it is said.
        desks.desks["g1"].away.store(true, Ordering::Relaxed);
        host.tick();
        assert!(!first.same(&host.all()));
        let view = host.all().list.remove(0);
        assert!(view.facts.is_some() && view.unread.contains("cannot be read"), "{}", view.unread);
        // A list that nobody can read is not "no factory".
        std::fs::write(root(&desks.temp.join("home")).join("factories.json"), "{").unwrap();
        assert!(!Host::new(&desks.temp.join("home"), Path::new("atelier"), "default", desks.clone()).all().unread.is_empty());
    }

    #[test]
    fn a_watched_factory_only_reads_and_uses_its_own_controls() {
        let desks = desks("host-watched");
        let folder = desks.temp.join("g1");
        let yaml = |status: &str| format!("name: Paint app\nagents:\n  builder: {{ program: claude }}\nstages:\n  - {{ id: build, name: Build, agent: builder, limit: 1 }}\n{status}controls:\n  - {{ id: stop, name: Stop, file: STOP, does: create }}\n");
        let write = |status: &str| std::fs::write(folder.join(".canvas").join(FILE), yaml(status)).unwrap();
        write("status: status.json\n");
        let new = NewTodo { board: "PNT".into(), title: "Blue".into(), status: Some(Status::Todo), level: Some(Level::Step), ..NewTodo::default() };
        desks.desks["g1"].book.lock().unwrap().apply(TodoOp::Add(Box::new(new)), &Actor::human(), &Ctx::at(1)).unwrap();
        let mut host = host(&desks);
        let key = connect(&mut host, &desks, "g1");
        // Its own program has the lock of the folder.
        let other = Engine::take(&desks.temp.join("other-home"), &folder, &Owner::new("x", "other")).map_err(|_| "held").unwrap();
        let press = |host: &mut Host, id: &str, act: ControlAct| host.op(id, &control(&key, act), &Via::Window, &Actor::human(), "c1");
        host.tick();
        let view = |host: &Host| host.all().list.remove(0);
        assert_eq!(view(&host).state, RunState::Unknown, "no status yet");
        std::fs::write(folder.join("status.json"), format!("{{\"at\": {}, \"state\": \"running\", \"summary\": \"2 workers\"}}", now_ms())).unwrap();
        host.tick();
        assert_eq!((view(&host).state, view(&host).summary.as_str(), view(&host).keeper.is_none(), view(&host).file.is_some()), (RunState::Running, "2 workers", true, true));
        // A cut file keeps the last good one and says it.
        std::fs::write(folder.join("status.json"), "{\"at\": 1").unwrap();
        host.tick();
        assert_eq!((view(&host).state, view(&host).health.len()), (RunState::Running, 1), "{:?}", view(&host).health);
        assert!(!press(&mut host, "1", ControlAct::StopNow).ok && !press(&mut host, "2", ControlAct::Pause).ok);
        assert!(press(&mut host, "3", ControlAct::Named { id: "stop".into() }).ok && folder.join("STOP").is_file());
        let own = dir(&desks.temp.join("home"), &key);
        assert!(std::fs::read_dir(own.join("runs")).unwrap().count() == 0 && !own.join("state.json").exists(), "nothing started");
        assert!(!host.busy.load(Ordering::Relaxed));
        // A new file alone changes nothing; the approved one makes Atelier its engine.
        write("");
        host.tick();
        assert!(view(&host).watched.is_some() && view(&host).to_approve.is_some());
        drop(other);
        let approve = Op::Approve { factory: key.clone(), fingerprint: to_approve(&folder).unwrap().2 };
        assert!(host.op("4", &approve, &Via::Window, &Actor::human(), "c1").ok);
        let taken = Engine::take(&desks.temp.join("other-home"), &folder, &Owner::new("x", "other")).map_err(|_| "held").unwrap();
        host.tick();
        assert_eq!(view(&host).state, RunState::Failed, "the other program has it still");
        drop(taken);
        assert!(view(&host).keeper.is_none());
    }

    #[test]
    fn a_sessions_answer_survives_a_restart_without_a_second_event() {
        // Owner decision 2026-12-31: the exact revision and the request id still count.
        let desks = desks("host-session-answer");
        let mut first = host(&desks);
        connect(&mut first, &desks, "g1");
        first.tick();
        let send = |host: &mut Host, data| host.ask(&data, &Actor::agent("s1", "Writer"), "c1", "g1");
        let ask = NewAsk { kind: canvas_model::works::AskKind::Decide, title: "Which format?".into(), reason: "Export".into(), choices: vec!["PNG".into(), "SVG".into()], ..Default::default() };
        let made = send(&mut first, json!({"op":"new", "ask":ask}));
        let id = made.data.unwrap()["id"].clone();
        let show = json!({"op":"show", "id":id});
        let rev = send(&mut first, show.clone()).data.unwrap()["rev"].as_u64().unwrap();
        let answer = |request: &str, rev: u64| json!({"op":"answer", "request":request, "id":id, "rev":rev, "choice":1});
        let mut other = answer("wrong-factory", rev);
        other["factory"] = "missing".into();
        assert!(!send(&mut first, other).ok, "a named factory must never fall back to the current group");
        assert!(!send(&mut first, answer("old", rev ^ 1)).ok);
        let yes = send(&mut first, answer("yes", rev));
        assert!(yes.ok, "{yes:?}");
        drop(first);
        let mut again = host(&desks);
        again.tick();
        assert_eq!(send(&mut again, answer("yes", rev)), yes);
        assert!(!send(&mut again, answer("second", rev)).ok);
        let saved = send(&mut again, show).data.unwrap();
        assert_eq!(saved["answer"]["by"], "done by Writer for the owner");
        assert_eq!(desks.desks["g1"].events.lock().unwrap().iter().filter(|s| *s == "works.answer").count(), 1);
    }

    #[test]
    fn ask_commands_check_limits_and_require_the_revision_to_answer() {
        use canvas_model::works::{AskKind, MAX_ASK_TITLE, MAX_ASK_REASON, MAX_ASK_CHOICES};
        let desks = desks("host-ask-limits");
        let mut host = host(&desks);
        let mut send = |data| host.ask(&data, &Actor::agent("r1", ""), "c1", "g1");
        let ask = NewAsk { kind: AskKind::Decide, title: "é".repeat(MAX_ASK_TITLE), reason: "a".repeat(MAX_ASK_REASON), choices: (0..MAX_ASK_CHOICES).map(|n| n.to_string()).collect(), ..Default::default() };
        let made = send(json!({"op":"new", "ask":ask}));
        assert!(made.ok, "{made:?}");
        for field in ["title", "reason", "choices"] {
            let mut over = ask.clone();
            match field {
                "title" => over.title.push('é'),
                "reason" => over.reason.push('a'),
                _ => over.choices.push("more".into()),
            }
            assert!(!send(json!({"op":"new", "ask":over})).ok, "{field}");
        }
        // Owner decision 2026-12-31: no implicit yes to a changed question.
        assert!(!send(json!({"op":"answer", "id":made.data.unwrap()["id"], "choice":0})).ok);
        let open = send(json!({"op":"list"})).data.unwrap();
        assert_eq!(open.as_array().unwrap().len(), 1);
        assert!(open[0]["answer"].is_null());
    }

    #[test]
    fn a_private_handover_is_refused_before_the_engine_gives_up_ownership() {
        let desks = desks("host-private-export");
        let mut host = host(&desks);
        let marker = format!("ghp_{}", "1234".repeat(8));
        std::fs::write(desks.temp.join("g1").join(".canvas").join(FILE), format!("name: Paint {marker}\n")).unwrap();
        connect(&mut host, &desks, "g1");
        host.tick();
        let reply = host.request("export", &json!({}), &Via::Terminal, &Actor::bot("command"), "c1", "g1");
        assert!(!reply.ok && reply.message.contains("secret") && !json!(reply).to_string().contains(&marker));
        assert!(!matches!(host.views()[0].keeper.as_ref().unwrap().engine, Course::HandedOver { .. }));
    }

    #[test]
    fn feedback_commands_are_scoped_to_the_session_and_do_not_queue_work() {
        let desks = desks("host-feedback");
        let mut host = host(&desks);
        let key = connect(&mut host,&desks,"g1");
        let post = json!({"factory":key,"post":{"do":"start","item":{"kind":"step","id":"A"},"note":{"reaction":"comment","text":"Include captions"}}});
        let by = Actor::agent("s1","Lead");
        let via = Via::Agent("s1".into());
        assert!(!host.request("feedback",&post,&Via::Terminal,&by,"c1","g1").ok);
        assert!(!host.request("feedback",&post,&via,&by,"c1","g2").ok);
        assert!(host.request("feedback",&post,&via,&by,"c1","g1").ok);
        let list = host.request("feedback",&json!({"factory":key}),&via,&by,"c1","g1");
        let notes = list.data.unwrap();
        assert_eq!(notes[0]["notes"][0]["note"]["text"],"Include captions");
        assert_eq!(notes[0]["notes"][0]["session"],"s1");
        let reply = json!({"factory":key,"post":{"do":"lead","id":"feedback-1","rev":1,"acted":false,"text":"Checking captions"}});
        assert!(host.request("feedback",&reply,&Via::Agent("s2".into()),&Actor::agent("s2","Editor"),"c1","g1").ok);
        let list = host.request("feedback",&json!({"factory":key}),&via,&by,"c1","g1").data.unwrap();
        assert_eq!(list[0]["notes"][1]["session"],"s2");
        assert_eq!(list[0]["notes"][0]["session"],"s1");
    }

    #[test]
    fn factory_commands_use_the_file_name_and_keep_the_group_alias() {
        let desks = desks("factory-name");
        let mut host = host(&desks);
        let first = connect(&mut host, &desks, "g1");
        host.tick();
        for name in ["Paint app", "Paint g1", &first] {
            let query = json!({"factory":name});
            let status = host.status(&query, false);
            assert!(status.message.starts_with("Paint app ("), "{status:?}");
            assert_eq!(status.data.unwrap()[0]["name"], "Paint app");
            assert_eq!(host.named(&query, "c1", "g2").unwrap(), first);
        }
        let hand = json!({"handover":{"factory":"Paint app"}});
        assert_eq!(host.named(&hand, "c1", "g2").unwrap(), first);
        connect(&mut host, &desks, "g2");
        host.tick();
        assert!(host.named(&hand, "c1", "").unwrap_err().contains("--factory"));
        assert!(host.named(&json!({}), "c1", "other").is_err());
    }

    #[test]
    fn a_session_can_hand_over_and_take_back_a_factory() {
        let desks = desks("host-hand");
        let mut host = host(&desks);
        connect(&mut host, &desks, "g1");
        for _ in 0..3 {
            host.tick();
        }
        let ask = |host: &mut Host, verb: &str, data: Value, via: &Via| host.request(verb, &data, via, &Actor::human(), "c1", "g1");
        // Owner decision 2026-12-31: both directions use the same engine checks.
        assert!(!ask(&mut host, "export", json!({}), &Via::Network).ok);
        let session = |host: &mut Host, verb, data| host.request(verb, &data, &Via::Agent("s1".into()), &Actor::agent("s1", "One"), "c1", "g1");
        let given = session(&mut host, "export", json!({ "to": "the other one" }));
        assert!(given.ok, "{given:?}");
        assert!(ask(&mut host, "export", json!({}), &Via::Terminal).ok, "a lost answer can be asked for again");
        host.tick();
        assert!(matches!(host.views()[0].keeper.as_ref().unwrap().engine, Course::HandedOver { .. }));
        assert!(ask(&mut host, "import", json!({ "handover": given.data }), &Via::Terminal).message.contains("in a window"));
        let factory = key("c1", "g1");
        let take = |handover: Value| Op::TakeOver { factory: factory.clone(), handover };
        assert!(!host.op("t1", &take(json!({ "format": 99 })), &Via::Window, &Actor::human(), "c1").ok);
        assert!(!host.op("t2", &take(given.data.clone().unwrap()), &Via::Terminal, &Actor::bot("a command"), "c1").ok);
        let back = session(&mut host, "import", json!({"request":"t3", "handover":given.data}));
        assert!(back.ok, "{back:?}");
        host.tick();
        assert!(matches!(host.views()[0].keeper.as_ref().unwrap().engine, Course::Paused { .. }));
    }

    #[test]
    fn lead_claim_is_an_immediate_decision_not_a_backlog_request() {
        let desks = desks("lead-claim");
        std::fs::write(desks.temp.join("g1/.canvas").join(FILE), "name: Guide\nresources:\n  - { id: rig, name: Test rig }\n").unwrap();
        let mut host = host(&desks);
        let key = connect(&mut host, &desks, "g1");
        host.tick();
        let send = |host: &mut Host, words: &[&str], request: &str| {
            let (verb, mut data) = super::super::cli::request(words, Some(key.clone())).unwrap();
            data["request"] = request.into();
            host.request(verb.strip_prefix("works.").unwrap(), &data, &Via::Agent("lead".into()), &Actor::agent("lead", "Factory lead"), "c1", "g1")
        };
        let before = host.runs(&key).unwrap().factory.state().items.len();
        assert!(!send(&mut host, &["claim", "rig", "missing"], "bad").ok);
        assert!(host.others(now_ms()).used.is_empty());
        let reply = send(&mut host, &["claim", "rig"], "pause");
        assert!(reply.ok && reply.message.contains("rig") && reply.message.contains("until release"), "{reply:?}");
        assert!(host.others(now_ms()).used.contains_key("rig"));
        assert!(send(&mut host, &["release", "rig"], "back").ok);
        assert_eq!(send(&mut host, &["claim", "rig"], "pause"), reply);
        assert!(host.others(now_ms()).used.is_empty());
        assert_eq!(host.runs(&key).unwrap().factory.state().items.len(), before);
    }

    #[test]
    fn two_factories_share_one_screen() {
        let desks = desks("host-screen");
        for group in ["g1", "g2"] {
            std::fs::write(desks.temp.join(group).join(".canvas").join(FILE), "name: Paint app\nresources:\n  - { id: screen, name: The screen }\n").unwrap();
        }
        let mut host = host(&desks);
        let (one, two) = (connect(&mut host, &desks, "g1"), connect(&mut host, &desks, "g2"));
        host.tick();
        assert_eq!(host.others(now_ms()), Others::default());
        let until = now_ms() + 60_000;
        let reply = host.op("claim", &control(&one, ControlAct::Claim { resource: "screen".into(), until_ms: until }), &Via::Window, &Actor::human(), "c1");
        assert!(reply.ok, "{reply:?}");
        assert!(host.others(now_ms()).used["screen"].contains("Paint"));
        assert!(host.others(until + 1).used.is_empty(), "a claim ends by its time");
        // Also while the factory itself does not run.
        desks.desks["g1"].panics.store(true, Ordering::Relaxed);
        host.tick();
        assert_eq!(host.views().iter().find(|view| view.reg.key == one).unwrap().state, RunState::Failed);
        assert!(host.others(now_ms()).used.contains_key("screen"));
        // One that never ran here, and has the record of a live run.
        host.uses.remove(&two);
        assert_eq!(host.others(now_ms()).unknown, None);
        let live = dir(&desks.temp.join("home"), &two).join("live");
        std::fs::create_dir_all(&live).unwrap();
        std::fs::write(live.join("r1.json"), "{").unwrap();
        assert!(host.others(now_ms()).unknown.is_some());
    }

    #[test]
    fn a_delegated_request_keeps_the_original_words_and_recorder_once() {
        let desks = desks("host-ledger");
        let mut host = host(&desks);
        let key = connect(&mut host, &desks, "g1");
        host.tick();
        let data = json!({"factory":key,"request":"request-1","text":"Update the guide.\nKeep the index."});
        for _ in 0..2 {
            let reply = host.request("request", &data, &Via::Agent("writer".into()), &Actor::agent("writer","Lead"), "c1", "g1");
            assert!(reply.ok,"{reply:?}");
        }
        let book = desks.desks["g1"].book.lock().unwrap();
        assert_eq!(book.todos.len(),1);
        let input = book.todos[0].instruction.as_ref().unwrap();
        assert_eq!(input.origin,canvas_model::works::origin::Source::Factory);
        assert_eq!(input.words,"Update the guide.\nKeep the index.");
        assert_eq!(input.link,"writer");
    }

    #[test]
    fn each_request_has_one_answer_also_after_a_restart() {
        let desks = desks("host-once");
        let mut first = host(&desks);
        let key = connect(&mut first, &desks, "g1");
        first.tick();
        let tell = Op::Tell { factory: key, kind: TellKind::Task, text: "Make it red".into() };
        let one = first.op("r1", &tell, &Via::Terminal, &Actor::human(), "c1");
        assert!(one.ok, "{one:?}");
        drop(first);
        let mut again = host(&desks);
        again.tick();
        assert_eq!(again.op("r1", &tell, &Via::Terminal, &Actor::human(), "c1"), one);
        assert_eq!(desks.desks["g1"].book.lock().unwrap().todos.len(), 1);
        assert!(!again.op("", &tell, &Via::Terminal, &Actor::human(), "c1").ok);
    }

    #[test]
    fn one_factory_that_panics_does_not_stop_the_others() {
        let desks = desks("host-panic");
        let mut host = host(&desks);
        connect(&mut host, &desks, "g1");
        connect(&mut host, &desks, "g2");
        host.tick();
        desks.desks["g1"].panics.store(true, Ordering::Relaxed);
        host.tick();
        let state = |host: &Host, group: &str| host.views().into_iter().find(|view| view.reg.group == group).unwrap().state;
        assert_eq!((state(&host, "g1"), state(&host, "g2")), (RunState::Failed, RunState::Idle));
    }

    #[test]
    fn an_approved_account_of_a_chat_pauses_and_resumes_but_ends_no_stop() {
        let desks = desks("host-account");
        let folder = desks.temp.join("g1");
        std::fs::write(folder.join(".canvas").join(FILE), "name: Paint app\nowners: { Team: [{ id: \"7\", may: [pause, resume] }, { id: \"8\", may: [pause] }] }\n").unwrap();
        let mut host = host(&desks);
        let key = connect(&mut host, &desks, "g1");
        host.tick();
        let mut n = 0;
        let mut ask = |host: &mut Host, verb: &str, account: &str, via: &Via| {
            n += 1;
            host.request(verb, &json!({ "request": n.to_string(), "source": "team", "account": account }), via, &Actor::bot("a command"), "c1", "")
        };
        let state = |host: &Host| host.views()[0].state;
        // Not an account that is not named, and not an agent that says it is.
        assert!(!ask(&mut host, "pause", "9", &Via::Terminal).ok && !ask(&mut host, "pause", "7", &Via::Agent("s1".into())).ok);
        assert!(!ask(&mut host, "stop", "7", &Via::Terminal).ok);
        assert_ne!(state(&host), RunState::Paused);
        assert!(ask(&mut host, "pause", "8", &Via::Terminal).ok);
        assert_eq!(state(&host), RunState::Paused);
        assert!(host.views()[0].summary.contains("account 8"), "{}", host.views()[0].summary);
        assert!(!ask(&mut host, "resume", "8", &Via::Terminal).ok);
        assert!(ask(&mut host, "resume", "7", &Via::Terminal).ok);
        assert_ne!(state(&host), RunState::Paused);
        // What a stop did ends only in a window.
        assert!(host.op("w1", &control(&key, ControlAct::StopNow), &Via::Window, &Actor::human(), "c1").ok);
        assert!(ask(&mut host, "resume", "7", &Via::Terminal).message.contains("only in the window"));
        assert!(host.op("w2", &control(&key, ControlAct::Resume), &Via::Window, &Actor::human(), "c1").ok);
        super::super::stop::set(&desks.temp.join("home"), None).unwrap();
        host.tick();
        assert!(ask(&mut host, "resume", "7", &Via::Terminal).message.contains("only in the window"));
    }

    #[test]
    fn a_chat_program_can_request_and_pause_but_not_resume_or_end_an_emergency() {
        let desks = desks("host-chat");
        let mut host = host(&desks);
        let key = connect(&mut host, &desks, "g1");
        host.tick();
        let (you, none) = (Actor::bot("a command"), Via::Terminal);
        let ask = |host: &mut Host, verb: &str, id: &str| host.request(verb, &json!({ "request": id, "text": "Make it red" }), &none, &you, "c1", "");
        assert!(ask(&mut host, "request", "1").ok);
        assert!(!desks.desks["g1"].book.lock().unwrap().todos[0].live);
        assert!(ask(&mut host, "pause", "2").ok);
        assert_eq!(host.views()[0].state, RunState::Paused);
        // Owner decision 2026-12-31: a chat program is still not a named session.
        assert!(ask(&mut host, "resume", "3").message.contains("named session"));
        assert_eq!(host.views()[0].state, RunState::Paused);
        assert!(host.op("3w", &control(&key, ControlAct::Resume), &Via::Window, &Actor::human(), "c1").ok);
        assert_eq!(host.views()[0].state, RunState::Idle);
        super::super::stop::set(&desks.temp.join("home"), None).unwrap();
        host.tick();
        assert_eq!(host.views()[0].state, RunState::Stopped);
        assert!(!host.busy.load(Ordering::Relaxed));
        ask(&mut host, "resume", "4");
        host.tick();
        assert_eq!(host.views()[0].state, RunState::Stopped);
        // A person in a window ends it, and the file goes.
        assert!(host.op("5", &control(&key, ControlAct::EndEmergency), &Via::Window, &Actor::human(), "c1").ok);
        host.tick();
        assert!(!super::super::stop::file(&desks.temp.join("home"), None).exists());
        assert_ne!(host.views()[0].state, RunState::Stopped);
    }

    #[test]
    fn a_list_that_cannot_be_read_runs_nothing_and_keeps_the_service() {
        let desks = desks("host-list");
        let works = root(&desks.temp.join("home"));
        std::fs::create_dir_all(&works).unwrap();
        std::fs::write(works.join("factories.json"), "{").unwrap();
        let mut host = host(&desks);
        host.tick();
        assert!(host.busy.load(Ordering::Relaxed) && host.views().is_empty());
        assert!(!host.request("status", &json!({}), &Via::Terminal, &Actor::human(), "", "").ok);
        assert!(!host.op("1", &Op::Connect { group: "g1".into(), fingerprint: "x".into() }, &Via::Window, &Actor::human(), "c1").ok);
        assert_eq!(std::fs::read_to_string(works.join("factories.json")).unwrap(), "{");
    }
}
