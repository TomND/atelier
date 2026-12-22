//! What goes out: each request once, with a mark on its line until the
//! service answered it. Nothing is kept for later: without a connection
//! nothing goes out, and after a new one nothing goes out by itself.

use std::time::{Duration, Instant};

use canvas_model::todos::{self, TodoOp};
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
    /// A verdict, a proposal or a new goal; the todo book is its answer
    /// (its generation when it was sent).
    Todo(TodoOp, u64),
}

#[derive(Clone, Debug)]
pub struct Pending {
    /// The line it belongs to ([`subject`]).
    pub subject: String,
    pub what: What,
    pub at: Instant,
    /// The service took it, then.
    pub done: Option<Instant>,
}

/// What a request is about: a second one for the same thing waits.
pub(crate) fn subject(op: &Op) -> String {
    match op {
        Op::Answer { need, .. } | Op::AskBack { need, .. } | Op::Reopen { need, .. } => need.clone(),
        Op::Tell { .. } => super::tell::SUBJECT.into(),
        Op::Undo { handled, .. } => handled.clone(),
        Op::Loop { id, .. } => id.clone(),
        Op::PinTile { tile, .. } => format!("tile:{tile}"),
        Op::Control { act, .. } => format!("control:{}", serde_json::to_string(act).unwrap_or_default()),
        // Two different notes may be on their way at one time.
        other => serde_json::to_string(other).unwrap_or_default(),
    }
}

/// The mark of a line whose request is on its way (empty: none).
pub fn busy(app: &App, subject: &str) -> String {
    match app.works.pending.values().find(|p| p.subject == subject) {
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
    if blocked(app) || !busy(app, &subject).is_empty() {
        return false;
    }
    let request = uuid::Uuid::new_v4().to_string();
    app.bus_action(serde_json::json!({ "action": "works", "request": request, "op": op }));
    app.works.pending.insert(request, Pending { subject, what: What::Works(op), at: Instant::now(), done: None });
    app.needs_draw = true;
    true
}

/// Sends a todo operation about `subject`. The book on screen stays as it is
/// until the service's comes: only the service gives a verdict its rules.
pub fn send_todo(app: &mut App, subject: &str, op: TodoOp) -> bool {
    if blocked(app) || !busy(app, subject).is_empty() {
        return false;
    }
    app.bus_action(todos::client_action(&op));
    let what = What::Todo(op, app.tasks.book_gen);
    app.works.pending.insert(uuid::Uuid::new_v4().to_string(), Pending { subject: subject.into(), what, at: Instant::now(), done: None });
    app.needs_draw = true;
    true
}

/// The service's answer to a request of this window.
pub(crate) fn on_answer(app: &mut App, request: &str, ok: bool, message: &str) {
    let Some(pending) = app.works.pending.get_mut(request) else { return };
    app.needs_draw = true;
    let message = super::rows::clean(message);
    if ok {
        pending.done = Some(Instant::now());
        match &pending.what {
            What::Works(Op::Tell { text, .. }) if app.works.tell.input.text.trim() == text => app.works.tell.input = Default::default(),
            What::Works(Op::Answer { need, .. }) => {
                app.works.notes.remove(need);
            }
            _ => {}
        }
        if !message.is_empty() {
            app.notify(message, false);
        }
    } else if let Some(pending) = app.works.pending.remove(request) {
        app.notify(if message.is_empty() { "The service refused it.".into() } else { message.clone() }, true);
        forms::give_back(app, &pending.what, &message);
    }
}

/// The service refused a todo change of this window (it does not say which):
/// the oldest one that waits.
pub(crate) fn todo_refused(app: &mut App, message: &str) {
    let oldest = app.works.pending.iter().filter(|(_, p)| p.done.is_none() && matches!(p.what, What::Todo(..))).min_by_key(|(_, p)| p.at).map(|(id, _)| id.clone());
    if let Some(pending) = oldest.and_then(|id| app.works.pending.remove(&id)) {
        forms::give_back(app, &pending.what, &super::rows::clean(message));
    }
}

/// A new page: what the service took stands on it now.
pub(crate) fn settled(app: &mut App) {
    app.works.pending.retain(|_, p| p.done.is_none());
}

/// Every UI pass: requests without an answer are said, never sent again.
pub(crate) fn tick(app: &mut App, now: Instant) {
    if app.works.pending.is_empty() {
        return;
    }
    let book = app.tasks.book_gen;
    let since = |at: Instant| now.saturating_duration_since(at);
    let mut changed = false;
    for p in app.works.pending.values_mut() {
        if p.done.is_none() && matches!(p.what, What::Todo(_, then) if then != book) {
            p.done = Some(now);
            changed = true;
        }
    }
    let before = app.works.pending.len();
    app.works.pending.retain(|_, p| p.done.is_none_or(|at| since(at) < SHOWN));
    changed |= before != app.works.pending.len();
    let connected = app.connected;
    let open = app.works.pending.len();
    app.works.pending.retain(|_, p| p.done.is_some() || connected && since(p.at) < WAIT);
    if app.works.pending.len() < open {
        let what = if connected { "The service did not answer." } else { "The connection went away before the answer came." };
        app.notify(format!("{what} Look at the page before you send it again."), true);
    }
    if changed {
        app.needs_draw = true;
    }
}

/// Why nothing that changes something can be pressed (`None`: it can).
pub fn off(app: &App, page: &FactoryPage) -> Option<&'static str> {
    match data::condition(app) {
        Condition::Offline { .. } => Some("There is no connection."),
        Condition::Shown if calm::news(page, data::now(app)) == calm::News::Fresh => None,
        Condition::Shown => Some("The status is not of now. Wait for a new one."),
        _ => Some("The page of now is on its way."),
    }
}

/// The parts of a page that a press aims at: when they change places under
/// the person's hand, the press was for something else.
fn targets(page: &FactoryPage) -> Vec<(&str, u64)> {
    let needs = page.needs.iter().map(|n| (n.id.as_str(), n.rev));
    let ready = page.ready.iter().map(|r| (r.id.as_str(), r.rev));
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
