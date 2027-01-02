//! What the Keeper gives the factory page: everything about one group, whole.
//! The page (`canvas_model::works::FactoryPage`) is made from it: cut to its
//! limits, with the totals, goals, requests and what needs the person.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use canvas_model::todos::{Todo, TodoBook};
use canvas_model::works::keeper::asks::{AskList, Asks};
use canvas_model::works::keeper::budget::{Fault, Places, ProgramBudget, SAMPLE_OLD_MS, Who};
use canvas_model::works::keeper::decide;
use canvas_model::works::keeper::guards::{GuardLevel, GuardRec};
use canvas_model::works::keeper::planner::{PlanWhy, looks_again_ms};
use canvas_model::works::keeper::queue::{Until, Waits, order};
use canvas_model::works::keeper::resources::{Free, free};
use canvas_model::works::keeper::rounds::shown;
use canvas_model::works::keeper::spec::{AlertKind, EngineFile, GuardSpec, Watch};
use canvas_model::works::keeper::state::{Engine, Facts, KeeperState, Outcome, Phase, Role, RunRec, Stop};
use canvas_model::works::keeper::trust::{parts, readable};
use canvas_model::works::keeper::when::{local_minute, slot};
use canvas_model::works::keeper::{Clock, DAY, MIN, brief, file};
use canvas_model::works::{
    Ask, BudgetView, ControlDoes, ControlView, Finding, FindingLevel, Fresh, GuardView, HandledView, HealthView, HeldView, LinkState, LinkView, LoopAct, LoopRecord, LoopRun, LoopState, LoopView, LoopWord, NeedView, NoteAnswer, NoteState, NoteView, PageSource, PageTarget, RepairView, RequestView, ResourceView,
    RoundView, RunState, RunView, StageView, StandingView, TileSpec, Unconnected, WaitView, WrongView, calm,
};

use super::host::View;
use super::person::{self, Person};
use super::{sources, world};

/// How long the page shows an answered question.
const ANSWERS_STAY_MS: u64 = 3 * DAY;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct PageInput {
    /// `works::key` of the canvas and group.
    pub key: String,
    pub group: String,
    pub name: String,
    pub folder: String,
    pub source: PageSource,
    pub round_label: String,
    pub state: RunState,
    pub summary: String,
    pub fresh: Fresh,
    pub rounds: Vec<RoundView>,
    pub asks: Vec<Ask>,
    /// What the person asked the factory, as rows of the requests.
    pub questions: Vec<RequestView>,
    pub chat: canvas_model::works::OverviewChat,
    pub feedback: Vec<canvas_model::works::feedback::Thread>,
    /// Questions about tickets, which their source keeps (the service adds
    /// them; one that is in `asks` too, by its key, is not shown twice).
    pub source_asks: Vec<NeedView>,
    pub wrong: Vec<WrongView>,
    /// What could not be read, a sentence each (`FactoryPage::gaps`).
    pub gaps: Vec<String>,
    pub handled: Vec<HandledView>,
    /// The weekly check: ids of `handled`.
    pub check: Vec<String>,
    pub stages: Vec<StageView>,
    pub runs: Vec<RunView>,
    pub failed: Vec<RunView>,
    /// How many runs are finished (`FactoryPage::finished_total`).
    pub finished_total: u32,
    pub waits: Vec<WaitView>,
    pub loops: Vec<LoopView>,
    pub controls: Vec<ControlView>,
    pub health: HealthView,
    pub findings: Vec<Finding>,
    pub unconnected: Option<Unconnected>,
    pub live_until_ms: u64,
    pub emergency: bool,
    pub standing: Vec<StandingView>,
    pub resources: Vec<ResourceView>,
    pub goals_limit: u32,
    /// Files with the rules.
    /// What the approved file permits without a click, a sentence each.
    pub permits: Vec<String>,
    pub rules: Vec<String>,
    pub tiles: Vec<TileSpec>,
    pub layout: canvas_model::works::layout::Layout,
    /// Tiles on the calm view (ids).
    pub pinned: Vec<String>,
    /// The todo book could not be read: `todos` says nothing.
    pub todos_unknown: bool,
    /// The group's todos.
    pub todos: Vec<Todo>,
    pub verified_inputs: Vec<String>,
    pub plan_reasons: BTreeMap<String, String>,
    /// Waiting messages.
    pub messages: Vec<NeedView>,
    /// Something that can need the person could not be read.
    pub needs_unknown: bool,
    /// Which of `asks` a person sees as one.
    pub lists: Vec<AskList>,
    /// `FactoryPage::queue`, whole.
    pub queue: Vec<String>,
    pub eligible: Option<BTreeSet<String>>,
    /// `FactoryPage::held`, whole.
    pub held: Vec<HeldView>,
    /// Steps whose worker says that a user sees nothing of the change, and
    /// whose checker, if there is one, does not say another thing.
    pub unseen: BTreeSet<String>,
    pub owner_messages: BTreeSet<String>,
}

/// A look of the Keeper older than this is not "now".
const FRESH_MS: u64 = 30_000;
/// The core keeps so many runs that ended, beside those of programs of loops.
const KEPT_RUNS: usize = 50;
/// How long what a file offers is taken as read.
const OFFER_OLD: Duration = Duration::from_secs(10);
/// How Health begins a line that the approval on the page says too.
const NOT_APPROVED: &str = "Not approved yet";

/// What the page needs beside the view of the engine.
#[derive(Clone, Copy)]
pub struct Around<'a> {
    /// The canvas's todo book (`None`: it cannot be read).
    pub book: Option<&'a TodoBook>,
    pub person: &'a Result<Person, String>,
    /// What the file asks for that is there now, when it changed.
    pub offer: &'a Offer,
    /// Whether the file of each control is there (`None`: nobody can say it).
    pub there: &'a BTreeMap<String, Option<bool>>,
    /// The entry of the system that starts Atelier again.
    pub watch: &'a LinkView,
    /// What was handled since then (`None`: since the last brief was due).
    pub handled_since_ms: Option<u64>,
    pub now: u64,
}

impl PageInput {
    /// The page of a connected factory. Each field has its value here, or a
    /// line in `gaps`: a new field without one does not compile.
    pub fn of_factory(view: &View, around: &Around) -> PageInput {
        let nothing = EngineFile::default();
        let spec = view.facts.as_ref().map(|facts| &facts.file).or(view.file.as_deref());
        let file = spec.unwrap_or(&nothing);
        let base = &file.base;
        let watched = view.watched.as_deref();
        let source = if view.file.is_some() { PageSource::Watched } else { PageSource::Engine };
        let mut gaps = Vec::new();
        if source == PageSource::Engine && view.keeper.is_none() {
            gaps.push(format!("What the factory does is not known: it does not run here. {}", view.unread).trim().to_owned());
        } else if source == PageSource::Engine && view.facts.is_none() {
            gaps.push(format!("The Keeper has not looked at the factory yet. {}", view.unread).trim().to_owned());
        } else if !view.unread.is_empty() {
            gaps.push(format!("The Keeper could not look again, so this is its last look: {}.", view.unread.trim_end_matches('.')));
        }
        if let Some(status) = watched.filter(|status| status.more > 0) {
            gaps.push(format!("{} lines of the status file cannot be read.", status.more));
        }
        let asks = view.asks.clone().unwrap_or_else(|why| {
            gaps.push(format!("The questions cannot be read: {why}"));
            Vec::new()
        });
        if around.book.is_none() {
            gaps.push("The todo book cannot be read.".into());
        }
        let person = around.person.clone().unwrap_or_else(|why| {
            gaps.push(format!("The rounds and the tiles that you chose cannot be read: {why}"));
            Person::default()
        });
        let controls = base.controls.iter().map(|control| {
            let there = around.there.get(&control.file).copied().flatten();
            if there.is_none() {
                gaps.push(format!("Nobody can say whether “{}” is on.", control.name));
            }
            ControlView { id: control.id.clone(), name: control.name.clone(), on: there.is_some_and(|there| there == (control.does == ControlDoes::Create)) }
        }).collect();
        let todos = around.book.map(|book| todos_of(book, &view.reg.group)).unwrap_or_default();
        let engine = view.keeper.as_deref().zip(view.facts.as_deref()).map(|(state, facts)| Seen { state, facts, clock: view.clock, waits: decide::waits(state, facts, &view.clock) });
        let engine = engine.as_ref();
        if engine.is_some_and(Seen::cut_today) {
            gaps.push(format!("Only the last {KEPT_RUNS} runs are known, so today had more than the stages say."));
        }
        let lists = lists(&asks, view);
        let queue = engine.map(|seen| seen.queue(&todos)).unwrap_or_default();
        let plan_reasons = engine.map(|s| s.plan_reasons(&queue)).unwrap_or_default();
        let (state, summary) = engine.map_or_else(|| (view.state, view.summary.clone()), |seen| seen.word(view));
        let loops = match (engine, watched) {
            (Some(seen), _) => seen.loops(view, around.now),
            (_, Some(status)) => status.loops.clone(),
            _ => Vec::new(),
        };
        let handled = if source == PageSource::Engine { handled(&todos, view.keeper.as_deref(), around.handled_since_ms.unwrap_or_else(|| last_brief(base.brief.at_minutes, &view.clock))) } else { Vec::new() };
        let name = Some(base.name.clone()).filter(|name| !name.trim().is_empty()).unwrap_or_else(|| view.reg.name.clone());
        PageInput {
            key: view.reg.key.clone(),
            group: view.reg.group.clone(),
            name: name.clone(),
            folder: view.reg.folder.clone(),
            source,
            round_label: base.labels.round.clone(),
            state,
            summary,
            fresh: match watched {
                Some(status) => Fresh::At { ms: status.at_ms, old_after_ms: canvas_model::works::keeper::watched::OLD_MS },
                None if source == PageSource::Watched => Fresh::Unknown,
                None if around.now.saturating_sub(view.clock.wall_ms) > FRESH_MS => Fresh::At { ms: view.clock.wall_ms, old_after_ms: FRESH_MS },
                None => Fresh::Live,
            },
            rounds: rounds(&person),
            asks,
            questions: view.facts.as_deref().map(|facts| questions(facts, view.keeper.as_deref(), &view.clock)).unwrap_or_default(),
            chat: canvas_model::works::OverviewChat { agent: base.chat.clone(), ..Default::default() },
            feedback: Vec::new(),
            // The service adds them: a source keeps its own.
            source_asks: Vec::new(),
            wrong: wrong(view, &loops),
            gaps,
            check: check(&handled, &view.reg.key, &view.clock),
            handled,
            stages: match (engine, watched) {
                (Some(seen), _) => seen.stages(),
                (_, Some(status)) => status.stages.clone(),
                _ => base.stages.iter().map(|stage| StageView { id: stage.id.clone(), name: named(&stage.name, &stage.id), limit: stage.limit, ..StageView::default() }).collect(),
            },
            runs: match (engine, watched) {
                (Some(seen), _) => seen.runs(),
                (_, Some(status)) => status.runs.clone(),
                _ => Vec::new(),
            },
            failed: engine.map(Seen::failed).unwrap_or_default(),
            finished_total: view.keeper.as_deref().map_or(0, |state| state.next_run.saturating_sub(1).saturating_sub(state.runs.values().filter(|run| run.active()).count() as u64).min(u32::MAX.into()) as u32),
            waits: match (engine, watched) {
                (Some(seen), _) => seen.waits(),
                (_, Some(status)) => status.waits.clone(),
                _ => Vec::new(),
            },
            loops,
            controls,
            health: health(view, engine, around.watch),
            findings: view.findings.clone(),
            unconnected: view.to_approve.as_ref().map(|(fingerprint, difference)| Unconnected {
                group: view.reg.group.clone(),
                name,
                path: Path::new(&view.reg.folder).join(".canvas").join(world::FILE).display().to_string(),
                // The parts and what is approved must be of the same file.
                fingerprint: if around.offer.fingerprint == *fingerprint { fingerprint.clone() } else { String::new() },
                parts: around.offer.parts.clone(),
                difference: difference.clone(),
                findings: if around.offer.findings.is_empty() { view.findings.clone() } else { around.offer.findings.clone() },
            }),
            live_until_ms: engine.map_or(0, Seen::live_until),
            emergency: view.keeper.as_deref().is_some_and(|state| state.emergency),
            standing: view.facts.as_deref().map(|facts| standing(facts, &view.clock)).unwrap_or_default(),
            resources: engine.map(Seen::resources).unwrap_or_default(),
            goals_limit: base.limits.goals,
            permits: canvas_model::works::keeper::trust::at_once_words(file),
            rules: base.rules.clone(),
            tiles: base.tiles.clone(),
            layout: base.page.clone(),
            pinned: person.pinned,
            todos_unknown: around.book.is_none(),
            verified_inputs: todos.iter().filter(|t| super::book::wrote(t, &file.more.owners)).map(|t| t.id.clone()).collect(),
            owner_messages: todos.iter().filter(|todo| super::book::wrote(todo, &file.more.owners)).map(|t| t.id.clone()).collect(),
            todos,
            // A factory has none: its workers ask, they do not write mail.
            messages: Vec::new(),
            needs_unknown: view.asks.is_err() || around.book.is_none(),
            lists,
            queue,
            eligible: engine.filter(|_| around.book.is_some()).map(|seen| seen.waits.iter().filter(|(_,wait)| *wait == Waits::Ready).map(|(id,_)| id.clone()).collect()),
            plan_reasons,
            held: engine.map(Seen::held).unwrap_or_default(),
            unseen: engine.map(Seen::unseen).unwrap_or_default(),
        }
    }
}

