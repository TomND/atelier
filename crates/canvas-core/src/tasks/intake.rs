//! *Intake*: what agents and other people proposed, each answered with
//! accept, not now, merge or decline; and, once for a book from before
//! goals and requests, which of its todos are the person's requests.

use std::collections::BTreeSet;

use canvas_model::todos::{DECIDE_MANY, Level, Status, Todo, TodoBook, TodoOp};

use super::forms::{Checks, Picker};
use super::views::{self, Line, Pick, button, primary, text};
use super::{Action, Ask, Dialog, book, flows};
use crate::app::App;
use crate::dialogs::{Action as AppAction, Confirm, Modal};
use crate::input::{KeyCode, KeyEvent, Modifiers};
use crate::paint::{ACCENT, ATTENTION, MUTED, PURPLE, TEXT, bold, fg, truncate};

/// *Not now* hides a proposal for this long.
pub const NOT_NOW_DAYS: u64 = 7;

/// Old todos in the migration's list at most.
const CANDIDATES: usize = 300;

/// The question about an old book is still open.
fn undecided(book: &TodoBook) -> bool {
    book.migration.as_ref().is_some_and(|m| !m.decided)
}

/// The labels of the open steps of the book.
pub(super) fn labels(book: &TodoBook) -> BTreeSet<String> {
    book.todos.iter().filter(|t| t.level == Level::Step && t.status.open() && t.archived_ms.is_none()).flat_map(|t| t.labels.iter().cloned()).collect()
}

/// The proposals that the list shows: with a filter those that match it, also
/// by who asked or wrote them down.
fn waiting(app: &App) -> Vec<&Todo> {
    let Some((book, filter)) = views::filtered(app) else { return Vec::new() };
    let fits = |t: &&Todo| filter.matches(t) || filter.active() && filter.matches_with(t, &views::asked_by(app, t).unwrap_or_default());
    book.intake(crate::paths::now_ms()).into_iter().filter(fits).collect()
}

