//! The service's side of factories: the thread that runs them, what windows,
//! commands and sessions ask of them, and what the page is made from.
//!
//! One thread owns the factories. Windows and the bus loop only leave a job
//! for it, so no disk or process work of a factory holds them up.

use std::collections::{BTreeSet, HashMap};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use canvas_host::server::Client;
use canvas_model::todos::{Actor, Ctx, TodoBook, TodoEvent, TodoOp};
use canvas_model::reports::{Format, SUBMISSION_VERSION, Submission};
use canvas_model::works::keeper::KEEPER;
use canvas_model::works::{ASK_REQUEST, FactoryPage, Msg, Op, calm};
use serde_json::json;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded, unbounded};
use sha2::{Digest, Sha256};

use super::{Shared, lock, log, todos, works_page};
use crate::bus::{Event, Routing};
use crate::paths::now_ms;
use crate::protocol::ServiceMsg;
use crate::prs_cli::{Answer, write_answer};
use crate::works::host::{Factories, Host, Reply, Service, Via};
use crate::works::world::{BookError, Change, Outside, Said};
use crate::works::{Registration, root, secrets, watch};

const TICK: Duration = Duration::from_secs(1);
const WATCH_EVERY: Duration = Duration::from_secs(300);
/// A book whose file did not change is read again after this time.
const BOOK_OLD: Duration = Duration::from_secs(10);
/// How long the end of the service waits for the end of a tick.
const END_WAIT: Duration = Duration::from_secs(5);
/// The start of the events that are requests to a factory.
const REQUESTS: &str = "works.";
mod ledger;

enum Job {
    /// From a window.
    Op { client: Arc<Client>, request: String, op: Box<Op>, canvas: String, looking_at: String },
    /// From a command or a session, answered through a file.
    Request { event: Box<Event>, name: String, canvas: String, group: String },
    Event { canvas: String, group: String, kind: String },
    Receipt { factory: String, turn: String, text: String },
    /// What is wrong with the watch entry.
    Watch(String),
    End(Sender<()>),
}

/// A book, when it was read, and of which file.
type ReadBook = (Instant, Stamp, Arc<TodoBook>);

/// The service's hold on the thread.
pub(super) struct Works {
    jobs: Sender<Job>,
    waiting: Mutex<Option<Receiver<Job>>>,
    busy: OnceLock<Arc<AtomicBool>>,
    now: Mutex<Arc<Factories>>,
    /// Rises when more than times changed in `now`.
    version: AtomicU64,
    /// The book of each canvas as it was read last, one for all its factories.
    books: Mutex<HashMap<String, ReadBook>>,
    threads: Mutex<HashMap<String, String>>,
    /// Wakes the thread of the watch entry.
    watch: (Sender<()>, Receiver<()>),
}

impl Default for Works {
    fn default() -> Works {
        let (jobs, waiting) = unbounded();
        Works { jobs, waiting: Mutex::new(Some(waiting)), busy: OnceLock::new(), now: Mutex::new(Arc::new(Factories { unread: "the factories are not read yet".into(), ..Factories::default() })), version: AtomicU64::new(0), books: Mutex::default(), threads: Mutex::default(), watch: bounded(1) }
    }
}

/// The thread `works`.
pub(super) fn run(shared: Arc<Shared>) {
    let Some(jobs) = lock(&shared.works.waiting).take() else { return };
    let home = shared.instance.home.clone();
    let exe = home.join("cli").join(canvas_sys::host::exe_name("atelier"));
    let mut host = Host::new(&home, &exe, &shared.instance.name, Arc::new(Desks(shared.clone())));
    let _ = shared.works.busy.set(host.busy.clone());
    let (mut next, mut looked) = (Instant::now(), Instant::now());
    let mut back = canvas_sys::memory::GiveBack::default();
    let mut took = Vec::new();
    let mut working = false;
    loop {
        let active = publish(&shared, &host);
        // The old page, reports and batch edits are free only after publication.
        // Reclaim them when the last worker finishes, even if a trim while
        // busy just established a high baseline. Quiet ticks do no extra work.
        let settled = working && !active;
        working = active;
        if settled || looked.elapsed() >= canvas_common::clock::wait(Duration::from_secs(60)) {
            looked = Instant::now();
            if let Some(time) = back.after_work(settled, 8 << 20) {
                canvas_common::clock::note("trim", || {
                    took.push(time.as_micros().to_string());
                    took.join(" ")
                });
            }
        }
        // Without a factory the thread sleeps.
        let job = if host.any() { jobs.recv_deadline(next) } else { jobs.recv().map_err(|_| RecvTimeoutError::Disconnected) };
        let done = catch_unwind(AssertUnwindSafe(|| match job {
            Ok(Job::End(ended)) => Some(ended),
            Ok(job) => {
                handle(&shared, &mut host, job);
                None
            }
            Err(_) => {
                host.tick();
                next = Instant::now() + canvas_common::clock::wait(TICK);
                canvas_common::clock::note("heap", || canvas_sys::memory::heap().map_or_else(String::new, |(held, kept)| format!("{held} {kept}\n")));
                None
            }
        }));
        match done {
            Ok(None) => {}
            Ok(Some(ended)) => {
                // Gives the locks back; the workers go on.
                drop(host);
                let _ = ended.send(());
                return;
            }
            Err(_) => log(&shared.instance, "factories: an error in Atelier ended one job"),
        }
    }
}

/// What the page reads, after each tick and each job.
fn publish(shared: &Shared, host: &Host) -> bool {
    let new = Arc::new(host.all());
    let old = std::mem::replace(&mut *lock(&shared.works.now), new.clone());
    if !new.same(&old) {
        shared.works.version.fetch_add(1, Ordering::Relaxed);
        works_page::wake(shared);
    }
    new.list.iter().filter_map(|view| view.keeper.as_ref()).any(|state| state.runs.values().any(|run| run.active()))
}

