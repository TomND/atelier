//! The factory page for the clients that show it (`ServiceMsg::Works`,
//! `CAP_WORKS`): made from what the Keeper gives for each factory
//! ([`PageInput`]) and, for a group without one, from what the service knows
//! of its sessions, passive agents and automations.
//!
//! A page goes out when something in it changed, at most every 500 ms; when
//! only times moved, at most once a minute; else never. It is cut to its
//! limits here, with each total beside its list, so a client never has to
//! guess whether it sees everything.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, UNIX_EPOCH};

use canvas_common::protocol::{Activity, CAP_WORKS, SessionSummary};
use canvas_model::bus::{BusState, Local, PassiveSpec, PassiveState, RouteGroup, Routing};
use canvas_model::reports::{clean_line, show_exact};
use canvas_model::todos::{Level, LogKind, Proof, RelKind, Status, Todo, TodoBook};
use canvas_model::works::keeper::asks::{AskList, LIST_LINES};
use canvas_model::works::keeper::{KEEPER, KEEPER_KEYS};
use canvas_model::works::{
    AnsweredView, Ask, AskAnswer, AskKind, FactoryPage, Fresh, GoalLine, GoalView, HandledView, HeldView, Lane, LinkView, LoopKind, LoopSource, LoopState, LoopView, Msg, NeedKind, NeedView, NoteState, PageSource, PageTarget, ProofView, ReadyView, RequestView,
    RuleView, StandingView, RunState, RunView, TileBody, TileKind, TileView, Unconnected, VerdictKind, WorksPage, WrongView, tiles,
};

use super::factory_watch::{self, Watch};
use super::sources::Questions;
use super::{Client, Shared, lock, works_input};
use crate::paths::now_ms;
use crate::protocol::ServiceMsg;
use crate::works::input::{Offer, PageInput, offer};
use crate::works::person::ASK;

/// Two pages are at least this far apart.
const GAP: Duration = Duration::from_millis(500);
/// How often it looks for changes that nobody told it of.
const POLL: Duration = Duration::from_secs(2);
/// Steps and proofs that a result names.
const MAX_SAID: usize = 5;
/// Pages where only times moved.
const TIMES_MS: u64 = 60_000;
/// The largest page as JSON.
const MAX_JSON: usize = 512 * 1024;
const DAY: u64 = 24 * 3_600_000;

const MAX_FACTORIES: usize = 50;
const MAX_LONG: usize = 50;
const MAX_QUEUE: usize = 200;
const MAX_SHORT: usize = 20;
const MAX_ROUNDS: usize = 2;
/// All of it can be read: it is cut only when the whole page is too large.
const MAX_WRONG: usize = 200;
const MAX_LOOPS: usize = 100;
const MAX_TILES: usize = 24;
const MAX_STAGES: usize = 12;
/// A rules file larger than this is not read.
const MAX_RULES: u64 = 256 * 1024;

/// The page of each canvas that a window shows.
pub(super) type Pages = HashMap<String, Sent>;

/// The page as it was sent last.
#[derive(Default)]
pub(super) struct Sent {
    page: WorksPage,
    /// When it was made (the service's clock, 0: never).
    made_ms: u64,
    /// Counts the pages that had to go out ([`Told`]).
    count: u64,
    /// When it went out last, as it was then: whole, and without its times.
    sent_ms: u64,
    whole: String,
    still: String,
    files: Files,
}

impl Sent {
    /// Takes a new page, and counts it when it has to go out.
    fn take(&mut self, page: WorksPage, now: u64) -> bool {
        let (whole, still) = (json(&page), json(&without_times(&page)));
        self.page = page;
        self.made_ms = now;
        let send = self.sent_ms == 0 || still != self.still || (whole != self.whole && now.saturating_sub(self.sent_ms) >= TIMES_MS);
        if send {
            (self.sent_ms, self.whole, self.still) = (now, whole, still);
            self.count += 1;
        }
        send
    }

    /// `look_only`: for a window that cannot approve or answer.
    fn message(&self, look_only: bool) -> ServiceMsg {
        let mut page = WorksPage { sent_ms: now_ms(), look_only, ..self.page.clone() };
        for f in &mut page.factories {
            if look_only { f.chat = Default::default(); f.feedback.clear(); }
            f.feedback_enabled = !look_only && matches!(f.source, PageSource::Engine | PageSource::Watched);
        }
        ServiceMsg::Works { json: serde_json::to_string(&Msg::Page(page)).unwrap_or_default() }
    }
}

/// The page that each window got last from [`run`]: canvas and count. A window
/// that connects or changes its canvas while a page is made is not on the list
/// of that page; it is behind then, and gets it the next time.
#[derive(Default)]
struct Told(HashMap<u64, (String, u64)>);

impl Told {
    /// Whether the window does not have this page yet; it counts as sent then.
    fn behind(&mut self, client: u64, canvas: &str, count: u64) -> bool {
        let now = (canvas.to_owned(), count);
        self.0.insert(client, now.clone()).is_none_or(|before| before != now)
    }
}

fn json(page: &WorksPage) -> String {
    serde_json::to_string(page).unwrap_or_default()
}

/// The page with the times that move by themselves taken out.
fn without_times(page: &WorksPage) -> WorksPage {
    let mut page = page.clone();
    page.sent_ms = 0;
    for f in &mut page.factories {
        if let Fresh::At { ms, .. } = &mut f.fresh {
            *ms = 0;
        }
        for run in f.runs.iter_mut().chain(&mut f.failed) {
            run.seen_ms = 0;
        }
        for link in &mut f.health.links {
            link.seen_ms = 0;
        }
        // Free memory is another number at each look; whether it is enough is not.
        for guard in &mut f.health.guards {
            guard.text.clear();
        }
        // The same for what is measured: only the first number is news.
        let machine = &mut f.health.machine;
        for reading in [&mut machine.load_percent, &mut machine.disk_free_bytes, &mut machine.memory_free_bytes].into_iter().flatten() {
            (reading.value, reading.at_ms) = (0, 0);
        }
        // The window counts it from the next run (`calm::late_ms`).
        for l in &mut f.loops {
            l.late_ms = 0;
        }
    }
    page
}

/// Something on the page changed: it goes out soon.
pub(super) fn wake(shared: &Shared) {
    let _ = shared.works_wake.try_send(());
}

/// The canvas of a window (until it told: the one opened last).
pub(super) fn routing_of(shared: &Shared, client: u64) -> Routing {
    let own = lock(&shared.window_routing).get(&client).cloned();
    let last = lock(&shared.routing).clone();
    // Two windows on one canvas: what was told last is the newest.
    own.filter(|r| r.canvas != last.canvas).unwrap_or(last)
}

/// What is known of a canvas that some window shows (`None`: none does).
pub(super) fn routing_for(shared: &Shared, canvas: &str) -> Option<Routing> {
    let last = lock(&shared.routing).clone();
    if last.canvas == canvas {
        return Some(last);
    }
    lock(&shared.window_routing).values().find(|r| r.canvas == canvas).cloned()
}

/// Makes the pages, and sends each window the one of its canvas: also to a
/// window that just connected or opened another canvas ([`wake`]).
pub(super) fn run(shared: Arc<Shared>, wake: crossbeam_channel::Receiver<()>) {
    let mut told = Told::default();
    let mut refreshed = Instant::now();
    let mut version = 0;
    loop {
        let chatting = lock(&shared.works_pages).values().any(|s| s.page.factories.iter().any(|f| f.chat.turns.last().is_some_and(|t| t.answer.is_empty())));
        let _ = wake.recv_timeout(if chatting { GAP } else { POLL });
        if shared.shutting_down.load(Ordering::Relaxed) {
            return;
        }
        let started = Instant::now();
        let clients: Vec<Arc<Client>> = lock(&shared.clients).values().filter(|c| c.caps() & CAP_WORKS != 0).cloned().collect();
        told.0.retain(|id, _| clients.iter().any(|c| c.id == *id));
        let mut canvases: BTreeMap<String, (Routing, Vec<Arc<Client>>)> = BTreeMap::new();
        for client in clients {
            let routing = routing_of(&shared, client.id);
            canvases.entry(routing.canvas.clone()).or_insert_with(|| (routing, Vec::new())).1.push(client);
        }
        lock(&shared.works_pages).retain(|canvas, _| canvases.contains_key(canvas));
        for (canvas, (routing, clients)) in canvases {
            make(&shared, &routing);
            let count = lock(&shared.works_pages).entry(canvas.clone()).or_default().count;
            // Not only when this page is new: [`message`] may have made it, and a
            // window may have come after the last one went out.
            let behind: Vec<_> = clients.iter().filter(|c| told.behind(c.id, &canvas, count)).collect();
            if !behind.is_empty() {
                let messages = {
                    let mut pages = lock(&shared.works_pages);
                    let sent = pages.entry(canvas).or_default();
                    [false, true].map(|look_only| behind.iter().any(|c| super::who::nameless(c) == look_only).then(|| sent.message(look_only)))
                };
                for client in behind {
                    if let Some(message) = &messages[usize::from(super::who::nameless(client))] {
                        client.send(message.clone());
                    }
                }
            }
        }
        let current = super::works::version(&shared);
        if current != version || refreshed.elapsed() >= POLL {
            version = current;
            super::works::refresh_terminals(&shared);
            refreshed = Instant::now();
        }
        std::thread::sleep(GAP.saturating_sub(started.elapsed()));
    }
}

/// Makes the page as it is now; its count goes up when it has to go out.
fn make(shared: &Shared, routing: &Routing) {
    let now = now_ms();
    let inputs = inputs(shared, routing, now);
    // Files are read without the lock: a slow disk does not hold a window that
    // connects now.
    let mut files = std::mem::take(&mut lock(&shared.works_pages).entry(routing.canvas.clone()).or_default().files);
    let page = page(&routing.canvas, &inputs, &mut files, now);
    let mut pages = lock(&shared.works_pages);
    let sent = pages.entry(routing.canvas.clone()).or_default();
    sent.files = files;
    if now >= sent.made_ms {
        sent.take(page, now);
    }
}

/// The page that a factory's brief is written from, also while no window shows
/// its canvas. `None`: it is not known now, so the brief has to wait.
pub(super) fn for_brief(shared: &Shared, canvas: &str, key: &str, book: &TodoBook, now: u64) -> Option<FactoryPage> {
    let mut inputs = [works_input::for_brief(shared, key, book, now)?];
    source_needs(&mut inputs, super::sources::questions(shared, canvas).as_deref());
    Some(project(&inputs[0], now))
}

/// Every group's input, with what the sources ask about its requests.
fn inputs(shared: &Shared, routing: &Routing, now: u64) -> Vec<PageInput> {
    let mut inputs = group_inputs(shared, routing, now);
    if crate::doc::valid_canvas_id(&routing.canvas) {
        source_needs(&mut inputs, super::sources::questions(shared, &routing.canvas).as_deref());
    }
    inputs
}

/// Puts each question of a source on the page of the group whose todos have
/// its request: on one page. The source keeps the question, so a copy of it
/// among the Keeper's asks (its answer would reach nobody) does not show.
/// `None`: the sources cannot be read.
pub(super) fn source_needs(inputs: &mut [PageInput], sources: Option<&[Questions]>) {
    let Some(sources) = sources else {
        for input in inputs {
            input.needs_unknown = true;
            input.gaps.push("The sources of requests cannot be read.".into());
        }
        return;
    };
    let mut order: Vec<usize> = (0..inputs.len()).collect();
    order.sort_by_key(|i| !connected(&inputs[*i]));
    for source in sources {
        let name = clean_line(&source.name, 80);
        if source.unknown {
            for input in inputs.iter_mut().filter(|i| i.todos.iter().any(|t| t.board == source.board)) {
                input.needs_unknown = true;
                input.gaps.push(format!("What the source “{name}” asks is not known: it cannot be read."));
            }
        }
        for ask in &source.asks {
            let Some(at) = order.iter().find(|i| inputs[**i].todos.iter().any(|t| t.id == ask.todo)) else { continue };
            inputs.iter_mut().for_each(|i| i.asks.retain(|a| a.new.key != ask.key));
            let asked = Ask { id: ask.key.clone(), rev: super::sources::rev_of(ask), by: format!("the source “{name}”"), new: ask.clone(), ..Ask::default() };
            inputs[*at].source_asks.push(NeedView { choices_only: true, ..ask_need(&asked).1 });
        }
    }
}

/// What the Keeper gives, and the groups it says nothing of.
fn group_inputs(shared: &Shared, routing: &Routing, now: u64) -> Vec<PageInput> {
    // A canvas without an id has no book; one that cannot be read is not an empty one.
    let book = if crate::doc::valid_canvas_id(&routing.canvas) { super::todos::view_of(shared, routing) } else { Some(Default::default()) };
    let (mut inputs, unread) = works_input::page_inputs(shared, &routing.canvas, book.as_deref(), now);
    let watch = factory_watch::load(&shared.instance.home);
    let local = Local::now();
    let bus = lock(&shared.bus).clone();
    let sessions: HashMap<String, SessionSummary> = routing
        .members
        .keys()
        .filter_map(|id| {
            let native = shared.native_of(id);
            lock(&shared.sessions).get(&native).cloned().map(|s| (id.clone(), s))
        })
        .collect();
    let known = Known { bus: &bus, sessions: &sessions, book: book.as_deref(), watch: &watch, local };
    last_reports(&mut inputs, lock(&shared.reports).reports());
    for input in &mut inputs {
        // Passive agents and automations of the group work beside its factory.
        if let Some(group) = routing.group(&input.group) {
            let more = loops_of(routing, group, &known, now);
            input.loops.extend(more.loops);
            input.wrong.extend(more.wrong);
            input.gaps.extend(more.gaps);
        }
    }
    let others: Vec<&RouteGroup> = routing.groups.iter().filter(|g| !inputs.iter().any(|i| i.group == g.id)).collect();
    for group in others {
        let mut input = group_input(routing, group, &known, now);
        works_input::without_factory(shared, &mut input, &unread);
        inputs.push(input);
    }
    inputs
}

/// The way from each loop of a factory to its newest report that is still
/// stored (`reports`: newest first).
fn last_reports(inputs: &mut [PageInput], reports: &[canvas_model::reports::Report]) {
    for input in inputs {
        let of = format!("factory:{}/", input.key);
        for one in &mut input.loops {
            let Some(id) = one.id.strip_prefix(&of) else { continue };
            one.report = reports.iter().find(|r| r.factory == input.key && r.work.loop_id == id).map(|r| r.id.clone()).unwrap_or_default();
        }
    }
}

