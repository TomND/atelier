//! What the decision core remembers, sees and answers.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::todos::{Actor, TodoOp};
use crate::works::{ControlAct, LoopAct, LoopRecord, LoopResult, NewAsk, QueueAct};

use super::asks::{Asks, Taken};
use super::checklist::CheckLine;
use super::budget::{Fault, ProgramBudget, Sample};
use super::guards::GuardRec;
use super::lanes::{LaneHint, Learned, Seen, Thing};
use super::planner::{PlanWhy, PlannerRec};
use super::queue::{ItemRec, WorkItem};
use super::record::HandItem;
use super::resources::{ResourceFact, ResourceRec};
use super::slow::SlowRec;
use super::spec::{AlertKind, EngineFile};
use super::standing::{LogLine, Standing};
use super::talk::{Again, PlannedStep, Report};

/// What a run is for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    #[default]
    Maker,
    Checker,
    Planner,
    Loop,
    /// One small question that shows whether an agent program works again.
    Probe,
}

/// Where a run is. `Intended` is on disk before the runner starts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    #[default]
    Intended,
    Running,
    Ended(Outcome),
}

data! {
    /// A change of a todo that its book refused.
    pub struct RefusedRec {
        pub item: String,
        pub why: String,
        /// The item as it was then: when it changes, nothing waits.
        pub of: String,
        /// So often in a row, and when it may go out again (active time).
        pub times: u32,
        pub until: u64,
    }
}

data! {
    /// Signs of life of a run; each number only grows.
    pub struct Beat {
        /// Bytes of output, and of what its agent program adds to the history
        /// of its conversation.
        pub bytes: u64,
        /// Processor time of its process tree.
        pub cpu_ms: u64,
        /// Processor time of its live declared helpers.
        pub helpers: u64,
        /// How often it did or printed the same in a row (0: not), and the
        /// last line of that.
        pub repeats: u32,
        pub same: String,
    }
}

/// How a run ended.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// The program ended well; the report says what came of it.
    Good,
    Failed(String),
    Crashed(String),
    Fault(Fault),
    /// The computer or the runner stopped.
    Interrupted,
    /// Somebody stopped it.
    Stopped,
    NoProgress,
    OverTime,
}

/// What the run folder says about a run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum RunFact {
    /// No runner has it yet.
    Unclaimed,
    /// It can never start.
    Void,
    Live(Beat),
    /// Its runner is gone and left no result.
    Dead,
    /// With the flags of the check program.
    Result(Outcome, Option<Report>, Vec<String>),
    /// Nobody can say it now, and why ("the claim cannot be read", "processes
    /// of the run still run"). It counts as alive.
    Unknown(String),
    /// It has ended, and its result waits for the end of these runs: they can
    /// have changed the same file.
    Waits(Vec<String>),
}

/// The version of [`KeeperState`]; a newer one is never read or overwritten.
pub const STATE_VERSION: u32 = 1;

/// Whether the factory works.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Engine {
    #[default]
    Running,
    /// Runs finish, nothing new starts. The Planner still reads the owner's
    /// requests.
    Paused { by: String, why: String, since_ms: u64 },
    /// Runs end too.
    Stopped { by: String, since_ms: u64 },
    /// Another engine runs the factory.
    HandedOver { to: String, since_ms: u64 },
}

/// Why the Keeper ends a run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    NoProgress,
    OverTime,
    /// The factory was stopped.
    Stop,
    Emergency,
    /// Its item is closed, or is at another stage.
    Closed,
    /// Its runner never came.
    NotStarted,
    /// The state does not know it.
    Unknown,
    /// A person took back the yes, or the standing approval, that it works with.
    NoYes,
}