/// A list on the page is a presentation group. The CLI always answers one revision.
fn command_needs(page: &FactoryPage) -> Vec<canvas_model::works::Ask> {
    use canvas_model::works::{Ask, AskKind, NeedKind, NewAsk};
    page.needs.iter().flat_map(|n| if n.lines.is_empty() { std::slice::from_ref(n) } else { &n.lines }).map(|n| {
        let (kind, choices) = match n.kind {
            NeedKind::Proposal => (AskKind::Decide, vec!["Accept".into(), "Decline".into()]),
            NeedKind::Review => (AskKind::Decide, vec!["Good".into(), "Not right".into()]),
            NeedKind::Approve => (AskKind::Approve, n.choices.clone()),
            NeedKind::Do => (AskKind::Do, n.choices.clone()),
            _ => (AskKind::Decide, n.choices.clone()),
        };
        Ask { id: n.id.clone(), rev: n.rev, by: n.by.clone(), new: NewAsk { kind, choices, title: n.title.clone(), reason: n.reason.clone(), no_answer: n.no_answer.clone(),
            stakes: n.stakes.clone(), todo: n.todo.clone(), goal: n.goal.clone(), about: n.kind.word().into(), ..Default::default() }, ..Default::default() }
    }).collect()
}

fn command_page(shared: &Shared, host: &Host, data: &serde_json::Value, canvas: &str, group: &str) -> Result<FactoryPage, String> {
    let key = host.named(data, canvas, group)?;
    let snapshot = factories(shared);
    let view = snapshot.list.iter().find(|v| v.reg.key == key).ok_or("the factory is not available")?;
    let canvas = &view.reg.canvas;
    let book = todos::read_book(shared, canvas)?;
    let now = now_ms();
    let mut input = super::works_input::page_inputs(shared, canvas, Some(&book), now).0.into_iter().find(|p| p.key == key).ok_or("the factory is not available")?;
    works_page::source_needs(std::slice::from_mut(&mut input), super::sources::questions(shared, canvas).as_deref());
    if input.needs_unknown { return Err("The factory questions cannot all be read.".into()); }
    input.lists.clear();
    Ok(works_page::project_all_needs(&input, now))
}

fn board_answer(shared: &Shared, page: &FactoryPage, data: &serde_json::Value, by: &Actor, canvas: &str) -> Result<String, String> {
    use canvas_model::works::{NeedKind, VerdictKind};
    let id = data["id"].as_str().ok_or("missing id")?;
    let need = page.need(id).ok_or("the need closed")?;
    let rev = data["rev"].as_u64().ok_or("missing revision")?;
    if !by.is_agent() || need.rev != rev || !factories(shared).list.iter().any(|v| v.reg.key == page.id && v.reg.canvas == canvas) { return Err("This decision needs a session on the same canvas and a current revision.".into()); }
    let op = match (need.kind, data["choice"].as_u64()) {
        (NeedKind::Proposal, Some(0)) => TodoOp::Accept { id: id.into(), status: None },
        (NeedKind::Proposal, Some(1)) => TodoOp::Decline { id: id.into(), reason: None },
        (NeedKind::Review, Some(i @ 0..=1)) => TodoOp::Verdict { id: id.into(), verdict: if i == 0 { VerdictKind::Good } else { VerdictKind::NotRight }, rev: Some(rev), comment: (i == 1).then(|| "Needs another look.".into()) },
        _ => return Err("This is not a board decision.".into()),
    };
    let actor = by.for_owner();
    let applied = todos::with_book(shared, canvas, |book| {
        if !book.todo(id).is_some_and(|t| t.rev == rev && book.group_board_ids(&page.group).contains(&t.board)) { return Err("The todo changed. Read it again.".into()); }
        let ctx = Ctx { via: canvas_model::todos::Via::Command { as_me: false }, ..Ctx::at(now_ms()) };
        book.apply(op, &actor, &ctx)
    })?;
    lock(&shared.works.books).remove(canvas);
    let book = todos::read_book(shared, canvas)?;
    let routing = lock(&shared.routing).clone();
    for event in applied.events {
        let _ = shared.bus_tx.send(Event { canvas: canvas.into(), ..todos::bus_event(&book, &routing, &actor, &event, 0) });
    }
    Ok(applied.message)
}