/// The lists of the questions of now; whether one holds everything up is of
/// the last look.
fn lists(asks: &[Ask], view: &View) -> Vec<AskList> {
    let mut lists = Asks { list: asks.to_vec(), ..Asks::default() }.lists();
    if let (false, Some(state), Some(facts)) = (lists.is_empty(), &view.keeper, &view.facts) {
        let looked = decide::ask_lists(state, facts, &view.clock);
        for list in &mut lists {
            list.first = looked.iter().any(|l| l.first && (&l.kind, &l.choices) == (&list.kind, &list.choices));
        }
    }
    lists
}

/// The todos of the group's boards.
fn todos_of(book: &TodoBook, group: &str) -> Vec<Todo> {
    let boards = book.group_board_ids(group);
    book.todos.iter().filter(|todo| boards.contains(&todo.board)).cloned().collect()
}

fn named(name: &str, id: &str) -> String {
    if name.trim().is_empty() { id.to_owned() } else { name.to_owned() }
}

/// The open rounds, newest first. The state of a note comes from its request.
pub fn rounds(person: &Person) -> Vec<RoundView> {
    let note = |note: &canvas_model::works::keeper::rounds::RoundNote| NoteView { id: note.id.clone(), todo: note.todo.clone(), words: note.words.clone(), picture: note.picture.clone(), build: note.build.clone(), ..NoteView::default() };
    shown(&person.rounds.list).into_iter().map(|round| RoundView { id: round.id.clone(), title: round.title.clone(), started_ms: round.started_ms, build: round.build.clone(), notes: round.notes.iter().map(note).collect(), total: round.notes.len() as u32 }).collect()
}

/// `14:30`, or with the day when that is another one.
pub(super) fn time(ms: u64, clock: &Clock) -> String {
    let at = slot(local_minute(&Clock { wall_ms: ms, ..*clock }));
    if at[..10] == slot(local_minute(clock))[..10] { at[11..].to_owned() } else { at.replace('T', " ") }
}

/// The last moment of the local time `at_minutes`: then the last brief was due.
fn last_brief(at_minutes: u32, clock: &Clock) -> u64 {
    let now = local_minute(clock);
    let day = 24 * 60;
    let today = now - now.rem_euclid(day) + i64::from(at_minutes);
    let at = if today > now { today - day } else { today };
    u64::try_from((at - i64::from(clock.offset_min)) * MIN as i64).unwrap_or(0)
}

/// What the factory finished without the person since then.
fn handled(todos: &[Todo], state: Option<&KeeperState>, since: u64) -> Vec<HandledView> {
    let mut list: Vec<HandledView> = todos
        .iter()
        .filter(|todo| todo.done_ms.is_some_and(|at| at >= since) && person::by_factory(todo))
        .map(|todo| HandledView {
            id: format!("{}{}", person::TODO, todo.id),
            text: todo.title.clone(),
            proof: todo.proof.last().map(|proof| format!("{} {}", proof.kind, proof.target).trim().to_owned()).unwrap_or_default(),
            at_ms: todo.done_ms.unwrap_or_default(),
            // Only what somebody said can be undone.
            undo: state.and_then(|state| state.closed.get(&todo.id)).and_then(|(_, known)| known.hint.as_ref()).is_some_and(|hint| hint.undo == Some(true)),
            log: todo.note.clone().unwrap_or_default(),
        })
        .collect();
    list.sort_by_key(|one| std::cmp::Reverse(one.at_ms));
    list
}

/// Once a week, on Monday, two of them for a look.
fn check(handled: &[HandledView], key: &str, clock: &Clock) -> Vec<String> {
    // Day 0 was a Thursday.
    let day = local_minute(clock).div_euclid(24 * 60);
    if (day + 3).rem_euclid(7) != 0 {
        return Vec::new();
    }
    let done: Vec<_> = handled.iter().map(|one| canvas_model::works::keeper::queue::WorkItem { id: one.id.clone(), ..Default::default() }).collect();
    brief::samples(&done, ((day + 3) / 7).max(0) as u32, key)
}

/// The proposals, and the approvals that count now.
/// Open questions, and those that got their answer in the last days.
fn questions(facts: &Facts, state: Option<&KeeperState>, clock: &Clock) -> Vec<RequestView> {
    let runs = |id: &str| state.is_some_and(|state| state.runs.values().any(|run| run.active() && run.whys.iter().any(|why| matches!(why, PlanWhy::Question(of) if of == id))));
    let shown = facts.asks.told.iter().filter(|told| told.answered_ms == 0 || told.answered_ms.saturating_add(ANSWERS_STAY_MS) > clock.wall_ms);
    shown.map(|told| RequestView {
        id: told.id.clone(),
        title: told.text.chars().take(120).collect(),
        words: told.text.clone(),
        state: match told.answered_ms {
            0 if runs(&told.id) => NoteState::InWork,
            0 if told.due() => NoteState::Received,
            0 => NoteState::Question,
            _ => NoteState::Accepted,
        },
        at_ms: told.at_ms,
        question: true,
        answer: (told.answered_ms > 0).then(|| NoteAnswer { text: told.answer.clone(), at_ms: told.answered_ms }),
        ..RequestView::default()
    }).collect()
}

fn standing(facts: &Facts, clock: &Clock) -> Vec<StandingView> {
    let open = facts.standing.iter().filter(|one| one.ended_ms.is_none() && (one.granted_ms.is_none() || one.active(clock.wall_ms)));
    open.map(|one| StandingView {
        id: one.id.clone(),
        rev: one.rev,
        text: if one.only.is_empty() { one.action.words() } else { format!("{} (only {})", one.action.words(), one.only.join(", ")) },
        why: one.unsaid().map_or_else(|| one.used.last().filter(|used| !used.said_by.is_empty()).map_or_else(|| one.why.clone(), |used| format!("{} The run {} said where the run {} did its work.", one.why, used.said_by, used.run).trim().to_owned()), |used| format!("it starts nothing more until you say where the run {} did its work", used.run)),
        by: one.proposed_by.clone(),
        granted: one.granted_ms.is_some(),
        until_ms: one.until_ms,
        uses: one.used.len() as u32,
        last_ms: one.used.last().map_or(0, |used| used.at_ms),
        per_day: one.per_day,
    })
    .collect()
}

/// What went wrong and still is: the engine's own trouble, its alerts, and
/// loops that failed or did not run.
fn wrong(view: &View, loops: &[LoopView]) -> Vec<WrongView> {
    let mut list: Vec<WrongView> = Vec::new();
    for (n, line) in view.health.iter().filter(|line| !line.starts_with(NOT_APPROVED)).enumerate() {
        list.push(WrongView { id: format!("health:{n}"), text: line.clone(), target: PageTarget::Health, ..WrongView::default() });
    }
    // A loop has its own line.
    for (fold, alert) in view.keeper.iter().flat_map(|state| &state.alerts).filter(|(fold, alert)| alert.on && !fold.starts_with("loop:")) {
        // The live guard reading and the waiting row already explain these.
        if matches!(alert.kind, AlertKind::Guard | AlertKind::LongWait) { continue; }
        let mut text = alert.text.clone();
        if let Some(first) = text.get(..1).map(str::to_uppercase) {
            text.replace_range(..1, &first);
        }
        list.push(WrongView { id: format!("alert:{fold}"), text, at_ms: alert.since_ms, target: PageTarget::Health, ..WrongView::default() });
    }
    for one in loops {
        let text = match one.state {
            LoopState::Failed if one.last.is_empty() => format!("{} failed.", one.name),
            LoopState::Failed => format!("{} failed: {}", one.name, one.last),
            LoopState::Missed => format!("{} did not run when it should.", one.name),
            _ => continue,
        };
        list.push(WrongView { id: format!("loop:{}", one.id), text, at_ms: one.last_ms, target: PageTarget::Loop { id: one.id.clone() }, ..WrongView::default() });
    }
    list
}

fn health(view: &View, engine: Option<&Seen>, watch: &LinkView) -> HealthView {
    if view.file.is_some() {
        // Another program runs it: its chain is not known here.
        return HealthView::default();
    }
    let link = |name: &str, state: LinkState, note: String| LinkView { name: name.into(), state, note, ..LinkView::default() };
    let mut links = vec![watch.clone(), link("service", LinkState::Ok, String::new())];
    links.push(LinkView { seen_ms: view.clock.wall_ms, old_after_ms: FRESH_MS + 90_000, ..link("keeper", if view.keeper.is_some() { LinkState::Ok } else { LinkState::Bad }, if view.keeper.is_some() { String::new() } else { view.summary.clone() }) });
    match engine {
        Some(seen) => {
            let planner = &seen.state.planner;
            links.push(match seen.facts.file.planner_agent() {
                None => link("planner", LinkState::Off, "The file has no agent that plans.".into()),
                Some(_) if planner.failed > 0 => link("planner", LinkState::Bad, if planner.failed == 1 { "It failed the last time.".into() } else { format!("It failed {} times in a row.", planner.failed) }),
                Some(_) => link("planner", LinkState::Ok, seen.resting()),
            });
            let lost = seen.active().filter(|(_, run)| run.unknown_since.is_some()).count();
            links.push(if lost > 0 { link("workers", LinkState::Late, format!("Nobody can say how {lost} of them are.")) } else { link("workers", LinkState::Ok, String::new()) });
        }
        None => links.extend([link("planner", LinkState::Unknown, String::new()), link("workers", LinkState::Unknown, String::new())]),
    }
    let rule_answers = engine.map(|seen| {
        let asks = &seen.facts.asks;
        if asks.rule_day == canvas_model::works::keeper::when::local_day(&seen.clock) { asks.rule_log.clone() } else { Vec::new() }
    });
    let rights = engine.map(|seen| seen.facts.file.more.rights.clone()).unwrap_or_default();
    HealthView { rule_answers, rights, links, repairs: engine.map(Seen::repairs).unwrap_or_default(), budgets: engine.map(Seen::budgets).unwrap_or_default(), guards: engine.map(Seen::guards).unwrap_or_default(), kept_places: engine.map(Seen::kept).unwrap_or_default(), machine: view.machine.clone() }
}

/// The factory in one line, as its page says it.
pub fn summary(view: &View) -> String {
    match view.keeper.as_deref().zip(view.facts.as_deref()) {
        Some((state, facts)) => Seen { state, facts, clock: view.clock, waits: decide::waits(state, facts, &view.clock) }.word(view).1,
        None => view.summary.clone(),
    }
}

/// Share the run projection with a second Atelier watching status.json.
/// Count stages directly: do not simulate a second queue on every tick.
pub(super) fn fill_status(status: &mut canvas_model::works::WatchedStatus, state: &KeeperState, facts: &Facts, clock: Clock) {
    let seen = Seen { state, facts, clock, waits: Vec::new() };
    status.runs = seen.runs();
    let working: BTreeSet<_> = status.runs.iter().map(|r| r.todo.as_str()).collect();
    let mut queued = BTreeMap::<&str, u32>::new();
    for (id, item) in &state.items {
        if item.queued_ms.is_some() && item.finished.is_none() && !working.contains(id.as_str()) {
            *queued.entry(&item.stage).or_default() += 1;
        }
    }
    status.stages = facts.file.base.stages.iter().map(|stage| {
        let running = seen.active().filter(|(_, run)| run.stage == stage.id).count() as u32;
        let waiting = queued.get(stage.id.as_str()).copied().unwrap_or_default();
        StageView { id: stage.id.clone(), name: named(&stage.name, &stage.id), running, waiting, limit: stage.limit, full: running >= stage.limit && waiting > 0, ..Default::default() }
    }).collect();
}

