//! The queue: the order of work, and why a piece of work waits.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::todos::{Actor, ActorKind, Level};
use crate::works::{Lane, Proof, QueueAct};

use super::budget::Places;
use super::lanes::{LaneHint, Seen, Thing};
use super::resources::Free;
use super::spec::{EngineFile, ModeSpec};
use super::standing::StandingAction;
use super::talk::{Again, StepSettings};
use super::{DAY, MIN, is_person};

/// The order of work.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemClass {
    /// A person waits for it.
    Live,
    /// Repair of the factory itself.
    Care,
    RoundNote,
    Request,
    Goal,
    #[default]
    Finding,
}

/// How far the thing is that a step waits for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NeedState {
    Open,
    Done,
    Failed,
    Cancelled,
    /// Closed, and its pull request is not merged: its work is not there.
    NotMerged,
    #[default]
    Missing,
}

data! {
    /// An open todo, as the Keeper sees it.
    pub struct WorkItem {
        pub id: String,
        pub title: String,
        pub text: String,
        /// Kind of action or of work (`merge`, `spacing`, …).
        pub kind: String,
        /// The one stage that does it, when its todo names one. The stage
        /// that the file gives to its kind (`roles`) comes first.
        pub stage: Option<String>,
        /// Workers do steps; goals and requests go to the Planner.
        pub level: Level,
        pub class: ItemClass,
        pub goal: Option<String>,
        /// The owner's order of goals.
        pub goal_rank: u32,
        #[serde(with = "crate::works::finite::number")]
        pub rank: f64,
        pub parent: Option<String>,
        pub done_when: Vec<String>,
        pub lane: Option<Lane>,
        /// From the todo relation "blocked by".
        pub needs: Vec<(String, NeedState)>,
        /// It is a person's own, or a step of a person's request.
        pub owner: bool,
        /// Accepted request in this factory, identified by the service, not a hint.
        pub owner_request: Option<String>,
        /// The creator was a worker of this factory.
        pub discovery: bool,
        /// The person wrote it in a chat (or it is a step of such a request).
        /// It has their order and place, and is no yes to anything. Not for a
        /// message that the approved file accepts at once: that is the
        /// person's own request, and only this one question goes.
        pub by_message: bool,
        /// The owner's own request in a window (or of an account that is
        /// accepted at once), or a step that the Planner made for one: not what
        /// an agent put below it, and not a ticket of somebody else.
        pub wanted: bool,
        /// Its words come from outside.
        pub outside: bool,
        /// Its steps that are not closed.
        pub open_steps: u32,
        /// Its steps that are done, as the todo book has them.
        pub closed_steps: u32,
        /// It is finished and waits for a person's judgement.
        pub in_review: bool,
        /// A person's last verdict was "not right", and nothing came after it.
        pub not_right: bool,
        pub text_hash: String,
        pub created_ms: u64,
        /// The step of a plan that made it: `<effect key>#<n>`, n from 1.
        pub made_by: String,
        /// What a person said last about its result.
        pub verdict: Option<Judged>,
        /// What its action works on, when somebody can say it.
        pub thing: Thing,
        /// How its pull requests are at the forge.
        pub forge: super::lanes::PullIs,
        /// Its own pull requests, as its todo has them.
        pub pulls: Vec<String>,
        /// The web addresses of the pull requests that `forge` speaks of.
        pub links: Vec<String>,
        /// Of a finished item that is in review: what ends the review.
        pub review: ReviewBy,
        /// A run or a session of an agent added it, or a step above it: nobody
        /// said what it does, so its words can ask before it starts.
        pub by_agent: bool,
    }

    /// *Good* or *Not right*, with the person's own words. They tell a worker
    /// what to do better; they are never an approval.
    pub struct Judged {
        pub ms: u64,
        pub good: bool,
        pub words: String,
    }

    /// A step does not start until then.
    pub struct Hold {
        pub why: String,
        /// Empty: a person.
        pub by: String,
        pub until: Until,
    }
}

/// Who or what ends the review of a finished item.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewBy {
    /// A person says whether it is good.
    #[default]
    Person,
    /// The merge of its pull request, and nothing else.
    Merge,
    /// Nobody: its pull request was closed, or it has none.
    Nobody,
}

/// What ends a hold.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Until {
    #[default]
    Person,
    Time(u64),
    Step(String),
    Resource(String),
    /// An agent program can work again.
    Budget(String),
}

data! {
    /// What the Keeper remembers of an item.
    pub struct ItemRec {
        pub stage: String,
        /// Failures at this stage and its check, since the last plan.
        pub tries: u32,
        /// Partial results in a row, and in all since the last try.
        pub partial: u32,
        pub partial_all: u32,
        /// A continued conversation failed at its start: the next run is fresh.
        pub crashed_resume: bool,
        /// Interruptions in a row.
        pub interrupted: u32,
        /// Limits of its program in a row, and the program's good runs then.
        pub limits: u32,
        pub limit_good: u64,
        pub settings: StepSettings,
        /// What the Planner or the last worker said about it.
        pub hint: LaneHint,
        pub not_before_ms: Option<u64>,
        /// Put off by a worker or the Keeper: (from, until).
        pub deferred: Option<(u64, u64)>,
        /// How often in a row its worker put it off, and when it began.
        pub put_off: u32,
        pub put_off_since: Option<u64>,
        pub hold: Option<Hold>,
        /// Why it is out of the way.
        pub aside: Option<String>,
        /// The order that a person gave (lower goes first; `None`: 0).
        pub place: Option<i64>,
        /// When it first waited; a try does not change it.
        pub queued_ms: Option<u64>,
        pub long_told_ms: Option<u64>,
        /// The one new plan after its tries was made.
        pub replanned: bool,
        /// Last three errors for diagnosis, independent of the storm time window.
        pub errors: Vec<String>,
        pub diagnosis: String,
        /// The text (its hash) that the Planner planned.
        pub planned: Option<String>,
        /// Requests: it had steps, so without open ones it is finished.
        pub had_steps: bool,
        /// Requests: how many steps the plans gave it since a person judged it,
        /// and how many were done before that; the text (its hash) for
        /// which a person heard that there is no step, and the one that a
        /// person accepted with its only step; how many full plans had no room
        /// for it.
        pub steps: u32,
        pub steps_before: u32,
        pub no_step: Option<String>,
        pub accepted: Option<String>,
        pub left_out: u32,
        /// Requests: why the person judges what the only step did.
        pub judge_why: String,
        pub maker_run: Option<String>,
        /// The standing approval that the last maker used.
        pub used: Option<String>,
        /// (agent, conversation id) of the last maker.
        pub session: Option<(String, String)>,
        pub last: Option<Again>,
        /// What a worker is blocked by.
        pub blocked: Option<String>,
        /// Waits for the Planner.
        pub planning: bool,
        /// Steps that were made for it (`WorkItem::made_by`): it waits for them.
        pub after: Vec<String>,
        /// The key of the ask that it waits for.
        pub asked: Option<String>,
        /// The clear yes of a person to its start, and to exactly what
        /// ([`super::lanes::yes_for`]): it counts while that stays the same.
        pub yes: Option<String>,
        /// Which yes it is: the question and its revision ([`super::starts::yes_key`]).
        pub yes_id: String,
        /// Attempts with this yes that provably never launched the worker.
        pub yes_free: u32,
        /// What used it up: ([`super::starts::yes_key`], the run, its stage). The
        /// run itself can be forgotten before the next stage starts.
        pub yes_by: Option<(String, String, String)>,
        /// A run of it that the state had lost. Nobody knows what it did, so its
        /// yes is used up ([`super::starts`] asks), until the next run starts.
        pub ran: Option<String>,
        /// The state has that run and its end, but no word of it: what became
        /// of it and when. Empty: the state had lost it.
        pub ran_said: String,
        /// What its action works on, as it was last known; the same when the
        /// person was asked; and what became another thing after the yes.
        pub thing: Thing,
        pub yes_thing: Thing,
        /// The question said that the yes is for the step's request, too.
        pub yes_ends: bool,
        /// The request and text the question covered. Older starts cover only the step.
        pub yes_request: String,
        pub changed: String,
        /// Needs that a person took away.
        pub waived: Vec<String>,
        /// The bad needs that the Planner saw, and those that a person was asked about.
        pub need_told: String,
        /// The work is done: the key of the effect that says so.
        pub finished: Option<String>,
        /// The lane that it finished in.
        pub finished_lane: Option<Lane>,
        /// The lane that its maker suggests, what code saw, and what it said.
        pub suggested: Option<Lane>,
        pub seen: Seen,
        pub said: String,
        /// Text hashes that passed a check stage.
        pub passed: BTreeMap<String, String>,
        /// The use of a standing approval that is in the log for the next run:
        /// (approval, run, effect key).
        pub logged: Option<(String, String, String)>,
        /// Active time when it was ready for its standing approval, but the
        /// check of that had not passed ([`super::starts::LATE_CHECK_MS`]).
        pub check_since: Option<u64>,
        /// Which end of its pull request by hand a person was asked about.
        pub hand_told: String,
        /// The forge refused its merge, and nothing is changed: what that run
        /// was for, what it said, and the active time. It waits for a new look
        /// at the pull request.
        pub look: Option<(Thing, String, u64)>,
        /// Every proof that it gave.
        pub proofs: Vec<Proof>,
        /// Active time when its worker was asked for what the report did not
        /// say: one time for each stage.
        pub unclear: Option<u64>,
        /// Requests: how many of its steps ended without a proof, and how many
        /// without a word on whether they are easy to undo.
        pub unproven: u32,
        pub unsaid: u32,
        /// Requests: a step of it made something new, for the next round.
        pub new_part: bool,
        /// Paused at a limit: the hold (program, number) that the sender knows.
        pub sender_told: Option<(String, u32)>,
        /// The time of the last verdict of a person that was seen: each one
        /// counts one time.
        pub verdict_ms: u64,
        /// Only approved programs of the file (`commands`) worked on it.
        pub programs: bool,
        /// Requests: active time when the fast lane took it, one time only, and
        /// whether its time to "ready for you" is measured.
        pub fast: Option<u64>,
        pub fast_ready: bool,
    }
}