/// The connected factories: group → key.
pub(super) fn factories(shared: &Shared) -> BTreeMap<String, String> {
    works_input::connected(shared)
}

/// A factory that is approved (one with a changed file still is), not a
/// plain group.
fn connected(input: &PageInput) -> bool {
    matches!(input.source, PageSource::Engine | PageSource::Watched)
}

/// What the service knows of the groups that have no factory.
struct Known<'a> {
    bus: &'a BusState,
    sessions: &'a HashMap<String, SessionSummary>,
    /// `None`: it cannot be read.
    book: Option<&'a TodoBook>,
    watch: &'a Watch,
    local: Local,
}

/// When a passive agent's own clock wakes it next (0: it has none, or it is
/// paused or has ended), and when that is too late.
fn due(spec: &PassiveSpec, state: &PassiveState, local: &Local, now: u64) -> (u64, u64) {
    if spec.paused || state.status == "done" {
        return (0, 0);
    }
    if spec.every_minutes > 0 {
        let every = u64::from(spec.every_minutes) * 60_000;
        let next = if state.last_every_ms > 0 { state.last_every_ms + every } else { 0 };
        return (next, (every / 4).max(600_000));
    }
    let Some(at) = canvas_model::bus::parse_hhmm(&spec.daily_at) else { return (0, 0) };
    let minutes = u64::from(local.hour) * 60 + u64::from(local.minute);
    let midnight = (now - now % 60_000).saturating_sub(minutes * 60_000);
    let today = midnight + u64::from(at) * 60_000;
    (if state.last_daily == local.date() { today + DAY } else { today }, DAY / 4)
}

/// What works in a group without a factory's help.
#[derive(Default)]
struct Beside {
    loops: Vec<LoopView>,
    wrong: Vec<WrongView>,
    gaps: Vec<String>,
}

/// The passive agents and automations of a group: when they run, and what
/// went wrong with them.
fn loops_of(routing: &Routing, group: &RouteGroup, known: &Known, now: u64) -> Beside {
    let Known { bus, watch, local, .. } = known;
    let Beside { mut loops, mut wrong, mut gaps } = Beside::default();
    for spec in routing.passive.iter().filter(|p| p.group == group.id && !p.canvas_wide) {
        let state = bus.passive.get(&spec.key).cloned().unwrap_or_default();
        let every = u64::from(spec.every_minutes) * 60_000;
        let ended = state.status == "done";
        let (next, grace) = due(spec, &state, local, now);
        // Its clock can go on while no run comes of it: the last run counts too.
        let after_last = state.last_run_ms + if every > 0 { every } else { DAY };
        let expected = if next > 0 { next.min(after_last) } else { after_last };
        let late = if grace == 0 || state.last_run_ms == 0 { 0 } else { now.saturating_sub(expected + grace) };
        let mut when = Vec::new();
        if ended {
            when.push("ended".to_owned());
        }
        if spec.every_minutes > 0 {
            when.push(format!("every {}", canvas_common::paths::format_age(0, every)));
        }
        if !spec.daily_at.is_empty() {
            when.push(format!("daily at {}", spec.daily_at));
        }
        if !spec.subscribe.is_empty() {
            when.push("on events".into());
        }
        let failures = state.failures;
        let target = PageTarget::Loop { id: spec.key.clone() };
        if failures > 0 && !ended {
            let why = clean_line(&state.last_error, 200);
            let right = if failures > 1 { format!("{failures} times in a row") } else { String::new() };
            wrong.push(WrongView { id: format!("loop:{}", spec.key), text: if why.is_empty() { format!("{} failed.", spec.name) } else { format!("{} failed: {why}", spec.name) }, right, at_ms: state.last_run_ms, target });
        } else if late > 0 && state.last_run_ms > 0 {
            wrong.push(WrongView { id: format!("loop:{}", spec.key), text: format!("{} did not run when it should.", spec.name), right: String::new(), at_ms: state.last_run_ms, target });
        }
        loops.push(LoopView {
            id: spec.key.clone(),
            name: spec.name.clone(),
            source: LoopSource::Passive,
            state: match () {
                _ if spec.paused || ended => LoopState::Paused,
                _ if state.failures > 0 => LoopState::Failed,
                _ if state.last_run_ms == 0 => LoopState::New,
                _ if late > 0 => LoopState::Late,
                _ => LoopState::OnTime,
            },
            late_ms: late,
            schedule: when.join(", "),
            last_ms: state.last_run_ms,
            next_ms: next,
            grace_ms: grace,
            last: if state.failures > 0 { state.last_error } else { state.headline },
            ..LoopView::default()
        });
    }
    let mut unseen = 0;
    for auto in routing.automations.iter().filter(|a| a.group == group.id) {
        // Its scheduler runs it: whether it was on time is not known here.
        let seen = watch.automations.get(&auto.name).cloned().unwrap_or_default();
        unseen += u32::from(seen.consecutive == 0 && seen.last_exit.is_none());
        if seen.consecutive > 0 {
            let why = clean_line(&seen.headline, 200);
            let right = if seen.consecutive > 1 { format!("{} times in a row", seen.consecutive) } else { String::new() };
            wrong.push(WrongView { id: format!("loop:{}", auto.name), text: if why.is_empty() { format!("{} failed.", auto.name) } else { format!("{} failed: {why}", auto.name) }, right, at_ms: seen.notified_ms, target: PageTarget::Loop { id: auto.name.clone() } });
        }
        loops.push(LoopView {
            id: auto.name.clone(),
            name: auto.name.clone(),
            source: LoopSource::Automation,
            kind: LoopKind::Unknown,
            state: if seen.consecutive > 0 { LoopState::Failed } else { LoopState::Unknown },
            last: seen.headline,
            ..LoopView::default()
        });
    }
    if unseen > 0 {
        gaps.push(if unseen == 1 { "The result of one automation is not known.".to_owned() } else { format!("The results of {unseen} automations are not known.") });
    }
    Beside { loops, wrong, gaps }
}

/// The page of a group that has no factory: what works in it, when its
/// passive agents and automations run, and what went wrong with them.
fn group_input(routing: &Routing, group: &RouteGroup, known: &Known, now: u64) -> PageInput {
    let sessions = known.sessions;
    let none = TodoBook::default();
    let book = known.book.unwrap_or(&none);
    let boards = book.group_board_ids(&group.id);
    let todos: Vec<Todo> = book.todos.iter().filter(|t| boards.contains(&t.board)).cloned().collect();
    let (mut runs, mut failed, mut gaps) = (Vec::new(), Vec::new(), Vec::new());
    if known.book.is_none() {
        gaps.push("The todo book cannot be read.".to_owned());
    }
    for (id, _) in routing.members.iter().filter(|(_, g)| **g == group.id) {
        let Some(session) = sessions.get(id).filter(|s| matches!(s.activity, Activity::Working | Activity::Failed)) else { continue };
        let todo = book.claimed_by_session(id);
        let list = if session.activity == Activity::Working { &mut runs } else { &mut failed };
        list.push(RunView {
            id: id.clone(),
            title: routing.names.get(id).cloned().unwrap_or_else(|| session.name.clone()),
            agent: routing.agent_of(id).unwrap_or_default(),
            since_ms: session.created_ms,
            seen_ms: session.last_event_ms,
            node: id.clone(),
            todo: todo.map(|t| t.id.clone()).unwrap_or_default(),
            goal: todo.and_then(|t| crate::reports::goal_of(book, &t.id)).unwrap_or_default(),
            ..RunView::default()
        });
    }
    let more = loops_of(routing, group, known, now);
    let mut wrong = more.wrong;
    gaps.extend(more.gaps);
    wrong.extend(failed.iter().map(|r: &RunView| WrongView { id: format!("run:{}", r.id), text: format!("{} stopped with an error.", r.title), right: String::new(), at_ms: r.seen_ms, target: PageTarget::Run { id: r.id.clone() } }));
    let folder = group.folder.clone().unwrap_or_default();
    PageInput {
        key: canvas_model::works::key(&routing.canvas, &group.id),
        group: group.id.clone(),
        name: group.name.clone(),
        source: PageSource::Group,
        state: if runs.is_empty() { RunState::Idle } else { RunState::Running },
        unconnected: unconnected(&group.id, &group.name, &folder),
        folder,
        runs,
        failed,
        wrong,
        gaps,
        todos_unknown: known.book.is_none(),
        loops: more.loops,
        todos,
        ..PageInput::default()
    }
}

/// A group's `factory.yaml` that is not connected: all that it asks for. One
/// with errors has no fingerprint, so it cannot be approved.
fn unconnected(group: &str, name: &str, folder: &str) -> Option<Unconnected> {
    if folder.is_empty() {
        return None;
    }
    let path = Path::new(folder).join(".canvas").join("factory.yaml");
    path.is_file().then(|| {
        let Offer { fingerprint, parts, findings } = offer(Path::new(folder));
        Unconnected { group: group.to_owned(), name: name.to_owned(), path: path.display().to_string(), fingerprint, parts, difference: Vec::new(), findings }
    })
}

/// The whole page, within its size.
fn page(canvas: &str, inputs: &[PageInput], files: &mut Files, now: u64) -> WorksPage {
    let mut sorted: Vec<&PageInput> = inputs.iter().collect();
    // What is cut is a plain group before it is a factory.
    sorted.sort_by_key(|i| (!connected(i), i.name.to_lowercase(), i.key.clone()));
    let factories = sorted
        .iter()
        .take(MAX_FACTORIES)
        .map(|input| {
            let mut page = project(input, now);
            files.fill(&mut page, input);
            page
        })
        .collect();
    files.forget();
    let mut page = WorksPage { canvas: canvas.to_owned(), sent_ms: 0, more: sorted.len().saturating_sub(MAX_FACTORIES) as u32, factories, unconnected: sorted.iter().filter_map(|i| i.unconnected.clone()).collect(), look_only: false };
    fit(&mut page);
    page
}

/// Compact correspondence before cutting tiles, handled work and runs.
fn fit(page: &mut WorksPage) {
    if page.factories.iter().any(|f| !f.feedback.is_empty()) && json(page).len() > MAX_JSON {
        for f in &mut page.factories {
            for t in &mut f.feedback {
                t.abridged = true;
                t.item.context.clear();
                t.passage = None;
                t.notes.drain(..t.notes.len().saturating_sub(1));
                if let Some(last) = t.notes.last_mut() {
                    last.note.text = clean_line(&last.note.text, 160);
                    last.note.attachment.clear();
                }
            }
        }
        if json(page).len() <= MAX_JSON { return; }
        for f in &mut page.factories {
            let before = f.feedback.len();
            f.feedback.retain(|t| t.state != canvas_model::works::feedback::State::Acted);
            if before != f.feedback.len() { f.gaps.push("Resolved threads are available with atelier factory feedback list.".into()); }
        }
        // A long history must not displace the live page. Keep the newest
        // summaries, reducing the largest list first, not every factory's.
        while json(page).len() > MAX_JSON {
            let Some(f) = page.factories.iter_mut().filter(|f| f.feedback.len() > 1).max_by_key(|f| f.feedback.len()) else { break };
            f.feedback.truncate(f.feedback.len() / 2);
            const MORE: &str = "More feedback is available with atelier factory feedback list.";
            if !f.gaps.iter().any(|s| s == MORE) { f.gaps.push(MORE.into()); }
        }
    }
    let steps: [fn(&mut FactoryPage); 5] = [
        |f| {
            f.feedback.clear();
            if f.chat.turns.len() > 1 { f.chat.turns.drain(..f.chat.turns.len() - 1); }
            for panel in &mut f.layout.panels {
                panel.content.clear();
                panel.error = "Not shown: the page is too large.".into();
            }
            for tile in f.tiles.iter_mut().filter(|t| t.body != TileBody::Page) {
                tile.body = TileBody::None;
                tile.error = "Not shown: the page is too large.".into();
            }
        },
        |f| f.handled.clear(),
        |f| {
            f.runs.clear();
            f.failed.truncate(3);
        },
        |f| f.wrong.truncate(MAX_SHORT),
        |f| {
            f.queue.truncate(MAX_LONG);
            f.held.iter_mut().for_each(|one| one.ids.truncate(MAX_LONG));
        },
    ];
    for step in steps {
        if json(page).len() <= MAX_JSON {
            return;
        }
        page.factories.iter_mut().for_each(step);
    }
}

/// The first `max` of a list, and how many there are.
fn cut<T: Clone>(all: &[T], max: usize) -> (Vec<T>, u32) {
    (all.iter().take(max).cloned().collect(), all.len() as u32)
}

/// A factory's page without its files (tiles and rules: [`Files::fill`]).
pub fn project(input: &PageInput, now: u64) -> FactoryPage {
    project_limit(input, now, MAX_LONG, MAX_QUEUE)
}

pub(super) fn project_all_needs(input: &PageInput, now: u64) -> FactoryPage {
    project_limit(input, now, usize::MAX, MAX_QUEUE)
}

pub(super) fn project_ledger(input: &PageInput, now: u64) -> FactoryPage {
    project_limit(input,now,MAX_LONG,input.queue.len())
}

/// The publisher lists the exact revisions included in the next edition. A
/// build on a round is the original observation, never proof of a later fix.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Edition {
    version: u32,
    build: String,
    items: BTreeMap<String,u64>,
}

fn edition(input: &PageInput) -> Result<Option<Edition>,String> {
    use std::io::Read;
    if input.source != PageSource::Engine || input.folder.is_empty() { return Ok(None); }
    let root = Path::new(&input.folder);
    let file = ".canvas/current-build.json";
    if !root.join(file).try_exists().map_err(|e|e.to_string())? { return Ok(None); }
    let path = inside(root,file)?;
    if !path.is_file() { return Err("Expected a regular file.".into()); }
    let mut bytes = Vec::new();
    std::fs::File::open(path).and_then(|f| f.take(65537).read_to_end(&mut bytes)).map_err(|e|e.to_string())?;
    if bytes.len() > 65536 { return Err("The build list exceeds 64 KiB.".into()); }
    let edition:Edition = serde_json::from_slice(&bytes).map_err(|e|e.to_string())?;
    if edition.version != 1 || edition.build.trim().is_empty() || clean_line(&edition.build,120) != edition.build { return Err("Expected version 1 and a build name.".into()); }
    Ok(Some(edition))
}