/// The same runs as the page, before the summary's length limit.
pub fn live_runs(view: &View) -> Vec<RunView> {
    if let (Some(state), Some(facts)) = (&view.keeper, &view.facts) {
        return Seen { state, facts, clock: view.clock, waits: Vec::new() }.runs();
    }
    view.watched.as_ref().map(|s| s.runs.clone()).unwrap_or_default()
}

fn chat_run(run: &RunRec) -> bool {
    matches!(run.whys.as_slice(), [PlanWhy::Question(turn)] if turn.starts_with("chat:"))
}

/// A request names a run, never a file. Follow only the service's own snapshot.
pub fn transcript(home: &Path, view: &View, id: &str) -> Result<String, String> {
    use std::io::{Read, Seek, SeekFrom};
    const BYTES: u64 = 128 * 1024;
    let gone = "This run is no longer live. Open Live runs again.";
    let (base, relative) = if let Some(state) = &view.keeper {
        let run = state.runs.get(id).filter(|run| run.active()).ok_or(gone)?;
        if chat_run(run) { return Err("Read the conversation in Factory chat in the owner's window.".into()); }
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
            return Err(gone.into());
        }
        (super::dir(home, &view.reg.key), PathBuf::from("runs").join(id).join(super::spawn::LOG))
    } else {
        let status = view.watched.as_ref().ok_or(gone)?;
        let mut found = status.runs.iter().filter(|r| r.id == id && !id.is_empty());
        let run = found.next().ok_or(gone)?;
        if found.next().is_some() || run.transcript.is_empty() {
            return Err("Give the watched run a unique id and a transcript path relative to its group folder.".into());
        }
        (PathBuf::from(&view.reg.folder), PathBuf::from(file::inside(&run.transcript)?))
    };
    let failed = |e| format!("Cannot read the transcript yet: {e}. Check the run in Factory Health.");
    let base = base.canonicalize().map_err(failed)?;
    let path = base.join(relative).canonicalize().map_err(failed)?;
    if !path.starts_with(&base) || !path.is_file() {
        return Err("The transcript must be a file inside the factory folder.".into());
    }
    let mut file = std::fs::File::open(path).map_err(failed)?;
    let start = file.metadata().map_err(failed)?.len().saturating_sub(BYTES);
    file.seek(SeekFrom::Start(start)).map_err(failed)?;
    let mut bytes = Vec::new();
    file.take(BYTES).read_to_end(&mut bytes).map_err(failed)?;
    if bytes.is_empty() { return Ok("No output yet. Open the run again after its next update.".into()); }
    let text = super::secrets::redactor(home)?.text(&String::from_utf8_lossy(&bytes));
    Ok(if start == 0 { text } else { format!("Earlier output omitted (last 128 KiB).\n{text}") })
}

/// The engine at its last look.
struct Seen<'a> {
    state: &'a KeeperState,
    facts: &'a Facts,
    clock: Clock,
    waits: Vec<(String, Waits)>,
}