impl WorkItem {
    /// What the person said is not right, until the next verdict.
    pub fn not_right_words(&self) -> Option<&str> {
        self.verdict.as_ref().filter(|v| !v.good).map(|v| v.words.trim()).filter(|words| !words.is_empty())
    }
}

/// Why an item does not run now. Every open item that does not run has one.
#[derive(Clone, Debug, PartialEq)]
pub enum Waits {
    /// Nothing holds it.
    Ready,
    Running,
    StageFull,
    Hold(String),
    Aside(String),
    Time(u64),
    Step(String),
    BadNeed { id: String, state: NeedState },
    /// (resource, who has it).
    Resource(String, String),
    Guard(String),
    /// (reason, until).
    Budget(String, Option<u64>),
    PlaceForGoals,
    /// Findings have their share of the places.
    Share,
    LongInLive,
    NeedsAnswer,
    NotApproved(String),
    Role(String),
    Paused(String),
    /// The Planner looks at it first.
    Planner(String),
    /// Finished: the person judges it.
    Verdict,
    /// Finished: the todo book follows.
    Book,
    /// Finished, and its pull request is open.
    Merge,
    /// In review, and nothing ends that by itself.
    Nobody,
    /// A goal or request that has open steps.
    Steps(u32),
    /// Several stages share this many places, and all are in use.
    PoolFull(String),
    /// So many finished steps wait for their check: no new work before that.
    ChecksFull(u32),
}

impl Waits {
    /// For people: one short sentence.
    pub fn words(&self) -> String {
        match self {
            Waits::Ready => "it is next".into(),
            Waits::Running => "it is in work".into(),
            Waits::PoolFull(name) => format!("every place of {name}, which several stages share, is in use"),
            Waits::ChecksFull(n) => format!("no new work: {n} finished steps wait for their check"),
            Waits::StageFull => "every place of its stage is in use".into(),
            Waits::Hold(why) if why.is_empty() => "it is on hold".into(),
            Waits::Hold(why) => format!("it is on hold: {why}"),
            Waits::Aside(why) => format!("it is put aside: {why}"),
            Waits::Time(_) => "it waits for its time".into(),
            Waits::Step(id) => format!("it waits for {id}"),
            Waits::BadNeed { id, state } => format!("it waits for {id}, which {}", match state {
                NeedState::Failed => "failed",
                NeedState::Cancelled => "is cancelled",
                NeedState::Missing => "does not exist",
                NeedState::NotMerged => "was closed before its pull request was merged",
                NeedState::Open => "waits for it",
                NeedState::Done => "is done",
            }),
            Waits::Resource(name, by) => format!("it waits for {name}: {by}"),
            Waits::Guard(why) => format!("no new work: {why}"),
            Waits::Budget(why, _) => why.clone(),
            Waits::PlaceForGoals => "the next place is for a goal".into(),
            Waits::Share => "findings have their share of the places".into(),
            Waits::LongInLive => "long work waits while you are here".into(),
            Waits::NeedsAnswer => "it waits for your answer".into(),
            Waits::NotApproved(what) => format!("{what} is not approved"),
            Waits::Role(stage) => format!("only the stage {stage} does this"),
            Waits::Paused(why) => why.clone(),
            Waits::Planner(why) => format!("the Planner looks at it first: {why}"),
            Waits::Verdict => "it waits for your verdict".into(),
            Waits::Book => "it is finished".into(),
            Waits::Merge => "it is finished, and its pull request waits for the merge".into(),
            Waits::Nobody => "it is in review, and nothing ends that".into(),
            Waits::Steps(n) => format!("{n} of its steps are open"),
        }
    }

    /// When it ends, if that is known.
    pub fn until_ms(&self) -> Option<u64> {
        match self {
            Waits::Time(until) => Some(*until),
            Waits::Budget(_, until) => *until,
            _ => None,
        }
    }

    /// Only a place or a moment is missing: the work itself could run.
    pub fn for_a_place(&self) -> bool {
        matches!(self, Waits::Ready | Waits::StageFull | Waits::PoolFull(_) | Waits::PlaceForGoals | Waits::Share | Waits::Resource(..) | Waits::Budget(..) | Waits::ChecksFull(_))
    }
}

/// What the reasons depend on, besides the item. The decision core fills it.
#[derive(Clone, Debug, Default)]
pub struct QueueView {
    pub now_ms: u64,
    /// Nothing new starts at all: why.
    pub paused: Option<String>,
    pub live: bool,
    /// Ids of the open items.
    pub open: BTreeSet<String>,
    /// `made_by` of steps that are open, or that the book did not make yet.
    pub made: BTreeSet<String>,
    /// Items that need each other ([`circles`]).
    pub circles: BTreeSet<String>,
    /// (item, need): the need is open, and does not hold it ([`before_merge`]).
    pub passes: BTreeSet<(String, String)>,
    /// By resource: its name and whether it is free.
    pub resources: BTreeMap<String, (String, Free)>,
    /// By stage: the guard that holds it, readable.
    pub guards: BTreeMap<String, String>,
    /// By agent program.
    pub budgets: BTreeMap<String, Places>,
    /// By agent program: the settings of its mode.
    pub modes: BTreeMap<String, ModeSpec>,
}