fn handle(shared: &Shared, host: &mut Host, job: Job) {
    match job {
        Job::Op { client, request, op, canvas, looking_at } => {
            // Any program of this user can open this connection; an agent is no person.
            let who = super::who::of(shared, &client);
            let (via, by) = who.sender();
            let reply = match &*op {
                Op::Example { group, id } => crate::works::host::allowed(&op, &via).and_then(|()| example(shared, &canvas, group, id)).into(),
                op => host.op_with_context(&request, op, &via, &by, &canvas, &looking_at),
            };
            if let (Op::Connect { group, .. }, true) = (&*op, reply.ok) {
                board(shared, &canvas, group);
            }
            log_action(shared, &format!("factories: {} from {:?} through {}: {}", word_of(&op), client.name, who.words(), if reply.ok { "done" } else { "refused" }));
            answer(&client, request, reply);
            // A round or a tile is on the page and not in the view of the engine.
            works_page::wake(shared);
        }
        Job::Request { event, name, canvas, group } => {
            let (via, by) = sender(&event.source, &name);
            let data = &event.data;
            let verb = if event.kind == ASK_REQUEST { data["op"].as_str().unwrap_or_default() } else { event.kind.trim_start_matches(REQUESTS) };
            let read = event.kind.starts_with(REQUESTS) && matches!(verb, "asks" | "outputs" | "overview" | "priorities" | "now");
            let reply = if read {
                ledger::read(shared, host, verb, data, &canvas, &group).unwrap_or_else(|message| Reply { ok:false, message, data:None })
            } else if event.kind == "works.request" && data["text"] == "@owner" {
                let views = factories(shared);
                let turn = crate::works::chat::delegated(&views.list, &canvas, &event.source).and_then(|(reg, turn)| {
                    let message = views.list.iter().find(|v| v.reg.key == reg.key)?.facts.as_ref()?.asks.chat.last()?;
                    Some((&reg.key, turn, &message.text))
                });
                if let Some((key, turn, text)) = turn {
                    let mut request = data.clone();
                    request["request"] = lead_request(&mut request, key, turn, text).into();
                    host.request(verb, &request, &via, &by, &canvas, &group)
                } else { Reply { ok: false, message: "Only an active factory lead can file the owner's words.".into(), data: None } }
            } else if event.kind == ASK_REQUEST && data["connected"] == true && verb == "list" {
                match command_page(shared, host, data, &canvas, &group) {
                    Ok(page) => Reply { ok: true, message: page.id.clone(), data: Some(json!(command_needs(&page))) },
                    Err(why) => Err(why).into(),
                }
            } else if event.kind == ASK_REQUEST && verb == "answer" && data["board_need"] == true {
                command_page(shared, host, data, &canvas, &group).and_then(|page| board_answer(shared, &page, data, &by, &canvas)).into()
            } else if event.kind == ASK_REQUEST && verb == "answer" && data["id"].as_str().is_some_and(|id| id.starts_with("source:")) {
                let answer = || {
                    if !by.is_agent() || !data["note"].as_str().unwrap_or_default().is_empty() { return Err("a source answer needs a session and takes no note".to_owned()); }
                    let rev = data["rev"].as_u64().ok_or("missing revision")?;
                    let choice = data["choice"].as_u64().and_then(|n| u8::try_from(n).ok()).ok_or("missing choice")?;
                    super::sources::answer_on_page(shared, &canvas, data["id"].as_str().unwrap_or_default(), rev, choice, &by)
                };
                answer().into()
            } else if event.kind == ASK_REQUEST { host.ask(data, &by, &canvas, &group) } else { host.request(verb, data, &via, &by, &canvas, &group) };
            if reply.ok && event.kind == "works.connect" {
                board(shared, &canvas, data["group"].as_str().unwrap_or_default());
            }
            let reading_feedback = verb == "feedback" && data.get("post").is_none();
            if !read && by.is_agent() && !reading_feedback && !matches!(verb, "list" | "show" | "metrics" | "status") {
                let action = if verb == "answer" { format!("Answer {}", data["id"].as_str().unwrap_or_default()) }
                    else if verb == "feedback" && reply.ok { format!("Feedback · {} · {}",data["post"]["do"].as_str().unwrap_or_default(),reply.message) }
                    else if verb == "decide" {
                        let mut op = data["decision"].clone();
                        if op.is_object() { op["factory"] = "".into(); }
                        serde_json::from_value::<Op>(op).map(|op| word_of(&op)).unwrap_or_else(|_| "Factory decision".into())
                    }
                    else if verb == "request" && reply.ok { reply.message.clone() }
                    else { format!("Factory {verb}") };
                chat_receipt(shared, &canvas, &event.source, &action, reply.ok);
                log_action(shared, &format!("{} {verb}: {} ({})", event.kind, if reply.ok { by.for_owner().label() } else { format!("refused for {}", by.label()) }, event.source));
                works_page::wake(shared);
            }
            let answer = Answer { ok: reply.ok, message: reply.message, state: String::new(), data: reply.data };
            write_answer(&shared.instance.home, event.data["request"].as_str().unwrap_or_default(), &answer);
        }
        Job::Event { canvas, group, kind } => host.event(&canvas, &group, &kind),
        Job::Receipt { factory, turn, text } => host.receipt(&factory, &turn, text),
        Job::Watch(why) => host.watch = why,
        Job::End(_) => {}
    }
}

pub(super) fn chat_receipt(shared: &Shared, canvas: &str, source: &str, action: &str, ok: bool) {
    if source.is_empty() { return; }
    let views = factories(shared);
    let terminal = terminal_owner(shared, &views, canvas, source);
    if let Some((reg, turn)) = terminal.map(|reg| (reg, "")).or_else(|| crate::works::chat::delegated(&views.list, canvas, source)) {
        let result = if ok { "done by the factory lead for the owner" } else { "refused for the factory lead" };
        let text = format!("{}: {result}", canvas_model::reports::clean_line(action, 120));
        log_action(shared, &format!("{source}: {text}"));
        if turn.is_empty() {
            let act = canvas_model::works::ThreadAct { session: source.into(), at_ms: now_ms(), action: canvas_model::reports::clean_line(action, 160), ok };
            if let Err(e) = crate::works::chat::record(&shared.instance.home, reg, &act) { log(&shared.instance, &format!("Factory activity: {e}")); }
            works_page::wake(shared);
            return;
        }
        let _ = shared.works.jobs.send(Job::Receipt { factory: reg.key.clone(), turn: turn.to_owned(), text });
    }
}

/// Who gave a command. Without a session nobody can say it: a worker can
/// delete the variable that names its session. So it is never a person.
fn sender(source: &str, name: &str) -> (Via, Actor) {
    if source.is_empty() { (Via::Terminal, Actor::bot("a command")) } else { (Via::Agent(source.to_owned()), Actor::agent(source, name)) }
}

/// Copies an example into the folder of a group.
fn example(shared: &Shared, canvas: &str, group: &str, id: &str) -> Result<String, String> {
    let (folder, _) = folder_of(shared, canvas, group).ok_or("the group has no folder: give it one on the canvas first")?;
    crate::works_examples::copy(&folder, id)
}

/// A factory keeps its requests and steps on the todo board of its group: a
/// group without one gets one when it is connected.
fn board(shared: &Shared, canvas: &str, group: &str) {
    let name = works_page::routing_for(shared, canvas).and_then(|routing| Some(routing.group(group)?.name.clone())).unwrap_or_default();
    let made = todos::with_book(shared, canvas, |book| {
        if book.default_board(Some(group)).is_some() {
            return Ok(());
        }
        let add = TodoOp::AddBoard { name: name.clone(), prefix: None, parent: None, groups: vec![group.to_owned()], x: None, y: None };
        book.apply(add, &Actor::human(), &Ctx::at(now_ms())).map(drop)
    });
    if let Err(why) = made {
        log(&shared.instance, &format!("factories: the group {group:?} gets no todo board: {why}"));
    }
}

pub(super) fn log_action(shared: &Shared, line: &str) {
    match secrets::redactor(&shared.instance.home) {
        Ok(clean) => log(&shared.instance, &clean.text(line)),
        Err(_) => log(&shared.instance, "factory action: details withheld because the secret store is unavailable"),
    }
}