impl Seen<'_> {
    /// Goals for which nothing new was found, and that wait for the person too:
    /// when the Planner looks at them again. That is no fault.
    fn resting(&self) -> String {
        let Some(again) = looks_again_ms(self.state, self.facts, &self.clock) else { return String::new() };
        let goals: Vec<&str> = self.state.planner.resting.iter().filter_map(|id| self.facts.items.iter().find(|item| item.id == *id)).map(|item| item.title.as_str()).collect();
        let Some(first) = goals.first() else { return String::new() };
        let more = if goals.len() > 1 { format!(" and {} more", goals.len() - 1) } else { String::new() };
        let at = slot(local_minute(&Clock { wall_ms: again, ..self.clock }));
        let when = if again <= self.clock.wall_ms { "soon".to_owned() } else { format!("at {}", &at[11..]) };
        format!("Goal \"{}\"{more}: no new step found; looks again {when}.", first.chars().take(60).collect::<String>())
    }

    fn active(&self) -> impl Iterator<Item = (&String, &RunRec)> {
        self.state.runs.iter().filter(|(_, run)| run.active())
    }

    /// The state in one word and one line. The engine knows when it works,
    /// is paused or has trouble; when nothing runs, this says what holds it.
    fn word(&self, view: &View) -> (RunState, String) {
        if view.state != RunState::Idle {
            return (view.state, view.summary.clone());
        }
        let file = &self.facts.file;
        let floor = file.more.guards.iter().find(|guard| self.state.guards.get(&guard.id).is_some_and(|rec| rec.level == GuardLevel::Floor));
        if let Some(guard) = floor {
            // Its number is on Health: here it would be another sentence at each look.
            return (RunState::Held, if self.facts.guards.get(&guard.id).copied().flatten().is_some() { format!("There is too little {}: see Health.", guard_name(guard)) } else { format!("Nobody can say how much {} there is: see Health.", guard_name(guard)) });
        }
        let (rest, work): (Vec<String>, Vec<String>) = self.programs().into_iter().partition(|program| self.rests(program));
        let held = work.into_iter().find_map(|program| self.holds(&program).map(|(why, until)| (program, why, until)));
        if let Some((program, why, until)) = held {
            let again = until.map(|at| format!(" It goes on at {}.", time(at, &self.clock))).unwrap_or_default();
            return (RunState::Held, format!("{program}: {}.{again}", why.trim_end_matches('.')));
        }
        // An even week has such pauses: a wait like others, not trouble.
        if let Some((program, (why, _))) = rest.first().and_then(|program| Some((program, self.holds(program)?))) {
            return (RunState::Idle, format!("{program}: {why}. {}", calm::STILL_STARTS));
        }
        let waits = self.waits();
        match (waits.first(), waits.len()) {
            (None, _) => (RunState::Idle, view.summary.clone()),
            (Some(one), 1) => (RunState::Idle, format!("1 piece of work waits: {}.", one.why.trim_end_matches('.'))),
            (Some(one), n) => (RunState::Idle, format!("{n} pieces of work wait. The first: {}.", one.why.trim_end_matches('.'))),
        }
    }

    /// Nothing new starts until a person changes that.
    fn halted(&self) -> bool {
        self.state.emergency || self.state.engine != Engine::Running || self.facts.stop != Stop::No
    }

    /// A loop that also runs while the factory is only paused.
    fn looks_on(&self, id: &str) -> bool {
        let paused = !self.state.emergency && !matches!(self.state.engine, Engine::HandedOver { .. } | Engine::Stopped { .. }) && matches!(self.facts.stop, Stop::Pause | Stop::No);
        let file = &self.facts.file;
        paused && file.more.loops.get(id).is_some_and(|more| more.during_pause) && file.loop_spec(id).is_some_and(|spec| matches!(spec.run, LoopRun::Program(_)))
    }

    /// The agent programs of the file.
    fn programs(&self) -> BTreeSet<String> {
        self.facts.file.base.agents.values().map(|agent| agent.program.clone()).collect()
    }

    fn budget(&self, program: &str) -> ProgramBudget {
        self.state.budgets.get(program).cloned().unwrap_or_default()
    }

    fn places(&self, program: &str, who: Who) -> Places {
        let file = &self.facts.file;
        self.budget(program).places(1, who, &file.base.budget, &file.more.budget.get(program).cloned().unwrap_or_default(), &self.clock)
    }

    /// It waits only for the even use of its budget: with the slow mode away
    /// it would work.
    fn rests(&self, program: &str) -> bool {
        let file = &self.facts.file;
        self.budget(program).rests(&file.base.budget, &file.more.budget.get(program).cloned().unwrap_or_default(), &self.clock) && matches!(self.places(program, Who::Exempt), Places::Up(_))
    }

    /// Why a program takes no work now, and until when.
    fn holds(&self, program: &str) -> Option<(String, Option<u64>)> {
        match self.places(program, Who::Other) {
            Places::Up(_) => None,
            Places::ProbeFirst => Some(("one small run shows first that it works again".into(), None)),
            Places::None { why, until_ms } if self.rests(program) => Some(self.pause(program, why, until_ms)),
            Places::None { why, until_ms } => Some((why, until_ms)),
        }
    }

    /// The words of a planned pause: also when nobody knows its end, and why.
    fn pause(&self, program: &str, why: String, until: Option<u64>) -> (String, Option<u64>) {
        let budget = self.budget(program);
        if let Some(over) = &budget.over {
            let until = until.or(over.reset_ms);
            return (until.map_or_else(|| why.clone(), |at| format!("{why}; it goes on at {}", time(at, &self.clock))), until);
        }
        let last = budget.samples.last().map(|sample| sample.at_ms);
        let silent = match last {
            Some(at) if until.is_some() && self.clock.wall_ms.abs_diff(at) <= SAMPLE_OLD_MS => return (why, until),
            Some(at) => format!("its meter says nothing since {}", time(at, &self.clock)),
            None => "its meter has said nothing yet".into(),
        };
        (if until.is_some() { format!("{why} (an estimate: {silent})") } else { format!("{why}; the time is not known, because {silent}") }, until)
    }

    fn title(&self, id: &str, run: &RunRec) -> String {
        match run.role {
            Role::Maker | Role::Checker => run.item.as_ref().map(|item| self.facts.items.iter().find(|one| one.id == *item).map_or_else(|| item.clone(), |one| one.title.clone())),
            Role::Loop => run.loop_id.as_ref().map(|id| self.facts.file.loop_spec(id).map_or_else(|| id.clone(), |spec| named(&spec.name, id))),
            Role::Planner => Some("Plans the next steps".into()),
            Role::Probe => Some(format!("Tries whether {} works again", run.program)),
        }
        .unwrap_or_else(|| id.to_owned())
    }

    fn run(&self, id: &str, run: &RunRec, error: String) -> RunView {
        let item = run.item.as_deref().and_then(|item| self.facts.items.iter().find(|one| one.id == item));
        let tries = run.item.as_ref().and_then(|item| self.state.items.get(item)).map_or(0, |rec| rec.tries);
        let quiet = self.state.active_ms.saturating_sub(run.beat_active_ms);
        RunView {
            id: id.to_owned(),
            state: Some(match run.phase {
                _ if run.unknown_since.is_some() => RunState::Unknown,
                _ if !run.waits_for.is_empty() || run.kill.is_some() => RunState::Held,
                Phase::Intended => RunState::Held,
                Phase::Running => RunState::Running,
                Phase::Ended(_) => RunState::Failed,
            }),
            transcript: if chat_run(run) { String::new() } else { format!("runs/{id}/{}", super::spawn::LOG) },
            title: if chat_run(run) { "Factory chat".into() } else { self.title(id, run) },
            stage: self.facts.file.stage(&run.stage).map_or_else(|| match run.role {
                Role::Loop => "Loop".into(),
                Role::Planner if chat_run(run) => "Chat".into(),
                Role::Planner => "Planner".into(),
                Role::Probe => "Probe".into(),
                _ => run.stage.clone(),
            }, |stage| named(&stage.name, &stage.id)),
            agent: if run.agent.is_empty() { run.program.clone() } else { run.agent.clone() },
            since_ms: run.started_ms,
            seen_ms: self.clock.wall_ms.saturating_sub(quiet).max(run.started_ms),
            // A worker has no box on the canvas.
            node: String::new(),
            todo: run.item.clone().unwrap_or_default(),
            goal: item.and_then(|item| item.goal.clone()).unwrap_or_default(),
            tries: if run.item.is_some() { if run.active() { tries.saturating_add(1) } else { tries }.min(255) as u8 } else { 0 },
            of: if run.item.is_some() { self.facts.file.base.limits.tries.min(255) as u8 } else { 0 },
            error,
        }
    }

    fn runs(&self) -> Vec<RunView> {
        let why = |run: &RunRec| if !run.waits_for.is_empty() { format!("It has ended, and waits for the end of {}: both can have changed the same file that must stay as it is.", run.waits_for.join(", ")) } else if run.unknown_since.is_some() { format!("Nobody can say how it is: {}", run.unknown) } else { String::new() };
        let mut runs: Vec<RunView> = self.active().map(|(id, run)| self.run(id, run, why(run))).collect();
        runs.sort_by(|a, b| (a.since_ms, &a.id).cmp(&(b.since_ms, &b.id)));
        runs
    }

    /// Runs of the last day that failed, newest first.
    fn failed(&self) -> Vec<RunView> {
        let recent = self.clock.wall_ms.saturating_sub(DAY);
        let mut runs: Vec<RunView> = self.state.runs.iter().filter(|(_, run)| run.started_ms >= recent).filter_map(|(id, run)| match &run.phase {
            Phase::Ended(Outcome::NoProgress) => Some(self.run(id, run, format!("{}.", canvas_model::works::calm::capital(&run.no_progress())))),
            Phase::Ended(outcome) => failure(outcome).map(|error| self.run(id, run, error)),
            _ => None,
        }).collect();
        runs.sort_by(|a, b| (b.since_ms, &b.id).cmp(&(a.since_ms, &a.id)));
        runs
    }

    fn midnight(&self) -> u64 {
        last_brief(0, &self.clock)
    }

    /// Runs of today can be missing: the state keeps only the last ones.
    fn cut_today(&self) -> bool {
        let ended: Vec<&RunRec> = self.state.runs.values().filter(|run| !run.active() && !run.plain_loop()).collect();
        ended.len() >= KEPT_RUNS && ended.iter().all(|run| run.started_ms >= self.midnight())
    }

    fn stages(&self) -> Vec<StageView> {
        let midnight = self.midnight();
        self.facts.file.base.stages.iter().map(|stage| {
            let running = self.active().filter(|(_, run)| run.stage == stage.id).count() as u32;
            let waiting = self.waits.iter().filter(|(id, wait)| wait_shows(wait) && self.state.items.get(id).is_some_and(|rec| rec.stage == stage.id)).count() as u32;
            let today = |good: bool| self.state.runs.values().filter(|run| run.stage == stage.id && run.started_ms >= midnight && matches!(&run.phase, Phase::Ended(outcome) if if good { *outcome == Outcome::Good } else { failure(outcome).is_some() })).count() as u32;
            StageView { id: stage.id.clone(), name: named(&stage.name, &stage.id), running, limit: stage.limit, waiting, failed: today(false), today: today(true), full: running >= stage.limit && waiting > 0 }
        }).collect()
    }

    /// Work that could go on, with the reason why it does not.
    fn waits(&self) -> Vec<WaitView> {
        // The words of the engine for a planned pause, and those of the page, which have the time in them.
        let rests: Vec<(String, String)> = self.programs().into_iter().filter(|program| self.rests(program)).filter_map(|program| match self.places(&program, Who::Other) {
            Places::None { why, .. } => Some((format!("{program}: {why}"), format!("{program}: {}", self.holds(&program)?.0))),
            _ => None,
        }).collect();
        let by_id: BTreeMap<_, _> = self.facts.items.iter().map(|item| (item.id.as_str(), item)).collect();
        let owner = |id: &str| by_id.get(id).is_some_and(|i| i.owner_request.is_some() && i.level == canvas_model::todos::Level::Step);
        let mut list: Vec<_> = self.waits.iter().filter(|(_, wait)| wait_shows(wait)).map(|(id, wait)| WaitView {
            id: id.clone(),
            title: by_id.get(id.as_str()).map_or_else(|| id.clone(), |item| item.title.clone()),
            why: match (wait.words(), wait.until_ms()) {
                (words, _) if owner(id) && matches!(wait, Waits::Resource(..)) => {
                    let holder = self.active().find(|(run, _)| words.contains(&format!("the run {run} uses it")));
                    match holder {
                        Some((run, rec)) => format!("{words} for {}. Your request is first when it is free.", canvas_model::works::need_text(&self.title(run, rec))),
                        None => words,
                    }
                }
                (words, _) if rests.iter().any(|(engine, _)| *engine == words) => rests.iter().find(|(engine, _)| *engine == words).map_or(words, |(_, page)| page.clone()),
                (words, Some(at)) => format!("{words} (until {})", time(at, &self.clock)),
                (words, None) => words,
            },
            since_ms: self.state.items.get(id).and_then(|rec| rec.queued_ms).unwrap_or(0),
        }).collect();
        list.sort_by_key(|w| !owner(&w.id));
        list
    }

    /// Steps, open and closed, of which the last worker said that a user sees
    /// nothing. A checker that says another thing changes the record.
    fn unseen(&self) -> BTreeSet<String> {
        let open = self.state.items.iter().map(|(id, rec)| (id, rec.hint.visible));
        // One that is open again has its own word.
        let closed = self.state.closed.iter().filter(|(id, _)| !self.state.items.contains_key(*id));
        let closed = closed.map(|(id, (_, item))| (id, item.hint.as_ref().and_then(|hint| hint.visible)));
        open.chain(closed).filter(|(_, visible)| *visible == Some(false)).map(|(id, _)| id.clone()).collect()
    }

    /// What waits and is not on hold, in the order in which it starts.
    fn queue(&self, todos: &[Todo]) -> Vec<String> {
        let known: BTreeSet<_> = todos.iter().map(|t| t.id.as_str()).collect();
        let waits: BTreeMap<&str, &Waits> = self.waits.iter().map(|(id, wait)| (id.as_str(), wait)).collect();
        let paused = !self.state.emergency && (matches!(self.state.engine, Engine::Paused { .. }) || self.facts.stop == Stop::Pause);
        let shows = |id: &str| waits.get(id).is_some_and(|wait| if known.contains(id) {
            wait.for_a_place() || paused && matches!(wait, Waits::Paused(why) if why.starts_with("the factory is paused") || why == "the pause file is there")
        } else { wait_shows(wait) && !matches!(wait, Waits::Hold(_) | Waits::Aside(_)) });
        let items = &self.facts.items;
        order(items, &self.state.items, self.state.live.is_some()).into_iter().map(|n| &items[n].id).filter(|id| shows(id)).cloned().collect()
    }

    fn plan_reasons(&self, queue: &[String]) -> BTreeMap<String,String> {
        use canvas_model::works::keeper::queue::{ItemClass,helpers};
        let items = &self.facts.items;
        let by_id:BTreeMap<_,_> = items.iter().map(|item| (&item.id,item)).collect();
        let helps = helpers(items,&self.state.items);
        queue.iter().filter_map(|id| {
            let item = by_id.get(id)?;
            let place = self.state.items.get(id).and_then(|rec|rec.place).unwrap_or(0);
            let why = if item.not_right { "Correction requested" }
                else if place < 0 { "Moved to the front" } else if place > 0 { "Moved back" }
                else if helps.get(id).is_some_and(|c| *c < item.class) { "Needed by a higher priority request" }
                else { match item.class {
                    ItemClass::Live if self.state.live.is_some() => "You are waiting",
                    ItemClass::Care => "Factory repair", ItemClass::RoundNote => "Open round",
                    ItemClass::Live | ItemClass::Request => "Request order", ItemClass::Goal => "Goal order",
                    ItemClass::Finding => "Discovery · spare capacity",
                }};
            Some((id.clone(),why.to_owned()))
        }).collect()
    }

    /// What is on hold or put aside, one entry for each reason, most first.
    fn held(&self) -> Vec<HeldView> {
        let mut groups: BTreeMap<(bool, String, String, u64), Vec<String>> = BTreeMap::new();
        for (id, wait) in &self.waits {
            let hold = self.state.items.get(id).and_then(|rec| rec.hold.as_ref());
            let of = match (wait, hold) {
                (Waits::Aside(why), _) => (true, why.clone(), String::new(), 0),
                (Waits::Hold(why), Some(hold)) => (false, why.clone(), hold.by.clone(), if let Until::Time(at) = hold.until { at } else { 0 }),
                _ => continue,
            };
            groups.entry(of).or_default().push(id.clone());
        }
        let mut list: Vec<HeldView> = groups.into_iter().map(|((aside, why, by, until_ms), ids)| HeldView { ids, why, by, until_ms, aside }).collect();
        list.sort_by_key(|one| std::cmp::Reverse(one.ids.len()));
        list
    }

    fn loops(&self, view: &View, now: u64) -> Vec<LoopView> {
        let (none, records): (BTreeMap<_, _>, &BTreeMap<String, LoopRecord>) = (BTreeMap::new(), &self.state.loops);
        let mut file = self.facts.file.clone();
        file.base.loops.retain(|spec| !self.state.retired.contains(&spec.id));
        let input = sources::Input { factories: &[(&view.reg, &file, records)], passive: &[], passive_state: &none, automations: &[], tasks: &BTreeMap::new(), connected: &[], now_ms: now, offset_min: self.clock.offset_min };
        let mut list = sources::list(&input);
        for one in &mut list {
            // "Now" would be another time at each look: it was due then.
            if one.next_ms == now {
                let spec = file.loop_spec(plain_loop(&one.id));
                one.next_ms = spec.and_then(|spec| spec.every_ms).filter(|_| one.last_ms > 0).map_or(view.reg.connected_ms, |every| one.last_ms + every);
            }
            // The Keeper asks "Keep it?" as a question of its own.
            one.keep_it = false;
            one.can.retain(|act| *act != LoopAct::Keep);
            if self.halted() && !self.looks_on(plain_loop(&one.id)) {
                // It has no next run, and what does not run now is not late.
                (one.next_ms, one.late_ms, one.missed) = (0, 0, 0);
                // Resume is for a loop that is paused itself: here the factory is.
                if one.state != LoopState::Paused {
                    one.can.retain(|act| *act != LoopAct::Resume);
                }
                if one.state != LoopState::Failed {
                    one.state = LoopState::Paused;
                }
            } else if matches!(one.state, LoopState::Late | LoopState::Missed)
                && let Some(LoopRun::Agent { agent, .. }) = file.loop_spec(plain_loop(&one.id)).map(|spec| &spec.run)
                && !file.care_loop(plain_loop(&one.id))
                && let Some(program) = file.program_of(agent).filter(|program| self.rests(program))
            {
                // It waits for the budget with all other work: no trouble of the loop.
                let until = self.holds(program).and_then(|(_, until)| until).unwrap_or(0);
                (one.state, one.next_ms, one.late_ms, one.missed) = (LoopState::OnTime, until, 0, 0);
            }
        }
        list
    }

    /// When the person counts as gone, to the minute.
    fn live_until(&self) -> u64 {
        self.state.live.as_ref().map_or(0, |live| (self.clock.wall_ms + live.until_active.saturating_sub(self.state.active_ms) + MIN / 2) / MIN * MIN)
    }

    fn resources(&self) -> Vec<ResourceView> {
        self.facts.file.more.resources.iter().map(|(id, spec)| {
            let state = self.facts.resources.get(id).map(|fact| free(&self.state.resources.get(id).cloned().unwrap_or_default(), fact, self.clock.wall_ms));
            let (by, until_ms, ready) = match state {
                Some(Free::Yes) => (String::new(), 0, true),
                Some(Free::Held { by, until_ms }) => (by, until_ms.unwrap_or(0), true),
                Some(Free::NotReady) => (String::new(), 0, false),
                None => ("somebody, perhaps: nobody looked yet".into(), 0, false),
            };
            let rec = self.state.resources.get(id);
            let yours_until_ms = rec.and_then(|rec| rec.owner_until_ms).filter(|until| *until > self.clock.wall_ms).unwrap_or(0);
            // A program outside does not say since when.
            let since_ms = match rec.and_then(|rec| rec.run.as_ref()) {
                Some(run) => self.state.runs.get(run).map_or(0, |run| run.started_ms),
                None if yours_until_ms > 0 => rec.and_then(|rec| rec.owner_since_ms).unwrap_or(0),
                None => 0,
            };
            ResourceView { id: id.clone(), name: named(&spec.name, id), by, until_ms, ready, since_ms, yours_until_ms }
        }).collect()
    }

    /// What the loops did that repair a resource, newest first.
    fn repairs(&self) -> Vec<RepairView> {
        let of = |(id, spec): (&String, &canvas_model::works::keeper::spec::ResourceSpec)| {
            let results = spec.repair.as_ref().and_then(|repair| self.state.loops.get(repair)).map(|rec| rec.results.clone()).unwrap_or_default();
            let name = named(&spec.name, id);
            results.into_iter().map(move |result| RepairView { at_ms: result.at_ms, text: format!("{name}: {}", if result.line.is_empty() { "a repair ran" } else { &result.line }), ok: !matches!(result.word, LoopWord::Failed | LoopWord::Unknown) })
        };
        let mut list: Vec<RepairView> = self.facts.file.more.resources.iter().flat_map(of).collect();
        list.sort_by_key(|one| std::cmp::Reverse(one.at_ms));
        list
    }

    fn budgets(&self) -> Vec<BudgetView> {
        let spec = &self.facts.file.base.budget;
        self.programs().into_iter().map(|program| {
            let budget = self.budget(&program);
            let (reason, until) = self.holds(&program).unwrap_or_default();
            let until_ms = until.or(budget.over.as_ref().and_then(|over| over.until_ms)).unwrap_or(0);
            BudgetView { mode: budget.mode(spec, &self.clock), used: budget.used(&self.clock), reserve: spec.reserve, until_ms, reason, rests: self.rests(&program), agent: program }
        }).collect()
    }

    fn guard_text(&self, guard: &GuardSpec) -> String {
        let number = |value: f64| if value < 10.0 { format!("{value:.1}").replace(".0", "") } else { format!("{value:.0}") };
        let (unit, free) = if matches!(guard.watch, Watch::Check(_)) { ("", "") } else { (" GB", " free") };
        match self.facts.guards.get(&guard.id).copied().flatten() {
            Some(value) => format!("{}{unit}{free}, needs {}", number(value), number(guard.floor)),
            None => format!("not known now, needs {}{unit}", number(guard.floor)),
        }
    }

    fn guards(&self) -> Vec<GuardView> {
        self.facts.file.more.guards.iter().map(|guard| {
            let level = self.state.guards.get(&guard.id).map_or(GuardRec::default().level, |rec| rec.level);
            GuardView { name: guard_name(guard), ok: level != GuardLevel::Floor, text: self.guard_text(guard) }
        }).collect()
    }

    fn kept(&self) -> String {
        let file = &self.facts.file;
        let mut kept: Vec<String> = self.state.goal_turn.iter().map(|stage| format!("the next place at {} is for a goal", file.stage(stage).map_or_else(|| stage.clone(), |spec| named(&spec.name, stage)))).collect();
        match file.more.care_places {
            0 => {}
            1 => kept.push("1 place is for repair work".into()),
            n => kept.push(format!("{n} places are for repair work")),
        }
        let text = kept.join("; ");
        text.get(..1).map(|first| format!("{}{}.", first.to_uppercase(), &text[1..])).unwrap_or_default()
    }
}