/// With what a step runs: the step's own settings, then the person's mode,
/// then the stage, then the agent.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Chosen {
    pub agent: String,
    pub program: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub folder: Option<String>,
    pub limit_ms: u64,
}

/// `None`: the agent is not in the approved file.
pub fn chosen(settings: &StepSettings, stage: &str, file: &EngineFile, modes: &BTreeMap<String, ModeSpec>) -> Option<Chosen> {
    let spec = file.stage(stage)?;
    if file.runs_commands(stage) {
        // Whatever agent the step names: the file's own programs run.
        return Some(Chosen { limit_ms: settings.limit_ms.unwrap_or_else(|| file.stage_limit_ms(stage)), ..Chosen::default() });
    }
    // An agent that is not in the file any more does not hold the step.
    let agent = settings.agent.clone().filter(|a| file.base.agents.contains_key(a)).unwrap_or_else(|| spec.agent.clone());
    let base = file.base.agents.get(&agent)?;
    let more = file.more.agents.get(&agent).cloned().unwrap_or_default();
    let stage_more = file.more.stages.get(stage).cloned().unwrap_or_default();
    // Each value only if this agent may have it.
    let pick = |list: &[String], values: [Option<&String>; 3]| values.into_iter().flatten().find(|v| list.contains(v)).cloned();
    let mode_model = modes.get(&base.program).and_then(|m| m.model.as_ref());
    let model = pick(&more.models, [settings.model.as_ref(), mode_model, stage_more.model.as_ref()]).or_else(|| Some(base.model.clone()).filter(|m| !m.is_empty()));
    let effort = pick(&more.efforts, [settings.effort.as_ref(), stage_more.effort.as_ref(), more.effort.as_ref()]);
    Some(Chosen { agent, program: base.program.clone(), model, effort, folder: settings.folder.clone().filter(|f| file.more.folders.contains(f)), limit_ms: settings.limit_ms.unwrap_or_else(|| file.stage_limit_ms(stage)) })
}

/// The items that wait for each other in a circle (and those between two
/// circles): by their needs, by the steps that were made for them, and a goal
/// or request by its open steps.
pub fn circles(items: &[WorkItem], recs: &BTreeMap<String, ItemRec>) -> BTreeSet<String> {
    let ids: BTreeSet<&str> = items.iter().map(|i| i.id.as_str()).collect();
    let made: BTreeMap<&str, &str> = items.iter().filter(|i| !i.made_by.is_empty()).map(|i| (i.made_by.as_str(), i.id.as_str())).collect();
    let units: BTreeSet<&str> = items.iter().filter(|i| i.level != Level::Step && !i.in_review).map(|i| i.id.as_str()).collect();
    let nothing = ItemRec::default();
    let mut edges: Vec<(&str, &str)> = Vec::new();
    for item in items {
        let rec = recs.get(&item.id).unwrap_or(&nothing);
        // Finished work waits for a person, not for other work.
        if !item.in_review && rec.finished.is_none() {
            edges.extend(item.needs.iter().filter(|(n, state)| *state == NeedState::Open && ids.contains(n.as_str()) && !rec.waived.contains(n)).map(|(n, _)| (item.id.as_str(), n.as_str())));
            edges.extend(rec.after.iter().filter_map(|key| made.get(key.as_str())).map(|step| (item.id.as_str(), *step)));
        }
        // The goal or request above it ends after it.
        if let Some(parent) = item.parent.as_deref().filter(|p| units.contains(p) && !item.in_review) {
            edges.push((parent, item.id.as_str()));
        }
    }
    // Takes away what waits for nothing; then, the other way round, what
    // nothing waits for.
    let trim = |left: BTreeSet<&str>, edges: &[(usize, usize)], names: &[&str]| -> Vec<bool> {
        let mut count = vec![0usize; names.len()];
        let mut back: Vec<Vec<usize>> = vec![Vec::new(); names.len()];
        for (from, to) in edges {
            count[*from] += 1;
            back[*to].push(*from);
        }
        let mut stays: Vec<bool> = names.iter().map(|n| left.contains(n)).collect();
        let mut queue: Vec<usize> = (0..names.len()).filter(|n| count[*n] == 0).collect();
        while let Some(n) = queue.pop() {
            stays[n] = false;
            for from in &back[n] {
                count[*from] -= 1;
                if count[*from] == 0 {
                    queue.push(*from);
                }
            }
        }
        stays
    };
    let names: Vec<&str> = ids.iter().copied().collect();
    let place = |id: &str| names.binary_search(&id).unwrap_or(0);
    let forward: Vec<(usize, usize)> = edges.iter().map(|(a, b)| (place(a), place(b))).collect();
    let first = trim(ids.clone(), &forward, &names);
    let backward: Vec<(usize, usize)> = forward.iter().filter(|(a, b)| first[*a] && first[*b]).map(|(a, b)| (*b, *a)).collect();
    let second = trim(ids.clone(), &backward, &names);
    names.iter().enumerate().filter(|(n, _)| first[*n] && second[*n]).map(|(_, id)| (*id).to_owned()).collect()
}

/// The step merges pull requests: this one, when it names its own.
pub fn merges(item: &WorkItem, rec: &ItemRec, pulls: &[String]) -> bool {
    let named = matches!(rec.hint.action, Some(StandingAction::MergeAfter { .. })) || rec.hint.action.is_none() && item.kind == "merge";
    item.level == Level::Step && !item.in_review && named && (item.pulls.is_empty() || pulls.iter().all(|pull| item.pulls.contains(pull)))
}

/// What each item waits for: its open needs, and the steps that were made for it.
struct Before<'a> {
    items: BTreeMap<&'a str, &'a WorkItem>,
    of: BTreeMap<&'a str, Vec<&'a str>>,
}

impl<'a> Before<'a> {
    fn new(items: &'a [WorkItem], recs: &BTreeMap<String, ItemRec>) -> Self {
        let by_id: BTreeMap<&str, &WorkItem> = items.iter().map(|i| (i.id.as_str(), i)).collect();
        let made: BTreeMap<&str, &str> = items.iter().filter(|i| !i.made_by.is_empty()).map(|i| (i.made_by.as_str(), i.id.as_str())).collect();
        let nothing = ItemRec::default();
        let of = items.iter().map(|item| {
            let rec = recs.get(&item.id).unwrap_or(&nothing);
            let needs = item.needs.iter().filter(|(id, state)| *state == NeedState::Open && !rec.waived.contains(id)).filter_map(|(id, _)| by_id.get(id.as_str()));
            (item.id.as_str(), needs.map(|need| need.id.as_str()).chain(rec.after.iter().filter_map(|key| made.get(key.as_str()).copied())).collect())
        });
        Before { of: of.collect(), items: by_id }
    }

    /// `id`, and all that it waits for, also through others; not through `end`.
    fn all(&self, id: &'a str, end: &str) -> BTreeSet<&'a str> {
        let (mut all, mut look) = (BTreeSet::from([id]), vec![id]);
        while let Some(id) = look.pop() {
            look.extend(self.of.get(id).into_iter().flatten().copied().filter(|next| id != end && all.insert(next)));
        }
        all
    }

    /// The steps that can merge the pull requests of `pull`: each merge that
    /// comes after it, and one that names them itself.
    fn merges(&self, recs: &BTreeMap<String, ItemRec>, pull: &WorkItem) -> Vec<&'a str> {
        let nothing = ItemRec::default();
        let can = self.items.values().filter(|m| merges(m, recs.get(&m.id).unwrap_or(&nothing), &pull.pulls));
        can.filter(|m| !m.pulls.is_empty() && !pull.pulls.is_empty() || self.all(&m.id, &pull.id).contains(pull.id.as_str())).map(|m| m.id.as_str()).collect()
    }
}