data! {
    /// All that the Keeper remembers. It is on disk before each action.
    pub struct KeeperState {
        pub version: u32,
        /// Grows with each decision.
        pub seq: u64,
        /// The engine that writes it.
        pub owner: String,
        pub engine: Engine,
        /// Stays until a person ends it, also after a restart.
        pub emergency: bool,
        /// A person ended it, and its stop file is still there.
        pub emergency_ended: bool,
        /// A person approved the factory at least once.
        pub approved: bool,
        pub items: BTreeMap<String, ItemRec>,
        pub runs: BTreeMap<String, RunRec>,
        pub loops: BTreeMap<String, LoopRecord>,
        /// Loops that should run and did not start yet.
        pub due: BTreeMap<String, LoopDue>,
        /// Loops that a person ended for good.
        pub retired: BTreeSet<String>,
        /// By agent program.
        pub budgets: BTreeMap<String, ProgramBudget>,
        pub resources: BTreeMap<String, ResourceRec>,
        pub guards: BTreeMap<String, GuardRec>,
        pub planner: PlannerRec,
        pub live: Option<Live>,
        /// The request of the last live time: it does not start another one.
        pub live_last: String,
        pub learned: Learned,
        /// Failures of the last minutes.
        pub failures: Vec<Failure>,
        /// By fold key.
        pub alerts: BTreeMap<String, AlertRec>,
        /// Files of a shared folder that a person heard of, with their content.
        pub told_files: BTreeMap<String, ToldFile>,
        /// (active time, clock) since when steps wait because the forge
        /// cannot be read.
        pub forge_since: Option<(u64, u64)>,
        /// Work that waits only for other waiting work: since when (active
        /// time), and the alert that told it.
        pub still: BTreeMap<String, (u64, String)>,
        /// What the todo book did not take, by what it was for
        /// ([`super::decide::subject`]): it is not sent again and again.
        pub refused: BTreeMap<String, RefusedRec>,
        /// Effects that are not done yet, oldest first.
        pub outbox: Vec<Effect>,
        /// Planned steps that no item has yet, by `<effect key>#<n>`.
        pub steps: BTreeMap<String, PlannedStep>,
        /// Asks that something waits for, by their key.
        pub asked: BTreeMap<String, AskedRec>,
        /// Its questions whose answer it knows, with the version of the ask.
        pub heard: BTreeMap<String, u64>,
        /// Ask → active time when it was first seen.
        pub ask_seen: BTreeMap<String, u64>,
        /// The newest entry of the list of the starts that it knows
        /// ([`Facts::spent_seq`]).
        pub spent_seq: u64,
        /// Uses of standing approvals of which nobody knows the place yet
        /// (`unsaid_places`): the active time of the first look, and what the
        /// run that looked for it said.
        pub places: BTreeMap<String, (u64, String)>,
        /// Changes that the owner saw, or sees with the request: steps, and
        /// pull requests (`pull:…`). The last ones.
        pub shown: Vec<String>,
        /// Ids of acts that were done (the last ones).
        pub acts: Vec<String>,
        /// Time that the engine really ran.
        pub active_ms: u64,
        pub last_mono_ms: u64,
        /// Stages with one place where the next turn is a goal's.
        pub goal_turn: BTreeSet<String>,
        /// Things and agent programs (`program:<name>`) that a step waits for
        /// while others have them, and those that a loop had last: then the
        /// step is first, so that no loop keeps a thing for itself.
        pub line: BTreeSet<String>,
        pub loop_had: BTreeSet<String>,
        /// What is known of closed items, for when one is opened again: with
        /// the decision in which it was closed.
        pub closed: BTreeMap<String, (u64, HandItem)>,
        /// The local day of the last brief.
        pub brief_day: String,
        pub next_run: u64,
        pub slow: SlowRec,
        /// The last times of the fast lane: (when it was ready, how long).
        pub fast_times: Vec<(u64, u64)>,
        /// The last starts that count for the work mix: (when, kind).
        pub mix_starts: Vec<(u64, String)>,
        /// Lines of the checklist that have their step ([`CheckLine::id`]).
        pub listed: BTreeSet<String>,
        /// Equal yeses to one action ([`super::always`]).
        pub agreed: Vec<super::always::Agreed>,
    }

    pub struct RunRec {
        /// Presentation only. Never used to decide, approve or retry work.
        pub reading: crate::works::reading::Reading,
        pub phase: Phase,
        pub item: Option<String>,
        pub loop_id: Option<String>,
        pub role: Role,
        pub stage: String,
        /// The agent of the file ("" for a program) and what it runs with.
        pub agent: String,
        pub program: String,
        pub model: Option<String>,
        pub effort: Option<String>,
        pub folder: Option<String>,
        pub limit_ms: u64,
        pub uses: Vec<String>,
        /// It has a care place, outside the limits.
        pub care: bool,
        /// Its item is a goal's.
        pub goal: bool,
        /// Its item is an audit finding.
        pub finding: bool,
        pub started_ms: u64,
        pub started_active: u64,
        /// Active time when its start was last asked for.
        pub asked_active: u64,
        /// How often it was asked for again.
        pub asked_again: u32,
        pub beat: Beat,
        /// Active time of its last progress.
        pub beat_active_ms: u64,
        /// What it acts on, when it acts outside.
        pub on: super::lanes::Thing,
        /// The processor time of its whole tree at the begin of a window, with
        /// the active time and the clock then.
        pub cpu_from: Option<(u64, u64, u64)>,
        /// It did the same as often as its stage permits: how often then, and
        /// the active time.
        pub same_since: Option<(u32, u64)>,
        /// The line, when it was ended for that.
        pub same: String,
        /// The standing approval that it uses.
        pub standing: Option<String>,
        /// The person's yes that it works with ([`ItemRec::yes`]).
        pub yes: Option<String>,
        /// What it uses up when it starts work that acts outside: that yes, or
        /// its place in the log of the approval. Empty: nothing.
        pub spends: String,
        pub kill: Option<Why>,
        pub kill_active: u64,
        /// The conversation to continue.
        pub resume: Option<String>,
        pub again: Option<Again>,
        /// Planner: why it runs.
        pub whys: Vec<PlanWhy>,
        /// Loops: the start that it takes the place of.
        pub due: Option<LoopDue>,
        /// A runner had it: it never starts a second time.
        pub seen: bool,
        /// Active time since which nobody can say how it is, and why.
        pub unknown_since: Option<u64>,
        pub unknown: String,
        /// It has ended, and its result waits for the end of these runs.
        pub waits_for: Vec<String>,
    }

    pub struct LoopDue {
        pub since_ms: u64,
        /// It was interrupted and runs once more.
        pub again: bool,
        /// Its runner did not come, so often in a row; the active time before
        /// which it does not start.
        pub lost: u32,
        pub not_before: u64,
        /// It put itself off: how often in a row, when it began, and (from,
        /// until) in wall time.
        pub put_off: u32,
        pub put_off_since: Option<u64>,
        pub later: Option<(u64, u64)>,
    }

    /// The owner is here.
    pub struct Live {
        pub until_active: u64,
        pub since_ms: u64,
        pub request: String,
    }

    pub struct Failure {
        pub active_ms: u64,
        pub item: String,
        pub text: String,
    }

    pub struct AlertRec {
        pub kind: AlertKind,
        pub text: String,
        pub since_ms: u64,
        pub told_ms: u64,
        /// What it says is still true.
        pub on: bool,
    }

    /// A new content of a file that must stay as it is ("": it is gone).
    pub struct ToldFile {
        pub content: String,
        /// When it was seen first.
        pub active_ms: u64,
    }

    pub struct AskedRec {
        pub new: NewAsk,
        pub why: AskWhy,
        /// The item, loop or kind of work that waits.
        pub of: String,
        pub active_ms: u64,
        /// What a yes is for ([`super::lanes::yes_for`]), when it was asked.
        pub yes_for: String,
        /// What its action worked on then.
        pub thing: Thing,
    }

    /// What is true now. `items` must be complete: without a readable todo
    /// book there is no decision, because an item that is missing is closed.
    pub struct Facts {
        /// The effective file: only approved commands.
        pub file: EngineFile,
        /// What is not approved, readable.
        pub waits: Vec<String>,
        pub approved: bool,
        /// Open todos: goals, requests and steps. Read after `done`, so that
        /// what an effect did is in them.
        pub items: Vec<WorkItem>,
        /// Every run that the state has as not ended, and folders of others.
        pub runs: BTreeMap<String, RunFact>,
        /// Conversation ids, by run, as soon as they are known.
        pub sessions: BTreeMap<String, String>,
        /// What code saw of a finished run.
        pub seen: BTreeMap<String, Seen>,
        pub resources: BTreeMap<String, ResourceFact>,
        pub guards: BTreeMap<String, Option<f64>>,
        /// What is wrong with a helper program of the file.
        pub helpers: BTreeMap<String, String>,
        /// By agent program.
        pub meters: BTreeMap<String, Sample>,
        /// The todo that the owner wants now.
        pub live_request: Option<String>,
        /// The stop files. For the end of an emergency stop the engine deletes
        /// the file and gives the person's act.
        pub stop: Stop,
        pub acts: Vec<PersonAct>,
        pub asks: Asks,
        /// With each use whose log line is done.
        pub standing: Vec<Standing>,
        /// (item, check) that passed outside the stages.
        pub passed: Vec<(String, String)>,
        /// By todo: how the check of its `merge_after` is that did not pass.
        /// Nothing here: nobody knows it.
        pub checks: BTreeMap<String, super::lanes::CheckIs>,
        /// The keys of [`KeeperState::steps`] whose todo is in the book, but is
        /// no open item: a proposal, or one that comes back later.
        pub proposed: BTreeSet<String>,
        /// Keys of effects that are done.
        pub done: BTreeSet<String>,
        /// Effects that can never be done, and why.
        pub refused: BTreeMap<String, String>,
        /// Kinds of events since the last tick.
        pub events: Vec<String>,
        /// Todos that a person closed with a verdict in the last days.
        pub judged: Vec<WorkItem>,
        /// The highest run number that the todo book knows of this factory
        /// (0: none). New runs come after it, also when their folders and the
        /// state are lost.
        pub last_run: u64,
        /// The lines of the checklist; `None`: there is none, or nobody can
        /// read it now.
        pub checklist: Option<Vec<CheckLine>>,
        /// Runs of steps that the state does not know, because the last state
        /// was lost, and those that an [`ItemRec::ran`] names.
        pub lost_runs: BTreeMap<String, LostRun>,
        /// What the starts of open steps used up ([`RunRec::spends`]), and which
        /// run it was, from the list that is on the disk before each start.
        pub spent: BTreeMap<String, String>,
        /// The number of the newest entry of that list.
        pub spent_seq: u64,
        /// The list is not certainly the last one: it is older than what this
        /// state knows of it, or damaged. What it does not name can have run.
        pub spent_unsure: bool,
    }

    /// What is known of a run that the state lost.
    pub struct LostRun {
        /// `None`: nobody can say whose it is, so it can be the run of any step.
        pub item: Option<String>,
        /// It can still work.
        pub open: bool,
        /// When something was last known of it.
        pub last_ms: Option<u64>,
        /// It left this result; without one, nobody knows how far it came.
        pub result: Option<String>,
        /// What its report says that it did.
        pub hint: LaneHint,
        /// It is certainly a run of its step, and works or left a report: the
        /// records of both when it started. It is taken back.
        pub back: Option<Back>,
    }

    /// What the list of the starts keeps of a run that acts outside.
    pub struct Back {
        pub run: RunRec,
        pub item: ItemRec,
    }

    /// Something that somebody did in a window, with a command or a message.
    pub struct PersonAct {
        /// Done once for each id.
        pub id: String,
        pub by: Actor,
        pub act: Act,
    }

    /// An effect goes out until its key is in [`Facts::done`]. Doing it a
    /// second time with the same key changes nothing.
    pub struct Effect {
        pub key: String,
        pub what: What,
    }
}

