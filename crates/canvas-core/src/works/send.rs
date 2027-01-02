//! What goes out: each request once, with a mark on its line until the
//! service answered it. Nothing is kept for later: without a connection
//! nothing goes out, and after a new one nothing goes out by itself.

use std::time::{Duration, Instant};

use canvas_model::todos::{self, Level, Status, TodoBook, TodoOp};
use canvas_model::works::{FactoryPage, Op, calm};

use super::data::{self, Condition};
use super::forms;
use crate::app::App;

/// How long the service may take for an answer.
pub const WAIT: Duration = Duration::from_secs(10);
/// How long "sent ✓" stays when the page does not change.
const SHOWN: Duration = Duration::from_secs(5);
/// A page that moved under the person's hand: presses in this time do not count.
const MOVED: Duration = Duration::from_millis(700);

/// What a request asks for.
#[derive(Clone, Debug, PartialEq)]
pub enum What {
    Works(Op),
    /// A verdict, a proposal or a new goal; the todo book is its answer.
    Todo(TodoOp, Before),
}

/// What the book said when a todo change went out: only what is different
/// from it is an answer.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Before {
    /// When the todo got the verdict it had (0: none).
    verdict_ms: u64,
    /// The goals of the same name.
    same: Vec<String>,
}

/// The todo book as the service sent it, without changes it did not confirm.
fn served(app: &App) -> Option<&TodoBook> {
    app.tasks.served.as_ref().or(app.bus.todos.as_ref())
}

fn verdict_ms(book: &TodoBook, id: &str) -> u64 {
    book.todo(id).and_then(|t| t.verdict.as_ref()).map_or(0, |v| v.ms)
}

fn goals<'a>(book: &'a TodoBook, title: &'a str) -> impl Iterator<Item = &'a str> {
    let words = |t: &str| t.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
    let title = words(title);
    book.todos.iter().filter(move |t| t.level == Level::Goal && words(&t.title) == title).map(|t| t.id.as_str())
}

/// The book has this very change now, not just any other one.
fn confirmed(op: &TodoOp, before: &Before, book: &TodoBook) -> bool {
    match op {
        TodoOp::Verdict { id, verdict, comment, .. } => book.todo(id).and_then(|t| t.verdict.as_ref()).is_some_and(|v| {
            let line = |t: &str| t.split_whitespace().collect::<Vec<_>>().join(" ");
            let (mine, theirs) = (line(comment.as_deref().unwrap_or_default()), line(&v.comment));
            v.ms != before.verdict_ms && v.kind == *verdict && mine.is_empty() == theirs.is_empty() && mine.starts_with(theirs.trim_end_matches('…'))
        }),
        TodoOp::Accept { id, .. } => book.todo(id).is_some_and(|t| !matches!(t.status, Status::Proposed | Status::Canceled)),
        TodoOp::Decline { id, .. } => book.todo(id).is_none_or(|t| t.status == Status::Canceled),
        TodoOp::Add(new) => goals(book, &new.title).any(|id| !before.same.iter().any(|s| s == id)),
        _ => false,
    }
}

#[derive(Clone, Debug)]
pub struct Pending {
    /// The line it belongs to ([`subject`]).
    pub subject: String,
    /// The factory it is for.
    pub factory: String,
    pub what: What,
    pub at: Instant,
    /// The service took it, then.
    pub done: Option<Instant>,
}