/// The needs that do not hold an item although they are open: the work is
/// over, and only its pull request is open. The step that merges it can start.
/// When each such merge comes after other steps that need the same work, those
/// steps can start too: nobody waits for a merge that can only come after
/// such a wait. All others wait for the merged code.
/// `works`: items with a run.
pub fn before_merge(items: &[WorkItem], recs: &BTreeMap<String, ItemRec>, works: &BTreeSet<String>) -> BTreeSet<(String, String)> {
    let over = |item: &&WorkItem| {
        // With a review of the factory before it: that one has passed.
        let reviewed = recs.get(&item.id).is_none_or(|rec| rec.finished.is_some() || rec.maker_run.is_none());
        item.level == Level::Step && item.in_review && item.review == ReviewBy::Merge && !works.contains(&item.id) && reviewed
    };
    let done: Vec<&WorkItem> = items.iter().filter(over).collect();
    if done.is_empty() {
        return BTreeSet::new();
    }
    let before = Before::new(items, recs);
    let mut passes = BTreeSet::new();
    for pull in done {
        let merges = before.merges(recs, pull);
        let need: Vec<&str> = before.of.iter().filter(|(_, needs)| needs.contains(&pull.id.as_str())).map(|(id, _)| *id).collect();
        // What waits for this one, and must be done before the merge `m`.
        let first: Vec<Vec<&str>> = merges.iter().map(|m| {
            let all = before.all(m, &pull.id);
            need.iter().copied().filter(|id| id != m && all.contains(id) && !before.items[id].in_review).collect()
        }).collect();
        // One merge that waits for none of them is enough: it comes first.
        let stacked = first.iter().all(|before| !before.is_empty());
        let of = need.iter().filter(|id| merges.contains(id) || stacked && first.iter().any(|before| before.contains(id)));
        passes.extend(of.map(|id| ((*id).to_owned(), pull.id.clone())));
    }
    passes
}

/// The needs of a step whose pull requests are open, with those pull
/// requests: its worker begins from them. Not for the step that merges them.
pub fn not_merged(item: &WorkItem, rec: &ItemRec, items: &[WorkItem]) -> Vec<(String, Vec<String>)> {
    let open = |id: &str| items.iter().find(|i| i.id == id && i.in_review && i.review == ReviewBy::Merge);
    let needs = item.needs.iter().filter(|(_, state)| *state == NeedState::Open).filter_map(|(id, _)| open(id));
    needs.filter(|need| !merges(item, rec, &need.pulls)).map(|need| (need.id.clone(), need.pulls.clone())).collect()
}

/// Open work that waits only for other waiting work, and what each waits for:
/// no run, answer, time or thing from outside ends that. A finished step whose
/// pull request no step merges is no such work by itself: only what waits for
/// it is.
pub fn stands_still(items: &[WorkItem], recs: &BTreeMap<String, ItemRec>, waits: &[(String, Waits)]) -> BTreeMap<String, String> {
    let nothing = ItemRec::default();
    let rec_of = |id: &str| recs.get(id).unwrap_or(&nothing);
    let wait_of: BTreeMap<&str, &Waits> = waits.iter().map(|(id, wait)| (id.as_str(), wait)).collect();
    if !waits.iter().any(|(_, wait)| matches!(wait, Waits::Step(_) | Waits::Steps(_))) {
        return BTreeMap::new();
    }
    let before = Before::new(items, recs);
    // What each of them waits for; `None`: something else can end its wait.
    let ends = |item: &WorkItem| -> Option<Vec<String>> {
        let all = |ids: Vec<&str>| (!ids.is_empty() && ids.iter().all(|id| wait_of.contains_key(id))).then(|| ids.into_iter().map(str::to_owned).collect());
        match wait_of.get(item.id.as_str())? {
            Waits::Step(id) if wait_of.contains_key(id.as_str()) => Some(vec![id.clone()]),
            Waits::Step(_) if !rec_of(&item.id).after.is_empty() => all(items.iter().filter(|i| rec_of(&item.id).after.contains(&i.made_by)).map(|i| i.id.as_str()).collect()),
            Waits::Steps(_) => all(items.iter().filter(|i| !i.in_review && i.parent.as_ref() == Some(&item.id)).map(|i| i.id.as_str()).collect()),
            Waits::Merge => Some(before.merges(recs, item).into_iter().map(str::to_owned).collect()),
            Waits::Nobody => Some(Vec::new()),
            _ => None,
        }
    };
    let mut still: BTreeMap<&str, Vec<String>> = items.iter().filter_map(|item| Some((item.id.as_str(), ends(item)?))).collect();
    loop {
        // A request goes on with one step that goes on; a step needs all, and
        // one that nothing ends holds it.
        let moves: Vec<&str> = still.iter().filter(|(_, on)| on.iter().any(|id| !still.contains_key(id.as_str()))).map(|(id, _)| *id).collect();
        if moves.is_empty() {
            break;
        }
        for id in moves {
            still.remove(id);
        }
    }
    let waiting = |id: &str| !matches!(wait_of.get(id), Some(Waits::Merge | Waits::Nobody));
    still.iter().filter(|(id, _)| waiting(id)).map(|(id, on)| ((*id).to_owned(), on.join(", "))).collect()
}

/// Whether a hold is over.
pub fn hold_over(hold: &Hold, view: &QueueView) -> bool {
    match &hold.until {
        Until::Person => false,
        Until::Time(until) => view.now_ms >= *until,
        Until::Step(id) => !view.open.contains(id),
        Until::Resource(id) => view.resources.get(id).is_none_or(|(_, free)| *free == Free::Yes),
        // "One small run first" is over too: the step then waits for that run.
        Until::Budget(program) => !matches!(view.budgets.get(program), Some(Places::None { .. })),
    }
}

/// The first bad need of an item: failed, cancelled, missing or in a circle.
pub fn bad_need(item: &WorkItem, rec: &ItemRec, view: &QueueView) -> Option<(String, NeedState)> {
    let circle = view.circles.contains(&item.id);
    item.needs.iter().filter(|(id, _)| !rec.waived.contains(id)).find(|(id, state)| matches!(state, NeedState::Failed | NeedState::Cancelled | NeedState::NotMerged | NeedState::Missing) || (*state == NeedState::Open && circle && view.circles.contains(id))).cloned()
}