fn guard_name(guard: &GuardSpec) -> String {
    match &guard.watch {
        Watch::Disk(drive) if drive.is_empty() => "free space".into(),
        Watch::Disk(drive) => format!("free space of {drive}"),
        Watch::Memory => "free memory".into(),
        Watch::Commit => "memory that can be promised".into(),
        Watch::Check(_) => guard.id.clone(),
    }
}

/// What a list of waits shows: not what runs, is finished, or has its line in
/// another list (a question, a verdict, a request with its open steps).
fn wait_shows(wait: &Waits) -> bool {
    !matches!(wait, Waits::Running | Waits::Verdict | Waits::Book | Waits::Steps(_) | Waits::NeedsAnswer)
}

/// Why a run counts as failed (`None`: it does not).
fn failure(outcome: &Outcome) -> Option<String> {
    match outcome {
        Outcome::Good | Outcome::Interrupted | Outcome::Stopped | Outcome::Fault(Fault::Offline) => None,
        Outcome::Failed(why) | Outcome::Crashed(why) => Some(if why.is_empty() { "It failed, and did not say why.".into() } else { why.clone() }),
        Outcome::Fault(Fault::Limit { .. }) => Some("The limit of use of its program was reached.".into()),
        Outcome::Fault(Fault::Login) => Some("Its program is not signed in.".into()),
        Outcome::NoProgress => Some("It gave no sign of life for a long time.".into()),
        Outcome::OverTime => Some("It took longer than its time limit.".into()),
    }
}

/// The id of a factory's loop in its file, from the id on the page.
fn plain_loop(id: &str) -> &str {
    id.strip_prefix("factory:").and_then(|rest| rest.split_once('/')).map_or(id, |(_, id)| id)
}

/// What a file asks to be approved.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Offer {
    /// Empty: it cannot be approved, and `findings` says why.
    pub fingerprint: String,
    pub parts: Vec<String>,
    pub findings: Vec<Finding>,
}

type Stamp = Option<(SystemTime, u64)>;

/// Reads the file and the files that it names; a second look in the next
/// seconds reads them again only when the file itself changed.
pub fn offer(folder: &Path) -> Offer {
    static KNOWN: Mutex<BTreeMap<PathBuf, (Instant, Stamp, Offer)>> = Mutex::new(BTreeMap::new());
    let path = folder.join(".canvas").join(world::FILE);
    let stamp: Stamp = std::fs::metadata(&path).and_then(|meta| Ok((meta.modified()?, meta.len()))).ok();
    let known = || KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((at, of, offer)) = known().get(folder)
        && *of == stamp
        && at.elapsed() < OFFER_OLD
    {
        return offer.clone();
    }
    let new = read_offer(folder, &path);
    let mut all = known();
    all.retain(|_, (at, ..)| at.elapsed() < OFFER_OLD * 6);
    all.insert(folder.to_owned(), (Instant::now(), stamp, new.clone()));
    new
}

fn read_offer(folder: &Path, path: &Path) -> Offer {
    let error = |text: String| Finding { level: FindingLevel::Error, line: 0, text };
    // Its size is checked by the reader of the approval, which comes first.
    match world::to_approve(folder) {
        Ok((spec, hashes, fingerprint)) => {
            let lines = parts(&spec, &hashes).into_iter().map(|part| readable(&part)).collect();
            let findings = std::fs::read(path).map(|bytes| file::parse(&String::from_utf8_lossy(&bytes)).findings).unwrap_or_default();
            Offer { fingerprint, parts: lines, findings }
        }
        Err(why) => {
            let small = std::fs::metadata(path).is_ok_and(|meta| meta.len() <= file::MAX_BYTES as u64);
            let mut findings = if small { std::fs::read(path).map(|bytes| file::parse(&String::from_utf8_lossy(&bytes)).findings).unwrap_or_default() } else { Vec::new() };
            if !findings.iter().any(|finding| finding.level == FindingLevel::Error) {
                findings.push(error(format!("{}.", why.trim_end_matches('.'))));
            }
            Offer { fingerprint: String::new(), parts: Vec::new(), findings }
        }
    }
}

/// Whether the file of each control is there.
pub fn there(folder: &Path, spec: Option<&EngineFile>) -> BTreeMap<String, Option<bool>> {
    let look = |name: &String| file::inside(name).ok().and_then(|path| folder.join(path).try_exists().ok());
    spec.into_iter().flat_map(|spec| &spec.base.controls).map(|control| (control.file.clone(), look(&control.file))).collect()
}