pub(super) fn lines(app: &App, width: usize) -> Vec<Line> {
    let Some((book, filter)) = views::filtered(app) else { return Vec::new() };
    let mut out = vec![Line::default()];
    let wide = width.saturating_sub(2);
    if undecided(book) {
        let candidates = book.candidates();
        out.push(Line::of(vec![text(" Which old todos are yours?", bold(ATTENTION))]));
        if candidates.is_empty() {
            let words = "This book is from before goals and requests: its todos are steps now. Choose the labels that mark your own asks, then lift those todos to requests.";
            views::words(&mut out, 1, wide, words, fg(MUTED));
            let mut choices = Vec::new();
            if !labels(book).is_empty() {
                choices.push(primary("Choose labels… (P)", Action::PickLabels));
            }
            choices.push(button("None of them", Action::Op(Box::new(TodoOp::Candidates { labels: vec![] }))));
            out.push(views::buttons(1, choices));
        } else {
            views::words(&mut out, 1, wide, "Lift a todo to a request when you asked for it. The others stay steps.", fg(MUTED));
            out.push(views::buttons(1, vec![button("Leave all as steps", Action::KeepAsSteps(candidates.iter().map(|t| t.id.clone()).collect())), button("Other labels… (P)", Action::PickLabels)]));
            for todo in candidates.iter().take(CANDIDATES) {
                let pick = Pick::Todo(todo.id.clone());
                out.push(Line::row(pick.clone(), vec![text(format!("   {} ", todo.id), fg(MUTED)), text(todo.title.clone(), fg(TEXT))]));
                let mut row = views::buttons(5, vec![button("Lift to request", Action::SetLevel(todo.id.clone(), Level::Request)), button("Leave as step", Action::KeepAsSteps(vec![todo.id.clone()]))]);
                row.pick = Some(pick);
                out.push(row);
            }
            if candidates.len() > CANDIDATES {
                out.push(Line::of(vec![text(format!("   … {} more", candidates.len() - CANDIDATES), fg(MUTED))]));
            }
        }
        out.push(Line::default());
    }
    let waiting = waiting(app);
    if waiting.is_empty() {
        let words = if filter.active() { "No proposal matches the filter." } else { "No proposal waits for you. What agents and other people propose comes here first." };
        views::words(&mut out, 1, wide, words, fg(MUTED));
        return out;
    }
    if waiting.len() > 1 {
        let n = waiting.len();
        out.push(views::buttons(1, vec![button(&format!("Accept these {n}… (T)"), Action::AskMany { accept: true }), button(&format!("Decline these {n}… (X)"), Action::AskMany { accept: false })]));
        out.push(Line::default());
    }
    for todo in waiting {
        let pick = Pick::Todo(todo.id.clone());
        let since = todo.proposal.as_ref().map_or(todo.created_ms, |p| p.ms);
        out.push(Line::row(pick.clone(), vec![text(" ◇ ", bold(PURPLE)), text(format!("{:<8}", todo.level.word()), fg(ACCENT)), text(todo.title.clone(), fg(TEXT))]).right(views::age(app, since)));
        for note in super::sources::notes(app, todo) {
            out.push(Line::row(pick.clone(), vec![text(" ".repeat(11), fg(MUTED)), text(note, fg(ATTENTION))]));
        }
        let mut about = Vec::new();
        about.extend(views::asked_by(app, todo));
        if let Some(why) = todo.proposal.as_ref().map(|p| p.why.trim()).filter(|w| !w.is_empty()) {
            about.push(why.lines().next().unwrap_or_default().to_owned());
        }
        if let Some(goal) = todo.suggestion.as_ref().and_then(|s| s.goal.as_deref()) {
            about.push(format!("maybe for {goal}"));
        }
        if let Some(same) = todo.suggestion.as_ref().and_then(|s| s.duplicate_of.as_deref()) {
            about.push(format!("maybe the same as {same}"));
        }
        if let Some(link) = todo.requested_by.as_ref().map(|r| r.link.as_str()).filter(|l| !l.is_empty()) {
            about.push(format!("↗ {link}"));
        }
        if !about.is_empty() {
            out.push(Line::row(pick, vec![text(" ".repeat(11), fg(MUTED)), text(about.join(" · "), fg(MUTED))]));
        }
    }
    out.push(Line::default());
    out.push(Line::of(vec![text(" A accept · L not now · M merge · D decline", fg(MUTED))]));
    out
}

pub(super) fn key(app: &mut App, key: KeyEvent) -> bool {
    if key.modifiers.intersects(Modifiers::CONTROL | Modifiers::ALT) {
        return false;
    }
    if matches!(key.code, KeyCode::Char('p' | 'P')) && book::book(app).is_some_and(undecided) {
        flows::run(app, Action::PickLabels);
        return true;
    }
    if let KeyCode::Char(c @ ('t' | 'T' | 'x' | 'X')) = key.code {
        flows::run(app, Action::AskMany { accept: c.eq_ignore_ascii_case(&'t') });
        return true;
    }
    let Some(id) = app.tasks.selected.clone() else { return false };
    let action = match key.code {
        KeyCode::Char('a' | 'A') => Action::AcceptAs { id: id.clone(), level: None },
        KeyCode::Char('l' | 'L') => Action::NotNow(id.clone()),
        KeyCode::Char('d' | 'D') => Action::Ask(Ask::Decline(id.clone())),
        KeyCode::Char('m' | 'M') => Action::MergeInto(id.clone()),
        _ => return false,
    };
    if book::book(app).and_then(|b| b.todo(&id)).is_some_and(|t| t.status == Status::Proposed) {
        flows::run(app, action);
    } else {
        app.notify(format!("{id} is not a proposal."), false);
    }
    true
}