/// Why an item waits, apart from the places of its stage (the decision core
/// gives those in the order of work).
pub fn waits(item: &WorkItem, rec: &ItemRec, file: &EngineFile, view: &QueueView) -> Waits {
    if rec.finished.is_some() || item.in_review {
        return match item.review {
            ReviewBy::Merge if item.in_review => Waits::Merge,
            ReviewBy::Nobody if item.in_review => Waits::Nobody,
            _ if item.in_review || rec.finished_lane != Some(Lane::Do) => Waits::Verdict,
            _ => Waits::Book,
        };
    }
    if let Some(why) = &rec.aside {
        return Waits::Aside(why.clone());
    }
    if let Some(hold) = rec.hold.as_ref().filter(|h| !hold_over(h, view)) {
        return Waits::Hold(hold.why.clone());
    }
    // The answer comes before the rest: it can change the rest.
    if rec.asked.is_some() {
        return Waits::NeedsAnswer;
    }
    if rec.look.is_some() {
        return Waits::Paused("its last run changed nothing: it looks at the pull request again first".into());
    }
    // The service can only request the first forge reading after this item
    // appears in saved state. Do not race it by starting the imported work.
    if !item.pulls.is_empty() && item.text.contains("<!-- old task:") && item.forge == super::lanes::PullIs::Unknown
        && rec.maker_run.is_none() && rec.ran.is_none()
    {
        return Waits::Paused("checking whether the imported pull request is already merged".into());
    }
    if let Some((id, state)) = bad_need(item, rec, view) {
        return Waits::BadNeed { id, state };
    }
    if let Some((id, _)) = item.needs.iter().find(|(id, state)| *state == NeedState::Open && !rec.waived.contains(id) && !view.passes.contains(&(item.id.clone(), id.clone()))) {
        return Waits::Step(id.clone());
    }
    if rec.planning {
        return Waits::Planner(rec.blocked.clone().unwrap_or_else(|| "it needs another plan".into()));
    }
    if rec.after.iter().any(|made| view.made.contains(made)) {
        return Waits::Step("the steps that were made for it".into());
    }
    if let Some(until) = rec.not_before_ms.filter(|t| *t > view.now_ms) {
        return Waits::Time(until);
    }
    // After a clock that went back, a short wait is over.
    if let Some((_, until)) = rec.deferred.filter(|(from, until)| view.now_ms + 5 * MIN >= *from && view.now_ms < *until) {
        return Waits::Time(until);
    }
    if let Some(role) = file.more.roles.get(&item.kind).filter(|role| **role != rec.stage && file.check_of(role) != Some(rec.stage.as_str())) {
        return Waits::Role(role.clone());
    }
    let Some(chosen) = chosen(&rec.settings, &rec.stage, file, &view.modes) else {
        return Waits::NotApproved(file.stage(&rec.stage).map_or_else(|| "its stage".into(), |s| if s.agent.is_empty() { "what its stage runs".into() } else { format!("the agent {}", s.agent) }));
    };
    if let Some(why) = &view.paused {
        return Waits::Paused(why.clone());
    }
    let more = file.more.stages.get(&rec.stage);
    if view.live && item.class != ItemClass::Live && more.is_some_and(|m| m.long) {
        return Waits::LongInLive;
    }
    // Repair work runs also below a floor.
    if item.class != ItemClass::Care
        && let Some(why) = view.guards.get(&rec.stage)
    {
        return Waits::Guard(why.clone());
    }
    if let Some(wait) = more.and_then(|m| resource_wait(&m.uses, view)) {
        return wait;
    }
    match view.budgets.get(&chosen.program) {
        Some(Places::None { why, until_ms }) => Waits::Budget(format!("{}: {why}", chosen.program), *until_ms),
        Some(Places::ProbeFirst) => Waits::Budget(format!("{}: one small run shows first that it works again", chosen.program), None),
        _ => Waits::Ready,
    }
}

/// The first resource that is not free.
pub fn resource_wait(uses: &[String], view: &QueueView) -> Option<Waits> {
    uses.iter().find_map(|id| {
        let (name, free) = view.resources.get(id)?;
        match free {
            Free::Yes => None,
            Free::Held { by, .. } => Some(Waits::Resource(name.clone(), format!("{by} uses it"))),
            Free::NotReady => Some(Waits::Resource(name.clone(), "it is not ready".into())),
        }
    })
}

/// Open work that open work of the person needs, also over several steps, with
/// the class of what needs it. The person waits for it too, so it has the
/// order and the place of the budget of the person's work, and nothing else.
pub fn helpers(items: &[WorkItem], recs: &BTreeMap<String, ItemRec>) -> BTreeMap<String, ItemClass> {
    let by_id: BTreeMap<&str, &WorkItem> = items.iter().map(|i| (i.id.as_str(), i)).collect();
    let made: BTreeMap<&str, &str> = items.iter().filter(|i| !i.made_by.is_empty()).map(|i| (i.made_by.as_str(), i.id.as_str())).collect();
    let nothing = ItemRec::default();
    let rec_of = |id: &str| recs.get(id).unwrap_or(&nothing);
    let mut helps: BTreeMap<String, ItemClass> = BTreeMap::new();
    for class in [ItemClass::Live, ItemClass::Request] {
        // What a person put aside or holds does not wait for anything.
        let begin = |i: &&WorkItem| if class == ItemClass::Live { i.class == class } else { i.owner && i.class != ItemClass::Goal };
        let waits = |i: &&WorkItem| {
            let rec = rec_of(&i.id);
            !i.in_review && rec.finished.is_none() && rec.aside.is_none() && rec.hold.is_none()
        };
        let mut look: Vec<&str> = items.iter().filter(begin).filter(waits).map(|i| i.id.as_str()).collect();
        while let Some(item) = look.pop().and_then(|id| by_id.get(id)) {
            let rec = rec_of(&item.id);
            let needs = item.needs.iter().filter(|(id, state)| *state == NeedState::Open && !rec.waived.contains(id)).map(|(id, _)| id.as_str());
            let after = rec.after.iter().filter_map(|key| made.get(key.as_str()).copied());
            // A goal or a request ends with its steps.
            let steps = items.iter().filter(|i| item.level != Level::Step && helps.contains_key(&item.id) && i.parent.as_ref() == Some(&item.id)).map(|i| i.id.as_str());
            let next: Vec<&str> = needs.chain(after).chain(steps).filter(|id| by_id.contains_key(id) && !helps.contains_key(*id)).collect();
            helps.extend(next.iter().map(|id| ((*id).to_owned(), class)));
            look.extend(next);
        }
    }
    helps
}

/// The order of work, as places in `items`. Without live mode, a live item is
/// a request like the others.
pub fn order(items: &[WorkItem], recs: &BTreeMap<String, ItemRec>, live: bool) -> Vec<usize> {
    let mut all: Vec<usize> = (0..items.len()).collect();
    let helps = helpers(items, recs);
    all.sort_by_cached_key(|n| {
        let item = &items[*n];
        let rec = recs.get(&item.id);
        let class = helps.get(&item.id).map_or(item.class, |helps| item.class.min(*helps));
        let class = if class == ItemClass::Live && !live { ItemClass::Request } else { class };
        let goal = if class == ItemClass::Goal { item.goal_rank } else { 0 };
        let place = rec.and_then(|r| r.place).unwrap_or(0);
        let priority = rec.map_or(0, |r| r.settings.priority);
        (class, item.owner_request.is_none(), !item.not_right, place, goal, Reverse(priority), Rank(item.rank), item.created_ms, item.id.clone())
    });
    all
}

#[derive(PartialEq, Clone, Copy)]
struct Rank(f64);
impl Eq for Rank {}
impl PartialOrd for Rank {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Rank {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.0.total_cmp(&other.0)
    }
}

