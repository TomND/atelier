//! The parts of `factory.yaml` that only the Keeper needs. The base types
//! ([`FactoryFile`]) are shared with the windows; these are not.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::works::{BudgetMode, FactoryFile};

use super::{HOUR, LOOP_LIMIT_MS, MIN, PLANNER_LIMIT_MS, QUIET_MS, RUN_LIMIT_MS};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct KeepSpec {
    pub runs_ms: u64,
    pub failed_ms: u64,
    pub records_ms: u64,
    pub size_gb: u32,
}

impl Default for KeepSpec {
    fn default() -> Self {
        Self { runs_ms: 30 * super::DAY, failed_ms: 90 * super::DAY, records_ms: 7 * super::DAY, size_gb: 5 }
    }
}

data! {
    /// The whole file as it is understood.
    pub struct EngineFile {
        pub base: FactoryFile,
        pub more: EngineSpec,
    }

    /// Settings beside the base file; agents, stages and loops by their id.
    pub struct EngineSpec {
        pub lead_brief: bool,
        pub agents: BTreeMap<String, AgentMore>,
        pub stages: BTreeMap<String, StageMore>,
        pub loops: BTreeMap<String, LoopMore>,
        pub planner: PlannerSpec,
        /// Approved folders outside the group's folder.
        pub folders: Vec<String>,
        /// Kind of action → the only stage that does it.
        pub roles: BTreeMap<String, String>,
        pub resources: BTreeMap<String, ResourceSpec>,
        pub guards: Vec<GuardSpec>,
        /// Places outside the limits, only for repair work.
        pub care_places: u32,
        /// By agent program.
        pub budget: BTreeMap<String, BudgetMore>,
        pub live: LiveSpec,
        pub limits: MoreLimits,
        pub alerts: Vec<AlertSpec>,
        pub helpers: Vec<HelperSpec>,
        pub emergency: Option<Program>,
        /// Names of programs that a clean-up leaves alone.
        pub never_stop: Vec<String>,
        /// Variables of each run, agent or program; an agent's own value wins.
        pub env: BTreeMap<String, String>,
        /// Starts of runs with an agent program, in all.
        pub starts: StartLimits,
        /// One limit for several stages.
        pub pools: Vec<PoolSpec>,
        /// Chat (small letters) → the accounts there that are the person who
        /// owns the factory: exact ids, never names. Default: nobody.
        pub owners: BTreeMap<String, Vec<String>>,
        /// Those of [`EngineSpec::owners`] whose messages the service accepts
        /// at once (`accept: at-once`). Default: nobody's.
        pub at_once: BTreeMap<String, Vec<String>>,
        /// Folders where others write, too (`shared: true`): `.` is the group's
        /// own. A change there counts for a run only when the run did it.
        pub shared: Vec<String>,
        /// `features: round`: a finished new feature that the owner asked for
        /// is no question at its end; it stands with the work to look at.
        pub features_round: bool,
        /// Chat → account → what the owner may do from there (`may`), beside
        /// asking for work. Default: nothing.
        pub may: BTreeMap<String, BTreeMap<String, Vec<May>>>,
        /// Top-level `may`: capabilities of this factory, not chat accounts.
        pub rights: Vec<String>,
        /// Programs that tell the owner something outside Atelier.
        pub messages: Vec<MessageSpec>,
        pub keep: KeepSpec,
        /// `None`: small requests go the way of the others.
        pub fast: Option<FastSpec>,
        /// Kind of work → its share of the starts ([`super::mix`]).
        pub mix: BTreeMap<String, f32>,
        /// A list of the project whose open lines become steps
        /// ([`super::checklist`]).
        pub checklist: Option<String>,
    }

    pub struct HelperSpec {
        pub id: String,
        pub program: Vec<String>,
        /// Starts in one hour, including the first.
        pub restart: u32,
    }

    /// Small requests of the owner start a worker at once ([`super::fast`]).
    pub struct FastSpec {
        pub stage: String,
        /// Of its run.
        pub limit_ms: u64,
        /// From the words of the owner to "ready for you".
        pub target_ms: u64,
    }

    /// So many runs at a time in all its stages together, whatever the mix.
    /// Each stage keeps its own limit too.
    pub struct PoolSpec {
        pub id: String,
        pub name: String,
        pub limit: u32,
        pub stages: Vec<String>,
    }

    /// A program with its arguments, and how long it may take.
    pub struct Program {
        pub program: Vec<String>,
        pub limit_ms: u64,
    }

    pub struct AgentMore {
        /// Models that a step or a mode may choose, the cheapest first.
        pub models: Vec<String>,
        pub efforts: Vec<String>,
        pub effort: Option<String>,
        pub add_folders: Vec<String>,
        /// Names of tools.
        pub denied: Vec<String>,
        pub env: BTreeMap<String, String>,
        /// Variable → name in the store.
        pub secrets: BTreeMap<String, String>,
        pub prompt_by: PromptBy,
        pub priority: Priority,
    }

    pub struct StageMore {
        /// A template (a file).
        pub prompt: Option<String>,
        /// Reads a finished run and can flag it.
        pub check: Option<Program>,
        /// One-user resources.
        pub uses: Vec<String>,
        /// Waits while a person works along.
        pub long: bool,
        /// Its runs take no place of the budget's mode (`places: false`): a
        /// thing with one user limits them already. Slow and the reserve hold
        /// them as other work. A part of the approval, with its limit.
        pub without_place: bool,
        pub limit_ms: u64,
        /// Missing uses the usual limit; zero turns the check off.
        pub repeat_limit: Option<u32>,
        pub model: Option<String>,
        pub effort: Option<String>,
        /// Programs that run one after the other, in place of an agent. The
        /// limit of the run is for all of them.
        pub commands: Vec<Program>,
    }

    pub struct LoopMore {
        /// Loops whose good result comes first.
        pub after: Vec<String>,
        pub uses: Vec<String>,
        pub long: bool,
        pub care: bool,
        pub limit_ms: u64,
        /// It also runs in a pause: a watcher that runs a program, so no agent
        /// starts. A stop and an emergency hold it like all others.
        pub during_pause: bool,
    }

    pub struct ResourceSpec {
        pub id: String,
        pub name: String,
        /// While one of these programs runs outside the factory, it is in use.
        pub outside: Vec<String>,
        pub ready: Option<Program>,
        /// The loop that repairs it.
        pub repair: Option<String>,
    }

    pub struct GuardSpec {
        pub id: String,
        pub watch: Watch,
        pub floor: f64,
        /// `None`: 1.5 × the floor.
        pub early: Option<f64>,
        /// Empty: all.
        pub stages: Vec<String>,
        pub except: Vec<String>,
        /// The loop that runs at the early level.
        pub start: Option<String>,
        /// Its loop also runs while a person works along.
        pub urgent: bool,
    }

    pub struct BudgetMore {
        pub meter: Option<Program>,
        /// `None`: 1 minus the reserve.
        pub cap: Option<f32>,
        pub modes: Vec<(BudgetMode, ModeSpec)>,
    }

    pub struct ModeSpec {
        pub places: Option<u32>,
        pub planner_every_ms: Option<u64>,
        pub model: Option<String>,
    }

    pub struct AlertSpec {
        pub kinds: Vec<AlertKind>,
        pub run: Program,
        pub repeat_ms: u64,
    }

    /// A program that sends a message: JSON on its standard input.
    pub struct MessageSpec {
        pub id: String,
        /// Without [`About::Brief`]: `brief.send` names who gets that.
        pub about: Vec<About>,
        pub run: Program,
    }
}