/// What a request is about: a second one for the same thing waits.
pub(crate) fn subject(op: &Op) -> String {
    match op {
        Op::Answer { need, .. } | Op::AskBack { need, .. } | Op::Reopen { need, .. } => need.clone(),
        Op::AnswerLines { list, .. } => list.clone(),
        Op::Tell { .. } => super::tell::SUBJECT.into(),
        Op::Undo { handled, .. } => handled.clone(),
        Op::Standing { id, .. } => format!("standing:{id}"),
        Op::Loop { id, .. } => id.clone(),
        Op::PinTile { tile, .. } => format!("tile:{tile}"),
        Op::Queue { todo, .. } => super::queue::subject(todo),
        Op::QueueMany { todos, .. } => format!("{}{}:{}", super::queue::MANY, todos.first().map_or("", String::as_str), todos.len()),
        Op::Control { act, .. } => format!("control:{}", serde_json::to_string(act).unwrap_or_default()),
        // Two different notes may be on their way at one time.
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// The mark of a line of the factory shown whose request is on its way (empty: none).
pub fn busy(app: &App, subject: &str) -> String {
    busy_in(app, &data::current(app).map(|f| f.id.clone()).unwrap_or_default(), subject)
}

/// The same for any factory: each counts its own questions and loops, so the
/// subject alone does not tell which one is meant.
fn busy_in(app: &App, factory: &str, subject: &str) -> String {
    match app.works.pending.values().find(|p| p.subject == subject && p.factory == factory) {
        Some(p) if p.done.is_some() => "sent ✓".into(),
        Some(_) => "sending…".into(),
        None => String::new(),
    }
}

/// Nothing goes out now: says why.
fn blocked(app: &mut App) -> bool {
    if app.demo {
        app.notify("This is the demo: nothing is sent.", false);
    } else if !app.connected {
        app.notify("There is no connection. It was not sent.", true);
    } else {
        return false;
    }
    true
}

/// Sends an operation. False: it did not go out (a notice says why), or the
/// same one is still on its way.
pub fn send(app: &mut App, op: Op) -> bool {
    if app.demo && super::demo::answer(app, &op) {
        return true;
    }
    let subject = subject(&op);
    let factory = serde_json::to_value(&op).ok().and_then(|v| v["factory"].as_str().map(str::to_owned)).unwrap_or_default();
    if blocked(app) || !busy_in(app, &factory, &subject).is_empty() {
        return false;
    }
    // One that got no answer keeps its id: the service does it one time, also
    // when the person sends it again.
    let asked = asked_as(&op);
    let request = app.works.unanswered.iter().find(|(_, of)| **of == asked).map(|(id, _)| id.clone()).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    if !matches!(op, Op::FeedbackRead { .. }) { app.works.unanswered.insert(request.clone(), asked); }
    let mut message = serde_json::json!({ "action": "works", "request": request, "op": op });
    if let Op::Tell { kind: canvas_model::works::TellKind::Chat, text, .. } = &op {
        message["lead_context"] = super::mentions::context(app, text).into();
    }
    app.bus_action(message);
    app.works.pending.insert(request, Pending { subject, factory, what: What::Works(op), at: Instant::now(), done: None });
    app.needs_draw = true;
    true
}

/// What makes two operations the same one.
fn asked_as(op: &Op) -> String {
    serde_json::to_string(op).unwrap_or_default()
}

/// Sends a todo operation about `subject`. The book on screen stays as it is
/// until the service's comes: only the service gives a verdict its rules.
pub fn send_todo(app: &mut App, factory: &str, subject: &str, op: TodoOp) -> bool {
    if blocked(app) || !busy_in(app, factory, subject).is_empty() {
        return false;
    }
    let mut value = todos::client_action(&op);
    // Of this page's canvas: never taken into the book of another one.
    if let Some(canvas) = &app.doc.canvas_id {
        value["canvas"] = canvas.as_str().into();
    }
    // The service answers it (an older one only changes the book).
    let request = uuid::Uuid::new_v4().to_string();
    value["request"] = request.as_str().into();
    app.bus_action(value);
    let before = served(app).map(|book| match &op {
        TodoOp::Verdict { id, .. } => Before { verdict_ms: verdict_ms(book, id), ..Before::default() },
        TodoOp::Add(new) => Before { same: goals(book, &new.title).map(str::to_owned).collect(), ..Before::default() },
        _ => Before::default(),
    });
    let what = What::Todo(op, before.unwrap_or_default());
    app.works.pending.insert(request, Pending { subject: subject.into(), factory: factory.into(), what, at: Instant::now(), done: None });
    app.needs_draw = true;
    true
}

/// A notice has one line: more goes into a dialog with all of it (what still
/// runs after a stop, what a handover did not have).
fn long(message: &str) -> bool {
    message.trim().lines().count() > 1 || message.chars().count() > 110
}

/// The service's answer to a request of this window.
pub(crate) fn on_answer(app: &mut App, request: &str, ok: bool, message: &str) {
    let late = app.works.unanswered.remove(request).is_some() && !app.works.pending.contains_key(request);
    if let Some(Pending { what: What::Works(Op::FeedbackRead { factory, id, rev }), .. }) = app.works.pending.get(request) {
        let current = app.works.factory(factory).is_some_and(|p| p.feedback_enabled && p.feedback.iter().any(|t| t.id == *id && t.rev == *rev));
        let full = serde_json::from_str::<canvas_model::works::feedback::Thread>(message).ok()
            .filter(|t| ok && current && t.id == *id && t.rev == *rev && !t.abridged);
        if let Some(t) = full { app.works.feedback_full = Some((factory.clone(), t)); }
        else { app.notify(if ok { "Feedback changed. Open the latest thread." } else { message }, true); }
        app.works.pending.remove(request);
        app.needs_draw = true;
        return;
    }
    if late {
        // The person was told that nothing came: now it is known.
        let said = message.trim();
        let head = if ok { "The service did what you sent before." } else { "The service refused what you sent before." };
        let text = format!("{head} {said}").trim_end().to_owned();
        if long(&text) {
            app.works.said.push((ok, text));
        } else {
            app.notify(super::rows::clean(&text), !ok);
        }
        app.needs_draw = true;
        return;
    }
    let shown = data::current(app).map(|f| f.id.clone()).unwrap_or_default();
    let has_lead = super::tell::available(app);
    let Some(pending) = app.works.pending.get_mut(request) else { return };
    app.needs_draw = true;
    let (whole, message) = (message.to_owned(), super::rows::clean(message));
    if ok {
        if let What::Works(Op::Feedback { factory, post }) = &pending.what {
            if pending.done.is_some() { return; }
            pending.done = Some(Instant::now());
            let factory = factory.clone();
            let post = post.clone();
            super::feedback::saved(app, factory, &post, &message);
            return;
        }
        pending.done = Some(Instant::now());
        match &pending.what {
            What::Works(Op::Tell { text, kind, .. }) => {
                use canvas_model::works::TellKind;
                let matches = |dest: TellKind, draft: &str| {
                    dest == *kind && draft.trim() == text || dest == TellKind::Chat && *kind == TellKind::Task && draft.trim().strip_prefix("/request ").map(str::trim) == Some(text.as_str())
                };
                if pending.factory == shown && matches(app.works.tell.kind, &app.works.tell.input.text) {
                    app.works.tell.input = Default::default();
                    if has_lead { super::tell::destination(app, TellKind::Chat); }
                } else {
                    for dest in [*kind, TellKind::Chat] {
                        let key = (pending.factory.clone(), super::tell::kind_name(dest));
                        if app.works.drafts.get(&key).is_some_and(|draft| matches(dest, &draft.text)) {
                            app.works.drafts.remove(&key);
                            break;
                        }
                    }
                }
            }
            What::Works(Op::Answer { need, .. }) => {
                app.works.notes.remove(&forms::of(&pending.factory, need));
            }
            // What was refused is said with its title; its note stays while it is open.
            What::Works(Op::AnswerLines { lines, .. }) if whole.lines().count() == 1 => {
                for line in lines {
                    app.works.notes.remove(&forms::of(&pending.factory, &line.need));
                }
            }
            _ => {}
        }
        if long(&whole) {
            app.works.said.push((true, whole));
        } else if !message.is_empty() {
            app.notify(message, false);
        }
    } else if let Some(pending) = app.works.pending.remove(request) {
        if long(&whole) {
            app.works.said.push((false, whole));
        } else {
            app.notify(if message.is_empty() { "The service refused it.".into() } else { message.clone() }, true);
        }
        forms::give_back(app, &pending, &message);
    }
}

/// The service refused a todo change of this window: the one whose todo it
/// names. One that names another todo is about a change made elsewhere (the
/// Tasks space); one that names none is about the oldest that waits.
pub(crate) fn todo_refused(app: &mut App, message: &str) {
    if message.starts_with("Todo change not saved") {
        return;
    }
    let names = |id: &str| message.split(|c: char| !(c.is_alphanumeric() || matches!(c, '-' | '_'))).any(|w| w.eq_ignore_ascii_case(id));
    let mut waits: Vec<(&String, &Pending)> = app.works.pending.iter().filter(|(_, p)| p.done.is_none() && matches!(p.what, What::Todo(..))).collect();
    waits.sort_by_key(|(_, p)| p.at);
    let named = waits.iter().find(|(_, p)| names(&p.subject));
    let elsewhere = served(app).is_some_and(|book| book.todos.iter().any(|t| names(&t.id)));
    let request = named.or_else(|| waits.first().filter(|_| !elsewhere)).map(|(id, _)| (*id).clone());
    if let Some(pending) = request.and_then(|id| app.works.pending.remove(&id)) {
        forms::give_back(app, &pending, &super::rows::clean(message));
    }
}

/// A new page: what the service took stands on it now.
pub(crate) fn settled(app: &mut App) {
    app.works.pending.retain(|_, p| p.done.is_none());
}

/// Every UI pass: requests without an answer are said, never sent again.
pub(crate) fn tick(app: &mut App, now: Instant) {
    forms::show_kept(app);
    if app.works.pending.is_empty() {
        return;
    }
    let since = |at: Instant| now.saturating_duration_since(at);
    let mut changed = false;
    let there: Vec<String> = match served(app) {
        Some(book) => app.works.pending.iter().filter(|(_, p)| p.done.is_none() && matches!(&p.what, What::Todo(op, before) if confirmed(op, before, book))).map(|(id, _)| id.clone()).collect(),
        None => Vec::new(),
    };
    for id in there {
        if let Some(p) = app.works.pending.get_mut(&id) {
            p.done = Some(now);
            changed = true;
        }
    }
    let before = app.works.pending.len();
    app.works.pending.retain(|_, p| p.done.is_none_or(|at| since(at) < SHOWN));
    changed |= before != app.works.pending.len();
    let connected = app.connected;
    let silent: Vec<String> = app.works.pending.iter().filter(|(_, p)| p.done.is_none() && !(connected && since(p.at) < WAIT)).map(|(id, _)| id.clone()).collect();
    if !silent.is_empty() {
        let what = if connected { "The service did not answer." } else { "The connection went away before the answer came." };
        // Only an operation of the factory keeps its id; the todo book knows none.
        let once = silent.iter().all(|id| app.works.unanswered.contains_key(id));
        let text = format!("{what} {}", if once { "Look at the page. The same thing sent again is done only one time." } else { "Look at the page before you send it again." });
        app.notify(text.clone(), true);
        for pending in silent.iter().filter_map(|id| app.works.pending.remove(id)).collect::<Vec<_>>() {
            forms::give_back(app, &pending, &text);
        }
    }
    if changed {
        app.needs_draw = true;
    }
}

/// Why nothing that changes something can be pressed (`None`: it can).
pub fn off(app: &App, page: &FactoryPage) -> Option<&'static str> {
    match data::condition(app) {
        Condition::Offline { .. } => Some("There is no connection."),
        Condition::Elsewhere { .. } => Some("The service shows another canvas now."),
        Condition::Shown if calm::news(page, data::now(app)) == calm::News::Fresh => None,
        Condition::Shown => Some("The status is not of now. Wait for a new one."),
        _ => Some("The page of now is on its way."),
    }
}

/// The parts of a page that a press aims at: when they change places under
/// the person's hand, the press was for something else.
fn targets(page: &FactoryPage) -> Vec<(&str, u64)> {
    let needs = page.needs.iter().flat_map(|n| std::iter::once(n).chain(&n.lines)).map(|n| (n.id.as_str(), n.rev));
    let ready = page.ready.iter().chain(&page.quiet).map(|r| (r.id.as_str(), r.rev));
    let notes = page.rounds.iter().flat_map(|r| &r.notes).map(|n| (n.id.as_str(), n.rev << 4 | n.state as u64));
    needs.chain(ready).chain(notes).chain(page.handled.iter().map(|h| (h.id.as_str(), 0))).collect()
}

/// Compares the page shown with the one that comes.
pub(crate) fn note_move(app: &mut App, next: &canvas_model::works::WorksPage) {
    let moved = data::current(app).is_some_and(|old| next.factories.iter().find(|f| f.id == old.id).is_none_or(|new| targets(old) != targets(new)));
    if moved {
        app.works.moved = Some(Instant::now());
    }
}

/// The page changed a moment ago: the press may be for what stood there before.
pub fn moved(app: &App) -> bool {
    app.works.moved.is_some_and(|at| at.elapsed() < MOVED)
}