/// What a person does with an item in the queue. A worker may only hold its
/// own step (its session is its run's id).
pub fn act(rec: &mut ItemRec, act: &QueueAct, by: &Actor, now_ms: u64) -> Result<(), String> {
    let person = is_person(by);
    let own = by.session.is_some() && by.session == rec.maker_run;
    // Nobody can prove who gave a command without a session. It can only hold:
    // that is the safer state.
    let command = by.kind == ActorKind::Bot && by.session.is_none() && by.label() != super::KEEPER;
    match act {
        QueueAct::Hold { .. } if person || own || command => {}
        _ if person => {}
        QueueAct::Hold { .. } => return Err("an agent can hold only its own step".into()),
        _ => return Err("only a person changes the queue".into()),
    }
    match act {
        QueueAct::Hold { why, until_ms } => {
            if !person && rec.hold.as_ref().is_some_and(|h| h.by.is_empty()) {
                return Err("a person holds it already".into());
            }
            let until = until_ms.map_or(Until::Person, Until::Time);
            // Nor does anybody but a person end a command's hold: not with
            // another hold that ends earlier.
            let ends_later = |old: &Until| match (old, &until) {
                (_, Until::Person) => true,
                (Until::Time(old), Until::Time(new)) => new >= old,
                _ => false,
            };
            if !person && rec.hold.as_ref().is_some_and(|h| (command || h.by != by.label()) && !ends_later(&h.until)) {
                return Err("another hold is there, which only a person ends".into());
            }
            rec.hold = Some(Hold { why: super::cut(why, 200), by: if person { String::new() } else { by.label() }, until });
            if person {
                // The person knows that it waits.
                (rec.queued_ms, rec.long_told_ms) = (None, None);
            }
        }
        QueueAct::Release => {
            rec.hold = None;
            rec.deferred = None;
            if rec.aside.take().is_some() {
                (rec.tries, rec.replanned) = (0, false);
            }
        }
        QueueAct::Aside { why } => rec.aside = Some(super::cut(why, 200)).filter(|w| !w.is_empty()).or_else(|| Some("by you".into())),
        // The last "first" is before the others, the last "last" behind them.
        QueueAct::First => rec.place = Some(-(now_ms as i64)),
        QueueAct::Last => rec.place = Some(now_ms as i64),
        QueueAct::Exempt { on } => rec.settings.exempt = *on,
    }
    Ok(())
}

/// Whether to tell now that an item waits very long: once a day.
pub fn tell_long_wait(rec: &mut ItemRec, now_ms: u64, limit_ms: u64) -> bool {
    let long = rec.queued_ms.is_some_and(|q| now_ms.saturating_sub(q) >= limit_ms);
    let told = rec.long_told_ms.is_some_and(|t| now_ms.abs_diff(t) < DAY);
    if long && !told {
        rec.long_told_ms = Some(now_ms);
    }
    long && !told
}

#[cfg(test)]
mod tests {
    use super::super::HOUR;
    use super::super::file::parse;
    use super::*;

    const NOW: u64 = 1_800_000_000_000;
    const FILE: &str = "name: Paint app
agents: { w: { program: claude, model: a, models: [a, b, c], efforts: [low, high] }, x: { program: opencode } }
stages:
  - { id: build, agent: w, model: b, effort: low }
  - { id: check, agent: w, checks: build }
  - { id: release, agent: w }
roles: { merge: release }
";

    fn file() -> EngineFile {
        parse(FILE).file.unwrap()
    }

    fn step(id: &str) -> WorkItem {
        WorkItem { id: id.into(), title: id.into(), class: ItemClass::Goal, ..WorkItem::default() }
    }

    impl WorkItem {
        fn needs(mut self, id: &str, state: NeedState) -> Self {
            self.needs.push((id.into(), state));
            self
        }
    }

    fn rec() -> ItemRec {
        ItemRec { stage: "build".into(), ..ItemRec::default() }
    }

    fn view() -> QueueView {
        QueueView { now_ms: NOW, ..QueueView::default() }
    }

    fn waits_of(item: WorkItem) -> Waits {
        waits(&item, &rec(), &file(), &view())
    }

    #[test]
    fn a_bad_need_is_said_and_never_waits_in_silence() {
        for (state, words) in [(NeedState::Failed, "it waits for A, which failed"), (NeedState::Cancelled, "it waits for A, which is cancelled"), (NeedState::Missing, "it waits for A, which does not exist")] {
            let w = waits_of(step("B").needs("A", state));
            assert!(matches!(w, Waits::BadNeed { .. }));
            assert_eq!(w.words(), words);
        }
    }

    #[test]
    fn a_step_waits_for_steps_and_for_a_time() {
        assert_eq!(waits_of(step("B").needs("A", NeedState::Open)), Waits::Step("A".into()));
        assert_eq!(waits_of(step("B").needs("A", NeedState::Done)), Waits::Ready);
        let timed = ItemRec { not_before_ms: Some(NOW + 1), ..rec() };
        assert_eq!(waits(&step("B"), &timed, &file(), &view()), Waits::Time(NOW + 1));
        assert_eq!(waits(&step("B"), &timed, &file(), &QueueView { now_ms: NOW + 1, ..view() }), Waits::Ready);
        let put_off = ItemRec { deferred: Some((NOW, NOW + HOUR)), ..rec() };
        assert_eq!(waits(&step("B"), &put_off, &file(), &view()), Waits::Time(NOW + HOUR));
        assert_eq!(waits(&step("B"), &put_off, &file(), &QueueView { now_ms: NOW - DAY, ..view() }), Waits::Ready, "a clock that went back does not make it a day");
    }

    #[test]
    fn a_need_that_opens_again_waits_again() {
        assert_eq!(waits_of(step("B").needs("A", NeedState::Done)), Waits::Ready);
        assert_eq!(waits_of(step("B").needs("A", NeedState::Open)), Waits::Step("A".into()));
    }

    #[test]
    fn needs_in_a_circle_are_bad_needs() {
        let open = NeedState::Open;
        let items = [step("A").needs("B", open), step("B").needs("C", open), step("C").needs("A", open), step("D").needs("A", open), step("E").needs("E", open), step("F")];
        let circles = circles(&items, &BTreeMap::new());
        assert_eq!(circles.iter().map(String::as_str).collect::<Vec<_>>(), ["A", "B", "C", "E"]);
        let view = QueueView { circles, ..view() };
        assert_eq!(waits(&items[0], &rec(), &file(), &view).words(), "it waits for B, which waits for it");
        assert_eq!(waits(&items[3], &rec(), &file(), &view), Waits::Step("A".into()));
        let waived = ItemRec { waived: vec!["B".into()], ..rec() };
        assert_eq!(waits(&items[0], &waived, &file(), &view), Waits::Ready, "a person took the need away");
    }

    #[test]
    fn a_long_chain_is_no_circle_and_is_fast() {
        let items: Vec<WorkItem> = (0..5_000).map(|n| step(&format!("S{n}")).needs(&format!("S{}", n + 1), NeedState::Open)).collect();
        assert!(circles(&items, &BTreeMap::new()).is_empty());
    }

    fn ordered(items: &[WorkItem], recs: &BTreeMap<String, ItemRec>, live: bool) -> Vec<String> {
        order(items, recs, live).into_iter().map(|n| items[n].id.clone()).collect()
    }

    #[test]
    fn the_order_of_work() {
        use ItemClass::*;
        let items: Vec<WorkItem> = [("F", Finding), ("G", Goal), ("R", Request), ("N", RoundNote), ("C", Care), ("L", Live)].map(|(id, class)| WorkItem { class, ..step(id) }).into();
        assert_eq!(ordered(&items, &BTreeMap::new(), true), ["L", "C", "N", "R", "G", "F"]);
        assert_eq!(ordered(&items, &BTreeMap::new(), false), ["C", "N", "L", "R", "G", "F"]);
        let items = [WorkItem { goal_rank: 2, ..step("a") }, WorkItem { goal_rank: 1, rank: 9.0, ..step("b") }, WorkItem { goal_rank: 1, rank: 3.0, ..step("c") }, WorkItem { goal_rank: 1, rank: 9.0, ..step("d") }];
        let recs = BTreeMap::from([("d".to_owned(), ItemRec { settings: StepSettings { priority: 1, ..StepSettings::default() }, ..rec() })]);
        assert_eq!(ordered(&items, &recs, false), ["d", "c", "b", "a"], "goal, priority, rank");
    }