words! {
    /// What an account of the owner may do from a chat.
    pub enum May {
        Pause,
        /// Never over a pause that Atelier made, or a stop.
        Resume,
        /// Its request says that the owner is here.
        Live,
    }

    /// What a message is about.
    pub enum About {
        Question,
        Done,
        Alert,
        Brief,
    }
}

words! {
    /// What an alert is about (`all` only in the file).
    pub enum AlertKind {
        All,
        Wrong,
        Paused,
        Login,
        Guard,
        LongWait,
        Slow,
        Emergency,
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptBy {
    #[default]
    File,
    Stdin,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    #[default]
    Low,
    Normal,
}

/// What a guard looks at.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Watch {
    /// Free space of a drive (GB); empty: the drive of the group's folder.
    Disk(String),
    /// Free memory (GB).
    #[default]
    Memory,
    /// Memory that can still be promised (GB).
    Commit,
    /// A program that prints a number.
    Check(Program),
}

/// Who plans, and how often.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlannerSpec {
    /// The parser puts the first agent here.
    pub agent: Option<String>,
    pub prompt: Option<String>,
    pub every_ms: u64,
    pub min_gap_ms: u64,
    pub limit_ms: u64,
    /// Steps of one plan at most; more is a part of the approval.
    pub steps: u32,
}

impl Default for PlannerSpec {
    fn default() -> Self {
        PlannerSpec { agent: None, prompt: None, every_ms: 2 * HOUR, min_gap_ms: 2 * MIN, limit_ms: PLANNER_LIMIT_MS, steps: 12 }
    }
}

/// How long the person counts as here, and the places that this adds.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LiveSpec {
    pub for_ms: u64,
    pub extra: u32,
}