fn project_limit(input: &PageInput, now: u64, max_needs: usize, queue_limit: usize) -> FactoryPage {
    let edition = edition(input);
    let build = edition.as_ref().ok().and_then(Option::as_ref);
    let mut gaps = input.gaps.clone();
    if let Err(why) = &edition { gaps.push(format!("Build membership unknown: {}",clean_line(why,160))); }
    let mut pending = BTreeMap::new();
    let mut included = HashMap::new();
    let reviewed: HashSet<_> = input.rounds.iter().flat_map(|r| r.notes.iter().filter(|n| !r.build.trim().is_empty() || !n.build.trim().is_empty()).map(|n| n.todo.as_str())).collect();
    for todo in input.todos.iter().filter(|t| t.archived_ms.is_none() && t.status == Status::InReview && (t.level == Level::Request || t.lane == Some(Lane::Show)) && (build.is_some() || edition.is_err() || reviewed.contains(t.id.as_str()))) {
        let reason = match build {
            None => "Build not confirmed".to_owned(),
            Some(b) if b.items.get(&todo.id) != Some(&todo.rev) => format!("Revision {} not listed in {}",todo.rev,b.build),
            Some(_) if todo.try_it.as_deref().is_none_or(|s| s.trim().is_empty()) => "Test instructions missing".into(),
            Some(b) => { included.insert(todo.id.as_str(),b.build.as_str()); continue; }
        };
        pending.insert(todo.id.as_str(),reason);
    }
    if pending.len() > MAX_LONG { gaps.push(format!("Showing {MAX_LONG} of {} results waiting for build proof.",pending.len())); }
    let state_of = |todo:&Todo, asked:bool| if !asked && pending.contains_key(todo.id.as_str()) { NoteState::InWork } else { request_state(todo,asked) };
    let instructions = |todo:&Todo| {
        let text = todo.try_it.as_deref().unwrap_or_default();
        included.get(todo.id.as_str()).map_or_else(|| text.to_string(),|name|format!("Build {name} · {text}"))
    };
    let by_id: HashMap<&str, &Todo> = input.todos.iter().map(|t| (t.id.as_str(), t)).collect();
    let up = |todo: &Todo, level: Level| -> Option<String> {
        let mut at = todo;
        for _ in 0..32 {
            if at.level == level {
                return Some(at.id.clone());
            }
            at = by_id.get(at.parent.as_deref()?)?;
        }
        None
    };
    // Each todo's request and goal, once: a page may have thousands.
    let places: Vec<(&Todo, String, String)> =
        input.todos.iter().filter(|t| t.archived_ms.is_none()).map(|t| (t, up(t, Level::Request).unwrap_or_default(), up(t, Level::Goal).unwrap_or_default())).collect();

    let origin = |todo: &Todo| {
        if input.owner_messages.contains(&todo.id) || todo.requested_by.as_ref().is_some_and(|by| by.by_rule) { "owner" }
        else if todo.origin.is_some() || todo.by_command || todo.body.contains("<!-- old task:") { "imported" }
        else if todo.persons_own() { "owner" }
        else { "factory" }
    };
    let mut work_sources = BTreeMap::new();
    let mut backlog: HashSet<&str> = input.held.iter().filter(|h| h.aside).flat_map(|h| h.ids.iter().map(String::as_str)).collect();
    let held_ids: HashSet<&str> = input.held.iter().flat_map(|h| h.ids.iter().map(String::as_str)).collect();
    for (todo, request, goal) in &places {
        if todo.level == Level::Step && matches!(todo.status, Status::Backlog | Status::Todo) && (todo.status == Status::Backlog || !by_id.get(goal.as_str()).is_some_and(|g| g.status.open() && g.archived_ms.is_none())) {
            backlog.insert(&todo.id);
        }
        let source = if todo.level == Level::Step && !request.is_empty() && !todo.by_command && todo.origin.is_none()
            && todo.made.as_ref().is_none_or(|m| m.by == "planner" || m.by == "keeper") && !todo.created_by.session.as_deref().is_some_and(|id| id.starts_with("worker-")) {
            by_id.get(request.as_str()).map_or_else(|| origin(todo), |r| origin(r))
        } else { origin(todo) };
        work_sources.insert(todo.id.clone(), source.to_owned());
    }
    let mut queue: Vec<_> = input.queue.iter().filter(|id| !held_ids.contains(id.as_str()) && !backlog.contains(id.as_str())
        && by_id.get(id.as_str()).is_none_or(|t| t.level == Level::Step && matches!(t.status, Status::Todo | Status::InProgress) && t.blocked.is_none() && t.later_ms.is_none_or(|at| at <= now))).cloned().collect();
    queue.sort_by_key(|id| work_sources.get(id).is_none_or(|s| s != "owner"));
    let mut rounds = input.rounds.clone();
    rounds.sort_by_key(|r| std::cmp::Reverse(r.started_ms));
    rounds.truncate(MAX_ROUNDS);
    for round in &mut rounds {
        round.total = round.total.max(round.notes.len() as u32);
        round.notes.truncate(MAX_LONG);
    }
    let open_ask = |id: &str| input.asks.iter().find(|a| a.answer.is_none() && !a.withdrawn && !id.is_empty() && a.new.todo == id);
    // A note's state is that of the request made from it.
    for note in rounds.iter_mut().flat_map(|r| &mut r.notes) {
        let Some(todo) = by_id.get(note.todo.as_str()) else { continue };
        let ask = open_ask(&todo.id);
        note.rev = todo.rev;
        note.state = state_of(todo, ask.is_some());
        note.need = ask.map(|a| a.id.clone()).unwrap_or_default();
        note.stage = pending.get(todo.id.as_str()).map(|s|format!("? {s}")).unwrap_or_else(||stage_of(input, &by_id, &todo.id));
        if todo.try_it.is_some() { note.try_it = instructions(todo); }
    }
    // Only what a round of this page shows: the rest is ready beside it.
    let in_round = |id: &str| rounds.iter().any(|r| r.notes.iter().any(|n| n.todo == id));

    let open_asks: Vec<&Ask> = input.asks.iter().filter(|a| a.answer.is_none() && !a.withdrawn).collect();
    let asked = |id: &str| open_asks.iter().any(|a| !id.is_empty() && a.new.todo == id);

    let mut needs: Vec<(u8, NeedView)> = open_asks
        .iter()
        .map(|a| {
            let (order, mut need) = ask_need(a);
            // The box that asks, while it runs.
            need.node = input.runs.iter().find(|r| !r.todo.is_empty() && r.todo == a.new.todo).map(|r| r.node.clone()).unwrap_or_default();
            need.holds_up = holds_up(&input.todos, &a.new.todo);
            (order, need)
        })
        .collect();
    fold(&mut needs, &open_asks, &input.lists);
    let mut ready = Vec::new();
    let mut quiet = Vec::new();
    // Nobody but the worker says it: such work has a list of its own. A request
    // is there when each of its finished steps is; a word that is missing
    // counts as visible.
    let unseen = |todo: &Todo| {
        let mut steps = input.todos.iter().filter(|one| one.parent.as_ref() == Some(&todo.id) && one.status == Status::Done).peekable();
        if todo.level == Level::Request { steps.peek().is_some() && steps.all(|one| input.unseen.contains(&one.id)) } else { input.unseen.contains(&todo.id) }
    };
    let result = |todo: &Todo, goal: &str| {
        let (said, proof) = result_of(todo, &input.todos);
        ReadyView { id: todo.id.clone(), rev: todo.rev, title: todo.title.clone(), try_it: instructions(todo), goal: goal.to_owned(), undo: false, said, proof, holds_up: holds_up(&input.todos, &todo.id) }
    };
    for (todo, _, goal) in &places {
        if asked(&todo.id) || todo.later_ms.is_some_and(|l| l > now) {
            continue;
        }
        // After "not right" it is in review only with a new result.
        let judged = todo.verdict.as_ref().is_some_and(|v| v.kind != VerdictKind::NotRight);
        match todo.status {
            Status::Proposed => needs.push((3, todo_need(todo, NeedKind::Proposal, goal))),
            Status::InReview if judged => {}
            Status::InReview if pending.contains_key(todo.id.as_str()) && (todo.level == Level::Request || todo.lane == Some(Lane::Show)) && !unseen(todo) => {}
            Status::InReview if todo.level == Level::Request => {
                if !in_round(&todo.id) {
                    if unseen(todo) { &mut quiet } else { &mut ready }.push(result(todo, goal));
                }
            }
            // The book's own rule: no button for a verdict that it refuses.
            Status::InReview if !todo.persons_verdict() || todo.lane == Some(Lane::Do) => {}
            Status::InReview if unseen(todo) && !in_round(&todo.id) => quiet.push(result(todo, goal)),
            Status::InReview if todo.level == Level::Step && !goal.is_empty() && todo.lane == Some(Lane::Show) => {
                if !in_round(&todo.id) { ready.push(result(todo, goal)); }
            }
            Status::InReview => {
                let (said, proof) = result_of(todo, &input.todos);
                let mut need = todo_need(todo, NeedKind::Review, goal);
                need.reason = [said, need.reason].into_iter().filter(|text| !text.is_empty()).collect::<Vec<_>>().join("\n");
                needs.push((2, NeedView { proof, ..need }));
            }
            _ => {}
        }
    }
    // Beside the request's own state: it can still be judged.
    needs.extend(input.source_asks.iter().map(|n| (u8::from(n.kind == NeedKind::Approve), n.clone())));
    needs.extend(input.messages.iter().map(|m| (4, NeedView { kind: NeedKind::Message, ..m.clone() })));
    needs.extend(input.loops.iter().filter(|l| l.keep_it).map(|l| {
        (
            5,
            NeedView {
                id: l.id.clone(),
                kind: NeedKind::Loop,
                title: format!("Keep the loop {}?", l.name),
                reason: "It found nothing for a long time.".into(),
                no_answer: "It keeps running.".into(),
                undo: true,
                at_ms: l.last_ms,
                goal: l.goal.clone(),
                ..NeedView::default()
            },
        )
    }));
    needs.extend(input.standing.iter().filter(|s| !s.granted).map(|s| (1, standing_need(s))));
    for (_, need) in &mut needs {
        if let Some(todo) = by_id.get(need.todo.as_str()) {
            if need.goal.is_empty() { need.goal = up(todo, Level::Goal).unwrap_or_default(); }
            if let Some(note) = todo.log.iter().rev().find(|line| line.kind == LogKind::Note) {
                let context = canvas_model::works::need_text(note.text.trim_start_matches("submitted: "));
                if !need.reason.contains(&context) { need.context = clean_line(&context, 300); }
            }
            if need.proof.is_empty() { need.proof = proofs(todo.proof.iter()); }
        }
        let source = work_sources.get(&need.todo).or_else(|| work_sources.get(&need.goal)).cloned().unwrap_or_else(|| if need.id.starts_with("source:") { "imported".into() } else { "factory".into() });
        work_sources.insert(need.id.clone(), source);
        see_through(need);
    }
    for one in ready.iter_mut().chain(&mut quiet) {
        let clean = canvas_model::works::need_text;
        (one.title, one.try_it, one.said) = (clean(&one.title), clean(&one.try_it), clean(&one.said));
    }
    needs.sort_by(|(a, x), (b, y)| y.first.cmp(&x.first).then(a.cmp(b)).then(x.at_ms.cmp(&y.at_ms)).then_with(|| x.id.cmp(&y.id)));
    let needs: Vec<NeedView> = needs.into_iter().map(|(_, n)| n).collect();

    let recent = |a: &Ask| a.answer.clone().filter(|x| now.saturating_sub(x.at_ms) < DAY);
    let words = |a: &Ask, answer: &AskAnswer| {
        let choice = answer.choice.and_then(|c| a.new.choices.get(usize::from(c)).cloned()).unwrap_or_default();
        [choice, answer.text.clone()].into_iter().filter(|w| !w.is_empty()).collect::<Vec<_>>().join(": ")
    };
    let mut answered: Vec<AnsweredView> = input
        .asks
        .iter()
        .filter_map(|a| {
            if !a.new.start_rule.is_empty() { return None; }
            let answer = recent(a).filter(|answer| !answer.taken)?;
            Some(AnsweredView { id: a.id.clone(), title: a.new.title.clone(), answer: words(a, &answer), at_ms: answer.at_ms, undo: a.new.undo })
        })
        .collect();
    answered.sort_by_key(|a| std::cmp::Reverse(a.at_ms));
    // What the factory chose because nobody answered is not the person's word.
    let mut handled = input.handled.clone();
    handled.extend(input.asks.iter().filter_map(|a| {
        let answer = recent(a).filter(|answer| answer.taken)?;
        let text = format!("{} {} (the factory chose this: nobody answered)", a.new.title, words(a, &answer));
        Some(HandledView { id: format!("{ASK}{}", a.id), text, at_ms: answer.at_ms, undo: a.new.undo, ..HandledView::default() })
    }));
    handled.sort_by_key(|h| std::cmp::Reverse(h.at_ms));

    // Steps done and in all, by request.
    let mut steps: HashMap<&str, (u32, u32)> = HashMap::new();
    for (todo, request, _) in &places {
        if todo.level == Level::Step && !request.is_empty() && todo.status != Status::Canceled {
            let (done, of) = steps.entry(request).or_default();
            *of += 1;
            *done += u32::from(todo.status == Status::Done);
        }
    }
    let mut requests: Vec<RequestView> = places
        .iter()
        .filter(|(t, ..)| t.level == Level::Request && !t.status.closed() && t.status != Status::Proposed)
        .map(|(t, _, goal)| {
            let (done, of) = steps.get(t.id.as_str()).copied().unwrap_or_default();
            RequestView {
                id: t.id.clone(),
                goal: goal.clone(),
                title: t.title.clone(),
                words: t.requested_by.as_ref().map(|r| r.words.clone()).unwrap_or_default(),
                state: state_of(t, asked(&t.id)),
                stage: pending.get(t.id.as_str()).map(|s|format!("? {s}")).unwrap_or_else(||stage_of(input, &by_id, &t.id)),
                done: done.min(255) as u8,
                of: of.min(255) as u8,
                at_ms: t.updated_ms,
                ..RequestView::default()
            }
        })
        .chain(input.questions.iter().cloned())
        .collect();
    requests.sort_by_key(|r| std::cmp::Reverse(r.at_ms));

    let goals: Vec<GoalView> = places
        .iter()
        .filter(|(t, ..)| t.level == Level::Goal && !t.status.closed() && t.status != Status::Proposed)
        .map(|(goal, ..)| {
            let mut view = GoalView {
                id: goal.id.clone(),
                title: goal.title.clone(),
                text: goal.body.chars().take(600).collect(),
                done_when: goal
                    .done_when
                    .iter()
                    .map(|l| GoalLine { text: l.text.clone(), state: l.state, proof: l.proof.as_ref().map(|p| [p.kind.as_str(), p.target.as_str()].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" ")).unwrap_or_default() })
                    .collect(),
                runs: input.runs.iter().filter(|r| r.goal == goal.id).take(MAX_LONG).map(|r| r.id.clone()).collect(),
                loops: input.loops.iter().filter(|l| l.goal == goal.id).take(MAX_LONG).map(|l| l.id.clone()).collect(),
                ..GoalView::default()
            };
            for (todo, ..) in places.iter().filter(|(t, _, g)| *g == goal.id && t.id != goal.id && !t.status.closed()) {
                match todo.level {
                    Level::Request => match todo.status {
                        Status::InProgress => view.in_work += 1,
                        Status::InReview if pending.contains_key(todo.id.as_str()) => view.in_work += 1,
                        Status::InReview => view.ready += 1,
                        Status::Proposed => {}
                        _ => view.open += 1,
                    },
                    Level::Step => {
                        view.steps += 1;
                        view.steps_in_work += u32::from(todo.status == Status::InProgress);
                        view.steps_blocked += u32::from(todo.blocked.is_some());
                    }
                    _ => {}
                }
            }
            view.rests = view.runs.is_empty() && view.in_work == 0 && view.steps_in_work == 0;
            view
        })
        .collect();

    let mut wrong = input.wrong.clone();
    wrong.sort_by_key(|w| std::cmp::Reverse(w.at_ms));
    let last_activity_ms = input
        .runs
        .iter()
        .chain(&input.failed)
        .map(|r| r.since_ms)
        .chain(input.loops.iter().map(|l| l.last_ms))
        .chain(answered.iter().map(|a| a.at_ms))
        .chain(handled.iter().map(|h| h.at_ms))
        .max()
        .unwrap_or(0);

    let decisions_total = needs.iter().filter(|n| canvas_model::works::origin::decision(n))
        .fold(0u32, |sum,n| sum.saturating_add(n.lines.len().max(1) as u32).saturating_add(n.more));
    let counts = |ids: Vec<&str>| {
        let mut counts = BTreeMap::new();
        for source in ids.into_iter().filter_map(|id| work_sources.get(id)) { *counts.entry(source.clone()).or_insert(0u32) += 1; }
        counts
    };
    let queue_counts = counts(queue.iter().map(String::as_str).collect());
    let eligible_counts = input.eligible.as_ref().map(|ready| {
        let mut totals = BTreeMap::new();
        for id in queue.iter().filter(|id| ready.contains(*id)) {
            let source = work_sources.get(id).map_or("unknown",String::as_str);
            *totals.entry(source.to_owned()).or_insert(0u32) += 1;
        }
        totals
    });
    let eligible = queue.iter().take(queue_limit).filter(|id| input.eligible.as_ref().is_some_and(|set| set.contains(*id))).cloned().collect();
    let need_counts = counts(needs.iter().map(|n| n.id.as_str()).collect());
    let (needs, needs_total) = cut(&needs, max_needs);
    let (ready, ready_total) = cut(&ready, MAX_LONG);
    let (quiet, quiet_total) = cut(&quiet, MAX_LONG);
    let (wrong, wrong_total) = cut(&wrong, MAX_WRONG);
    let (handled, handled_total) = cut(&handled, MAX_LONG);
    let (requests, requests_total) = cut(&requests, MAX_LONG);
    let (runs, runs_total) = cut(&input.runs, MAX_LONG);
    let (failed, failed_total) = cut(&input.failed, MAX_SHORT);
    let (waits, waits_total) = cut(&input.waits, MAX_LONG);
    let displayed: HashSet<_> = queue.iter().take(queue_limit).chain(waits.iter().filter(|w| work_sources.get(&w.id).is_some_and(|s| s == "owner")).map(|w| &w.id)).chain(goals.iter().map(|g| &g.id)).chain(needs.iter().map(|n| &n.id))
        .chain(ready.iter().chain(&quiet).map(|r| &r.id)).collect();
    work_sources.retain(|id, _| displayed.contains(id) || held_ids.contains(id.as_str()));
    let mut health = input.health.clone();
    health.repairs.truncate(MAX_SHORT);
    if input.source == PageSource::Engine && !health.links.iter().any(|l| l.name == "keeper") {
        // Nobody says that the Keeper is alive: that is not a good sign.
        health.links.push(LinkView { name: "keeper".into(), ..LinkView::default() });
    }
    FactoryPage {
        id: input.key.clone(),
        group: input.group.clone(),
        name: input.name.clone(),
        source: input.source,
        round_label: input.round_label.clone(),
        folder: input.folder.clone(),
        state: input.state,
        summary: input.summary.clone(),
        fresh: input.fresh,
        build_waits: pending.iter().take(MAX_LONG).map(|(id,reason)|(id.to_string(),reason.clone())).collect(),
        gaps,
        todos_unknown: input.todos_unknown,
        needs_unknown: input.needs_unknown || input.todos_unknown,
        rounds,
        ready,
        ready_total,
        quiet,
        quiet_total,
        needs,
        needs_total,
        answered: cut(&answered, MAX_SHORT).0,
        wrong,
        wrong_total,
        handled,
        handled_total,
        check: input.check.iter().filter_map(|id| input.handled.iter().find(|h| h.id == *id)).take(2).cloned().collect(),
        requests,
        requests_total,
        verified_inputs: input.verified_inputs.clone(),
        plan_reasons: queue.iter().take(queue_limit).filter_map(|id| input.plan_reasons.get(id).map(|why|(id.clone(),why.clone()))).collect(),
        decisions_total: Some(decisions_total),
        goals,
        goals_limit: input.goals_limit,
        stages: cut(&input.stages, MAX_STAGES).0,
        runs,
        runs_total,
        failed,
        failed_total,
        finished_total: input.finished_total,
        waits,
        waits_total,
        loops: cut(&input.loops, MAX_LOOPS).0,
        rules: Vec::new(),
        rules_file: String::new(),
        tiles: Vec::new(),
        layout: input.layout.clone(),
        chat: input.chat.clone(),
        feedback: input.feedback.clone(),
        feedback_enabled: false,
        controls: input.controls.clone(),
        health,
        findings: input.findings.clone(),
        last_activity_ms,
        live_until_ms: input.live_until_ms,
        emergency: input.emergency,
        standing: input.standing.clone(),
        resources: input.resources.clone(),
        queue: cut(&queue, queue_limit).0,
        queue_total: queue.len() as u32,
        work_sources,
        queue_counts,
        eligible_counts,
        eligible,
        need_counts,
        backlog_total: backlog.len() as u32,
        held: held(&input.held),
        held_total: input.held.iter().map(|one| one.ids.len() as u32).sum(),
    }
}