/// Accepts a proposal as `level` (`None`: as it is). A step without a
/// parent: asks what it is for; none is an answer too.
pub(super) fn accept_as(app: &mut App, id: &str, level: Option<Level>) {
    let Some(book) = book::book(app) else { return };
    let Some(todo) = book.todo(id) else { return };
    let to = level.unwrap_or(todo.level);
    if to != Level::Step || todo.parent.is_some() {
        return accept_under(app, id, level, None);
    }
    let suggested = todo.suggestion.as_ref().and_then(|s| s.goal.clone());
    let under = |parent: Option<String>| Action::AcceptUnder { id: id.to_owned(), level, parent };
    let mut items = vec![("No parent".to_owned(), String::new(), under(None))];
    items.extend(aims(book).into_iter().filter(|t| t.id != todo.id).map(|t| {
        let hint = if suggested.as_deref() == Some(t.id.as_str()) { "suggested" } else { t.level.word() };
        (format!("{} {}", t.id, t.title), hint.to_owned(), under(Some(t.id.clone())))
    }));
    let title = format!("What is {} for?", todo.id);
    flows::push(app, Dialog::Pick(Picker::new(title, items)));
}

/// The level, the parent, then the accept: each a change of its own; one
/// that is refused ends it.
pub(super) fn accept_under(app: &mut App, id: &str, level: Option<Level>, parent: Option<String>) {
    let now = book::book(app).and_then(|b| b.todo(id)).map(|t| t.level);
    if let Some(level) = level.filter(|l| Some(*l) != now)
        && book::apply(app, TodoOp::SetLevel { id: id.to_owned(), level }).is_none()
    {
        return;
    }
    if let Some(parent) = parent
        && book::apply(app, TodoOp::Update(Box::new(canvas_model::todos::TodoUpdate { id: id.to_owned(), parent: Some(parent), ..Default::default() }))).is_none()
    {
        return;
    }
    book::apply(app, TodoOp::Accept { id: id.to_owned(), status: None });
}

/// The question before many proposals get one answer. It is about those that
/// the list shows now, by their ids: what comes later is not in it.
pub(super) fn ask_many(app: &mut App, accept: bool) {
    let list = waiting(app);
    if list.is_empty() {
        return app.notify("No proposal is in the list.", false);
    }
    let n = if list.len() == 1 { "1 proposal".to_owned() } else { format!("{} proposals", list.len()) };
    let mut body = Vec::new();
    if accept {
        body.push("They go to the backlog, each at the level that it has now.".to_owned());
        let alone = list.iter().filter(|t| t.level == Level::Step && t.parent.is_none()).count();
        if alone > 0 {
            body.push(if alone == 1 { "1 is a step for no goal or request. It stays so.".into() } else { format!("{alone} are steps for no goal or request. They stay so.") });
        }
        body.extend(["A factory still asks you before it starts work that needs".to_owned(), "your yes, for example to pay, to publish or to delete.".to_owned()]);
    } else {
        body.push("They are declined without a reason. You can reopen each one.".to_owned());
    }
    let (words, kind) = (app.tasks.filter.text.trim(), app.tasks.kind);
    let filter: Vec<String> = kind.map(|k| k.word().to_owned()).into_iter().chain((!words.is_empty()).then(|| format!("“{}”", truncate(words, 40)))).collect();
    if !filter.is_empty() {
        body.push(format!("Only those of your filter: {}", filter.join(" · ")));
    }
    body.push(String::new());
    body.extend(list.iter().take(3).map(|t| truncate(&format!("{}: {}", t.id, t.title), 64)));
    if list.len() > 3 {
        body.push(format!("and {} more", list.len() - 3));
    }
    let ids = list.iter().map(|t| t.id.clone()).collect();
    let word = if accept { "Accept" } else { "Decline" };
    app.modals.push(Modal::Confirm(Confirm { title: format!("{word} {n}?"), body, buttons: vec![(word.into(), AppAction::Tasks(Action::DecideMany { ids, accept })), ("Cancel".into(), AppAction::Nothing)], sel: 1 }));
}