    #[test]
    fn a_persons_order_wins_inside_its_class_only() {
        let items = [step("a"), step("b"), step("c"), WorkItem { class: ItemClass::Request, ..step("r") }];
        let mut recs: BTreeMap<String, ItemRec> = items.iter().map(|i| (i.id.clone(), rec())).collect();
        for (id, what, now) in [("c", QueueAct::First, 1), ("b", QueueAct::First, 2), ("a", QueueAct::Last, 3)] {
            act(recs.get_mut(id).unwrap(), &what, &Actor::human(), now).unwrap();
        }
        assert_eq!(ordered(&items, &recs, false), ["r", "b", "c", "a"]);
    }

    #[test]
    fn what_was_not_right_goes_first() {
        let items = [WorkItem { class: ItemClass::RoundNote, ..step("a") }, WorkItem { class: ItemClass::RoundNote, not_right: true, rank: 9.0, ..step("b") }];
        assert_eq!(ordered(&items, &BTreeMap::new(), false), ["b", "a"]);
    }

    #[test]
    fn a_hold_ends_by_its_condition() {
        let with = |until: Until, view: &QueueView| {
            let rec = ItemRec { hold: Some(Hold { why: "later".into(), by: String::new(), until }), ..rec() };
            waits(&step("A"), &rec, &file(), view) == Waits::Ready
        };
        assert!(!with(Until::Time(NOW + 1), &view()) && with(Until::Time(NOW), &view()));
        let open = QueueView { open: ["X".to_owned()].into(), ..view() };
        assert!(!with(Until::Step("X".into()), &open) && with(Until::Step("X".into()), &view()));
        let used = QueueView { resources: [("screen".to_owned(), ("The screen".to_owned(), Free::NotReady))].into(), ..view() };
        assert!(!with(Until::Resource("screen".into()), &used) && with(Until::Resource("screen".into()), &view()));
        let limit = QueueView { budgets: [("opencode".to_owned(), Places::None { why: String::new(), until_ms: None })].into(), ..view() };
        assert!(!with(Until::Budget("opencode".into()), &limit) && with(Until::Budget("opencode".into()), &view()));
        assert!(!with(Until::Person, &view()));
    }

    #[test]
    fn a_hold_of_a_person_ends_only_by_a_person() {
        let mut r = ItemRec { maker_run: Some("r1".into()), ..rec() };
        act(&mut r, &QueueAct::Hold { why: "I look first".into(), until_ms: None }, &Actor::human(), NOW).unwrap();
        let worker = Actor::agent("r1", "");
        for what in [QueueAct::Release, QueueAct::Hold { why: String::new(), until_ms: Some(NOW) }] {
            assert!(act(&mut r, &what, &worker, NOW).is_err());
        }
        assert_eq!(waits(&step("A"), &r, &file(), &view()).words(), "it is on hold: I look first");
        act(&mut r, &QueueAct::Release, &Actor::human(), NOW).unwrap();
        assert_eq!(waits(&step("A"), &r, &file(), &view()), Waits::Ready);
    }

    #[test]
    fn aside_leaves_the_queue_and_keeps_its_reason() {
        let mut r = ItemRec { tries: 3, replanned: true, ..rec() };
        act(&mut r, &QueueAct::Aside { why: "broken".into() }, &Actor::human(), NOW).unwrap();
        assert_eq!(waits(&step("A"), &r, &file(), &view()).words(), "it is put aside: broken");
        act(&mut r, &QueueAct::Release, &Actor::human(), NOW).unwrap();
        assert_eq!((r.tries, r.replanned, r.aside), (0, false, None), "it starts again");
    }

    #[test]
    fn a_command_without_a_session_can_only_hold() {
        let command = Actor::bot("a command");
        let hold = |until_ms| QueueAct::Hold { why: "look".into(), until_ms };
        let mut r = ItemRec { maker_run: Some("r1".into()), ..ItemRec::default() };
        for what in [QueueAct::Release, QueueAct::First, QueueAct::Last, QueueAct::Exempt { on: true }, QueueAct::Aside { why: String::new() }] {
            assert!(act(&mut r, &what, &command, NOW).is_err(), "{what:?}");
        }
        assert_eq!(r, ItemRec { maker_run: Some("r1".into()), ..ItemRec::default() });
        act(&mut r, &hold(None), &command, NOW).unwrap();
        // Nobody but a person ends it, also not with a short hold after it.
        for by in [&command, &Actor::agent("r1", "")] {
            assert!(act(&mut r, &hold(Some(NOW + 1)), by, NOW).is_err());
            assert!(act(&mut r, &QueueAct::Release, by, NOW).is_err());
        }
        assert_eq!(r.hold.as_ref().map(|h| h.until.clone()), Some(Until::Person));
        act(&mut r, &QueueAct::Release, &Actor::human(), NOW).unwrap();
        act(&mut r, &hold(Some(NOW + DAY)), &Actor::human(), NOW).unwrap();
        assert!(act(&mut r, &hold(None), &command, NOW).is_err(), "a person's hold stays the person's");
    }

    #[test]
    fn an_agent_may_hold_its_own_step_only() {
        let mut r = ItemRec { maker_run: Some("r1".into()), ..rec() };
        let hold = QueueAct::Hold { why: "the server restarts".into(), until_ms: Some(NOW + MIN) };
        assert!(act(&mut r, &hold, &Actor::agent("r2", ""), NOW).is_err());
        assert!(act(&mut r, &QueueAct::First, &Actor::agent("r1", ""), NOW).is_err());
        assert!(act(&mut r, &hold, &Actor::bot("factory"), NOW).is_err());
        assert!(act(&mut r, &hold, &Actor::agent("r1", ""), NOW).is_ok());
    }

    #[test]
    fn a_long_wait_is_told_once_a_day_and_a_retry_does_not_reset_it() {
        let mut r = ItemRec { queued_ms: Some(NOW), ..rec() };
        assert!(!tell_long_wait(&mut r, NOW + 23 * HOUR, DAY));
        r.tries = 3;
        let mut r: ItemRec = serde_json::from_str(&serde_json::to_string(&r).unwrap()).unwrap(); // a restart
        let told = (0..72).filter(|h| tell_long_wait(&mut r, NOW + h * HOUR, DAY)).count();
        assert_eq!(told, 2);
        act(&mut r, &QueueAct::Hold { why: String::new(), until_ms: None }, &Actor::human(), NOW).unwrap();
        assert!(!tell_long_wait(&mut r, NOW + 90 * DAY, DAY));
    }

    #[test]
    fn an_exclusive_kind_runs_only_in_its_role() {
        let merge = WorkItem { kind: "merge".into(), ..step("A") };
        assert_eq!(waits(&merge, &rec(), &file(), &view()), Waits::Role("release".into()));
        assert_eq!(waits(&merge, &ItemRec { stage: "release".into(), ..rec() }, &file(), &view()), Waits::Ready);
    }