/// With more reasons than fit, the last entry has the todos of all others.
fn held(all: &[HeldView]) -> Vec<HeldView> {
    if all.len() <= MAX_LONG {
        return all.to_vec();
    }
    let (first, rest) = all.split_at(MAX_LONG - 1);
    let others = HeldView { ids: rest.iter().flat_map(|one| one.ids.iter().cloned()).collect(), why: "other reasons".into(), by: "different".into(), ..HeldView::default() };
    first.iter().cloned().chain([others]).collect()
}

/// The open steps that wait for `todo`: it, what is below it, and what is
/// blocked by one of these.
fn holds_up(todos: &[Todo], todo: &str) -> u32 {
    if todo.is_empty() {
        return 0;
    }
    let mut held: HashSet<&str> = HashSet::from([todo]);
    loop {
        let more: Vec<&str> = todos
            .iter()
            .filter(|t| !t.status.closed() && !held.contains(t.id.as_str()))
            .filter(|t| t.parent.as_deref().is_some_and(|p| held.contains(p)) || t.relations.iter().any(|r| r.kind == RelKind::BlockedBy && held.contains(r.id.as_str())))
            .map(|t| t.id.as_str())
            .collect();
        if more.is_empty() {
            break;
        }
        held.extend(more);
    }
    todos.iter().filter(|t| t.level == Level::Step && !t.status.closed() && held.contains(t.id.as_str())).count() as u32
}

/// How far a request of the person is.
fn request_state(todo: &Todo, asked: bool) -> NoteState {
    let refused = todo.verdict.as_ref().is_some_and(|v| v.kind == VerdictKind::NotRight);
    match todo.status {
        Status::Done => NoteState::Accepted,
        _ if asked => NoteState::Question,
        Status::InReview => NoteState::Ready,
        _ if refused => NoteState::NotRight,
        Status::InProgress => NoteState::InWork,
        _ => NoteState::Received,
    }
}

/// The stage where a todo, or a step of it, runs now.
fn stage_of(input: &PageInput, by_id: &HashMap<&str, &Todo>, todo: &str) -> String {
    input.runs.iter().find(|r| r.todo == todo || by_id.get(r.todo.as_str()).is_some_and(|t| t.parent.as_deref() == Some(todo))).map(|r| r.stage.clone()).unwrap_or_default()
}

/// The page of one factory with its files (`atelier factory preview`).
pub(crate) fn preview(input: &PageInput, now: u64) -> FactoryPage {
    let mut page = project(input, now);
    Files::default().fill(&mut page, input);
    page
}

/// An open ask, with its place in the order of needs.
fn ask_need(ask: &Ask) -> (u8, NeedView) {
    let (order, kind) = match ask.new.kind {
        AskKind::Approve => (1, NeedKind::Approve),
        AskKind::Decide => (0, NeedKind::Decide),
        AskKind::Do => (0, NeedKind::Do),
        AskKind::Unknown => (0, NeedKind::Unknown),
    };
    let new = &ask.new;
    let need = NeedView {
        id: ask.id.clone(),
        rev: ask.rev,
        kind,
        title: new.title.clone(),
        reason: new.reason.clone(),
        choices: new.choices.clone(),
        recommended: new.recommended,
        no_answer: new.no_answer.clone(),
        undo: new.undo,
        by: ask.by.clone(),
        at_ms: ask.at_ms,
        goal: new.goal.clone(),
        todo: new.todo.clone(),
        round: new.round.clone(),
        stakes: new.stakes.clone(),
        proof: proofs(new.proof.iter()),
        talk: ask.back.iter().flat_map(|b| [format!("You asked: {}", b.text), if b.answered_ms == 0 { "No answer yet.".to_owned() } else { format!("Answer: {}", b.answer) }]).collect(),
        ..NeedView::default()
    };
    (order, need)
}

/// Many equal questions become one: its lines are the questions themselves,
/// and none of them stands beside it too.
fn fold(needs: &mut Vec<(u8, NeedView)>, asks: &[&Ask], lists: &[AskList]) {
    for list in lists {
        let kind = |a: &Ask| a.new.key.strip_prefix(KEEPER_KEYS).and_then(|key| key.split(':').next()) == Some(list.kind.as_str());
        let of: HashSet<&str> = asks.iter().filter(|a| a.by == KEEPER && a.new.stakes.is_empty() && a.new.choices == list.choices && kind(a)).map(|a| a.id.as_str()).collect();
        let (mut lines, rest): (Vec<_>, Vec<_>) = std::mem::take(needs).into_iter().partition(|(_, need)| of.contains(need.id.as_str()));
        *needs = rest;
        // Oldest first, as they were asked.
        lines.sort_by_key(|(_, need)| asks.iter().position(|a| a.id == need.id));
        let all = lines.len();
        let lines: Vec<NeedView> = lines.into_iter().take(LIST_LINES).map(|(_, need)| need).collect();
        let Some(oldest) = lines.first() else { continue };
        let one = NeedView {
            id: format!("list:{}:{}", list.kind, list.choices.join("/")),
            kind: oldest.kind,
            title: list.title.clone(),
            choices: list.choices.clone(),
            recommended: oldest.recommended.filter(|_| lines.iter().all(|n| n.recommended == oldest.recommended)),
            undo: lines.iter().all(|n| n.undo),
            by: oldest.by.clone(),
            at_ms: oldest.at_ms,
            holds_up: lines.iter().map(|n| n.holds_up).sum(),
            more: (all - lines.len()) as u32,
            first: list.first,
            lines,
            ..NeedView::default()
        };
        needs.push((0, one));
    }
}

/// A proposed standing approval: what the factory wants to do without asking.
fn standing_need(one: &StandingView) -> NeedView {
    NeedView {
        id: format!("standing:{}", one.id),
        rev: one.rev,
        kind: NeedKind::Standing,
        title: format!("May the factory do this without asking you: {}?", one.text),
        reason: format!("{}{}At most {} times on one day.", one.why.trim(), if one.why.trim().is_empty() { "" } else { "\n" }, one.per_day),
        no_answer: "It asks you each time.".into(),
        undo: true,
        by: one.by.clone(),
        ..NeedView::default()
    }
}

/// What the agents said about a result, and what shows it: a request has it
/// from its closed steps. Without this a person judges something unseen.
fn result_of(todo: &Todo, all: &[Todo]) -> (String, Vec<ProofView>) {
    let steps = all.iter().filter(|one| one.parent.as_ref() == Some(&todo.id) && one.status == Status::Done);
    let last = |one: &Todo| one.log.iter().rev().find(|line| line.kind == LogKind::Note).map(|line| line.text.strip_prefix("submitted: ").unwrap_or(&line.text).to_owned());
    let mut said: Vec<String> = steps.clone().filter_map(|one| Some(format!("{}: {}", one.title, last(one)?))).take(MAX_SAID).collect();
    // Its own words too: why the person decides stands only there.
    if let Some(own) = todo.log.iter().rev().find_map(|line| line.text.strip_prefix("submitted: ").filter(|_| line.kind == LogKind::Note)) {
        let (first, more) = own.split_once("\n\n").unwrap_or((own, ""));
        let known = first == "Every step is done." && !said.is_empty() || steps.clone().any(|one| last(one).as_deref() == Some(first));
        said.extend(Some(if known { more } else { own }.trim().to_owned()).filter(|text| !text.is_empty()));
    }
    (said.join("\n"), proofs(todo.proof.iter().chain(steps.flat_map(|one| &one.proof))))
}

fn proofs<'a>(of: impl Iterator<Item = &'a Proof>) -> Vec<ProofView> {
    let mut out: Vec<ProofView> = Vec::new();
    for one in of {
        let view = ProofView { text: show_exact(&format!("{}: {}", one.kind, one.target)), open: one.target.clone() };
        if !out.contains(&view) && out.len() < MAX_SAID {
            out.push(view);
        }
    }
    out
}

/// Only a web address, or a file that is there in the group's folder, opens.
fn openable(folder: &Path, target: &str) -> String {
    if target.starts_with("https://") || target.starts_with("http://") {
        return target.to_owned();
    }
    inside(folder, target).ok().filter(|path| path.is_file()).map(|path| path.display().to_string()).unwrap_or_default()
}