/// One change for all of them, in parts; one that is refused ends it.
pub(super) fn decide_many(app: &mut App, ids: &[String], accept: bool) {
    for part in ids.chunks(DECIDE_MANY) {
        if book::apply(app, TodoOp::DecideMany { ids: part.to_vec(), accept }).is_none() {
            break;
        }
    }
    let answered = |id: &String| book::book(app).and_then(|b| b.todo(id)).is_none_or(|t| t.status != Status::Proposed);
    if app.tasks.selected.as_ref().is_some_and(|id| ids.contains(id) && answered(id)) {
        flows::run(app, Action::CloseDetail);
    }
}

pub(super) fn not_now(app: &mut App, id: &str) {
    let until_ms = crate::paths::now_ms() + NOT_NOW_DAYS * 86_400_000;
    book::apply(app, TodoOp::NotNow { id: id.to_owned(), until_ms });
}

/// Open requests, then open goals.
fn aims(book: &TodoBook) -> Vec<&Todo> {
    let mut aims: Vec<&Todo> = book.todos.iter().filter(|t| matches!(t.level, Level::Goal | Level::Request) && t.status.open() && t.archived_ms.is_none()).collect();
    aims.sort_by_key(|t| (t.level == Level::Goal, t.created_ms));
    aims
}

/// *Merge*: which open request or goal asks for the same.
pub(super) fn merge(app: &mut App, id: &str) {
    let Some(book) = book::book(app) else { return };
    let Some(todo) = book.todo(id) else { return };
    let same = todo.suggestion.as_ref().and_then(|s| s.duplicate_of.clone());
    let mut found = aims(book);
    found.retain(|t| t.id != todo.id);
    // The one that looks the same first.
    found.sort_by_key(|t| same.as_deref() != Some(t.id.as_str()));
    let items: Vec<_> = found
        .into_iter()
        .map(|t| {
            let hint = if same.as_deref() == Some(t.id.as_str()) { "maybe the same" } else { t.level.word() };
            (format!("{} {}", t.id, t.title), hint.to_owned(), Action::Op(Box::new(TodoOp::Merge { id: id.to_owned(), into: t.id.clone() })))
        })
        .collect();
    if items.is_empty() {
        return app.notify("There is no open request or goal to merge it into.", false);
    }
    let title = format!("{} is the same as…", todo.id);
    flows::push(app, Dialog::Pick(Picker::new(title, items)));
}

/// A goal, request or step's parent: a goal for a request, any open goal or
/// request for a step.
pub(super) fn change_parent(app: &mut App, id: &str) {
    let Some(book) = book::book(app) else { return };
    let Some(todo) = book.todo(id) else { return };
    let set = |parent: &str| Action::Op(Box::new(TodoOp::Update(Box::new(canvas_model::todos::TodoUpdate { id: id.to_owned(), parent: Some(parent.to_owned()), ..Default::default() }))));
    let suggested = todo.suggestion.as_ref().and_then(|s| s.goal.as_deref());
    let hint = |on: bool, word: &str| if on { "now".to_owned() } else { word.to_owned() };
    let none = if todo.level == Level::Request { "No goal" } else { "No parent" };
    let mut items = vec![(none.to_owned(), hint(todo.parent.is_none(), ""), set(""))];
    items.extend(aims(book).into_iter().filter(|t| t.id != todo.id && canvas_model::todos::parent_allowed(todo.level, t.level)).map(|t| (format!("{} {}", t.id, t.title), hint(todo.parent.as_deref() == Some(t.id.as_str()), if suggested == Some(t.id.as_str()) { "suggested" } else { t.level.word() }), set(&t.id))));
    let title = if todo.level == Level::Request { format!("Goal of {}", todo.id) } else { format!("What is {} for?", todo.id) };
    flows::push(app, Dialog::Pick(Picker::new(title, items)));
}

/// The labels of an old book, to tick those that mark the person's asks.
pub(super) fn pick_labels(app: &mut App) {
    let Some(checks) = book::book(app).map(Checks::labels) else { return };
    flows::push(app, Dialog::Checks(checks));
}