/// An operation for the log: its kind, its factory and what it is about.
fn word_of(op: &Op) -> String {
    let value = serde_json::to_value(op).unwrap_or_default();
    let text = |field: &str| value[field].as_str().unwrap_or_default().to_owned();
    let act = value["act"].as_str().or_else(|| value["act"]["do"].as_str()).unwrap_or_default().to_owned();
    let resources = value["act"]["resources"].as_array().map(|ids| ids.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(", ")).unwrap_or_default();
    [text("op"), text("factory"), text("need"), text("id"), text("todo"), act, resources, value["act"]["resource"].as_str().unwrap_or_default().into()].into_iter().filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ")
}

fn answer(client: &Client, request: String, reply: Reply) {
    let msg = Msg::Answer { request, ok: reply.ok, message: reply.message };
    client.send(ServiceMsg::Works { json: serde_json::to_string(&msg).unwrap_or_default() });
}

/// The thread `works-watch`: installs the entry that starts Atelier again
/// while a factory is connected. It asks the scheduler, which can be slow.
pub(super) fn watch_entry(shared: Arc<Shared>) {
    let (mut told, mut before) = (String::new(), false);
    loop {
        // Nobody ever connected a factory: no question to the scheduler.
        let there = crate::works::is_there(&root(&shared.instance.home).join("factories.json"));
        if there || before {
            let scheduler = watch::system();
            let why = match watch::sync(&shared.instance, scheduler) {
                Ok(()) => watch::health(&shared.instance, scheduler, now_ms()).note,
                Err(e) => format!("The watch entry: {e:#}"),
            };
            if why != told {
                if !why.is_empty() {
                    log(&shared.instance, &why);
                }
                told.clone_from(&why);
                let _ = shared.works.jobs.send(Job::Watch(why));
            }
        }
        before = there;
        let _ = shared.works.watch.1.recv_timeout(WATCH_EVERY);
    }
}

/// All factories as they were after the last tick or operation. It never waits
/// for a factory.
pub(super) fn version(shared: &Shared) -> u64 { shared.works.version.load(Ordering::Relaxed) }

pub(super) fn factories(shared: &Shared) -> Arc<Factories> {
    lock(&shared.works.now).clone()
}

pub(super) fn terminal_owner<'a>(shared: &Shared, views: &'a Factories, canvas: &str, id: &str) -> Option<&'a Registration> {
    if id.is_empty() || !super::prs::running(shared, id) { return None; }
    let key = lock(&shared.works.threads).get(id).cloned();
    views.list.iter().find(|v| v.reg.canvas == canvas && crate::works::chat::terminal(v).is_some_and(|lead| lead.session == id || key.as_ref() == Some(&v.reg.key))).map(|v| &v.reg)
}

fn refresh_lead(shared: &Shared, view: &crate::works::host::View) -> anyhow::Result<()> {
    let now = now_ms();
    let snapshot = todos::read_book(shared, &view.reg.canvas).ok().and_then(|book| {
        works_page::for_brief(shared, &view.reg.canvas, &view.reg.key, &book.shared(), now)
    }).map(|p| lead_snapshot(&p, now)).unwrap_or_else(|| "The live board is unavailable. Check factory status.".into());
    crate::works::chat::refresh(&shared.instance.home, view, &snapshot)
}

pub(super) fn prepare_lead(shared: &Shared, id: &str, cwd: &str, launch: &mut crate::protocol::AgentLaunch) -> anyhow::Result<()> {
    let key = launch.env.iter().find(|(k, _)| k == "ATELIER_FACTORY_THREAD").map(|(_, v)| v.clone());
    lock(&shared.works.threads).remove(id);
    for view in &factories(shared).list {
        let Some(lead) = crate::works::chat::terminal(view).filter(|l| l.session == id || key.as_ref() == Some(&view.reg.key)) else { continue };
        anyhow::ensure!(lead.program == launch.agent && canvas_model::doc::same_dir(cwd, &view.reg.folder), "Lead agent or folder changed. Refresh Factory and retry.");
        anyhow::ensure!(!view.keeper.as_ref().is_some_and(|s| s.emergency), "Emergency stop is active.");
        refresh_lead(shared, view)?;
        launch.env.extend(canvas_common::env::both(canvas_model::works::ENV_WORKS, &view.reg.key));
        let intro = crate::works::chat::INTRO;
        if let Some(words) = launch.prompt.take() {
            launch.prompt = Some(format!("{intro}\n\nOwner message: {words}"));
        } else if !launch.resume { launch.prompt = Some(intro.into()); }
        lock(&shared.works.threads).insert(id.into(), view.reg.key.clone());
        return Ok(());
    }
    anyhow::ensure!(key.is_none(), "Factory agent unavailable. Refresh Factory and retry.");
    Ok(())
}

pub(super) fn refresh_terminals(shared: &Shared) {
    let threads = lock(&shared.works.threads).clone();
    for view in &factories(shared).list {
        if let Some(lead) = crate::works::chat::terminal(view) && (super::prs::running(shared, &lead.session) || threads.iter().any(|(id, key)| key == &view.reg.key && super::prs::running(shared, id)))
            && let Err(e) = refresh_lead(shared, view) {
            log(&shared.instance, &format!("Factory lead {} context refresh: {e:#}", view.reg.key));
        }
    }
}

/// Only the service has the complete roster. The broadcast page is intentionally short.
pub(super) fn run_view(shared: &Shared, factory: &str, run: Option<&str>, offset: u32) -> canvas_model::rpc::Response {
    use canvas_model::rpc::Response;
    use crate::works::input;
    let all = factories(shared);
    let Some(view) = all.list.iter().find(|v| v.reg.key == factory) else {
        return Response::Error("This factory is not connected. Check Factory status.".into());
    };
    if let Some(id) = run {
        return match input::transcript(&shared.instance.home, view, id) {
            Ok(text) => Response::Text(text),
            Err(why) => Response::Error(why),
        };
    }
    let runs = input::live_runs(view);
    let total = runs.len() as u32;
    let runs = runs.into_iter().skip(offset as usize).take(50).collect();
    Response::FactoryRuns { runs, total }
}