/// Marks what a person does not see in the texts that the person decides on.
fn see_through(need: &mut NeedView) {
    for text in [&mut need.title, &mut need.reason, &mut need.no_answer].into_iter().chain(&mut need.choices).chain(&mut need.difference).chain(&mut need.talk) {
        *text = canvas_model::works::need_text(text);
    }
    need.title = need.title.lines().collect::<Vec<_>>().join(" ");
    need.lines.iter_mut().for_each(see_through);
}

fn todo_need(todo: &Todo, kind: NeedKind, goal: &str) -> NeedView {
    NeedView {
        id: todo.id.clone(),
        rev: todo.rev,
        kind,
        title: todo.title.clone(),
        reason: match (&todo.proposal, &todo.try_it) {
            (Some(p), _) if kind == NeedKind::Proposal => p.why.clone(),
            (_, Some(try_it)) => try_it.clone(),
            _ => String::new(),
        },
        undo: true,
        by: if todo.by_command && todo.created_by.is_person() { "a command".into() } else { todo.created_by.label() },
        at_ms: todo.updated_ms,
        goal: goal.to_owned(),
        todo: todo.id.clone(),
        round: todo.round.clone().unwrap_or_default(),
        ..NeedView::default()
    }
}

/// What was read from files, kept until their size or time changes.
#[derive(Default)]
struct Files {
    tiles: HashMap<(PathBuf, TileKind), (String, Result<TileBody, String>)>,
    rules: HashMap<PathBuf, (String, Vec<RuleView>)>,
    /// Those of the page in work: the others are forgotten.
    used_tiles: Vec<(PathBuf, TileKind)>,
    used_rules: Vec<PathBuf>,
}

impl Files {
    fn forget(&mut self) {
        let (tiles, rules) = (std::mem::take(&mut self.used_tiles), std::mem::take(&mut self.used_rules));
        self.tiles.retain(|k, _| tiles.contains(k));
        self.rules.retain(|k, _| rules.contains(k));
    }

    /// The tiles and rules of a factory.
    fn fill(&mut self, page: &mut FactoryPage, input: &PageInput) {
        let folder = Path::new(&input.folder);
        if page.source == PageSource::Engine {
            match crate::works::views::load(folder, &input.layout) {
                Ok(layout) => page.layout = layout,
                Err(why) => page.gaps.push(format!("Using default views: {}", clean_line(&why, 160))),
            }
        }
        if page.layout.version == 1 {
            use canvas_model::works::layout::{accent, panel_body};
            let read = |name: &str| -> Result<String, String> {
                use std::io::Read;
                let path = inside(folder, name)?;
                if !path.is_file() { return Err("Expected a regular file".into()); }
                let mut text = String::new();
                std::fs::File::open(path).and_then(|file| file.take(4097).read_to_string(&mut text)).map_err(|e| e.kind().to_string())?;
                if text.len() > 4096 { return Err("Layout files must fit in 4 KiB".into()); }
                Ok(text)
            };
            if !page.layout.theme.is_empty() {
                match read(&page.layout.theme).and_then(|css| accent(&css).map(str::to_owned)) {
                    Ok(value) => page.layout.accent = value,
                    Err(why) => page.layout.error = why,
                }
            }
            for (i, spec) in input.layout.panels.iter().enumerate() {
                match read(&spec.template).and_then(|s| panel_body(&s, page, true).map(|_| s)) {
                    Ok(source) => page.layout.panels[i].content = source,
                    Err(why) => page.layout.panels[i].error = why,
                }
            }
        }
        for proof in page.needs.iter_mut().flat_map(|need| need.proof.iter_mut().chain(need.lines.iter_mut().flat_map(|line| &mut line.proof))).chain(page.ready.iter_mut().flat_map(|one| &mut one.proof)) {
            proof.open = openable(folder, &proof.open);
        }
        for (spec, id) in input.tiles.iter().zip(tiles::ids(&input.tiles)).take(MAX_TILES) {
            let kind = serde_json::from_value::<TileKind>(serde_json::Value::String(spec.kind.trim().to_ascii_lowercase())).unwrap_or_default();
            let mut tile = TileView {
                pinned: input.pinned.contains(&id),
                id,
                title: clean_line(&spec.title, 80),
                kind,
                source: Path::new(&spec.data).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                ..TileView::default()
            };
            match self.tile(folder, &spec.data, kind, &mut tile) {
                Ok(body) => tile.body = body,
                Err(error) => tile.error = error,
            }
            page.tiles.push(tile);
        }
        // First: what the person permitted, and its limit.
        page.rules.extend(input.permits.iter().map(|text| RuleView { text: text.clone(), heading: "Without a click".into(), enforced:true, ..RuleView::default() }));
        for file in &input.rules {
            let Ok(path) = inside(folder, file) else { continue };
            page.rules.extend(self.rule_lines(&path));
            if page.rules_file.is_empty() {
                page.rules_file = path.display().to_string();
            }
        }
        page.rules.truncate(MAX_LOOPS);
    }

    fn tile(&mut self, folder: &Path, data: &str, kind: TileKind, tile: &mut TileView) -> Result<TileBody, String> {
        let path = inside(folder, data)?;
        let meta = std::fs::metadata(&path).map_err(|_| "The file is not there.".to_owned())?;
        if !meta.is_file() {
            return Err("This is not a file.".into());
        }
        tile.path = path.display().to_string();
        tile.at_ms = modified_ms(&meta);
        tile.rev = format!("{}-{}", meta.len(), tile.at_ms);
        if meta.len() > tiles::MAX_TILE_BYTES {
            return Err("The file is larger than 1 MiB.".into());
        }
        let key = (path.clone(), kind);
        self.used_tiles.push(key.clone());
        if let Some((rev, body)) = self.tiles.get(&key).filter(|(rev, _)| *rev == tile.rev) {
            debug_assert_eq!(*rev, tile.rev);
            return body.clone();
        }
        let body = std::fs::read(&path).map_err(|e| format!("The file cannot be read ({}).", e.kind())).and_then(|bytes| tiles::body(kind, &tile.source, &bytes)).and_then(|body| pictures_inside(folder, body));
        self.tiles.insert(key, (tile.rev.clone(), body.clone()));
        body
    }

    fn rule_lines(&mut self, path: &Path) -> Vec<RuleView> {
        let Ok(meta) = std::fs::metadata(path) else { return Vec::new() };
        let (rev, since_ms) = (format!("{}-{}", meta.len(), modified_ms(&meta)), modified_ms(&meta));
        self.used_rules.push(path.to_path_buf());
        if let Some((_, rules)) = self.rules.get(path).filter(|(r, _)| *r == rev) {
            return rules.clone();
        }
        let text = if meta.is_file() && meta.len() <= MAX_RULES { std::fs::read_to_string(path).unwrap_or_default() } else { String::new() };
        let rules = rules_of(&text, &path.display().to_string(), since_ms);
        self.rules.insert(path.to_path_buf(), (rev, rules.clone()));
        rules
    }
}

/// The rules in a Markdown file: its list lines, each with its heading.
fn rules_of(text: &str, path: &str, since_ms: u64) -> Vec<RuleView> {
    let (mut heading, mut fenced, mut rules) = (String::new(), false, Vec::new());
    let mut declared = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with("```") {
            fenced = !fenced;
        } else if fenced {
        } else if let Some(title) = line.strip_prefix('#') {
            heading = clean_line(title.trim_start_matches('#'), 80);
            declared.clear();
        } else if let Some(name) = line.strip_prefix("Author:") {
            declared = clean_line(name.trim(),80);
        } else {
            let numbered = line.split_once(". ").filter(|(n, _)| !n.is_empty() && n.chars().all(|c| c.is_ascii_digit())).map(|(_, rest)| rest);
            if let Some(rule) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")).or(numbered) {
                let stamp = rule.strip_suffix(')').and_then(|s|s.rsplit_once(" (")).and_then(|(_,s)|s.split_once(", "))
                    .filter(|(date,by)| !by.is_empty() && date.len() == 10 && date.bytes().enumerate().all(|(i,b)| if i == 4 || i == 7 { b == b'-' } else { b.is_ascii_digit() }));
                let (written,author) = stamp.unwrap_or(("",&declared));
                rules.push(RuleView { text: clean_line(rule, 300), path: path.to_owned(), heading: heading.clone(), since_ms,
                    author:clean_line(author,80), written:written.into(), enforced:false });
            }
        }
        if rules.len() == MAX_LOOPS {
            break;
        }
    }
    rules
}

fn modified_ms(meta: &std::fs::Metadata) -> u64 {
    meta.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as u64)
}

/// A file named by a factory, which must be in its folder (also when the
/// name leads through a link).
pub(crate) fn inside(folder: &Path, name: &str) -> Result<PathBuf, String> {
    const OUTSIDE: &str = "The file is outside the group's folder.";
    if folder.as_os_str().is_empty() {
        return Err("The group has no folder.".into());
    }
    if name.trim().is_empty() {
        return Err("No file is named for this tile.".into());
    }
    let relative = Path::new(name.trim());
    if !relative.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir)) {
        return Err(OUTSIDE.into());
    }
    let path = folder.join(relative);
    let real = path.canonicalize().map_err(|_| "The file is not there.".to_owned())?;
    let root = folder.canonicalize().map_err(|_| "The group's folder is not there.".to_owned())?;
    if real.starts_with(&root) { Ok(path) } else { Err(OUTSIDE.into()) }
}

/// Pictures of a tile as paths in the group's folder; one outside refuses
/// the tile.
fn pictures_inside(folder: &Path, body: TileBody) -> Result<TileBody, String> {
    let TileBody::Pictures { mut items } = body else { return Ok(body) };
    for item in &mut items {
        match inside(folder, &item.path) {
            Ok(path) => item.path = path.display().to_string(),
            Err(error) => return Err(format!("{}: {error}", clean_line(&item.path, 60))),
        }
    }
    Ok(TileBody::Pictures { items })
}

#[cfg(test)]
mod tests {
    use super::*;
    use canvas_model::todos::{Actor, Board, Proposal};
    use canvas_model::works::{NewAsk, Stake, TileSpec};
    use canvas_model::works::page::{NoteView, RoundView};

    fn input() -> PageInput {
        PageInput { key: "paint".into(), group: "g1".into(), name: "Paint app".into(), source: PageSource::Engine, state: RunState::Running, ..PageInput::default() }
    }

    fn todo(id: &str, level: Level, status: Status) -> Todo {
        Todo { id: id.into(), title: format!("Todo {id}"), level, status, updated_ms: 10, ..Todo::default() }
    }

    fn whole(input: PageInput) -> WorksPage {
        page("c1", &[input], &mut Files::default(), 1_000)
    }

    #[test]
    fn the_goal_lists_each_active_request_once() {
        let mut todos = vec![todo("digest", Level::Goal, Status::InProgress)];
        for (id, status) in [("write", Status::InProgress), ("check", Status::InReview), ("later", Status::Proposed)] {
            todos.push(Todo { parent: Some("digest".into()), ..todo(id, Level::Request, status) });
        }
        let page = project(&PageInput { todos, ..input() }, 1_000);
        let g = &page.goals[0];
        assert_eq!((g.open, g.in_work, g.ready), (0, 1, 1));
        assert_eq!(page.requests.iter().filter(|r| r.goal == g.id).count(), 2);
    }