/// Why the Keeper asks: it says what an answer does.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AskWhy {
    /// May it start?
    #[default]
    Start,
    /// Its tries are used.
    Failed,
    /// Is the finished work right?
    Finished,
    /// It waits for something that will not come.
    Need,
    Blocked,
    /// The Planner found no step for a request.
    Empty,
    /// "Keep this loop?"
    Keep,
    /// "This kind of work one lane down?"
    Offer,
    /// "Did this happen as approved?" `of`: the approval and the run.
    Place,
    /// A file that must stay as it is changed, and nobody knows who did it.
    File,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stop {
    #[default]
    No,
    Pause,
    Now,
    Emergency,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Act {
    #[default]
    Nothing,
    Control(ControlAct),
    Loop { id: String, act: LoopAct },
    Queue { item: String, act: QueueAct },
    /// *Good* or *Not right*.
    Verdict { item: String, good: bool, comment: String },
    /// The answer to "one lane down?".
    Offer { kind: String, accept: bool },
    /// An agent program was signed in, or a person says "try again".
    TryNow { program: String },
    /// The same for many items.
    QueueMany { items: Vec<String>, act: QueueAct },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum Action {
    /// Start the runner of this run (a second start is harmless).
    Start(String),
    /// End this run. One that no runner has yet is made void.
    Kill(String, Why),
    Apply(Effect),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum What {
    Todo(Vec<TodoOp>),
    Ask(NewAsk),
    Taken(Taken),
    Alert { fold: String, kind: AlertKind, text: String },
    /// The brief of this local day.
    Brief(String),
    LoopEvent { id: String, result: LoopResult },
    /// The line, and the use (or its outcome) in the approval.
    StandingLog(LogLine),
    /// A message to whoever sent the request.
    TellSender { item: String, text: String },
    /// New todos, all in one change of the book. Todo n (from 1) gets
    /// `<key>#<n>` as its [`WorkItem::made_by`]; `#n` in its needs is such a
    /// step. `propose`: only proposals. `by`: "planner" or the loop.
    Steps { steps: Vec<PlannedStep>, propose: bool, by: String },
    /// A worker proposes a standing approval: it opens nothing.
    Propose { action: super::standing::StandingAction, why: String, by: String },
    /// The approval ends.
    StandingEnd { id: String, why: String },
    /// The ask with this key is taken back: nothing waits for it any more.
    Withdraw(String),
    /// An agent answers what the person asked back ([`super::asks::Asks::questions`]).
    AnswerBack { question: String, text: String },
    /// The words of a question of the person are not clear ([`super::told`]).
    Unclear { question: String, text: String },
}

impl Default for What {
    fn default() -> Self {
        What::Todo(Vec::new())
    }
}

impl RunRec {
    /// What [`Outcome::NoProgress`] means here.
    pub fn no_progress(&self) -> String {
        if self.same.is_empty() { "it gave no sign of life for a long time".into() } else { format!("it did the same again and again without progress (\"{}\")", self.same) }
    }

    /// It has not ended, as far as the state knows.
    pub fn active(&self) -> bool {
        !matches!(self.phase, Phase::Ended(_))
    }

    /// The program of a loop: no agent runs in it.
    pub fn plain_loop(&self) -> bool {
        self.role == Role::Loop && self.agent.is_empty()
    }
}

impl KeeperState {
    /// Saved permission still belongs to this maker or checker. A delayed
    /// runner can arrive after the decision that closed or held its step.
    pub fn step_ready(&self, id: &str, run: &RunRec) -> bool {
        !self.emergency && self.engine == Engine::Running && run.active() && run.kill.is_none()
            && self.items.get(id).is_some_and(|item| item.hold.is_none() && item.aside.is_none() && item.finished.is_none()
                && item.stage == run.stage && (run.yes.is_none() || run.yes == item.yes))
    }

    /// Atelier stops new work for a reason. A pause of a person gets the
    /// reason too: who ends that pause must see it.
    pub fn pause(&mut self, by: &str, why: String, since_ms: u64) {
        match &mut self.engine {
            Engine::Running => self.engine = Engine::Paused { by: by.to_owned(), why, since_ms },
            Engine::Paused { by: old, why: said, .. } if said.is_empty() => (*old, *said) = (by.to_owned(), why),
            _ => {}
        }
    }

    /// A lost state knew more than this one of the run: its number comes after
    /// `next`, or it is only kept for the use of an approval.
    pub fn may_have_lost(&self, id: &str, next: u64) -> bool {
        !self.runs.contains_key(id) && (Self::run_number(id) >= next || self.items.values().any(|rec| rec.logged.as_ref().is_some_and(|(_, run, _)| run == id)))
    }

    /// The number of a run id (`r12`).
    pub(crate) fn run_number(id: &str) -> u64 {
        id.strip_prefix('r').and_then(|n| n.parse().ok()).unwrap_or(0)
    }

    /// Whether an effect still waits.
    pub(crate) fn waits_for(&self, key: &str) -> bool {
        self.outbox.iter().any(|e| e.key == key)
    }
}