/// The todos of this canvas that a question to the person is open about: of
/// its factories, and of its groups without one.
pub(super) fn asked(shared: &Shared, routing: &Routing) -> BTreeSet<String> {
    let all = factories(shared);
    let of_factories = all.list.iter().filter(|view| view.reg.canvas == routing.canvas).filter_map(|view| view.asks.clone().ok());
    let plain = routing.groups.iter().map(|group| canvas_model::works::key(&routing.canvas, &group.id)).filter(|key| !all.list.iter().any(|view| view.reg.key == *key));
    let plain = plain.filter_map(|key| crate::works::person::asks(&shared.instance.home, &key).ok());
    let open = of_factories.chain(plain).flatten().filter(|ask| ask.answer.is_none() && !ask.withdrawn);
    open.map(|ask| ask.new.todo).filter(|todo| !todo.is_empty()).collect()
}

/// A person's operation, from a window. That window gets the answer
/// ([`Msg::Answer`]), one for each `request`.
pub(super) fn person_op(shared: &Shared, client: &Arc<Client>, request: String, op: Op, looking_at: String) {
    // The canvas that this window shows, not the one opened last.
    let canvas = works_page::routing_of(shared, client.id).canvas;
    if shared.works.jobs.send(Job::Op { client: client.clone(), request: request.clone(), op: Box::new(op), canvas, looking_at }).is_err() {
        answer(client, request, Reply { ok: false, message: "the service ends now: try again".into(), data: None });
    }
}

pub(super) fn is_request(event: &Event) -> bool {
    event.kind == ASK_REQUEST || event.kind.strip_prefix(REQUESTS).is_some_and(|verb| canvas_model::rights::command("works", verb) != canvas_model::rights::Right::Refused)
}

#[test]
fn a_lead_request_uses_the_saved_words_and_one_key_per_turn() {
    let mut data = json!({"text":"@owner", "request":"cli-1"});
    let first = lead_request(&mut data, "paint", "chat:1", "Keep the margins.\nUse blue.");
    assert_eq!(data["text"], "Keep the margins.\nUse blue.");
    assert_eq!(data["factory"], "paint");
    assert_eq!(first, lead_request(&mut json!({"text":"@owner", "request":"cli-2"}), "paint", "chat:1", "Keep the margins.\nUse blue."));
}

/// The CLI reply still goes to its unique mailbox. Only the ledger key is stable.
fn lead_request(data: &mut serde_json::Value, factory: &str, turn: &str, words: &str) -> String {
    data["factory"] = factory.into();
    data["text"] = words.strip_prefix("/act ").unwrap_or(words).into();
    format!("lead:{factory}:{turn}")
}

/// A command's or a session's request, from the bus inbox.
pub(super) fn request(shared: &Shared, routing: &Routing, event: &Event) {
    let passive = routing.passive_by_session(&event.source);
    let snapshot = factories(shared);
    let delegated = crate::works::chat::delegated(&snapshot.list, &routing.canvas, &event.source);
    let lead = terminal_owner(shared, &snapshot, &routing.canvas, &event.source);
    if matches!(event.kind.as_str(), "works.view-set" | "works.view-undo") && lead.is_none() && delegated.is_none() {
        let refused = Answer { ok:false, message:"Change views from a Factory agent thread.".into(), state:"refused".into(), data:None };
        write_answer(&shared.instance.home, event.data["request"].as_str().unwrap_or_default(), &refused);
        return;
    }
    let decision = if event.kind == ASK_REQUEST { event.data["op"] == "answer" } else {
        use canvas_model::rights::{Right, command};
        matches!(command("works", event.kind.trim_start_matches(REQUESTS)), Right::Person | Right::ChatControl | Right::Export | Right::Proposal)
    };
    if decision && !event.source.is_empty() && passive.is_none() && !routing.names.contains_key(&event.source)
        && delegated.is_none() && lead.is_none()
        && !snapshot.list.iter().any(|view| view.reg.canvas == routing.canvas && view.keeper.as_ref().is_some_and(|state| state.runs.get(&event.source).is_some_and(|run| run.active())))
    {
        let refused = Answer { ok: false, message: "the session is not on this canvas".into(), state: "refused".into(), data: None };
        write_answer(&shared.instance.home, event.data["request"].as_str().unwrap_or_default(), &refused);
        return;
    }
    let mut name = passive.map(|p| p.name.clone()).or_else(|| routing.names.get(&event.source).cloned()).unwrap_or_default();
    let mut group = group_of(routing, event);
    if let Some(reg) = lead.or_else(|| delegated.map(|(reg, _)| reg)) {
        name = "the factory lead".into();
        group.clone_from(&reg.group);
    }
    let mut command = event.clone();
    if matches!(event.kind.as_str(), "works.inspect" | "works.connect") {
        match command_group(routing, event.data["group"].as_str().unwrap_or_default()) {
            Ok(id) => command.data["group"] = id.into(),
            Err(message) => {
                let refused = Answer { ok: false, message, state: "refused".into(), data: None };
                write_answer(&shared.instance.home, event.data["request"].as_str().unwrap_or_default(), &refused);
                return;
            }
        }
    }
    let _ = shared.works.jobs.send(Job::Request { event: Box::new(command), name, canvas: routing.canvas.clone(), group });
}

/// Resolve once: the engine and the new board must use the same stable id.
fn command_group(routing: &Routing, text: &str) -> Result<String, String> {
    let text = text.trim();
    let group = if let Some(group) = routing.group(text) {
        group
    } else {
        let name = text.to_lowercase();
        let mut groups = routing.groups.iter().filter(|g| !name.is_empty() && g.name.to_lowercase() == name);
        let first = groups.next().ok_or_else(|| format!("no group {text:?} on this canvas: check the name or use its id"))?;
        if let Some(next) = groups.next() {
            return Err(format!("more than one group named {text:?}: use a group id such as {} or {}", first.id, next.id));
        }
        first
    };
    if group.folder.as_deref().is_none_or(|s| s.trim().is_empty()) {
        return Err(format!("group {:?} has no folder: set one from the group's menu", group.name));
    }
    Ok(group.id.clone())
}

fn group_of(routing: &Routing, event: &Event) -> String {
    let own = || routing.members.get(&event.source).cloned().or_else(|| routing.passive_by_session(&event.source).map(|p| p.group.clone()));
    Some(event.group.clone()).filter(|group| !group.is_empty()).or_else(own).unwrap_or_default()
}