    #[test]
    fn settings_of_the_step_win_over_its_stage_and_the_mode() {
        let some = |t: &str| Some(t.to_owned());
        let slow = |model: &str| BTreeMap::from([("claude".to_owned(), ModeSpec { model: some(model), ..ModeSpec::default() })]);
        let model = |settings: StepSettings, modes: &BTreeMap<String, ModeSpec>, stage: &str| chosen(&settings, stage, &file(), modes).unwrap().model;
        let none = BTreeMap::new();
        assert_eq!(model(StepSettings::default(), &none, "release"), some("a"), "the agent");
        assert_eq!(model(StepSettings::default(), &none, "build"), some("b"), "the stage");
        assert_eq!(model(StepSettings::default(), &slow("c"), "build"), some("c"), "the mode");
        assert_eq!(model(StepSettings { model: some("a"), ..StepSettings::default() }, &slow("c"), "build"), some("a"), "the step");
        assert_eq!(model(StepSettings { model: some("--evil"), ..StepSettings::default() }, &none, "build"), some("b"), "never a model that is not in the file");
        let other = chosen(&StepSettings { agent: some("x"), limit_ms: Some(5), ..StepSettings::default() }, "build", &file(), &none).unwrap();
        assert_eq!((other.program.as_str(), other.model, other.limit_ms), ("opencode", None, 5), "another agent does not get the stage's model");
    }

    #[test]
    fn an_agent_without_approval_is_the_reason() {
        let mut file = file();
        file.base.agents.clear();
        assert_eq!(waits(&step("A"), &rec(), &file, &view()).words(), "the agent w is not approved");
    }

    /// What passes, as "item<need".
    fn passing(items: &[WorkItem], recs: &BTreeMap<String, ItemRec>, works: &[&str]) -> Vec<String> {
        before_merge(items, recs, &works.iter().map(|id| (*id).to_owned()).collect()).into_iter().map(|(id, need)| format!("{id}<{need}")).collect()
    }

    fn in_review(id: &str) -> WorkItem {
        WorkItem { in_review: true, review: ReviewBy::Merge, pulls: vec![format!("octo/paint#{id}")], ..step(id) }
    }

    fn merge(id: &str) -> WorkItem {
        WorkItem { kind: "merge".into(), ..step(id) }
    }

    #[test]
    fn nobody_waits_for_a_merge_that_can_only_come_after_itself() {
        let open = NeedState::Open;
        let none = BTreeMap::new();
        // The merge, and nothing else: C needs the merged code.
        let plain = [in_review("A"), merge("M").needs("A", open), step("C").needs("A", open), step("D").needs("A", open).needs("M", open)];
        assert_eq!(passing(&plain, &none, &[]), ["M<A"]);
        // Stacked: with a merge of both, of the last one, and far away.
        assert_eq!(passing(&[in_review("A"), step("B").needs("A", open), merge("M").needs("A", open).needs("B", open)], &none, &[]), ["B<A", "M<A"]);
        assert_eq!(passing(&[in_review("A"), step("B").needs("A", open), merge("M").needs("B", open)], &none, &[]), ["B<A"]);
        assert_eq!(passing(&[in_review("A"), step("B").needs("A", open), step("C").needs("B", open).needs("A", open), merge("M").needs("C", open)], &none, &[]), ["B<A", "C<A"]);
        // One merge can come first: B waits for it, and each merge can start.
        let two = [in_review("A"), step("B").needs("A", open), merge("M").needs("A", open), merge("N").needs("A", open).needs("B", open)];
        assert_eq!(passing(&two, &none, &[]), ["M<A", "N<A"]);
        // Two plans that each begin from A, with a merge at their ends: neither
        // merge can come first, so both plans go on.
        let plans = |b: WorkItem| [in_review("A"), b.needs("A", open), step("C").needs("A", open), merge("M").needs("B", open), merge("N").needs("C", open), step("D").needs("A", open)];
        assert_eq!(passing(&plans(step("B")), &none, &[]), ["B<A", "C<A"]);
        // One of them is finished: its merge comes first.
        assert_eq!(passing(&plans(in_review("B")), &none, &[]), ["M<B"]);
        // Work after that merge, with a merge of its own.
        let later = [in_review("A"), merge("M").needs("A", open), step("X").needs("M", open).needs("A", open), merge("N").needs("X", open)];
        assert_eq!(passing(&later, &none, &[]), ["M<A"]);
        // Nobody merges it here; a merge of another pull request; a run or a
        // review of the factory that is not over; a person judges it; closed.
        assert!(passing(&[in_review("A"), step("B").needs("A", open)], &none, &[]).is_empty());
        let other = WorkItem { pulls: vec!["octo/paint#9".into()], ..merge("M") };
        assert!(passing(&[in_review("A"), other.needs("A", open)], &none, &[]).is_empty());
        let two = |a: WorkItem| [a, merge("M").needs("A", open)];
        assert!(passing(&two(in_review("A")), &none, &["A"]).is_empty());
        let made = |finished: Option<String>| BTreeMap::from([("A".to_owned(), ItemRec { maker_run: Some("r1".into()), finished, ..rec() })]);
        assert!(passing(&two(in_review("A")), &made(None), &[]).is_empty());
        assert_eq!(passing(&two(in_review("A")), &made(Some("done:A:1".into())), &[]), ["M<A"]);
        for review in [ReviewBy::Person, ReviewBy::Nobody] {
            assert!(passing(&two(WorkItem { review, ..in_review("A") }), &none, &[]).is_empty());
        }
        assert!(passing(&two(WorkItem { in_review: false, ..in_review("A") }), &none, &[]).is_empty());
        // The worker of B hears of it, the one of the merge does not.
        assert_eq!(not_merged(&step("B").needs("A", open), &rec(), &plain), [("A".to_owned(), vec!["octo/paint#A".to_owned()])]);
        assert!(not_merged(&plain[1], &rec(), &plain).is_empty() && not_merged(&step("B").needs("C", open), &rec(), &plain).is_empty());
    }

    #[test]
    fn work_that_waits_only_for_waiting_work_stands_still() {
        let of = |items: &[WorkItem], waits: &[(&str, Waits)]| {
            let waits: Vec<(String, Waits)> = waits.iter().map(|(id, wait)| ((*id).to_owned(), wait.clone())).collect();
            stands_still(items, &BTreeMap::new(), &waits).into_iter().map(|(id, on)| format!("{id}>{on}")).collect::<Vec<_>>()
        };
        let step_of = |id: &str| Waits::Step(id.into());
        let child = |id: &str, parent: &str| WorkItem { parent: Some(parent.into()), ..step(id) };
        // Over two requests: each waits for a step of the other one.
        let two = [WorkItem { level: Level::Request, ..step("R") }, WorkItem { level: Level::Request, ..step("Q") }, child("A", "R"), child("B", "Q")];
        assert_eq!(of(&two, &[("R", Waits::Steps(1)), ("Q", Waits::Steps(1)), ("A", step_of("Q")), ("B", step_of("R"))]), ["A>Q", "B>R", "Q>B", "R>A"]);
        // One thing that can end it is enough: a run, an answer, a time, words of a person.
        for ends in [Waits::Running, Waits::NeedsAnswer, Waits::Time(5), Waits::Hold(String::new()), Waits::Aside(String::new()), Waits::Budget(String::new(), None), Waits::Paused(String::new()), Waits::Verdict, step_of("the new brushes")] {
            assert!(of(&two, &[("R", Waits::Steps(1)), ("Q", Waits::Steps(1)), ("A", step_of("Q")), ("B", ends)]).is_empty());
        }
        // A pull request that no step merges stops only what waits for it.
        let open = NeedState::Open;
        let alone = [in_review("A"), step("B").needs("A", open)];
        assert_eq!(of(&alone, &[("A", Waits::Merge), ("B", step_of("A"))]), ["B>A"]);
        assert!(of(&alone[..1], &[("A", Waits::Merge)]).is_empty());
        let merged = [in_review("A"), step("B").needs("A", open), merge("M").needs("A", open)];
        assert!(of(&merged, &[("A", Waits::Merge), ("B", step_of("A")), ("M", Waits::NeedsAnswer)]).is_empty());
    }
}
