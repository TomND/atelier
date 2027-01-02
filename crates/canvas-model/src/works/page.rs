//! The factory page as the service sends it: a small projection of its
//! stores, never the stores themselves. Lists are cut by the service (the
//! `*_total` fields count everything); times are Unix milliseconds of the
//! service's clock.

use serde::{Deserialize, Serialize};

#[test]
fn old_factory_pages_omit_the_optional_source_index() {
    let old: FactoryPage = serde_json::from_str(r#"{"id":"older"}"#).unwrap();
    let json = serde_json::to_value(old).unwrap();
    for key in ["queue_counts", "need_counts", "work_sources", "backlog_total"] { assert!(json.get(key).is_none()); }
}

#[test]
fn requests_without_a_goal_keep_the_old_json() {
    let old: RequestView = serde_json::from_str(r#"{"id":"weekly"}"#).unwrap();
    assert!(old.goal.is_empty());
    assert!(serde_json::to_value(&old).unwrap().get("goal").is_none());
    let linked = RequestView { goal: "digest".into(), ..old };
    let back: RequestView = serde_json::from_value(serde_json::to_value(&linked).unwrap()).unwrap();
    assert_eq!(back.goal, "digest");
}

use super::{BudgetMode, DoneState, Finding, LoopAct, LoopKind, LoopResult, LoopSource, LoopState, NoteState, Stake};

data! {
    /// Every factory of the open canvas.
    pub struct WorksPage {
        /// The canvas's id: a window ignores the page of another canvas.
        pub canvas: String,
        /// The service's clock when it was sent (not a change of the page).
        pub sent_ms: u64,
        /// At most 50: connected factories, then plain groups, each by name.
        pub factories: Vec<FactoryPage>,
        /// Groups that did not fit (connected factories come first).
        pub more: u32,
        pub unconnected: Vec<Unconnected>,
        /// This window cannot approve or answer ([`Op::decides`](super::Op::decides)):
        /// the service does not know which program it is.
        pub look_only: bool,
    }

    /// A `factory.yaml` that is not connected, or changed since it was approved.
    pub struct Unconnected {
        pub group: String,
        pub name: String,
        pub path: String,
        /// Of the parts to approve.
        pub fingerprint: String,
        /// Programs, arguments, folders and controls, readable.
        pub parts: Vec<String>,
        pub difference: Vec<String>,
        pub findings: Vec<Finding>,
    }

    pub struct FactoryPage {
        /// [`key`](super::key).
        pub id: String,
        /// The canvas group's id.
        pub group: String,
        pub name: String,
        pub source: PageSource,
        /// The factory's word for a round.
        pub round_label: String,
        pub layout: super::layout::Layout,
        pub chat: OverviewChat,
        pub feedback: Vec<super::feedback::Thread>,
        pub feedback_enabled: bool,
        /// The group's folder on the service's machine.
        pub folder: String,
        pub state: RunState,
        /// One sentence.
        pub summary: String,
        pub fresh: Fresh,
        /// What could not be read, a sentence each: with one, an empty list
        /// of what went wrong does not say "nothing".
        pub gaps: Vec<String>,
        /// The todo book could not be read: requests, goals, results and
        /// ideas are not known.
        pub todos_unknown: bool,
        /// The open rounds, newest first (2).
        pub rounds: Vec<RoundView>,
        /// Finished work outside a round (50).
        pub ready: Vec<ReadyView>,
        pub ready_total: u32,
        pub build_waits: std::collections::BTreeMap<String,String>,
        /// What waits for the person (50).
        pub needs: Vec<NeedView>,
        pub needs_total: u32,
        /// Answers of today (20).
        pub answered: Vec<AnsweredView>,
        /// What went wrong (20).
        pub wrong: Vec<WrongView>,
        pub wrong_total: u32,
        /// Done without the person since the last brief (50).
        pub handled: Vec<HandledView>,
        pub handled_total: u32,
        /// The weekly check: some of those to look at (2).
        pub check: Vec<HandledView>,
        /// The person's requests (50).
        pub requests: Vec<RequestView>,
        pub requests_total: u32,
        /// Chat requests whose account matches this factory's approved owner list.
        pub verified_inputs: Vec<String>,
        /// Why each ranked step is here, before applying a source filter.
        pub plan_reasons: std::collections::BTreeMap<String, String>,
        /// Open decisions before limiting the page, excluding result reviews.
        pub decisions_total: Option<u32>,
        pub goals: Vec<GoalView>,
        pub goals_limit: u32,
        /// 12.
        pub stages: Vec<StageView>,
        /// Runs at work (50).
        pub runs: Vec<RunView>,
        pub runs_total: u32,
        /// 20.
        pub failed: Vec<RunView>,
        pub failed_total: u32,
        /// Finished runs: only their number is sent.
        pub finished_total: u32,
        /// Work that waits, and why (50).
        pub waits: Vec<WaitView>,
        pub waits_total: u32,
        /// 100.
        pub loops: Vec<LoopView>,
        /// 100.
        pub rules: Vec<RuleView>,
        pub rules_file: String,
        /// 24.
        pub tiles: Vec<TileView>,
        pub controls: Vec<ControlView>,
        pub health: HealthView,
        /// Of the factory's file.
        pub findings: Vec<Finding>,
        /// The last start or end of a run, answer or loop.
        pub last_activity_ms: u64,
        /// The person works along until then (0: no).
        pub live_until_ms: u64,
        /// The emergency stop is on.
        pub emergency: bool,
        pub standing: Vec<StandingView>,
        pub resources: Vec<ResourceView>,
        /// Something that can need the person could not be read (the todo book
        /// too): `needs` is not all.
        pub needs_unknown: bool,
        /// The todos that wait and are not on hold, in the order in which
        /// they start (200).
        pub queue: Vec<String>,
        pub queue_total: u32,
        /// Origin of displayed work, keyed by todo or question id. Never a permission.
        pub work_sources: std::collections::BTreeMap<String, String>,
        pub queue_counts: std::collections::BTreeMap<String, u32>,
        /// Keeper's Ready set intersected with this queue. None means unknown.
        pub eligible_counts: Option<std::collections::BTreeMap<String, u32>>,
        pub eligible: Vec<String>,
        pub need_counts: std::collections::BTreeMap<String, u32>,
        pub backlog_total: u32,
        /// The todos on hold or put aside, those with one reason together,
        /// most first (50; the last one has all other reasons).
        pub held: Vec<HeldView>,
        pub held_total: u32,
        /// Finished work where the worker says that a user sees nothing of it
        /// (50). It is not in `ready` and not in `needs`, nor in their totals.
        pub quiet: Vec<ReadyView>,
        pub quiet_total: u32,
    }

    pub struct HeldView {
        pub ids: Vec<String>,
        pub why: String,
        /// Who holds them (empty: a person).
        pub by: String,
        /// When it ends by itself (0: not known, or only a person ends it).
        pub until_ms: u64,
        /// Put aside, not on hold.
        pub aside: bool,
    }

    /// A standing approval: an action allowed until a time.
    pub struct StandingView {
        pub id: String,
        pub rev: u64,
        pub text: String,
        pub why: String,
        /// Who asked for it.
        pub by: String,
        pub granted: bool,
        pub until_ms: u64,
        pub uses: u32,
        pub last_ms: u64,
        /// How often it may be used on one day (0: not known).
        pub per_day: u32,
    }

    /// Something only one can use at a time.
    pub struct ResourceView {
        pub id: String,
        pub name: String,
        /// Who has it (empty: free).
        pub by: String,
        pub until_ms: u64,
        pub ready: bool,
        /// Since when that one has it (0: not known, or free).
        pub since_ms: u64,
        /// The person has it until then, or gets it after the run that has it
        /// now (0: the person did not claim it).
        pub yours_until_ms: u64,
    }

    /// The status file of a factory that another program runs, as it is
    /// understood (its reader maps the file's own words to these).
    pub struct WatchedStatus {
        pub at_ms: u64,
        pub state: String,
        pub summary: String,
        pub stages: Vec<StageView>,
        pub runs: Vec<RunView>,
        pub waits: Vec<WaitView>,
        pub loops: Vec<LoopView>,
        pub requests: Vec<RequestView>,
        /// Entries left out.
        pub more: u32,
    }

    pub struct RoundView {
        pub id: String,
        pub title: String,
        pub started_ms: u64,
        pub build: String,
        pub notes: Vec<NoteView>,
        pub total: u32,
    }

    pub struct NoteView {
        pub id: String,
        /// The request made from it, and that request's `rev`.
        pub todo: String,
        pub rev: u64,
        pub words: String,
        pub state: NoteState,
        pub try_it: String,
        pub stage: String,
        /// The ask about it ([`NeedView::id`]).
        pub need: String,
        pub picture: String,
        pub build: String,
    }

    /// Finished work the person can try.
    pub struct ReadyView {
        pub id: String,
        pub rev: u64,
        pub title: String,
        pub try_it: String,
        pub goal: String,
        pub undo: bool,
        /// What the agents said about it, a line each.
        pub said: String,
        pub proof: Vec<ProofView>,
        /// So many steps wait for it.
        pub holds_up: u32,
    }

    /// What shows a result.
    pub struct ProofView {
        pub text: String,
        /// The file or the address that opens (empty: it cannot be opened).
        pub open: String,
    }

    /// Something only the person can settle.
    pub struct NeedView {
        pub id: String,
        /// The latest step note, separate from the reason for asking.
        pub context: String,
        pub rev: u64,
        pub kind: NeedKind,
        pub title: String,
        pub reason: String,
        pub choices: Vec<String>,
        /// An index of `choices` (from 0).
        pub recommended: Option<u8>,
        pub no_answer: String,
        pub undo: bool,
        /// Who asks, as the service knows it.
        pub by: String,
        pub at_ms: u64,
        pub goal: String,
        pub todo: String,
        /// The box on the canvas.
        pub node: String,
        pub round: String,
        /// How much work waits for it.
        pub holds_up: u32,
        pub difference: Vec<String>,
        /// The hard limits that a yes opens (`Unknown` is one): it is read first.
        pub stakes: Vec<Stake>,
        /// It takes one of its choices only: no note, no question back.
        pub choices_only: bool,
        /// What the person asked back, and what an agent said to it.
        pub talk: Vec<String>,
        pub proof: Vec<ProofView>,
        /// Many equal questions are one: each line is a question of its own,
        /// oldest first, and stands nowhere else. `choices` are those of
        /// every line; the list itself has no revision and takes no answer.
        pub lines: Vec<NeedView>,
        /// So many more of them are open and not shown.
        pub more: u32,
        /// No other step goes on before these answers.
        pub first: bool,
    }

    pub struct AnsweredView {
        pub id: String,
        pub title: String,
        pub answer: String,
        pub at_ms: u64,
        /// It can still be taken back.
        pub undo: bool,
    }

    pub struct WrongView {
        pub id: String,
        pub text: String,
        /// What stands at the right of its line.
        pub right: String,
        pub at_ms: u64,
        pub target: PageTarget,
    }

    pub struct HandledView {
        pub id: String,
        pub text: String,
        pub proof: String,
        pub at_ms: u64,
        pub undo: bool,
        /// The note with its log (a path).
        pub log: String,
    }

    pub struct OverviewChat {
        pub activity: Vec<ThreadAct>,
        pub context_ms: u64,
        pub terminal: bool,
        pub model: String,
        pub agent: String,
        pub program: String,
        pub session: String,
        pub turns: Vec<ChatTurn>,
        pub state: String,
        pub partial: String,
    }

    pub struct ThreadAct {
        pub session: String,
        pub at_ms: u64,
        pub action: String,
        pub ok: bool,
    }

    pub struct ChatTurn {
        pub looking_at: String,
        pub topic: String,
        pub id: String,
        pub request: String,
        pub text: String,
        pub answer: String,
        pub actions: Vec<String>,
        pub at_ms: u64,
    }

    pub struct RequestView {
        pub id: String,
        /// Parent goal, when known. Older services send only goal totals.
        pub goal: String,
        pub title: String,
        /// The person's own words.
        pub words: String,
        pub state: NoteState,
        pub stage: String,
        /// Steps done, of all.
        pub done: u8,
        pub of: u8,
        pub at_ms: u64,
        /// It asks something. It is no todo, and `id` is of the question.
        pub question: bool,
        /// What an agent said to a question.
        pub answer: Option<NoteAnswer>,
    }

    pub struct NoteAnswer {
        pub text: String,
        pub at_ms: u64,
    }

    pub struct GoalView {
        pub id: String,
        pub title: String,
        pub text: String,
        /// Nothing works on it.
        pub rests: bool,
        pub done_when: Vec<GoalLine>,
        /// Its requests.
        pub open: u32,
        pub in_work: u32,
        pub ready: u32,
        pub steps: u32,
        pub steps_in_work: u32,
        pub steps_blocked: u32,
        /// Ids of [`RunView`] and [`LoopView`].
        pub runs: Vec<String>,
        pub loops: Vec<String>,
    }

    /// A line of a goal's "done when", with its proof as text.
    pub struct GoalLine {
        pub text: String,
        pub state: DoneState,
        pub proof: String,
    }

    pub struct StageView {
        pub id: String,
        pub name: String,
        pub running: u32,
        pub limit: u32,
        pub waiting: u32,
        pub failed: u32,
        pub today: u32,
        pub full: bool,
    }

    pub struct RunView {
        pub id: String,
        /// Older live lists imply Running unless the status is uncertain.
        #[serde(deserialize_with = "run_state")]
        pub state: Option<RunState>,
        /// Watched status only: relative to the group folder, read by the service.
        pub transcript: String,
        pub title: String,
        pub stage: String,
        pub agent: String,
        pub since_ms: u64,
        /// The last sign of life.
        pub seen_ms: u64,
        /// The box on the canvas, if it has one.
        pub node: String,
        pub todo: String,
        /// The id of a [`GoalView`], or empty.
        pub goal: String,
        pub tries: u8,
        pub of: u8,
        pub error: String,
    }

    pub struct WaitView {
        pub id: String,
        pub title: String,
        pub why: String,
        pub since_ms: u64,
    }

    pub struct LoopView {
        pub id: String,
        pub name: String,
        /// Who runs it.
        pub source: LoopSource,
        pub kind: LoopKind,
        pub state: LoopState,
        pub late_ms: u64,
        pub missed: u32,
        /// When it runs, readable.
        pub schedule: String,
        pub why: String,
        pub last_ms: u64,
        pub next_ms: u64,
        pub grace_ms: u64,
        /// 1 to 3 (0: not known).
        pub freedom: u8,
        /// Oldest first (30).
        pub history: Vec<LoopResult>,
        /// Oldest first (60).
        #[serde(with = "crate::works::finite::list")]
        pub numbers: Vec<f64>,
        pub unit: String,
        pub limit: Option<f64>,
        /// The last result's line.
        pub last: String,
        /// Its last report (an id).
        pub report: String,
        pub goal: String,
        /// "Keep it?" waits for an answer.
        pub keep_it: bool,
        /// What the person can do with it.
        pub can: Vec<LoopAct>,
    }

    pub struct RuleView {
        pub text: String,
        pub path: String,
        pub heading: String,
        pub since_ms: u64,
        /// Declared by the file, not permission or verified identity.
        pub author: String,
        pub written: String,
        pub enforced: bool,
    }

    pub struct TileView {
        pub id: String,
        pub title: String,
        pub kind: TileKind,
        /// The name of its file.
        pub source: String,
        pub path: String,
        pub at_ms: u64,
        /// The file's size and time: the client reads the file again when it moves.
        pub rev: String,
        /// On the calm view (only a person puts it there).
        pub pinned: bool,
        pub body: TileBody,
        pub error: String,
    }

    pub struct ListLine {
        pub state: LineState,
        pub text: String,
        pub right: String,
    }

    pub struct Picture {
        pub path: String,
        pub title: String,
        pub text: String,
    }

    pub struct ControlView {
        pub id: String,
        pub name: String,
        pub on: bool,
    }

    pub struct HealthView {
        /// None on older services and factories run by another engine.
        pub rule_answers: Option<Vec<String>>,
        pub rights: Vec<String>,
        /// The chain from the system's watch entry to the workers.
        pub links: Vec<LinkView>,
        /// 20.
        pub repairs: Vec<RepairView>,
        pub budgets: Vec<BudgetView>,
        pub guards: Vec<GuardView>,
        pub kept_places: String,
        pub machine: MachineView,
    }

    pub struct MachineView {
        pub load_percent: Option<Reading>,
        pub disk_free_bytes: Option<Reading>,
        pub memory_free_bytes: Option<Reading>,
    }

    pub struct Reading {
        pub value: u64,
        pub at_ms: u64,
    }

    pub struct LinkView {
        /// `keeper` is the Keeper: its time says how fresh the page is.
        pub name: String,
        pub state: LinkState,
        pub note: String,
        pub seen_ms: u64,
        pub old_after_ms: u64,
    }

    pub struct RepairView {
        pub at_ms: u64,
        pub text: String,
        pub ok: bool,
    }

    pub struct BudgetView {
        /// The agent program.
        pub agent: String,
        pub mode: BudgetMode,
        /// 0 to 1 (`None`: not known).
        pub used: Option<f32>,
        #[serde(with = "crate::works::finite::share")]
        pub reserve: f32,
        pub until_ms: u64,
        pub reason: String,
        /// It gives no places as the plan for an even use: a wait, not trouble
        /// ([`pause`](super::calm::pause)).
        pub rests: bool,
    }

    pub struct GuardView {
        pub name: String,
        pub ok: bool,
        pub text: String,
    }
}

words! {
    /// Where a page comes from.
    pub enum PageSource {
        /// Atelier's Keeper runs it.
        Engine,
        /// Another program runs it; Atelier reads its status file.
        Watched,
        /// A group without a factory.
        Group,
    }

    pub enum RunState {
        Running,
        Idle,
        Paused,
        /// The budget or a guard holds new work.
        Held,
        Stopped,
        Failed,
    }

    pub enum NeedKind {
        Decide,
        Approve,
        Do,
        Proposal,
        Review,
        Message,
        Loop,
        /// An action that the factory wants to do without asking.
        Standing,
    }

    pub enum TileKind {
        Number,
        Graph,
        Table,
        List,
        Progress,
        Text,
        Gallery,
        Compare,
        Answers,
        Html,
    }

    pub enum LineState { Plain, Ok, Late, Bad, Open, }
    pub enum LinkState { Ok, Late, Bad, Off, }
}

impl RunView {
    /// Older live lists did not send a state.
    pub fn live_state(&self) -> RunState {
        self.state.unwrap_or(if self.error.is_empty() { RunState::Running } else { RunState::Unknown })
    }
}

/// Status writers could already use this field for a different type. Keep
/// the run and mark its state unknown rather than losing the entire row.
fn run_state<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<RunState>, D::Error> {
    let value = serde_json::Value::deserialize(d)?;
    Ok(Some(serde_json::from_value(value).unwrap_or_default()))
}

/// How old the page's facts are. `Unknown` (a word of a newer version) is
/// shown as not known, never as live.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum Fresh {
    #[default]
    Live,
    /// From a file written at `ms`; old after `old_after_ms`.
    At { ms: u64, old_after_ms: u64 },
    #[serde(other)]
    Unknown,
}

/// A place on the page that something leads to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "to", rename_all = "snake_case")]
pub enum PageTarget {
    #[default]
    None,
    Loop { id: String },
    Run { id: String },
    Report { id: String },
    Todo { id: String },
    Goal { id: String },
    Health,
    #[serde(other)]
    Unknown,
}

/// What a tile shows. `value`, `done` and `of` are NaN when the sender had no
/// number: show that it is not known, never 0.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum TileBody {
    #[default]
    None,
    Number { #[serde(with = "super::finite::number")] value: f64, #[serde(default)] unit: String, #[serde(default)] limit: Option<f64>, #[serde(default)] text: String },
    Graph { #[serde(with = "super::finite::list")] values: Vec<f64>, #[serde(default)] unit: String, #[serde(default)] limit: Option<f64> },
    Table { head: Vec<String>, rows: Vec<Vec<String>>, #[serde(default)] total: u32 },
    List { lines: Vec<ListLine>, #[serde(default)] total: u32 },
    Progress { #[serde(with = "super::finite::number")] done: f64, #[serde(with = "super::finite::number")] of: f64, #[serde(default)] text: String },
    Text { markdown: String },
    Pictures { items: Vec<Picture> },
    /// The answer buttons of an ask ([`NeedView::id`]).
    Ask { id: String },
    /// The client reads the tile's `path`.
    Page,
    #[serde(other)]
    Unknown,
}