/// An event on the bus: a loop of its group can wait for it.
pub(super) fn heard(shared: &Shared, routing: &Routing, event: &Event) {
    let group = group_of(routing, event);
    // The factory does not start itself.
    if group.is_empty() || event.kind.starts_with(REQUESTS) || !has_work(shared) {
        return;
    }
    let canvas = if event.canvas.is_empty() { routing.canvas.clone() } else { event.canvas.clone() };
    let _ = shared.works.jobs.send(Job::Event { canvas, group, kind: event.kind.clone() });
}

/// A connected factory that is not stopped keeps the service.
pub(super) fn has_work(shared: &Shared) -> bool {
    shared.works.busy.get().is_some_and(|busy| busy.load(Ordering::Relaxed))
}

/// Ends the thread after its tick: the state is on the disk, the workers live on.
pub(super) fn shutdown(shared: &Shared) {
    let (ended, wait) = bounded(1);
    if shared.works.busy.get().is_some() && shared.works.jobs.send(Job::End(ended)).is_ok() && wait.recv_timeout(END_WAIT) == Err(RecvTimeoutError::Timeout) {
        log(&shared.instance, "factories: the last tick did not end in time; the state on the disk is the one before it");
    }
}

/// The service, for the host.
struct Desks(Arc<Shared>);

/// The folder and the name of a group of a canvas that a window shows.
fn folder_of(shared: &Shared, canvas: &str, group: &str) -> Option<(PathBuf, String)> {
    let routing = works_page::routing_for(shared, canvas)?;
    let found = routing.group(group)?;
    Some((PathBuf::from(found.folder.clone()?), found.name.clone()))
}

impl Service for Desks {
    fn outside(&self, reg: &Registration) -> Arc<dyn Outside> {
        Arc::new(Desk { shared: self.0.clone(), canvas: reg.canvas.clone(), group: reg.group.clone(), untold: Mutex::default() })
    }

    fn group(&self, canvas: &str, group: &str) -> Option<(PathBuf, String)> {
        folder_of(&self.0, canvas, group)
    }

    fn registration(&self, canvas: &str, key: &str) -> Option<Registration> {
        let routing = works_page::routing_for(&self.0, canvas)?;
        let group = routing.groups.iter().find(|group| canvas_model::works::key(canvas, &group.id) == key)?;
        Some(Registration { key: key.to_owned(), folder: group.folder.clone().unwrap_or_default(), canvas: canvas.to_owned(), group: group.id.clone(), name: group.name.clone(), connected_ms: 0 })
    }

    fn connected(&self) {
        let _ = self.0.works.watch.0.try_send(());
    }

    fn log(&self, line: &str) {
        log(&self.0.instance, line);
    }
}

/// The time and the size of a file.
type Stamp = (SystemTime, u64);

/// The todos of one factory. Its canvas does not have to be the open one.
struct Desk {
    shared: Arc<Shared>,
    canvas: String,
    group: String,
    /// What is told once the book is on the disk.
    untold: Mutex<Untold>,
}

#[derive(Default)]
struct Untold {
    events: Vec<Event>,
    lines: Vec<serde_json::Value>,
}

impl Outside for Desk {
    fn book(&self) -> Result<Arc<TodoBook>, String> {
        let path = crate::todos_cli::book_path(&self.shared.instance.home, &self.canvas);
        // A book that is gone is not a book without todos.
        let stamp = std::fs::metadata(&path).and_then(|meta| Ok((meta.modified()?, meta.len()))).map_err(|e| format!("the todo book of the canvas cannot be read: {e}"))?;
        let mut read = lock(&self.shared.works.books);
        if let Some((at, of, book)) = read.get(&self.canvas)
            && *of == stamp
            && at.elapsed() < BOOK_OLD
        {
            return Ok(book.clone());
        }
        let book = todos::read_book(&self.shared, &self.canvas)?.shared();
        read.insert(self.canvas.clone(), (Instant::now(), stamp, book.clone()));
        Ok(book)
    }

    fn book_file(&self) -> Option<std::path::PathBuf> {
        Some(crate::todos_cli::book_path(&self.shared.instance.home, &self.canvas))
    }

    fn change(&self, change: &mut Change) -> Result<(), BookError> {
        self.change_as(change, &Said::default())
    }

    fn change_as(&self, change: &mut Change, said: &Said) -> Result<(), BookError> {
        let routing = lock(&self.shared.routing).clone();
        let mut refused = false;
        // One at a time: what is untold belongs to the book that is written.
        let mut untold = lock(&self.untold);
        let line = |message: &str, ok: bool| said.ops.iter().map(|op| json!({ "ms": now_ms(), "actor": said.by, "via": { "factory": self.group }, "key": said.key, "op": op, "ok": ok, "message": message })).collect::<Vec<_>>();
        let done = todos::with_book_on_disk(&self.shared, &self.canvas, |book| {
            let known = !said.key.is_empty() && crate::works::book::knows(book, &self.group, &said.key);
            let made: Vec<TodoEvent> = change(book).inspect_err(|_| refused = true)?;
            let events: Vec<Event> = made.iter().map(|event| Event { canvas: self.canvas.clone(), ..todos::bus_event(book, &routing, &Actor::bot(KEEPER), event, 0) }).collect();
            // A step that a loop found again is not in the book a second time: the log says so.
            let again: Vec<bool> = said.ops.iter().enumerate().map(|(n, op)| matches!(op["op"].as_str(), Some("propose" | "add")) && op["from"].is_string() && !crate::works::book::made(book, &format!("{}#{}", said.key, n + 1))).collect();
            Ok((known, events, again))
        });
        lock(&self.shared.works.books).remove(&self.canvas);
        let ((known, events, again), open) = match done {
            Ok(done) => done,
            Err(why) if refused => {
                todos::log_lines_of(&self.shared, &self.canvas, line(&why, false));
                return Err(BookError::Refused(why));
            }
            Err(why) => return Err(BookError::Now(why)),
        };
        untold.events.extend(events);
        if !known {
            untold.lines.extend(line("", true).into_iter().zip(again).map(|(mut line, again)| {
                if again {
                    line["message"] = "not made: the book has it already, or a person said no to it".into();
                }
                line
            }));
        }
        if let Some(why) = open {
            return Err(BookError::Now(format!("the change waits for the disk and is written with the next try: {why}")));
        }
        let Untold { events, lines } = std::mem::take(&mut *untold);
        if !lines.is_empty() {
            todos::log_lines_of(&self.shared, &self.canvas, lines);
        }
        for event in events {
            let _ = self.shared.bus_tx.send(event);
        }
        Ok(())
    }