/// The first link of the chain, from the entry's last check. `now`: of the page.
pub fn watch_link(last: std::io::Result<Option<super::watch::Checked>>, now: u64) -> LinkView {
    use super::watch::{Done, OLD_MS};
    let link = |state, note: String, seen_ms| LinkView { name: "watch entry".into(), state, note, seen_ms, old_after_ms: 0 };
    match last {
        Err(e) => link(LinkState::Unknown, format!("its last check cannot be read: {e}"), 0),
        Ok(None) => link(LinkState::Unknown, "it has not run yet".into(), 0),
        Ok(Some(one)) if now.saturating_sub(one.at_ms) > OLD_MS => link(LinkState::Late, "its last check is old".into(), one.at_ms),
        Ok(Some(one)) => match one.done {
            Done::Failed(why) => link(LinkState::Bad, why, one.at_ms),
            _ => link(LinkState::Ok, String::new(), one.at_ms),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use canvas_model::todos::{Actor, Board, Level, LogEntry, LogKind, Status};
    use canvas_model::works::keeper::KEEPER;
    use canvas_model::works::keeper::budget::{Guess, HoldRec, HoldWhy, Override, Sample};
    use canvas_model::works::keeper::queue::{Hold, ItemRec, WorkItem};
    use canvas_model::works::keeper::lanes::LaneHint;
    use canvas_model::works::keeper::record::HandItem;
    use canvas_model::works::keeper::rounds::Rounds;
    use canvas_model::works::keeper::spec::ModeSpec;
    use canvas_model::works::keeper::standing::{Standing, StandingAction};
    use canvas_model::works::keeper::state::{AlertRec, Live};
    use canvas_model::works::{BudgetMode, LoopResult, LoopSpec, NewAsk, Proof, WatchedStatus};

    use super::*;
    use crate::works::Registration;

    const YAML: &str = include_str!("../../../canvas-model/src/works/keeper/testdata/reference.yaml");
    const HOUR: u64 = 3_600_000;
    /// Monday, 12:00.
    const NOW: u64 = 20_808 * DAY + 12 * HOUR;

    fn spec() -> EngineFile {
        let parsed = file::parse(YAML);
        let mut file = parsed.file.unwrap_or_else(|| panic!("{:?}", parsed.findings));
        file.more.at_once.insert("chat".into(), vec!["42".into()]);
        file.more.owners.insert("chat".into(), vec!["42".into()]);
        file.base.page.version = 1;
        file
    }

    fn reg() -> Registration {
        Registration { key: "k".into(), folder: "C:/Paint app".into(), canvas: "c1".into(), group: "g1".into(), name: "Paint".into(), connected_ms: NOW - DAY }
    }

    fn view(state: KeeperState, facts: Facts) -> View {
        View {
            reg: reg(),
            state: RunState::Idle,
            summary: "Nothing to do.".into(),
            health: Vec::new(),
            machine: Default::default(),
            keeper: Some(Arc::new(state)),
            facts: Some(Arc::new(facts)),
            unread: String::new(),
            findings: Vec::new(),
            asks: Ok(Vec::new()),
            to_approve: None,
            clock: Clock { wall_ms: NOW, ..Clock::default() },
            watched: None,
            file: None,
        }
    }

    fn item(id: &str) -> WorkItem {
        WorkItem { id: id.into(), title: format!("Todo {id}"), level: Level::Step, ..WorkItem::default() }
    }

    /// The page of `view`, with the rest as `with` makes it.
    fn page(view: &View, book: Option<&TodoBook>, person: Person, offer: &Offer, now: u64) -> PageInput {
        let there = [("out/PAUSE".to_owned(), Some(true))].into();
        let watch = LinkView { name: "watch entry".into(), state: LinkState::Ok, ..LinkView::default() };
        PageInput::of_factory(view, &Around { book, person: &Ok(person), offer, there: &there, watch: &watch, handled_since_ms: None, now })
    }

    fn plain(view: &View) -> PageInput {
        page(view, Some(&TodoBook::default()), Person::default(), &Offer::default(), NOW)
    }

    /// Which fields have something. No `..`: a new field does not compile
    /// until somebody says here, and in `of_factory`, where it comes from.
    fn filled(input: &PageInput) -> BTreeMap<&'static str, bool> {
        let PageInput {
            key,
            group,
            name,
            folder,
            source,
            round_label,
            state,
            summary,
            fresh,
            rounds,
            asks,
            questions,
            chat,
            feedback,
            source_asks,
            wrong,
            gaps,
            handled,
            check,
            stages,
            runs,
            failed,
            finished_total,
            waits,
            loops,
            controls,
            health,
            findings,
            unconnected,
            live_until_ms,
            emergency,
            standing,
            resources,
            goals_limit,
            permits,
            rules,
            tiles,
            layout,
            pinned,
            todos_unknown,
            todos,
            messages,
            needs_unknown,
            lists,
            queue,
            eligible,
            held,
            unseen,
            verified_inputs,
            plan_reasons,
            owner_messages,
        } = input;
        assert!(plan_reasons.keys().all(|id| queue.contains(id)));
        assert!(eligible.is_none() || *source == PageSource::Engine);
        assert!(verified_inputs.iter().all(|id| todos.iter().any(|t| &t.id == id)));
        let HealthView { links, repairs, budgets, guards, kept_places, machine, rule_answers, rights } = health;
        [
            ("key", !key.is_empty()),
            ("group", !group.is_empty()),
            ("name", !name.is_empty()),
            ("folder", !folder.is_empty()),
            ("source", matches!(source, PageSource::Engine | PageSource::Watched)),
            ("round_label", !round_label.is_empty()),
            ("state", !matches!(state, RunState::Unknown)),
            ("summary", !summary.is_empty()),
            ("fresh", !matches!(fresh, Fresh::Unknown)),
            ("rounds", !rounds.is_empty()),
            ("asks", !asks.is_empty()),
            ("questions", !questions.is_empty()),
            ("chat", !chat.agent.is_empty()),
            ("feedback", !feedback.is_empty()),
            ("source_asks", !source_asks.is_empty()),
            ("wrong", !wrong.is_empty()),
            ("gaps", !gaps.is_empty()),
            ("handled", !handled.is_empty()),
            ("check", !check.is_empty()),
            ("stages", !stages.is_empty()),
            ("runs", !runs.is_empty()),
            ("failed", !failed.is_empty()),
            ("finished_total", *finished_total > 0),
            ("waits", !waits.is_empty()),
            ("loops", !loops.is_empty()),
            ("controls", !controls.is_empty()),
            ("links", !links.is_empty()),
            ("repairs", !repairs.is_empty()),
            ("budgets", !budgets.is_empty()),
            ("guards", !guards.is_empty()),
            ("kept_places", !kept_places.is_empty()),
            ("machine", machine.load_percent.is_some() && machine.disk_free_bytes.is_some() && machine.memory_free_bytes.is_some()),
            ("rule_answers", rule_answers.is_some()),
            ("rights", !rights.is_empty()),
            ("findings", !findings.is_empty()),
            ("unconnected", unconnected.is_some()),
            ("live_until_ms", *live_until_ms > 0),
            ("emergency", *emergency),
            ("standing", !standing.is_empty()),
            ("queue", !queue.is_empty()),
            ("held", !held.is_empty()),
            ("unseen", !unseen.is_empty()),
            ("owner_messages", !owner_messages.is_empty()),
            ("resources", !resources.is_empty()),
            ("goals_limit", *goals_limit > 0),
            ("permits", !permits.is_empty()),
            ("rules", !rules.is_empty()),
            ("tiles", !tiles.is_empty()),
            ("layout", layout.version == 1),
            ("pinned", !pinned.is_empty()),
            ("todos_unknown", *todos_unknown),
            ("todos", !todos.is_empty()),
            ("messages", !messages.is_empty()),
            ("needs_unknown", *needs_unknown),
            ("lists", !lists.is_empty()),
        ]
        .into()
    }

    /// A factory with something in each field.
    fn busy() -> (View, TodoBook, Person, Offer) {
        let run = |phase: Phase, item: &str, started_ms: u64| RunRec { phase, item: Some(item.into()), stage: "build".into(), agent: "builder".into(), program: "claude".into(), started_ms, ..RunRec::default() };
        let mut state = KeeperState { emergency: true, next_run: 4, active_ms: 5 * HOUR, live: Some(Live { until_active: 5 * HOUR + 600_000, ..Live::default() }), ..KeeperState::default() };
        state.runs.insert("r1".into(), run(Phase::Running, "PNT-1", NOW - 60_000));
        state.runs.insert("r2".into(), run(Phase::Ended(Outcome::Failed("The test is red.".into())), "PNT-2", NOW - 120_000));
        state.items.insert("PNT-1".into(), ItemRec { stage: "build".into(), queued_ms: Some(NOW - HOUR), ..ItemRec::default() });
        state.items.insert("PNT-2".into(), ItemRec { stage: "build".into(), queued_ms: Some(NOW - HOUR), tries: 1, not_before_ms: Some(NOW + HOUR), ..ItemRec::default() });
        let hold = Hold { why: "old".into(), ..Hold::default() };
        state.items.insert("PNT-5".into(), ItemRec { stage: "build".into(), hold: Some(hold), ..ItemRec::default() });
        state.closed.insert("PNT-3".into(), (1, HandItem { id: "PNT-3".into(), hint: Some(LaneHint { undo: Some(true), visible: Some(false), ..LaneHint::default() }), ..HandItem::default() }));
        state.loops.insert("fix-screen".into(), LoopRecord { results: vec![LoopResult { at_ms: NOW - HOUR, line: "It is on again.".into(), ..LoopResult::default() }], last_ms: Some(NOW - HOUR), ..LoopRecord::default() });
        state.alerts.insert("item:PNT-2".into(), AlertRec { text: "PNT-2 failed".into(), since_ms: NOW, on: true, ..AlertRec::default() });
        let mut told = Asks::default();
        told.tell("How many brushes?", &Actor::human(), NOW).unwrap();
        let granted = Standing { id: "s1".into(), rev: 1, action: StandingAction::Push { remote: "origin".into(), branch: "main".into() }, granted_ms: Some(NOW - HOUR), until_ms: NOW + HOUR, ..Standing::default() };
        let old = Standing { id: "s0".into(), until_ms: NOW - 1, ..granted.clone() };
        let mut file = spec();
        file.more.rights.push("open-prs".into());
        let facts = Facts { file, approved: true, items: vec![item("PNT-1"), item("PNT-2"), item("PNT-5")], standing: vec![old, granted], asks: told, ..Facts::default() };
        let finished = |n: usize| Ask { id: format!("q{n}"), by: KEEPER.into(), new: NewAsk { key: format!("ask:finished:T-{n}"), title: "Is this right?".into(), ..NewAsk::default() }, ..Ask::default() };
        let mut asks = vec![Ask { id: "a1".into(), new: NewAsk { title: "Which blue?".into(), ..NewAsk::default() }, ..Ask::default() }];
        asks.extend((0..5).map(finished));
        let view = View {
            state: RunState::Stopped,
            machine: canvas_model::works::MachineView {
                load_percent: Some(canvas_model::works::Reading { value: 40, at_ms: NOW - 1_000 }),
                disk_free_bytes: Some(canvas_model::works::Reading { value: 8 << 30, at_ms: NOW - 2_000 }),
                memory_free_bytes: Some(canvas_model::works::Reading { value: 2 << 30, at_ms: NOW - 3_000 }),
            },
            summary: "The emergency stop is on.".into(),
            health: vec!["The log cannot be written.".into(), format!("{NOT_APPROVED}: a new agent")],
            findings: vec![Finding { level: FindingLevel::Warning, line: 3, text: "Careful.".into() }],
            asks: Ok(asks),
            to_approve: Some(("f2".into(), vec!["a new agent".into()])),
            unread: "the last look failed".into(),
            ..view(state, facts)
        };
        let todo = |id: &str, status| Todo { id: id.into(), board: "b".into(), title: format!("Todo {id}"), status, ..Todo::default() };
        let mut done = todo("PNT-3", Status::Done);
        done.origin = Some(canvas_model::todos::Origin { source: "chat:chat".into(), ..Default::default() });
        done.requested_by = Some(canvas_model::todos::RequestedBy { source: "chat".into(), account: "42".into(), ..Default::default() });
        (done.done_ms, done.proof) = (Some(NOW - HOUR), vec![Proof { kind: "commit".into(), target: "1a2b".into(), ..Proof::default() }]);
        done.log.push(LogEntry { ms: NOW - HOUR, by: Actor::bot(KEEPER), kind: LogKind::History, text: "In progress → Done".into() });
        let book = TodoBook { boards: vec![Board { id: "b".into(), canvas_groups: vec!["g1".into()], ..Board::default() }], todos: vec![todo("PNT-1", Status::InProgress), done], ..TodoBook::default() };
        let mut rounds = Rounds::default();
        rounds.start("", "7", &Actor::human(), NOW).unwrap();
        let person = Person { rounds, pinned: vec!["frame-time".into()], ..Person::default() };
        let offer = Offer { fingerprint: "f2".into(), parts: vec!["agent builder: program claude".into()], findings: Vec::new() };
        (view, book, person, offer)
    }

    fn watching() -> View {
        let yaml = "name: Paint app\nstatus: out/status.json\ncontrols:\n  - { id: pause, name: Pause, file: out/PAUSE, does: create }\n";
        let file = file::parse(yaml).file.unwrap();
        View { state: RunState::Running, summary: "It works.".into(), keeper: None, facts: None, watched: Some(Arc::new(WatchedStatus { at_ms: NOW, ..WatchedStatus::default() })), file: Some(Arc::new(file)), ..view(KeeperState::default(), Facts::default()) }
    }

    #[test]
    fn an_owner_message_is_classified_by_account_before_acceptance() {
        use canvas_model::todos::{Origin, RequestedBy};
        let (mut view, mut book, person, offer) = busy();
        let facts = Arc::make_mut(view.facts.as_mut().unwrap());
        facts.file.more.owners.insert("chat".into(), vec!["42".into()]);
        book.todos[0].origin = Some(Origin { source: "chat:chat".into(), ..Default::default() });
        book.todos[0].requested_by = Some(RequestedBy { source: "chat".into(), account: "42".into(), ..Default::default() });
        let input = page(&view, Some(&book), person, &offer, NOW);
        assert!(input.owner_messages.contains(&book.todos[0].id));
    }

    #[test]
    fn an_owner_wait_names_the_resource_and_the_work_using_it() {
        let mut state = KeeperState::default();
        state.runs.insert("r8".into(), RunRec { phase: Phase::Running, item: Some("F".into()), uses: vec!["editor".into()], ..Default::default() });
        state.resources.entry("editor".into()).or_default().run = Some("r8".into());
        let mut file = spec();
        file.more.resources.entry("editor".into()).or_default().name = "Editor A".into();
        let facts = Facts { file, items: vec![WorkItem { title: "Background check".into(), ..item("F") }, WorkItem { owner_request: Some("R".into()), ..item("O") }], ..Default::default() };
        let waits = vec![("F".into(), Waits::StageFull), ("O".into(), Waits::Resource("Editor A".into(), "the run r8 uses it".into()))];
        let seen = Seen { state: &state, facts: &facts, clock: Clock::default(), waits };
        let list = seen.waits();
        assert_eq!(list[0].id, "O");
        assert!(list[0].why.contains("Editor A") && list[0].why.contains("Background check"), "{:?}", list[0]);
    }

    #[test]
    fn health_uses_the_factory_day_not_the_window_clock() {
        let mut facts = Facts::default();
        facts.asks.rule_day = canvas_model::works::keeper::when::local_day(&Clock { wall_ms: NOW, ..Default::default() });
        facts.asks.rule_log.push("A · work branch".into());
        let mut view = view(KeeperState::default(), facts);
        assert_eq!(plain(&view).health.rule_answers.unwrap(), ["A · work branch"]);
        view.clock.wall_ms += DAY;
        assert!(plain(&view).health.rule_answers.unwrap().is_empty());
    }

    #[test]
    fn a_manual_pause_keeps_ready_steps_reorderable_but_not_timed_work() {
        let mut state = KeeperState::default();
        for id in ["A", "B"] { state.items.insert(id.into(), ItemRec { stage: "build".into(), ..Default::default() }); }
        state.items.get_mut("B").unwrap().not_before_ms = Some(NOW + HOUR);
        let facts = Facts { approved: true, file: spec(), stop: Stop::Pause, items: vec![item("A"), item("B")], ..Default::default() };
        let clock = Clock { wall_ms: NOW, ..Default::default() };
        let seen = Seen { state: &state, facts: &facts, clock, waits: decide::waits(&state, &facts, &clock) };
        let todos = ["A", "B"].map(|id| Todo { id: id.into(), ..Default::default() });
        assert_eq!(seen.queue(&todos), ["A"]);
    }

    #[test]
    fn resource_waits_are_not_failures() {
        let mut state = KeeperState::default();
        for (id, kind) in [("guard:room", AlertKind::Guard), ("long:A", AlertKind::LongWait), ("login:tool", AlertKind::Login)] {
            state.alerts.insert(id.into(), AlertRec { kind, on: true, text: id.into(), ..Default::default() });
        }
        let input = plain(&view(state, Facts::default()));
        assert_eq!(input.wrong.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(), ["alert:login:tool"]);
        assert!(input.asks.is_empty());
    }

    #[test]
    fn a_guard_says_what_is_free_and_what_it_needs() {
        let text = |watch: Watch, value: Option<f64>| {
            let mut file = spec();
            file.more.guards = vec![GuardSpec { id: "g".into(), watch, floor: 4.0, ..GuardSpec::default() }];
            let facts = Facts { file, guards: [("g".to_owned(), value)].into(), ..Facts::default() };
            plain(&view(KeeperState::default(), facts)).health.guards[0].text.clone()
        };
        assert_eq!(text(Watch::Memory, Some(3.2)), "3.2 GB free, needs 4");
        assert_eq!(text(Watch::Disk(String::new()), None), "not known now, needs 4 GB");
    }

    #[test]
    fn a_goal_that_rests_says_when_it_is_looked_at_again() {
        let mut state = KeeperState { active_ms: HOUR, ..KeeperState::default() };
        (state.planner.owners_turn, state.planner.resting, state.planner.empty) = (true, vec!["G".into(), "H".into()], 1);
        (state.planner.last_active, state.planner.last_ms) = (HOUR, NOW);
        let goal = |id: &str| WorkItem { level: Level::Goal, ..item(id) };
        let facts = Facts { file: spec(), items: vec![goal("G"), goal("H")], ..Facts::default() };
        let said = |state: KeeperState| page(&view(state, facts.clone()), None, Person::default(), &Offer::default(), NOW).health.links.into_iter().find(|link| link.name == "planner").unwrap();
        let link = said(state.clone());
        let every = facts.file.more.planner.every_ms;
        assert_eq!((link.state, link.note), (LinkState::Ok, format!("Goal \"Todo G\" and 1 more: no new step found; looks again at {:02}:{:02}.", (12 + every / HOUR) % 24, every % HOUR / MIN)));
        // Another look at the same state says the same: no new page message.
        let look = |state: &KeeperState, now: u64| {
            let view = View { clock: Clock { wall_ms: now, ..Clock::default() }, ..view(state.clone(), facts.clone()) };
            page(&view, None, Person::default(), &Offer::default(), now).health.links.into_iter().find(|link| link.name == "planner").unwrap().note
        };
        for after in [0, 20_000, 40_000, 60_000, HOUR] {
            assert_eq!(look(&state, NOW + after), look(&state, NOW), "{after}");
        }
        assert!(look(&state, NOW + every).ends_with("looks again soon."));
        state.planner.owners_turn = false;
        assert_eq!(said(state).note, "");
    }

    #[test]
    fn a_factory_with_each_field_in_use_has_each_field_on_its_page() {
        let (view, book, person, offer) = busy();
        let engine = page(&view, Some(&book), person, &offer, NOW);
        let watched = plain(&watching());
        let no_book = page(&view, None, Person::default(), &offer, NOW);
        let all = [filled(&engine), filled(&watched), filled(&no_book)];
        let empty: Vec<&str> = all[0].keys().filter(|name| !all.iter().any(|one| one[*name])).copied().collect();
        // The service adds private feedback and source questions; no program writes messages.
        assert_eq!(empty, ["feedback", "messages", "source_asks"]);
        let only_watched: Vec<&str> = all[0].iter().filter(|(_, there)| !**there).map(|(name, _)| *name).collect();
        assert_eq!(only_watched, ["controls", "feedback", "messages", "needs_unknown", "source_asks", "todos_unknown"]);

        assert_eq!((engine.name.as_str(), engine.round_label.as_str(), engine.goals_limit), ("Paint app", "Review", 7));
        assert_eq!((engine.runs[0].title.as_str(), engine.runs[0].stage.as_str(), engine.runs[0].tries), ("Todo PNT-1", "Build", 1));
        assert_eq!((engine.failed[0].id.as_str(), engine.failed[0].error.as_str(), engine.finished_total), ("r2", "The test is red.", 2));
        assert_eq!((engine.waits.len(), engine.waits[0].id.as_str(), engine.waits[0].since_ms), (2, "PNT-2", NOW - HOUR));
        assert_eq!(engine.unseen, ["PNT-3".to_owned()].into(), "a missing word is not a no");
        assert_eq!(engine.queue, ["PNT-2"], "what is on hold has its own list");
        assert_eq!(engine.held, [HeldView { ids: vec!["PNT-5".into()], why: "old".into(), ..HeldView::default() }]);
        assert_eq!(engine.standing.iter().map(|one| one.id.as_str()).collect::<Vec<_>>(), ["s1"], "one that has ended does not count");
        assert_eq!((engine.handled[0].id.as_str(), engine.handled[0].proof.as_str(), engine.handled[0].undo), ("todo:PNT-3", "commit 1a2b", true));
        assert_eq!(engine.check, ["todo:PNT-3"], "it is Monday");
        assert_eq!(engine.live_until_ms, NOW + 600_000);
        assert_eq!(engine.lists.iter().map(|list| (list.kind.as_str(), list.lines.len())).collect::<Vec<_>>(), [("finished", 5)], "the question of an agent is not in it");
        assert_eq!(engine.unconnected.as_ref().unwrap().fingerprint, "f2");
        assert_eq!(engine.unconnected.as_ref().unwrap().name, engine.name);
        assert!(engine.wrong.iter().any(|one| one.text == "PNT-2 failed") && !engine.wrong.iter().any(|one| one.text.starts_with(NOT_APPROVED)), "{:?}", engine.wrong);
        assert!(engine.gaps.iter().any(|gap| gap.contains("the last look failed")));
        assert_eq!(engine.health.links.iter().map(|link| link.name.as_str()).collect::<Vec<_>>(), ["watch entry", "service", "keeper", "planner", "workers"]);
        assert!(engine.health.repairs[0].text.contains("The test screen: It is on again."));
        assert_eq!(engine.health.machine, view.machine);
        let old: HealthView = serde_json::from_str("{}").unwrap();
        assert_eq!(old.machine, canvas_model::works::MachineView::default());
        assert!(serde_json::to_value(old).unwrap().get("machine").is_none());
        assert!(watched.controls[0].on && watched.health == HealthView::default());
    }

    #[test]
    fn a_worker_belongs_to_one_active_factory_and_not_to_an_emergency_stop() {
        let mut state = KeeperState::default();
        state.runs.insert("r1".into(), RunRec { role: Role::Maker, phase: Phase::Running, item: Some("A".into()), ..Default::default() });
        let facts = Facts { approved: true, items: vec![WorkItem { goal: Some("G".into()), ..item("A") }], ..Default::default() };
        let views = [view(state.clone(), facts.clone())];
        let worker = super::super::chat::worker;
        assert_eq!(worker(&views, "c1", "k", "r1").unwrap().1, "G");
        assert!(worker(&views, "c1", "other", "r1").is_none());
        assert!(worker(&views, "other", "k", "r1").is_none());
        state.emergency = true;
        assert!(worker(&[view(state, facts)], "c1", "k", "r1").is_none());
    }

    #[test]
    fn chat_has_one_roster_identity_but_only_the_owner_chat_shows_its_output() {
        let mut facts = Facts { file: spec(), approved: true, ..Default::default() };
        facts.file.base.name = "Studio".into();
        facts.asks.chat.push(canvas_model::works::ChatTurn { id: "chat:1".into(), text: "/act pause".into(), ..Default::default() });
        let mut state = KeeperState::default();
        state.planner.run = Some("r1".into());
        state.runs.insert("r1".into(), RunRec { role: Role::Planner, phase: Phase::Running, whys: vec![PlanWhy::Question("chat:1".into())], ..Default::default() });
        let mut status = WatchedStatus::default();
        fill_status(&mut status, &state, &facts, Clock { wall_ms: NOW, ..Default::default() });
        let view = view(state, facts);
        let page = plain(&view);
        assert_eq!(page.name, "Studio");
        assert_eq!(page.runs, live_runs(&view));
        assert_eq!(page.runs, status.runs);
        assert_eq!(page.runs[0].title, "Factory chat");
        assert!(page.runs[0].transcript.is_empty());
        let temp = super::super::testing::Temp::new("chat-roster");
        let dir = super::super::dir(&temp, &view.reg.key).join("runs/r1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("out.log"), "private output").unwrap();
        assert!(transcript(&temp, &view, "r1").is_err());
        let source = super::super::chat::source(&view.reg.key, "r1");
        let views = [view];
        assert!(super::super::chat::delegated(&views, "c1", &source).is_some());
        assert!(super::super::chat::delegated(&views, "other", &source).is_none());
        let mut views = views;
        std::sync::Arc::make_mut(views[0].facts.as_mut().unwrap()).asks.chat[0].text = "Please pause".into();
        assert!(super::super::chat::delegated(&views, "c1", &source).is_some());
        std::sync::Arc::make_mut(views[0].facts.as_mut().unwrap()).asks.chat[0].text = "/read What changed?".into();
        assert!(super::super::chat::delegated(&views, "c1", &source).is_none());
    }

    #[test]
    fn the_status_file_names_the_same_live_workers_as_the_page() {
        use canvas_model::works::keeper::watched;
        let (view, ..) = busy();
        let state = view.keeper.as_deref().unwrap();
        let facts = view.facts.as_deref().unwrap();
        let mut status = WatchedStatus::default();
        fill_status(&mut status, state, facts, view.clock);
        let read = watched::read(&watched::write(&status)).unwrap();
        let page = plain(&view);
        assert_eq!(read.runs, page.runs);
        assert_eq!(read.stages.iter().find(|s| s.id == "build").unwrap().running, 1);
        assert_eq!(read.runs[0].transcript, "runs/r1/out.log");
        assert_eq!(read.runs[0].todo, "PNT-1");
        assert_eq!(read.runs[0].stage, "Build");
    }

    #[test]
    fn live_run_lookup_uses_the_engine_snapshot_and_only_its_own_output() {
        let (view, ..) = busy();
        let temp = super::super::testing::Temp::new("run-transcript");
        let dir = super::super::dir(&temp, &view.reg.key).join("runs").join("r1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("out.log"), "line\n".repeat(100_000) + "latest").unwrap();
        let runs = live_runs(&view);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].todo, "PNT-1");
        assert_eq!(runs[0].state, Some(RunState::Running));
        let mut starting = view.clone();
        let run = std::sync::Arc::make_mut(starting.keeper.as_mut().unwrap()).runs.get_mut("r1").unwrap();
        run.phase = Phase::Intended;
        std::sync::Arc::make_mut(starting.keeper.as_mut().unwrap()).items.get_mut("PNT-1").unwrap().tries = u32::MAX;
        assert_eq!(live_runs(&starting)[0].tries, 255);
        assert_eq!(live_runs(&starting)[0].state, Some(RunState::Held));
        let text = transcript(&temp, &view, "r1").unwrap();
        assert!(text.ends_with("latest") && text.len() < 500_000);
        for bad in ["r2", "../r1", "r1:stream", "r1\\..", ""] {
            assert!(transcript(&temp, &view, bad).is_err());
        }
        let mut watched = view;
        watched.keeper = None;
        watched.reg.folder = dir.display().to_string();
        for path in ["out.log", "../out.log", "C:\\out.log", "out.log:stream"] {
            let run = RunView { id: "watch".into(), transcript: path.into(), ..Default::default() };
            watched.watched = Some(std::sync::Arc::new(canvas_model::works::WatchedStatus { runs: vec![run], ..Default::default() }));
            assert_eq!(transcript(&temp, &watched, "watch").is_ok(), path == "out.log");
        }
    }

    #[test]
    fn what_a_person_approves_is_of_the_same_file() {
        let (view, book, person, offer) = busy();
        let other = Offer { fingerprint: "f3".into(), ..offer };
        assert_eq!(page(&view, Some(&book), person, &other, NOW).unconnected.unwrap().fingerprint, "");
    }

    #[test]
    fn the_state_word() {
        let facts = || Facts { file: spec(), approved: true, ..Facts::default() };
        let idle = view(KeeperState::default(), facts());
        assert_eq!((plain(&idle).state, plain(&idle).summary.as_str()), (RunState::Idle, "Nothing to do."));
        for state in [RunState::Running, RunState::Paused, RunState::Stopped, RunState::Failed] {
            assert_eq!(plain(&View { state, ..idle.clone() }).state, state);
        }
        let held = |hold: HoldRec| {
            let budget = ProgramBudget { hold: Some(hold), ..ProgramBudget::default() };
            let input = plain(&view(KeeperState { budgets: [("claude".to_owned(), budget)].into(), ..KeeperState::default() }, facts()));
            assert_eq!(input.state, RunState::Held);
            assert!(!input.health.budgets[0].reason.is_empty());
            input.summary
        };
        assert_eq!(held(HoldRec { why: HoldWhy::Limit, until_ms: Some(NOW + 2 * HOUR + 1_800_000) }), "claude: its limit of use is reached. It goes on at 14:30.");
        assert!(held(HoldRec { why: HoldWhy::Login, until_ms: Some(NOW + HOUR) }).contains("not signed in"));
        let mut low = facts();
        low.guards.insert("disk".into(), Some(4.0));
        let guard = GuardRec { level: GuardLevel::Floor, ..GuardRec::default() };
        let input = plain(&view(KeeperState { guards: [("disk".to_owned(), guard)].into(), ..KeeperState::default() }, low));
        assert_eq!((input.state, input.summary.as_str()), (RunState::Held, "There is too little free space: see Health."));
        assert!(input.health.guards.iter().any(|guard| !guard.ok));
        // The reason of the work itself, not a guess.
        let mut waiting = facts();
        waiting.items = vec![item("PNT-1")];
        let aside = ItemRec { stage: "build".into(), aside: Some("you said not now".into()), ..ItemRec::default() };
        let input = plain(&view(KeeperState { items: [("PNT-1".to_owned(), aside)].into(), ..KeeperState::default() }, waiting));
        assert_eq!((input.state, input.waits.len()), (RunState::Idle, 1));
        assert!(input.summary.starts_with("1 piece of work waits: it is put aside: you said not now"), "{}", input.summary);
        // Without its engine nobody knows more, and the page says it.
        let failed = plain(&View { state: RunState::Failed, summary: "Another engine runs it.".into(), keeper: None, facts: None, unread: "Another engine runs it.".into(), asks: Err("Another engine runs it.".into()), ..idle });
        assert_eq!((failed.state, failed.stages.len(), failed.gaps.len()), (RunState::Failed, 0, 2), "{:?}", failed.gaps);
        assert!(failed.needs_unknown && !input.needs_unknown);
        assert!(failed.health.links.iter().any(|link| link.name == "keeper" && link.state == LinkState::Bad));
    }

    #[test]
    fn a_factory_that_is_stopped_has_no_next_run_and_nothing_late() {
        let late = |engine: Engine, stop: Stop| {
            let loops = spec().base.loops.iter().map(|one| (one.id.clone(), LoopRecord { last_ms: Some(NOW - 40 * DAY), results: vec![LoopResult { at_ms: NOW - 40 * DAY, word: LoopWord::Nothing, ..LoopResult::default() }], ..LoopRecord::default() })).collect();
            let old = View { reg: Registration { connected_ms: NOW - 50 * DAY, ..reg() }, ..view(KeeperState { engine, loops, ..KeeperState::default() }, Facts { file: spec(), approved: true, stop, ..Facts::default() }) };
            plain(&old)
        };
        let runs = late(Engine::Running, Stop::No);
        assert!(runs.loops.iter().any(|one| matches!(one.state, LoopState::Late | LoopState::Missed)), "{:?}", runs.loops);
        let paused = Engine::Paused { by: "you".into(), why: String::new(), since_ms: NOW };
        for input in [late(paused, Stop::No), late(Engine::Running, Stop::Now)] {
            assert!(input.loops.iter().all(|one| one.state == LoopState::Paused && (one.next_ms, one.late_ms, one.missed) == (0, 0, 0) && !one.can.contains(&LoopAct::Resume)), "{:?}", input.loops);
            assert!(!input.wrong.iter().any(|one| one.id.starts_with("loop:")), "{:?}", input.wrong);
        }
    }

    #[test]
    fn a_loop_that_looks_during_a_pause_is_not_shown_as_paused() {
        let look = |engine: Engine, stop: Stop, during_pause: bool| {
            let mut file = spec();
            let one = &mut file.base.loops[0];
            one.run = LoopRun::Program(vec!["look".into()]);
            one.every_ms = Some(60 * MIN);
            let id = one.id.clone();
            file.more.loops.entry(id.clone()).or_default().during_pause = during_pause;
            let record = LoopRecord { last_ms: Some(NOW - 10 * MIN), results: vec![LoopResult { at_ms: NOW - 10 * MIN, word: LoopWord::Nothing, ..LoopResult::default() }], ..LoopRecord::default() };
            let state = KeeperState { engine, loops: [(id.clone(), record)].into(), ..KeeperState::default() };
            let input = plain(&view(state, Facts { file, approved: true, stop, ..Facts::default() }));
            let one = input.loops.iter().find(|one| plain_loop(&one.id) == id).unwrap();
            (one.state, one.next_ms > NOW)
        };
        let paused = || Engine::Paused { by: "you".into(), why: String::new(), since_ms: NOW };
        assert_eq!(look(paused(), Stop::No, true), look(Engine::Running, Stop::No, true));
        assert_eq!(look(Engine::Running, Stop::Pause, true), (LoopState::OnTime, true));
        for halted in [look(paused(), Stop::No, false), look(paused(), Stop::Now, true), look(Engine::Stopped { by: "you".into(), since_ms: NOW }, Stop::No, true)] {
            assert_eq!(halted, (LoopState::Paused, false));
        }
    }

    /// A factory whose slow mode has no places, in its slow mode.
    fn resting(budget: ProgramBudget) -> View {
        let mut file = spec();
        file.base.budget.turbo_until = None;
        file.more.budget.get_mut("claude").unwrap().modes = vec![(BudgetMode::Slow, ModeSpec { places: Some(0), ..ModeSpec::default() })];
        let agent = LoopRun::Agent { agent: "builder".into(), prompt: "prompts/links.md".into() };
        file.base.loops.push(LoopSpec { id: "links".into(), name: "Broken links".into(), every_ms: Some(2 * HOUR), run: agent, ..file.base.loops[0].clone() });
        let last = LoopResult { at_ms: NOW - DAY / 2, word: LoopWord::Nothing, ..LoopResult::default() };
        let state = KeeperState {
            budgets: [("claude".to_owned(), ProgramBudget { mode: BudgetMode::Slow, longest_ms: 7 * DAY, ..budget })].into(),
            items: [("PNT-1".to_owned(), ItemRec { stage: "build".into(), queued_ms: Some(NOW - HOUR), ..ItemRec::default() })].into(),
            loops: [("links".to_owned(), LoopRecord { last_ms: Some(last.at_ms), results: vec![last], ..LoopRecord::default() })].into(),
            ..KeeperState::default()
        };
        view(state, Facts { file, approved: true, items: vec![item("PNT-1")], ..Facts::default() })
    }

    fn sample(ago: u64) -> Sample {
        Sample { at_ms: NOW - ago, used: 0.4, resets_ms: Some(NOW + 5 * DAY) }
    }

    /// Slow with no places is the plan for an even week, not trouble.
    #[test]
    fn a_planned_pause_is_told_as_a_wait() {
        let view = resting(ProgramBudget { samples: vec![sample(5 * MIN)], ..ProgramBudget::default() });
        let input = plain(&view);
        let page = crate::service::works_page::preview(&input, NOW);
        let said = calm::calm(&page, NOW);
        let all = format!("{:?}\n{said:#?}\n{:#?}\n{:#?}\n{:#?}\n{}", (page.state, &page.summary), page.health.budgets, page.waits, page.loops.last(), calm::brief_markdown(&page, NOW, 150));
        assert!(said.headline.starts_with("Waits for the even use of the week, and goes on at about "), "{all}");
        assert_eq!(said.sub, "Your own work and live work still start.", "{all}");
        assert_eq!(page.state, RunState::Idle, "{all}");
        assert!(page.wrong.is_empty(), "{all}");
        assert!(!all.contains("(until") && !all.contains("Nothing runs") && !all.contains("Held"), "{all}");
        assert!(summary(&view).ends_with(calm::STILL_STARTS), "the command line says it too: {}", summary(&view));
        let one = page.loops.iter().find(|one| one.id.ends_with("links")).unwrap();
        assert_eq!((one.state, one.next_ms), (LoopState::OnTime, page.health.budgets[0].until_ms), "{all}");
    }

    #[test]
    fn a_pause_without_a_meter_says_since_when() {
        let said = |budget: ProgramBudget| calm::calm(&crate::service::works_page::preview(&plain(&resting(budget)), NOW), NOW).headline;
        let silent = ProgramBudget { samples: vec![sample(3 * HOUR)], ..ProgramBudget::default() };
        assert_eq!(said(silent.clone()), "Waits for the even use of the week; the time is not known, because its meter says nothing since 09:00.");
        assert_eq!(said(ProgramBudget::default()), "Waits for the even use of the week; the time is not known, because its meter has said nothing yet.");
        let guess = Guess { used: 400_000_000, at_ms: NOW, reset_ms: NOW + 5 * DAY, worked: 0 };
        let guessed = said(ProgramBudget { guess: Some(guess), ..silent.clone() });
        assert!(guessed.contains(" and goes on at about ") && guessed.ends_with(" (an estimate: its meter says nothing since 09:00)."), "{guessed}");
        // The person chose it.
        let over = Override { mode: BudgetMode::Slow, until_ms: Some(NOW + HOUR), by: "you".into(), ..Override::default() };
        assert_eq!(said(ProgramBudget { over: Some(over), ..silent.clone() }), "Waits: you chose the slow mode, which has no places; it goes on at 13:00.");
        // The share that stays for the person is used up: that is no such pause.
        let full = ProgramBudget { samples: vec![Sample { used: 0.99, ..sample(5 * MIN) }], ..ProgramBudget::default() };
        let input = plain(&resting(full));
        assert!(input.state == RunState::Held && !input.health.budgets[0].rests, "{}", input.summary);
    }

    #[test]
    fn a_status_that_nobody_wrote_is_not_a_state() {
        let old = View { state: RunState::Unknown, watched: None, ..watching() };
        let input = plain(&old);
        assert_eq!((input.state, input.fresh, input.source), (RunState::Unknown, Fresh::Unknown, PageSource::Watched));
    }

    #[test]
    fn each_wait_has_its_words() {
        let (view, book, person, offer) = busy();
        let input = page(&view, Some(&book), person, &offer, NOW);
        assert!(input.waits.iter().all(|wait| !wait.why.trim().is_empty() && !wait.title.is_empty()));
        assert!(input.waits[0].why.contains("13:00"), "{}", input.waits[0].why);
    }

    #[test]
    fn the_input_changes_only_when_something_changed() {
        let (mut view, book, person, offer) = busy();
        // The Keeper's clocks go on together.
        let mut at = |more: u64| {
            view.clock.wall_ms = NOW + more;
            let mut state = (**view.keeper.as_ref().unwrap()).clone();
            state.active_ms = 5 * HOUR + more;
            view.keeper = Some(Arc::new(state));
            let mut input = page(&view, Some(&book), person.clone(), &offer, NOW + more);
            // The times that move by themselves: the page takes them out too.
            input.runs.iter_mut().chain(&mut input.failed).for_each(|run| run.seen_ms = 0);
            input.health.links.iter_mut().for_each(|link| link.seen_ms = 0);
            input.loops.iter_mut().for_each(|one| one.late_ms = 0);
            input
        };
        assert_eq!(at(0), at(2_000));
        assert_eq!(at(0), at(61_000));
    }

    #[test]
    fn a_keeper_that_does_not_look_any_more_is_not_live() {
        let idle = view(KeeperState::default(), Facts { file: spec(), ..Facts::default() });
        assert_eq!(plain(&idle).fresh, Fresh::Live);
        let late = page(&idle, Some(&TodoBook::default()), Person::default(), &Offer::default(), NOW + 60_000);
        assert_eq!(late.fresh, Fresh::At { ms: NOW, old_after_ms: FRESH_MS });
    }

    #[test]
    fn a_file_is_offered_whole_or_with_its_errors() {
        let temp = crate::works::testing::Temp::new("input-offer");
        let folder = temp.join("group");
        std::fs::create_dir_all(folder.join(".canvas")).unwrap();
        let path = folder.join(".canvas").join(world::FILE);
        std::fs::write(&path, "name: Paint app\nagents:\n  builder: { program: claude, args: [-p] }\nstages:\n  - { id: build, agent: builder }\n").unwrap();
        let good = offer(&folder);
        assert_eq!(good.fingerprint, world::to_approve(&folder).unwrap().2);
        assert!(good.parts.iter().any(|part| part.contains("builder") && part.contains("claude") && part.contains("-p")), "{:?}", good.parts);
        std::fs::write(&path, "name: Paint app\nstages:\n  - { id: build, agent: nobody }\n").unwrap();
        let bad = offer(&folder);
        assert!(bad.fingerprint.is_empty() && bad.findings.iter().any(|one| one.level == FindingLevel::Error), "{bad:?}");
    }
}