    #[test]
    fn what_no_user_sees_has_its_own_list_and_a_missing_word_is_visible() {
        let step = |id: &str, parent: &str, status| Todo { parent: Some(parent.into()), ..todo(id, Level::Step, status) };
        let request = |id: &str| todo(id, Level::Request, Status::InReview);
        let mut todos = vec![request("R-1"), request("R-2"), request("R-3"), request("R-4")];
        // R-1: all its finished steps are quiet, one was cancelled. R-2: one of two. R-3 has no step.
        todos.extend([step("S-1", "R-1", Status::Done), step("S-2", "R-1", Status::Canceled), step("S-3", "R-2", Status::Done), step("S-4", "R-2", Status::Done), step("S-5", "R-4", Status::Done)]);
        todos.extend([step("V-1", "R-9", Status::InReview), step("V-2", "R-9", Status::InReview)]);
        for todo in &mut todos {
            todo.lane = Some(Lane::Show);
        }
        let unseen = ["S-1", "S-3", "S-5", "V-1", "R-3"].map(String::from).into();
        let round = RoundView { id: "r1".into(), notes: vec![NoteView { id: "n1".into(), todo: "R-4".into(), ..NoteView::default() }], ..RoundView::default() };
        let page = project(&PageInput { todos: todos.clone(), unseen, rounds: vec![round], ..input() }, 1_000);
        let ids = |list: &[ReadyView]| list.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
        assert_eq!((ids(&page.quiet), page.quiet_total), (vec!["R-1".to_owned(), "V-1".into()], 2));
        assert_eq!((ids(&page.ready), page.ready_total), (vec!["R-2".to_owned(), "R-3".into()], 2));
        assert_eq!(page.needs.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), ["V-2"]);
        assert_eq!(page.rounds[0].notes[0].state, NoteState::Ready, "a note of a round stays in its round");
        let none = project(&PageInput { todos, ..input() }, 1_000);
        assert!(none.quiet.is_empty() && none.ready.len() == 4 && none.needs.len() == 2);
    }

    #[test]
    fn a_result_is_shown_with_what_was_said_and_what_shows_it() {
        let folder = std::env::temp_dir().join(format!("cc-proof-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(folder.join("results")).unwrap();
        std::fs::write(folder.join("results").join("a.md"), "x").unwrap();
        let note = |text: &str| canvas_model::todos::LogEntry { text: text.into(), kind: LogKind::Note, ..Default::default() };
        let proof = |target: &str| Proof { kind: "file".into(), target: target.into(), ..Proof::default() };
        let shown = Todo { lane: Some(Lane::Show), log: vec![note("submitted: The list is there.")], proof: vec![proof("results/a.md"), proof("../secret.txt")], ..todo("P-2", Level::Step, Status::InReview) };
        let done = Todo { parent: Some("P-1".into()), log: vec![note("It is blue.")], proof: vec![proof("results/a.md")], ..todo("P-3", Level::Step, Status::Done) };
        let request = todo("P-1", Level::Request, Status::InReview);
        let made = page("c1", &[PageInput { folder: folder.display().to_string(), todos: vec![request, shown, done], ..input() }], &mut Files::default(), 1_000);
        let (need, ready) = (&made.factories[0].needs[0], &made.factories[0].ready[0]);
        assert_eq!((need.reason.as_str(), need.proof.len()), ("The list is there.", 2));
        assert!(need.proof[0].text == "file: results/a.md" && need.proof[0].open.ends_with("a.md"), "{:?}", need.proof);
        assert_eq!(need.proof[1].open, "", "nothing outside the folder opens");
        assert_eq!((ready.said.as_str(), ready.proof.len()), ("Todo P-3: It is blue.", 1));
        // A request says itself why the person decides; nothing stands there twice.
        let step = Todo { parent: Some("P-1".into()), log: vec![note("It is blue.")], ..todo("P-3", Level::Step, Status::Done) };
        let said = |text: &str| result_of(&Todo { log: vec![note(&format!("submitted: {text}"))], ..todo("P-1", Level::Request, Status::InReview) }, std::slice::from_ref(&step)).0;
        assert_eq!(said("It is blue.\n\nYou decide, because it is about money."), "Todo P-3: It is blue.\nYou decide, because it is about money.");
        assert_eq!(said("Every step is done."), "Todo P-3: It is blue.");
        assert_eq!(said("It looks good.\n\nYou decide."), "Todo P-3: It is blue.\nIt looks good.\n\nYou decide.");
        let _ = std::fs::remove_dir_all(folder);
    }

    #[test]
    fn a_loop_leads_to_its_own_newest_report() {
        let report = |id: &str, factory: &str, loop_id: &str| canvas_model::reports::Report { id: id.into(), factory: factory.into(), work: canvas_model::todos::WorkRefs { loop_id: loop_id.into(), ..Default::default() }, ..Default::default() };
        let one = |id: &str| LoopView { id: id.into(), ..LoopView::default() };
        let mut inputs = [PageInput { loops: vec![one("factory:paint/digest"), one("factory:paint/ideas"), one("passive:digest")], ..input() }];
        last_reports(&mut inputs, &[report("r3", "other", "digest"), report("r2", "paint", "digest"), report("r1", "paint", "digest")]);
        assert_eq!(inputs[0].loops.iter().map(|l| l.report.as_str()).collect::<Vec<_>>(), ["r2", "", ""]);
    }

    #[test]
    fn feedback_does_not_displace_the_live_queue_or_another_factory() {
        use canvas_model::works::feedback::{Item, State, Thread};
        let mut large = input();
        large.feedback = (0..2000).map(|i| Thread { id: format!("f{i}"), state: State::New,
            item: Item { title: "x".repeat(400), ..Default::default() }, ..Default::default() }).collect();
        large.runs.push(RunView { id: "live".into(), ..Default::default() });
        let mut small = input();
        small.key = "other".into();
        small.feedback.push(Thread { id: "other-thread".into(), ..Default::default() });
        let mut page = WorksPage { factories: vec![project(&large, 1000), project(&small, 1000)], ..Default::default() };
        fit(&mut page);
        assert!(json(&page).len() <= MAX_JSON);
        assert_eq!(page.factories[0].feedback[0].id, "f0");
        assert_eq!(page.factories[0].runs[0].id, "live");
        assert_eq!(page.factories[1].feedback[0].id, "other-thread");
    }

    #[test]
    fn large_feedback_preserves_open_threads_and_live_runs_before_old_messages() {
        use canvas_model::works::feedback::{Entry, Item, Kind, Note, State, Thread};
        let mut source = input();
        source.runs.push(RunView { id: "r1".into(), ..Default::default() });
        source.feedback = (0..200).map(|i| Thread {
            id: format!("feedback-{i}"), rev: 3, state: State::New,
            item: Item { kind: Kind::Report, id: format!("report-{i}"), context: "x".repeat(4000), ..Default::default() },
            notes: vec![Entry { note: Note { text: "y".repeat(6000), ..Default::default() }, ..Default::default() }, Entry { note: Note { text: format!("Latest {i}"), ..Default::default() }, ..Default::default() }],
            ..Default::default()
        }).collect();
        let page = whole(source);
        assert!(json(&page).len() <= MAX_JSON);
        let f = &page.factories[0];
        assert_eq!(f.runs[0].id, "r1");
        assert_eq!(f.feedback.len(), 200);
        assert_eq!(f.feedback[199].notes.last().unwrap().note.text, "Latest 199");
        assert!(f.feedback[199].abridged);
    }

    #[test]
    fn feedback_is_in_the_owner_page_only() {
        let mut sent = Sent::default();
        let thread = canvas_model::works::feedback::Thread { id: "private-feedback".into(), ..Default::default() };
        let mut source = input();
        source.feedback.push(thread);
        assert!(sent.take(whole(source), 1_000));
        for look_only in [false, true, false] {
            let ServiceMsg::Works { json } = sent.message(look_only) else { panic!("expected a page") };
            assert_eq!(json.contains("private-feedback"), !look_only);
            assert_eq!(json.contains("feedback_enabled"), !look_only);
        }
    }

    #[test]
    fn a_window_that_comes_while_a_page_is_made_gets_it_the_next_time() {
        let (mut sent, mut told) = (Sent::default(), Told::default());
        assert!(sent.take(whole(input()), 1_000) && told.behind(1, "c1", sent.count));
        // Window 2 got the page before this one, and was not on its list.
        let next = PageInput { name: "Paint app 2".into(), ..input() };
        assert!(sent.take(whole(next.clone()), 2_000) && told.behind(1, "c1", sent.count));
        // Nothing is new after that: only window 2 is told, and one time.
        assert!(!sent.take(whole(next), 3_000));
        assert!(!told.behind(1, "c1", sent.count) && told.behind(2, "c1", sent.count) && !told.behind(2, "c1", sent.count));
        // A window that opens another canvas and comes back.
        assert!(told.behind(1, "c2", sent.count) && told.behind(1, "c1", sent.count));
    }

    #[test]
    fn a_new_number_of_the_computer_goes_out_with_the_times() {
        let with = |value: Option<u64>| {
            let mut page = whole(input());
            let reading = value.map(|value| canvas_model::works::Reading { value, at_ms: 1_000 + value });
            let machine = &mut page.factories[0].health.machine;
            (machine.load_percent, machine.disk_free_bytes, machine.memory_free_bytes) = (reading.clone(), reading.clone(), reading);
            page
        };
        let mut sent = Sent::default();
        assert!(sent.take(with(None), 1_000));
        assert!(sent.take(with(Some(10)), 2_000), "the first number is shown at once");
        assert!(!sent.take(with(Some(20)), 3_000));
        assert!(!sent.take(with(Some(30)), 1_999 + TIMES_MS));
        assert!(sent.take(with(Some(40)), 2_000 + TIMES_MS), "a new one is shown each minute");
    }

    #[test]
    fn five_thousand_runs_stay_a_small_page() {
        let long = "A run with a title of some length, as agents write them".to_owned();
        let runs = (0..5_000).map(|i| RunView { id: format!("r{i}"), title: long.clone(), stage: "Build".into(), ..RunView::default() }).collect();
        let mut todos = vec![todo("PA-1", Level::Goal, Status::Todo)];
        todos.extend((2..2_002).map(|i| Todo { parent: Some("PA-1".into()), ..todo(&format!("PA-{i}"), Level::Step, Status::InProgress) }));
        let input = PageInput { runs, todos, ..input() };
        let started = Instant::now();
        let page = project(&input, 1_000);
        let took = started.elapsed();
        assert_eq!((page.runs.len(), page.runs_total), (50, 5_000));
        assert_eq!((page.goals[0].steps, page.goals[0].steps_in_work, page.goals[0].rests), (2_000, 2_000, false));
        assert!(json(&whole(input)).len() < MAX_JSON);
        assert!(took < Duration::from_millis(50), "{took:?}");
    }

    #[test]
    fn the_rules_begin_with_what_is_accepted_without_a_click() {
        let page = page("c1", &[PageInput { permits: vec!["Messages of the account 42".into()], ..input() }], &mut Files::default(), 1_000);
        let rules = &page.factories[0].rules;
        assert_eq!((rules.len(), rules[0].text.as_str(), rules[0].path.as_str()), (1, "Messages of the account 42", ""));
    }

    #[test]
    fn many_equal_questions_are_one_with_lines() {
        let ask = |n: u64, kind: &str, stakes: Vec<Stake>| Ask {
            id: format!("q{n}"),
            rev: 3,
            at_ms: n,
            by: KEEPER.into(),
            new: NewAsk { kind: AskKind::Decide, key: format!("{KEEPER_KEYS}{kind}:P-{n}"), title: format!("Step {n}: is this right?"), reason: "It is blue.".into(), choices: vec!["Accept".into(), "Not right".into()], proof: vec![Proof { kind: "file".into(), target: "a.md".into(), ..Proof::default() }], todo: format!("P-{n}"), undo: true, stakes, ..NewAsk::default() },
            ..Ask::default()
        };
        let made = |asks: Vec<Ask>, first: bool| {
            let mut lists = canvas_model::works::keeper::asks::Asks { list: asks.clone(), ..Default::default() }.lists();
            lists.iter_mut().for_each(|l| l.first = first);
            project(&PageInput { asks, lists, ..input() }, 1_000)
        };
        let some = |count: u64| (0..count).map(|n| ask(n, "finished", Vec::new())).collect::<Vec<_>>();
        assert_eq!(made(some(4), false).needs.len(), 4, "few stand alone");
        // A hard limit, a start and another kind are never in it.
        let mut asks = some(6);
        asks.extend([ask(90, "finished", vec![Stake::Money]), ask(91, "start", Vec::new()), ask(92, "failed", Vec::new())]);
        let page = made(asks, true);
        let ids: Vec<&str> = page.needs.iter().map(|n| n.id.as_str()).collect();
        assert_eq!((ids, page.needs_total), (vec!["list:finished:Accept/Not right", "q90", "q91", "q92"], 4));
        let list = &page.needs[0];
        assert!(list.first && list.undo && list.more == 0 && list.title.starts_with("6 finished steps"), "{list:?}");
        assert_eq!(list.lines.iter().map(|l| (l.id.as_str(), l.rev)).collect::<Vec<_>>(), ["q0", "q1", "q2", "q3", "q4", "q5"].map(|id| (id, 3)));
        assert_eq!((list.lines[0].reason.as_str(), list.lines[0].proof.len()), ("It is blue.", 1));
        assert_eq!(page.need("q4").map(|n| n.title.as_str()), Some("Step 4: is this right?"));
        // Those that it does not show do not stand beside it.
        let page = made(some(23), false);
        assert_eq!((page.needs.len(), page.needs[0].lines.len(), page.needs[0].more), (1, 20, 3));
    }

    #[test]
    fn needs_you_has_no_copies() {
        let ask = |id: &str, kind: AskKind, todo: &str, at_ms: u64| Ask { id: id.into(), at_ms, new: NewAsk { kind, title: id.into(), todo: todo.into(), ..NewAsk::default() }, ..Ask::default() };
        let mut idea = todo("PA-3", Level::Step, Status::Proposed);
        idea.proposal = Some(Proposal { why: "It is slow.".into(), ms: 3 });
        let mut review = todo("PA-4", Level::Step, Status::InReview);
        review.lane = Some(Lane::Show);
        let input = PageInput {
            asks: vec![ask("late", AskKind::Decide, "", 9), ask("go", AskKind::Approve, "", 1), ask("early", AskKind::Decide, "PA-2", 2)],
            todos: vec![todo("PA-2", Level::Step, Status::Proposed), idea, review, todo("PA-5", Level::Step, Status::InReview)],
            messages: vec![NeedView { id: "m".into(), ..NeedView::default() }],
            loops: vec![LoopView { id: "l".into(), name: "Ideas".into(), keep_it: true, ..LoopView::default() }],
            ..input()
        };
        let page = project(&input, 1_000);
        let ids: Vec<&str> = page.needs.iter().map(|n| n.id.as_str()).collect();
        // PA-2 is what "early" asks about; PA-5 is judged by the factory's checker.
        assert_eq!(ids, ["early", "late", "go", "PA-4", "PA-3", "m", "l"]);
        assert_eq!((page.needs_total, page.needs[4].reason.as_str()), (7, "It is slow."));
    }

    #[test]
    fn a_question_of_a_source_stands_on_one_page_one_time() {
        let ask = |key: &str, todo: &str| NewAsk { key: key.into(), title: "It has two states".into(), choices: vec!["Keep ours".into(), "Take theirs".into()], todo: todo.into(), undo: true, ..NewAsk::default() };
        let shared = || vec![Todo { board: "b".into(), ..todo("P-1", Level::Request, Status::InReview) }];
        let plain = PageInput { key: "g2".into(), group: "g2".into(), source: PageSource::Group, todos: shared(), ..PageInput::default() };
        let mut inputs = vec![plain, PageInput { todos: shared(), ..input() }];
        let source = |asks: Vec<NewAsk>, unknown: bool| [Questions { name: "Paint issues".into(), board: "b".into(), asks, unknown }];
        source_needs(&mut inputs, Some(&source(vec![ask("source:s1:7:open:done", "P-1"), ask("source:s1:8:open:done", "P-9")], false)));
        assert_eq!(inputs.iter().map(|i| i.source_asks.len()).collect::<Vec<_>>(), [0, 1], "the factory's page before a plain group's");
        let page = project(&inputs[1], 1_000);
        let need = page.needs.iter().find(|n| n.id == "source:s1:7:open:done").unwrap();
        assert!(need.choices_only && need.rev > 0 && need.by.contains("Paint issues") && need.todo == "P-1", "{need:?}");
        assert_eq!(page.ready.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["P-1"], "the request can still be judged");
        // A copy among the Keeper's asks: the source's own shows, one time.
        let taken = Ask { id: "a1".into(), new: ask("source:s1:7:open:done", "P-1"), ..Ask::default() };
        let mut inputs = vec![PageInput { todos: shared(), asks: vec![taken], ..input() }];
        source_needs(&mut inputs, Some(&source(vec![ask("source:s1:7:open:done", "P-1")], false)));
        assert_eq!(project(&inputs[0], 1_000).needs.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), ["source:s1:7:open:done"]);
        // What cannot be read is not "nothing".
        source_needs(&mut inputs, Some(&source(Vec::new(), true)));
        source_needs(&mut inputs, None);
        assert_eq!(inputs[0].gaps.len(), 2, "{:?}", inputs[0].gaps);
        assert!(inputs[0].needs_unknown && project(&inputs[0], 1_000).needs_unknown);
    }

    #[test]
    fn a_proposed_standing_approval_needs_the_person() {
        let one = |id: &str, granted: bool| StandingView { id: id.into(), rev: 3, text: "push main to origin (only build)".into(), why: "It is routine.".into(), by: "keeper".into(), granted, per_day: 10, ..StandingView::default() };
        let page = project(&PageInput { standing: vec![one("s1", false), one("s2", true)], ..input() }, 1_000);
        let needs: Vec<&NeedView> = page.needs.iter().filter(|n| n.kind == NeedKind::Standing).collect();
        assert_eq!((needs.len(), needs[0].id.as_str(), needs[0].rev), (1, "standing:s1", 3));
        assert!(needs[0].title.contains("push main to origin (only build)") && needs[0].reason.contains("At most 10 times on one day"), "{needs:?}");
    }

    #[test]
    fn what_a_person_decides_on_hides_nothing() {
        let new = NewAsk { title: "Pay 1\u{200b}0 €?".into(), reason: "x\u{202e}y".into(), choices: vec!["Yes\u{a0}".into()], no_answer: "\u{feff}".into(), ..NewAsk::default() };
        let mut ask = Ask { id: "a1".into(), new, ..Ask::default() };
        ask.back.push(canvas_model::works::AskBack { text: "Why?".into(), at_ms: 1, ..Default::default() });
        let shown = Todo { try_it: Some("Open it\u{2066}".into()), ..todo("P-1", Level::Request, Status::InReview) };
        let page = project(&PageInput { asks: vec![ask.clone()], todos: vec![shown], ..input() }, 1_000);
        let need = &page.needs[0];
        assert_eq!((need.title.as_str(), need.reason.as_str(), need.choices[0].as_str(), need.no_answer.as_str()), (r"Pay 1\u{200b}0 €?", r"x\u{202e}y", r"Yes\u{a0}", r"\u{feff}"));
        assert_eq!(page.ready[0].try_it, r"Open it\u{2066}");
        assert_eq!(need.talk, ["You asked: Why?", "No answer yet."]);
        (ask.back[0].answer, ask.back[0].answered_ms) = ("It costs that.".into(), 2);
        assert_eq!(project(&PageInput { asks: vec![ask], ..input() }, 1_000).needs[0].talk, ["You asked: Why?", "Answer: It costs that."]);
    }

    #[test]
    fn taken_by_the_factory_is_in_handled_and_not_in_answered() {
        let ask = |id: &str, taken: bool| Ask {
            id: id.into(),
            new: NewAsk { title: "Which blue?".into(), choices: vec!["Light".into(), "Dark".into()], undo: true, ..NewAsk::default() },
            answer: Some(AskAnswer { choice: Some(1), at_ms: 900, taken, ..AskAnswer::default() }),
            ..Ask::default()
        };
        let page = project(&PageInput { asks: vec![ask("a1", true), ask("a2", false)], ..input() }, 1_000);
        assert_eq!(page.answered.iter().map(|a| (a.id.as_str(), a.answer.as_str())).collect::<Vec<_>>(), [("a2", "Dark")]);
        assert_eq!((page.handled.len(), page.handled_total, page.handled[0].id.as_str(), page.handled[0].undo), (1, 1, "ask:a1", true));
        assert_eq!(page.handled[0].text, "Which blue? Dark (the factory chose this: nobody answered)");
        assert!(page.needs.is_empty());
    }

    #[test]
    fn a_question_says_how_many_steps_wait_for_it() {
        use canvas_model::todos::Relation;
        let under = |id: &str, parent: &str, status| Todo { parent: Some(parent.into()), ..todo(id, Level::Step, status) };
        let mut after = todo("P-5", Level::Step, Status::Todo);
        after.relations = vec![Relation { kind: RelKind::BlockedBy, id: "P-2".into() }];
        let todos = vec![todo("P-1", Level::Request, Status::InProgress), under("P-2", "P-1", Status::InProgress), under("P-3", "P-1", Status::Todo), under("P-4", "P-1", Status::Done), after, todo("P-6", Level::Step, Status::Todo)];
        let ask = Ask { id: "a1".into(), new: NewAsk { todo: "P-1".into(), ..NewAsk::default() }, ..Ask::default() };
        assert_eq!(project(&PageInput { todos: todos.clone(), asks: vec![ask], ..input() }, 1_000).needs[0].holds_up, 3);
        assert_eq!((holds_up(&todos, "P-2"), holds_up(&todos, ""), holds_up(&todos, "P-9")), (2, 0, 0));
    }

    #[test]
    fn what_is_at_stake_comes_with_the_ask() {
        let ask = Ask { id: "a1".into(), new: NewAsk { stakes: vec![Stake::Money, Stake::Unknown], ..NewAsk::default() }, ..Ask::default() };
        assert_eq!(ask_need(&ask).1.stakes, [Stake::Money, Stake::Unknown]);
    }

    #[test]
    fn build_membership_requires_the_current_revision_and_test_instructions() {
        let temp = crate::works::testing::Temp::new("membership");
        std::fs::create_dir(temp.join(".canvas")).unwrap();
        let manifest = temp.join(".canvas/current-build.json");
        let mut input = PageInput { folder:temp.display().to_string(),
            rounds:vec![RoundView { build:"previous".into(), notes:vec![NoteView { todo:"R".into(), ..Default::default() }], ..Default::default() }],
            todos:vec![Todo { rev:4, try_it:Some("Open the guide".into()), ..todo("R",Level::Request,Status::InReview) }], ..input() };
        let read = |p:&PageInput| project(p,100).rounds[0].notes[0].clone();
        assert_ne!(read(&input).state,NoteState::Ready);
        std::fs::write(&manifest,r#"{"version":1,"build":"edition-5","items":{"R":3}}"#).unwrap();
        assert_ne!(read(&input).state,NoteState::Ready);
        std::fs::write(&manifest,r#"{"version":1,"build":"edition-5","items":{"R":4}}"#).unwrap();
        assert_eq!(read(&input).state,NoteState::Ready);
        assert!(read(&input).try_it.contains("edition-5"));
        input.todos[0].try_it = None;
        assert_ne!(read(&input).state,NoteState::Ready);
        std::fs::write(&manifest,"invalid").unwrap();
        assert!(!project(&input,100).gaps.is_empty());
    }

    #[test]
    fn a_note_has_the_state_of_its_request() {
        use canvas_model::works::{NoteView, RoundView};
        let todo = |id: &str, status| Todo { id: id.into(), rev: 4, level: Level::Request, status, try_it: Some("Open it.".into()), ..Todo::default() };
        let note = |todo: &str| NoteView { id: todo.into(), todo: todo.into(), ..NoteView::default() };
        let ask = Ask { id: "a1".into(), new: NewAsk { todo: "P-3".into(), ..NewAsk::default() }, ..Ask::default() };
        let input = PageInput {
            rounds: vec![RoundView { id: "r1".into(), notes: vec![note("P-1"), note("P-2"), note("P-3"), note("P-9")], ..RoundView::default() }],
            todos: vec![todo("P-1", Status::InReview), todo("P-2", Status::Done), todo("P-3", Status::InProgress)],
            asks: vec![ask],
            ..input()
        };
        let notes = &project(&input, 1_000).rounds[0].notes;
        assert_eq!(notes.iter().map(|n| n.state).collect::<Vec<_>>(), [NoteState::Ready, NoteState::Accepted, NoteState::Question, NoteState::default()]);
        assert_eq!((notes[0].rev, notes[0].try_it.as_str(), notes[2].need.as_str()), (4, "Open it.", "a1"));
    }

    #[test]
    fn a_need_includes_the_latest_step_note_and_named_evidence() {
        let mut input = input();
        let mut step = todo("A", Level::Step, Status::Todo);
        step.log.push(canvas_model::todos::LogEntry { ms: 1, by: Actor::bot("build"), kind: LogKind::Note, text: "Built the app. <!-- old task: {} -->".into() });
        step.proof.push(Proof { kind: "file".into(), target: "results/check.md".into(), ..Default::default() });
        input.todos.push(step);
        input.asks.push(Ask { id: "q1".into(), new: NewAsk { todo: "A".into(), title: "Publish?".into(), ..Default::default() }, ..Default::default() });
        let page = project(&input, 100);
        assert_eq!(page.needs[0].context, "Built the app.");
        assert_eq!(page.needs[0].proof[0].open, "results/check.md");
    }

    #[test]
    fn visible_steps_of_a_goal_share_the_ready_list() {
        let mut input = input();
        input.todos.push(todo("G", Level::Goal, Status::Todo));
        for id in ["A", "B"] {
            input.todos.push(Todo { lane: Some(Lane::Show), parent: Some("G".into()), ..todo(id, Level::Step, Status::InReview) });
        }
        let page = project(&input, 100);
        assert_eq!((page.ready_total, page.needs_total), (2, 0));
        assert!(page.ready.iter().all(|r| r.goal == "G"));
    }

    #[test]
    fn ownership_follows_the_request_even_when_an_agent_filed_the_step() {
        let mut input = input();
        input.todos = vec![Todo { created_by: Actor::human(), ..todo("R", Level::Request, Status::Todo) },
            Todo { parent: Some("R".into()), created_by: Actor::agent("s1", "Builder"), ..todo("S", Level::Step, Status::Todo) }];
        input.waits.push(canvas_model::works::WaitView { id: "S".into(), why: "Editor is busy".into(), ..Default::default() });
        assert_eq!(project(&input, 100).work_sources["S"], "owner");
    }

    #[test]
    fn a_large_queue_counts_each_origin_before_the_page_cut() {
        let mut input = input();
        input.todos.push(todo("G", Level::Goal, Status::Todo));
        for i in 0..301 {
            let id = format!("S-{i}");
            input.queue.push(id.clone());
            input.todos.push(Todo { parent: Some("G".into()), created_by: if i == 300 { Actor::human() } else { Actor::bot("worker") }, ..todo(&id, Level::Step, Status::Todo) });
        }
        let page = project(&input, 100);
        assert_eq!((page.queue_total, page.queue.len(), page.queue[0].as_str()), (301, 200, "S-300"));
        assert_eq!(page.queue_counts["factory"], 300);
        assert_eq!(page.queue_counts["owner"], 1);
        assert!(page.work_sources.len() <= 201);
    }

    #[test]
    fn only_accepted_goal_work_queues_and_owner_work_leads() {
        let step = |id, by| Todo { created_by: by, parent: Some("G".into()), ..todo(id, Level::Step, Status::Todo) };
        let mut input = input();
        input.todos = vec![todo("G", Level::Goal, Status::Todo), step("F", Actor::bot("worker")), step("O", Actor::human()),
            todo("X", Level::Step, Status::Todo), Todo { by_command: true, ..step("I", Actor::human()) }, step("H", Actor::human())];
        input.queue = ["F", "X", "I", "H", "O"].map(String::from).into();
        input.held.push(HeldView { ids: vec!["H".into()], aside: true, ..Default::default() });
        let page = project(&input, 100);
        assert_eq!(page.queue, ["O", "F", "I"]);
        assert_eq!((page.queue_total, page.backlog_total), (3, 2));
        assert_eq!(page.work_sources["I"], "imported");
        input.todos[0].status = Status::Proposed;
        assert_eq!(project(&input, 100).queue_total, 0);
    }

    #[test]
    fn a_result_is_ready_once() {
        let mut inputs = input();
        inputs.todos = vec![todo("PA-1", Level::Request, Status::InReview), todo("PA-2", Level::Request, Status::InReview)];
        inputs.rounds = vec![canvas_model::works::RoundView { id: "r1".into(), notes: vec![canvas_model::works::NoteView { id: "n1".into(), todo: "PA-2".into(), state: NoteState::Ready, ..Default::default() }], ..Default::default() }];
        let page = project(&inputs, 1_000);
        assert_eq!(page.ready.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["PA-1"], "the round has the other");
        assert!(page.needs.is_empty());
        assert_eq!(page.requests_total, 2);
    }

    #[test]
    fn bad_news_is_never_cut_in_silence() {
        let input = PageInput { wrong: (0..250).map(|i| WrongView { id: format!("w{i}"), text: "It failed.".into(), at_ms: i, ..WrongView::default() }).collect(), ..input() };
        let page = project(&input, 1_000);
        assert_eq!((page.wrong.len(), page.wrong_total, page.wrong[0].id.as_str()), (200, 250, "w249"));
    }

    #[test]
    fn a_thousand_todos_on_hold_are_a_small_page() {
        let many = |n: usize, why: &str| HeldView { ids: (0..n).map(|i| format!("PA-{why}-{i}")).collect(), why: why.into(), ..HeldView::default() };
        let empty = json(&whole(input())).len();
        let one = whole(PageInput { held: vec![many(1_000, "old")], queue: (0..900).map(|i| format!("PA-{i}")).collect(), ..input() });
        let page = &one.factories[0];
        assert_eq!((page.held[0].ids.len(), page.held_total, page.queue.len(), page.queue_total), (1_000, 1_000, 200, 900));
        assert!(json(&one).len() - empty < 20 * 1024, "{}", json(&one).len() - empty);
        // Each reason that does not fit is in the last entry: no todo is lost.
        let page = project(&PageInput { held: (0..80).map(|i| many(2, &i.to_string())).collect(), ..input() }, 1_000);
        assert_eq!((page.held.len(), page.held[49].ids.len(), page.held_total), (50, 62, 160));
    }

    #[test]
    fn a_page_that_is_too_large_loses_tiles_first() {
        let big = "x".repeat(600);
        let mut page = whole(PageInput {
            wrong: vec![WrongView { text: "It failed.".into(), ..WrongView::default() }],
            handled: (0..50).map(|i| canvas_model::works::HandledView { id: format!("h{i}"), text: big.clone(), ..Default::default() }).collect(),
            ..input()
        });
        page.factories[0].tiles = (0..24).map(|i| TileView { id: format!("t{i}"), body: TileBody::Text { markdown: "y".repeat(30_000) }, ..TileView::default() }).collect();
        fit(&mut page);
        assert!(json(&page).len() <= MAX_JSON);
        let f = &page.factories[0];
        assert!(f.tiles.iter().all(|t| t.body == TileBody::None && !t.error.is_empty()));
        assert_eq!((f.handled.len(), f.wrong.len()), (50, 1));
    }

    #[test]
    fn a_group_without_a_file_has_a_page() {
        let routing = Routing {
            canvas: "c1".into(),
            groups: vec![RouteGroup { id: "g1".into(), name: "Todo bot".into(), folder: None }],
            members: [("s1".to_owned(), "g1".to_owned()), ("s2".to_owned(), "g1".to_owned())].into(),
            names: [("s1".to_owned(), "Main work".to_owned())].into(),
            passive: vec![PassiveSpec { key: "k".into(), name: "Triage".into(), group: "g1".into(), every_minutes: 60, ..Default::default() }],
            automations: vec![canvas_model::bus::AutoRoute { name: "Nightly".into(), group: "g1".into(), ..Default::default() }],
            ..Routing::default()
        };
        let mut bus = BusState::default();
        bus.passive.insert("k".into(), PassiveState { last_run_ms: 1, ..PassiveState::default() });
        let sessions = [("s1".to_owned(), SessionSummary { activity: Activity::Working, ..Default::default() }), ("s2".to_owned(), SessionSummary { activity: Activity::Idle, ..Default::default() })].into();
        let book = TodoBook { boards: vec![Board { id: "b".into(), canvas_groups: vec!["g1".into()], ..Board::default() }], todos: vec![Todo { board: "b".into(), created_by: Actor::agent("s1", "Main work"), lane: Some(Lane::Show), ..todo("TB-1", Level::Step, Status::InReview) }, Todo { board: "b".into(), ..todo("TB-2", Level::Step, Status::InReview) }], ..TodoBook::default() };
        let watch = Watch::default();
        let known = |book| Known { bus: &bus, sessions: &sessions, book, watch: &watch, local: Local { year: 2026, month: 11, day: 12, hour: 2, minute: 0 } };
        let unread = project(&group_input(&routing, &routing.groups[0], &known(None), 2 * 3_600_000), 2 * 3_600_000);
        assert!(unread.todos_unknown && unread.gaps.iter().any(|g| g == "The todo book cannot be read.") && unread.gaps.len() == 2, "{:?}", unread.gaps);
        let input = group_input(&routing, &routing.groups[0], &known(Some(&book)), 2 * 3_600_000);
        assert!(!connected(&input));
        let page = project(&input, 2 * 3_600_000);
        assert_eq!((page.source, page.state, page.runs.len(), page.runs[0].title.as_str()), (PageSource::Group, RunState::Running, 1, "Main work"));
        assert_eq!(page.loops.iter().map(|l| (l.source, l.state)).collect::<Vec<_>>(), [(LoopSource::Passive, LoopState::Late), (LoopSource::Automation, LoopState::Unknown)]);
        assert!(page.stages.is_empty() && page.controls.is_empty());
        assert_eq!((page.needs[0].kind, page.needs[0].by.as_str()), (NeedKind::Review, "Main work"));
        assert_eq!(page.needs.len(), 1, "the book takes no verdict for a step that nobody shows: {:?}", page.needs);
        // Each review on the page is one that the book takes, and only for the todo that was seen.
        for need in page.needs.iter().filter(|n| n.kind == NeedKind::Review) {
            let good = |rev| canvas_model::todos::TodoOp::Verdict { id: need.todo.clone(), verdict: VerdictKind::Good, comment: None, rev: Some(rev) };
            let ctx = canvas_model::todos::Ctx::at(5);
            assert!(book.clone().apply(good(need.rev + 1), &Actor::human(), &ctx).unwrap_err().contains("changed after you saw it"));
            book.clone().apply(good(need.rev), &Actor::human(), &ctx).unwrap();
        }
    }

    #[test]
    fn an_old_status_file_is_passed_on_with_its_time() {
        let fresh = Fresh::At { ms: 5, old_after_ms: 900_000 };
        assert_eq!(project(&PageInput { fresh, ..input() }, 99_000_000).fresh, fresh);
    }

    #[test]
    fn a_tile_outside_the_group_folder_is_refused() {
        let home = std::env::temp_dir().join(format!("atelier-tiles-{}", std::process::id()));
        let folder = home.join("group");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(home.join("x.csv"), "a\n1\n").unwrap();
        std::fs::write(folder.join("in.csv"), "a\n1\n2\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(home.join("x.csv"), folder.join("link.csv")).unwrap();
        let mut names = vec!["in.csv".to_owned(), "../x.csv".into(), home.join("x.csv").display().to_string(), "gone.csv".into()];
        if cfg!(unix) {
            names.push("link.csv".into());
        }
        let tiles = names.iter().map(|n| TileSpec { kind: "graph".into(), title: n.clone(), data: n.clone(), ..TileSpec::default() }).collect();
        let page = whole(PageInput { folder: folder.display().to_string(), tiles, ..input() });
        let errors: Vec<&str> = page.factories[0].tiles.iter().map(|t| t.error.as_str()).collect();
        let outside = "The file is outside the group's folder.";
        let mut expected = vec!["", outside, outside, "The file is not there."];
        if cfg!(unix) {
            expected.push(outside);
        }
        assert_eq!(errors, expected);
        assert!(matches!(&page.factories[0].tiles[0].body, TileBody::Graph { values, .. } if values == &[1.0, 2.0]));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_number_of_a_guard_is_no_news_and_its_level_is() {
        let with = |text: &str, ok: bool| {
            let mut page = FactoryPage::default();
            page.health.guards = vec![canvas_model::works::GuardView { name: "free memory".into(), ok, text: text.into() }];
            WorksPage { factories: vec![page], ..WorksPage::default() }
        };
        let mut sent = Sent::default();
        sent.take(with("20 GB", true), 1_000);
        sent.take(with("21 GB", true), 3_000);
        assert_eq!(sent.count, 1);
        sent.take(with("21 GB", true), 1_000 + TIMES_MS);
        assert_eq!(sent.count, 2, "once a minute");
        sent.take(with("3 GB", false), 2_000 + TIMES_MS);
        assert_eq!(sent.count, 3);
    }

    #[test]
    fn only_changes_are_sent() {
        let mut sent = Sent::default();
        let at = |ms: u64, runs: usize| {
            let runs = (0..runs).map(|i| RunView { id: format!("r{i}"), seen_ms: ms, ..RunView::default() }).collect();
            page("c1", &[PageInput { runs, ..input() }], &mut Files::default(), ms)
        };
        assert_eq!((0..20).filter(|_| sent.take(at(1_000, 1), 1_000)).count(), 1);
        assert!(!sent.take(at(2_000, 1), 2_000), "only a time moved");
        assert!(sent.take(at(61_000, 1), 61_000), "once a minute it goes out");
        assert!(sent.take(at(61_500, 2), 61_500), "a new run goes out at once");
    }

    #[test]
    fn fifty_quiet_factories_give_one_sign_of_life_a_minute() {
        let mut sent = Sent::default();
        // Each second of ten minutes another factory looks at its two runs.
        let mut seen = vec![0; 50];
        let (mut messages, mut largest) = (0, 0);
        for second in 0..600_u64 {
            let now = 1_000 + second * 1_000;
            seen[(second % 50) as usize] = now;
            let factory = |n: usize| {
                let runs = (0..2).map(|i| RunView { id: format!("r{i}"), title: "A run with a title of some length, as agents write them".into(), stage: "Build".into(), seen_ms: seen[n], ..RunView::default() }).collect();
                let todos = (0..20).map(|i| todo(&format!("P-{i}"), Level::Request, Status::InProgress)).collect();
                PageInput { key: format!("factory-{n}"), group: format!("g{n}"), name: format!("Factory {n}"), runs, todos, ..input() }
            };
            if sent.take(page("c1", &(0..50).map(factory).collect::<Vec<_>>(), &mut Files::default(), now), now) {
                messages += 1;
                for look_only in [false, true] {
                    let ServiceMsg::Works { json } = sent.message(look_only) else { panic!("no page") };
                    largest = largest.max(json.len());
                }
            }
        }
        assert_eq!((sent.page.factories.len(), messages), (50, 10), "one for all of them, not one for each");
        println!("the page of 50 factories: {} KB", largest / 1024);
        assert!(largest < MAX_JSON, "{largest}");
    }

    /// A group with one passive agent, as the service knows it.
    fn passive(spec: PassiveSpec, state: PassiveState, now: u64) -> PageInput {
        let routing = Routing { canvas: "c1".into(), groups: vec![RouteGroup { id: "g1".into(), name: "Todo bot".into(), folder: None }], passive: vec![PassiveSpec { key: "k".into(), name: "Triage".into(), group: "g1".into(), ..spec }], ..Routing::default() };
        let mut bus = BusState::default();
        bus.passive.insert("k".into(), state);
        let (watch, book, minutes) = (Watch::default(), TodoBook::default(), now / 60_000);
        let local = Local { year: 2026, month: 11, day: 12, hour: (minutes / 60 % 24) as u16, minute: (minutes % 60) as u16 };
        group_input(&routing, &routing.groups[0], &Known { bus: &bus, sessions: &HashMap::new(), book: Some(&book), watch: &watch, local }, now)
    }

    const HOUR: u64 = 3_600_000;

    #[test]
    fn a_group_says_what_went_wrong() {
        let hourly = || PassiveSpec { every_minutes: 60, ..PassiveSpec::default() };
        let failed = passive(hourly(), PassiveState { failures: 2, last_error: "The disk is full.".into(), last_run_ms: HOUR, last_every_ms: HOUR, ..PassiveState::default() }, HOUR + 1);
        let page = project(&failed, HOUR + 1);
        assert_eq!(page.wrong_total, 1);
        assert!(page.wrong[0].text.contains("Triage") && page.wrong[0].text.contains("The disk is full."), "{:?}", page.wrong);
        let late = passive(hourly(), PassiveState { last_run_ms: HOUR, last_every_ms: HOUR, ..PassiveState::default() }, 9 * HOUR);
        assert_eq!(project(&late, 9 * HOUR).wrong_total, 1, "a loop that did not run");
        let good = passive(hourly(), PassiveState { last_run_ms: HOUR, last_every_ms: HOUR, ..PassiveState::default() }, HOUR + 1);
        assert_eq!(project(&good, HOUR + 1).wrong_total, 0);
    }

    #[test]
    fn a_loop_has_its_real_next_run() {
        let next = |spec: PassiveSpec, state: PassiveState| {
            let l = passive(spec, state, 9 * HOUR).loops[0].clone();
            (l.next_ms, l.state, l.late_ms)
        };
        let hourly = || PassiveSpec { every_minutes: 60, ..PassiveSpec::default() };
        // A message woke it in between: the clock goes on from the last tick.
        let ran = || PassiveState { last_run_ms: 9 * HOUR - 60_000, last_every_ms: 8 * HOUR + 1_800_000, ..PassiveState::default() };
        assert_eq!(next(hourly(), ran()), (9 * HOUR + 1_800_000, LoopState::OnTime, 0));
        let old = || PassiveState { last_run_ms: HOUR, last_every_ms: HOUR, ..PassiveState::default() };
        assert_eq!(next(PassiveSpec { paused: true, ..hourly() }, old()), (0, LoopState::Paused, 0));
        assert_eq!(next(hourly(), PassiveState { status: "done".into(), ..old() }), (0, LoopState::Paused, 0), "it has ended");
        // Daily at 10:00: today, and tomorrow once it ran.
        let daily = || PassiveSpec { daily_at: "10:00".into(), ..PassiveSpec::default() };
        let ran = |last_daily: &str| PassiveState { last_run_ms: 8 * HOUR, last_daily: last_daily.into(), ..PassiveState::default() };
        assert_eq!(next(daily(), ran("2026-11-11")).0, 10 * HOUR);
        assert_eq!(next(daily(), ran("2026-11-12")).0, 34 * HOUR);
    }

    #[test]
    fn a_loop_that_gets_later_is_no_news() {
        let mut sent = Sent::default();
        let state = || PassiveState { last_run_ms: HOUR, last_every_ms: HOUR, ..PassiveState::default() };
        let at = |now: u64| page("c1", &[passive(PassiveSpec { every_minutes: 60, ..PassiveSpec::default() }, state(), now)], &mut Files::default(), now);
        assert!(sent.take(at(9 * HOUR), 9 * HOUR));
        assert!(!sent.take(at(9 * HOUR + 2_000), 9 * HOUR + 2_000));
    }

    #[test]
    fn what_a_round_does_not_show_is_ready_beside_it() {
        use canvas_model::works::{NoteView, RoundView};
        let round = |id: &str, started_ms: u64, notes: Vec<String>| RoundView { id: id.into(), started_ms, notes: notes.into_iter().map(|t| NoteView { id: t.clone(), todo: t, ..NoteView::default() }).collect(), ..RoundView::default() };
        let ids = |r: &str, n: usize| (0..n).map(|i| format!("{r}-{i}")).collect::<Vec<_>>();
        let rounds = vec![round("old", 1, ids("old", 1)), round("b", 2, ids("b", 1)), round("a", 3, ids("a", 52))];
        let todos: Vec<Todo> = rounds.iter().flat_map(|r| &r.notes).map(|n| todo(&n.todo, Level::Request, Status::InReview)).collect();
        let page = project(&PageInput { rounds, todos, ..input() }, 1_000);
        let mut seen: Vec<&str> = page.rounds.iter().flat_map(|r| &r.notes).map(|n| n.todo.as_str()).chain(page.ready.iter().map(|r| r.id.as_str())).collect();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!((seen.len(), page.ready.len()), (54, 3));
    }

    #[test]
    fn factories_come_before_plain_groups() {
        let group = |i: usize| PageInput { key: format!("g{i}"), group: format!("g{i}"), name: format!("A group {i:02}"), source: PageSource::Group, ..PageInput::default() };
        let mut inputs: Vec<PageInput> = (0..60).map(group).collect();
        inputs.push(PageInput { name: "Zebra".into(), ..input() });
        let page = page("c1", &inputs, &mut Files::default(), 1_000);
        assert_eq!((page.factories.len(), page.factories[0].name.as_str(), page.more), (50, "Zebra", 11));
    }

    #[test]
    fn a_rule_names_its_declared_author_not_the_file_timestamp() {
        let rules = rules_of("# Publishing\nAuthor: Editor\n- Cite the source.\n- Check all links. (2027-01-15, the owner)\n# Review\n- Check again.\n", "rules.md", 7);
        assert_eq!(rules[0].author,"Editor");
        assert_eq!(rules[1].author,"the owner");
        assert_eq!(rules[1].written,"2027-01-15");
        assert!(rules[2].author.is_empty() && rules[2].written.is_empty());
        assert_eq!(rules[1].since_ms,7);
    }

    #[test]
    fn rules_are_the_list_lines_of_the_file() {
        let rules = rules_of("# Look\n- Use the theme.\ntext\n```\n- not this\n```\n## Tests\n1. Run them.\n", "r.md", 7);
        assert_eq!(rules.iter().map(|r| (r.heading.as_str(), r.text.as_str())).collect::<Vec<_>>(), [("Look", "Use the theme."), ("Tests", "Run them.")]);
    }
}