    fn pull_request(&self, pr: &canvas_model::prs::PrRef) -> Result<String, String> {
        super::prs::fields(pr, crate::works::passed::FIELDS)
    }

    fn event(&self, kind: &str, data: serde_json::Value) {
        let _ = self.shared.bus_tx.send(Event { kind: kind.to_owned(), group: self.group.clone(), source_name: KEEPER.to_owned(), canvas: self.canvas.clone(), data, ..Event::default() });
    }

    fn brief(&self, day: &str, words: u32) -> Result<bool, String> {
        let now = now_ms();
        let Some(page) = self.page(now) else { return Ok(false) };
        let key = canvas_model::works::key(&self.canvas, &self.group);
        let report = brief(&key, &page.name, day, calm::brief_markdown(&page, now, words), now, &secrets::redactor(&self.shared.instance.home)?)?;
        // Not through the spool: every program can write there.
        let done = lock(&self.shared.reports).publish_own(&report, &key, now).map_err(|e| format!("{e:#}"))?;
        super::inbox::tell(&self.shared, &done);
        Ok(true)
    }

    fn report(&self, id: &str, title: &str, text: &str, now_ms: u64) -> Result<(), String> {
        let key = canvas_model::works::key(&self.canvas, &self.group);
        let report = answer_report(&key, id, title, text, now_ms, &secrets::redactor(&self.shared.instance.home)?)?;
        // As the brief: not through the spool.
        let done = lock(&self.shared.reports).publish_own(&report, &key, now_ms).map_err(|e| format!("{e:#}"))?;
        super::inbox::tell(&self.shared, &done);
        Ok(())
    }

    fn brief_words(&self, words: u32) -> Option<String> {
        let now = now_ms();
        self.page(now).map(|page| calm::brief_markdown(&page, now, words))
    }

    fn lead_terminal(&self, id: &str) -> bool { super::prs::running(&self.shared, id) }

    fn chat_context(&self) -> Option<String> {
        let now = now_ms();
        let page = self.page(now)?;
        Some(lead_snapshot(&page, now))
    }
}

fn lead_snapshot(page: &FactoryPage, now: u64) -> String {
    let brief = calm::brief_markdown(page, now, 130);
    let short = |s: &str| canvas_model::reports::clean_line(s, 140);
    serde_json::json!({"state":page.state,"summary":short(&page.summary),"emergency":page.emergency,
        "brief":brief,"health":page.health.links,"resources":page.resources,"needs_total":page.needs_total,"queue_total":page.queue_total,
        "queue":page.queue.iter().take(20).collect::<Vec<_>>(),"runs_total":page.runs_total,
        "runs":page.runs.iter().take(12).map(|r| (&r.id,&r.agent,&r.stage,&r.todo,short(&r.title))).collect::<Vec<_>>(),
        "failed":page.failed.iter().take(5).map(|r| (&r.id,short(&r.error))).collect::<Vec<_>>(),
        "loops":page.loops.iter().take(20).map(|l| (&l.id,&l.state,short(&l.last))).collect::<Vec<_>>(),
        "needs":page.needs.iter().take(8).map(|n| (&n.id,n.rev,short(&n.title))).collect::<Vec<_>>(),
        "goals":page.goals.iter().take(8).map(|g| (&g.id,short(&g.title))).collect::<Vec<_>>(),
        "requests":page.requests.iter().take(10).map(|r| (&r.id,&r.state,short(&r.words))).collect::<Vec<_>>()}).to_string()
}

impl Desk {
    /// The factory page of this group for its brief (`None`: not everything
    /// can be read now).
    fn page(&self, now: u64) -> Option<FactoryPage> {
        let key = canvas_model::works::key(&self.canvas, &self.group);
        works_page::for_brief(&self.shared, &self.canvas, &key, &*self.book().ok()?, now)
    }
}

/// The answer to a question of the person, as a report. `id`: the question and
/// its time, so a second try is the same report.
fn answer_report(key: &str, id: &str, title: &str, text: &str, now: u64, clean: &secrets::Redactor) -> Result<Submission, String> {
    let at: u64 = id.rsplit(':').next().and_then(|at| at.parse().ok()).ok_or("the question has no time")?;
    let mark: String = Sha256::digest(format!("answer\0{key}\0{id}")).iter().take(4).map(|byte| format!("{byte:02x}")).collect();
    let report = Submission {
        version: SUBMISSION_VERSION,
        id: format!("{at:013}-{mark}"),
        title: canvas_model::reports::clean_title(&format!("Answer: {}", clean.text(title).chars().take(80).collect::<String>())),
        format: Format::Markdown,
        kind: "info".into(),
        body: clean.text(text),
        created_ms: now,
        source_name: KEEPER.into(),
        thread: format!("answer:{key}:{id}"),
        factory: key.into(),
        ..Submission::default()
    };
    report.validate().map_err(|e| format!("{e:#}"))?;
    Ok(report)
}