impl Default for LiveSpec {
    fn default() -> Self {
        LiveSpec { for_ms: 45 * MIN, extra: 1 }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MoreLimits {
    pub long_wait_ms: u64,
    /// Different items that fail in a short time pause the factory.
    pub storm: u32,
    /// More steps than this that wait for their check hold new work.
    pub waiting_checks: Option<u32>,
    /// So many times in a row a worker puts its step off; once more is a
    /// failed try. `None`: after 8 times or 3 days a person is asked.
    pub put_back: Option<u32>,
}

impl Default for MoreLimits {
    fn default() -> Self {
        MoreLimits { long_wait_ms: 24 * HOUR, storm: 4, waiting_checks: None, put_back: None }
    }
}

/// So many runs with an agent program can start, whatever the reason. More is
/// a part of the approval.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct StartLimits {
    pub per_hour: u32,
    pub per_day: u32,
}

/// No file gives more.
pub const MAX_STARTS: StartLimits = StartLimits { per_hour: 150, per_day: 1_500 };

impl Default for StartLimits {
    fn default() -> Self {
        StartLimits { per_hour: 60, per_day: 600 }
    }
}

/// `value`, or `other` when it is not set (0).
fn or(value: u64, other: u64) -> u64 {
    if value == 0 { other } else { value }
}

impl EngineFile {
    pub fn stage(&self, id: &str) -> Option<&crate::works::StageSpec> {
        self.base.stages.iter().find(|s| s.id == id)
    }

    /// Programs do the work of this stage, and no agent.
    pub fn runs_commands(&self, stage: &str) -> bool {
        self.more.stages.get(stage).is_some_and(|s| !s.commands.is_empty())
    }

    /// The stage of this id, when it makes something (and checks nothing).
    pub fn work_stage<'a>(&'a self, id: &str) -> Option<&'a str> {
        self.stage(id).filter(|s| s.checks.is_none()).map(|s| s.id.as_str())
    }

    /// The pools that a stage is in.
    pub fn pools_of<'a, 'b>(&'a self, stage: &'b str) -> impl Iterator<Item = &'a PoolSpec> + use<'a, 'b> {
        self.more.pools.iter().filter(move |p| p.stages.iter().any(|s| s == stage))
    }

    /// How many steps can run at a time at most.
    pub fn all_places(&self) -> u32 {
        let of = |stages: &mut dyn Iterator<Item = &crate::works::StageSpec>| stages.map(|s| s.limit).sum::<u32>();
        let all = of(&mut self.base.stages.iter());
        // A stage in two pools can count for both: never more than that.
        let pools = self.more.pools.iter().map(|p| p.limit.min(of(&mut self.base.stages.iter().filter(|s| p.stages.contains(&s.id))))).sum::<u32>();
        all.min(pools + of(&mut self.base.stages.iter().filter(|s| self.pools_of(&s.id).next().is_none())))
    }

    /// The stage that checks the work of `id`.
    pub fn check_of(&self, id: &str) -> Option<&str> {
        self.base.stages.iter().find(|s| s.checks.as_deref() == Some(id)).map(|s| s.id.as_str())
    }

    pub fn loop_spec(&self, id: &str) -> Option<&crate::works::LoopSpec> {
        self.base.loops.iter().find(|l| l.id == id)
    }

    /// A loop that a repair needs: it has a place of its own.
    pub fn care_loop(&self, id: &str) -> bool {
        let more = &self.more;
        more.loops.get(id).is_some_and(|l| l.care) || more.guards.iter().any(|g| g.start.as_deref() == Some(id)) || more.resources.values().any(|r| r.repair.as_deref() == Some(id))
    }

    /// No progress for this long stops a run of the stage.
    pub fn quiet_ms(&self, stage: &str) -> u64 {
        or(self.stage(stage).map_or(0, |s| s.quiet_ms), QUIET_MS)
    }

    pub fn stage_limit_ms(&self, stage: &str) -> u64 {
        or(self.more.stages.get(stage).map_or(0, |s| s.limit_ms), RUN_LIMIT_MS)
    }

    pub fn repeat_limit(&self, stage: &str) -> u32 {
        self.more.stages.get(stage).and_then(|s| s.repeat_limit).unwrap_or(12)
    }

    pub fn loop_limit_ms(&self, id: &str) -> u64 {
        or(self.more.loops.get(id).map_or(0, |l| l.limit_ms), LOOP_LIMIT_MS)
    }

    /// The program of an agent of the file.
    pub fn program_of(&self, agent: &str) -> Option<&str> {
        self.base.agents.get(agent).map(|a| a.program.as_str())
    }

    /// The agent that plans; `None`: nobody plans.
    pub fn planner_agent(&self) -> Option<&str> {
        let named = self.more.planner.agent.as_deref()?;
        self.base.agents.contains_key(named).then_some(named)
    }
}