/// The brief of one day as a report. Its id is made from the day and the
/// factory, so a second try is the same report.
fn brief(key: &str, name: &str, day: &str, text: String, now: u64, clean: &secrets::Redactor) -> Result<Submission, String> {
    let at = canvas_common::paths::parse_rfc3339_ms(&format!("{day}T00:00:00Z")).ok_or_else(|| format!("{day:?} is no day"))?;
    let mark: String = Sha256::digest(format!("brief\0{key}")).iter().take(4).map(|byte| format!("{byte:02x}")).collect();
    let report = Submission {
        version: SUBMISSION_VERSION,
        id: format!("{at:013}-{mark}"),
        title: canvas_model::reports::clean_title(&format!("Brief of {}, {day}", clean.text(name))),
        format: Format::Markdown,
        kind: "info".into(),
        body: clean.text(&text),
        created_ms: now,
        source_name: KEEPER.into(),
        thread: canvas_model::reports_route::brief_thread(key),
        ..Submission::default()
    };
    report.validate().map_err(|e| format!("{e:#}"))?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factory_commands_list_individual_choices_including_board_work() {
        use canvas_model::works::{NeedKind, NeedView};
        let line = NeedView { id: "q1".into(), kind: NeedKind::Decide, rev: 4, choices: vec!["Red".into(), "Blue".into()], ..Default::default() };
        let list = NeedView { id: "list".into(), lines: vec![line], ..Default::default() };
        let proposal = NeedView { id: "PA-3".into(), todo: "PA-3".into(), kind: NeedKind::Proposal, rev: 7, ..Default::default() };
        let rows = command_needs(&FactoryPage { needs: vec![list, proposal], ..Default::default() });
        assert_eq!(rows.iter().map(|a| (a.id.as_str(), a.rev)).collect::<Vec<_>>(), [("q1", 4), ("PA-3", 7)]);
        assert_eq!(rows[1].new.choices, ["Accept", "Decline"]);
    }

    #[test]
    fn commands_resolve_a_group_before_connecting_its_board() {
        let mut routes = Routing::default();
        for (id, name) in [("a", "Team"), ("b", "A"), ("c", "Team")] {
            routes.groups.push(canvas_model::bus::RouteGroup { id: id.into(), name: name.into(), folder: Some(".".into()) });
        }
        assert_eq!(command_group(&routes, "a").unwrap(), "a");
        assert!(command_group(&routes, "team").unwrap_err().contains("id"));
        routes.groups.pop();
        assert_eq!(command_group(&routes, " team ").unwrap(), "a");
        assert!(command_group(&routes, "missing").unwrap_err().contains("group"));
        routes.groups[0].folder = None;
        assert!(command_group(&routes, "Team").unwrap_err().contains("folder"));
    }

    #[test]
    fn every_inbox_command_handler_names_a_right() {
        use canvas_model::rights::{Right, command};
        // Typed operations have exhaustive matches. These four dispatchers
        // instead match strings. Check their outer arms, not inner choices.
        let host = include_str!("../works/host.rs");
        for (route, source, start, end, indent) in [
            ("works", host, "let op = match verb {", "self.op(&text(\"request\"), &op", 12),
            ("ask", host, "let list = || world.map_or_else", "fn status(", 12),
            ("prs", include_str!("prs.rs"), "fn handle(", "fn short_interval(", 8),
            ("reviews", include_str!("reviews.rs"), "fn handle(", "fn completed_event(", 12),
        ] {
            let body = source.split_once(start).unwrap().1.split_once(end).unwrap().0;
            let mut count = 0;
            for line in body.lines() {
                let arm = line.trim_start();
                if line.len() - arm.len() != indent || !(arm.starts_with('"') || arm.starts_with("op @")) {
                    continue;
                }
                let Some((pattern, _)) = arm.split_once("=>") else { continue };
                for verb in pattern.split('"').skip(1).step_by(2) {
                    assert_ne!(command(route, verb), Right::Refused, "{route}.{verb} needs a right");
                    count += 1;
                }
            }
            assert!(count > 0, "no {route} arms checked");
        }
    }

    #[test]
    fn a_request_is_told_from_news() {
        let event = |kind: &str| Event { kind: kind.into(), ..Event::default() };
        assert!(["works.pause", "works.request", "works.metrics", "canvas.ask"].iter().all(|kind| is_request(&event(kind))));
        assert!(["works.answer", "works.loop", "pr.merged", "works."].iter().all(|kind| !is_request(&event(kind))));
    }

    #[test]
    fn a_command_without_a_session_is_no_person() {
        let (via, by) = sender("", "");
        assert_eq!((via, by.kind), (Via::Terminal, canvas_model::todos::ActorKind::Bot));
        assert_eq!(sender("s1", "One"), (Via::Agent("s1".into()), Actor::agent("s1", "One")));
        assert_eq!(word_of(&Op::Approve { factory: "paint-app-1".into(), fingerprint: "x".into() }), "approve paint-app-1");
    }

    #[test]
    fn the_operation_log_names_the_action_without_its_private_words() {
        let act = canvas_model::works::QueueAct::Hold { why: "private test value".into(), until_ms: None };
        let line = word_of(&Op::Queue { factory: "paint".into(), todo: "P-1".into(), act });
        assert!(line.contains("hold") && !line.contains("private test value"));
    }

    #[test]
    fn factory_reports_clean_titles_and_bodies_before_shortening_them() {
        let clean = crate::works::secrets::Redactor::new(&[("sample".into(), "private test value".into())]);
        let words = format!("{}private test value", "a".repeat(75));
        let text = format!("private test value ghp_{}", "1234".repeat(8));
        for report in [answer_report("paint", "q:7", &words, &text, 7, &clean).unwrap(), brief("paint", &words, "2027-01-15", text, 7, &clean).unwrap()] {
            assert!(!report.title.contains("priva"));
            assert_eq!(report.body, "[secret sample] [token]");
        }
    }

    #[test]
    fn a_brief_of_a_day_is_one_report() {
        let of = |key: &str, day: &str, now: u64| brief(key, "Paint app", day, "Nothing needs you.\n".into(), now, &secrets::Redactor::default()).unwrap();
        let first = of("paint-app-1", "2027-01-15", 5);
        assert_eq!((first.id.clone(), first.title.as_str()), (of("paint-app-1", "2027-01-15", 9).id, "Brief of Paint app, 2027-01-15"));
        assert_ne!(first.id, of("paint-app-1", "2027-01-16", 5).id);
        assert_ne!(first.id, of("todo-bot-1", "2027-01-15", 5).id);
        assert!(brief("paint-app-1", "Paint app", "soon", "x".into(), 5, &secrets::Redactor::default()).is_err());
    }

    #[test]
    fn an_event_belongs_to_the_group_of_its_session() {
        let mut routing = Routing::default();
        routing.members.insert("s1".into(), "g1".into());
        let event = |group: &str, source: &str| Event { group: group.into(), source: source.into(), ..Event::default() };
        assert_eq!([group_of(&routing, &event("g2", "s1")), group_of(&routing, &event("", "s1")), group_of(&routing, &event("", "s9"))], ["g2", "g1", ""]);
    }
}
