//! *People*: the open rounds, the goals in their order with what was asked
//! for under each, the requests without a goal, and what is done.

use std::collections::HashMap;

use canvas_model::todos::{DoneState, Level, Status, Todo, TodoBook, TodoOp, VerdictKind};
use canvas_model::works::RoundSummary;

use super::layout::Filter;
use super::views::{self, Line, Pick, button, primary, text};
use super::{Action, book, flows, sources};
use crate::app::App;
use crate::input::{KeyCode, KeyEvent, Modifiers};
use crate::paint::{ACCENT, ATTENTION, GRAY, MUTED, NEGATIVE, TEXT, bold, fg, text_width};

/// Open rounds shown at most.
const ROUNDS: usize = 2;
/// Done goals and requests shown at most (the newest).
const DONE: usize = 200;

#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    /// An open round; `open`: its requests that are not closed.
    Round { id: String, label: String, open: usize },
    Goal(String),
    NoGoal,
    Request(String),
    Done { count: usize, open: bool },
}

/// The rows of the list, *Done* closed.
pub fn rows(book: &TodoBook, rounds: &[RoundSummary]) -> Vec<Row> {
    list(book, rounds, false, &Filter::default())
}

fn list(book: &TodoBook, rounds: &[RoundSummary], done_open: bool, filter: &Filter) -> Vec<Row> {
    let mut rows = Vec::new();
    let goals = book.goals();
    let mut open: Vec<&Todo> = book.todos.iter().filter(|t| t.level == Level::Request && t.status.open() && t.archived_ms.is_none()).collect();
    open.sort_by(|a, b| a.priority.cmp(&b.priority).then(a.created_ms.cmp(&b.created_ms)).then(a.id.cmp(&b.id)));
    let running: Vec<&RoundSummary> = rounds.iter().filter(|r| r.ended_ms.is_none()).take(ROUNDS).collect();
    // Under its round, else its open goal, else "No goal".
    let mut of: HashMap<(bool, &str), Vec<&Todo>> = HashMap::new();
    for todo in open {
        let round = running.iter().find(|r| todo.round.as_deref() == Some(r.id.as_str())).map(|r| (true, r.id.as_str()));
        let goal = || todo.parent.as_deref().and_then(|p| goals.iter().find(|g| g.id == p)).map_or((false, ""), |g| (false, g.id.as_str()));
        of.entry(round.unwrap_or_else(goal)).or_default().push(todo);
    }
    let requests = |rows: &mut Vec<Row>, key: (bool, &str)| rows.extend(of.get(&key).into_iter().flatten().filter(|t| filter.matches(t)).map(|t| Row::Request(t.id.clone())));
    for round in &running {
        let label = if round.label.is_empty() { format!("Round {}", round.id) } else { round.label.clone() };
        let key = (true, round.id.as_str());
        rows.push(Row::Round { id: round.id.clone(), label, open: of.get(&key).map_or(0, Vec::len) });
        requests(&mut rows, key);
    }
    for goal in &goals {
        let at = rows.len();
        requests(&mut rows, (false, goal.id.as_str()));
        if rows.len() > at || filter.matches(goal) {
            rows.insert(at, Row::Goal(goal.id.clone()));
        }
    }
    let at = rows.len();
    requests(&mut rows, (false, ""));
    if rows.len() > at {
        rows.insert(at, Row::NoGoal);
    }
    let mut done: Vec<&Todo> = book.todos.iter().filter(|t| matches!(t.level, Level::Goal | Level::Request) && t.status.closed() && t.archived_ms.is_none() && filter.matches(t)).collect();
    if !done.is_empty() {
        rows.push(Row::Done { count: done.len(), open: done_open });
        if done_open {
            done.sort_by_key(|t| std::cmp::Reverse(t.done_ms.unwrap_or(t.updated_ms)));
            rows.extend(done.into_iter().take(DONE).map(|t| Row::Request(t.id.clone())));
        }
    }
    rows
}

/// Steps under a todo: (done, all); canceled ones do not count, those that
/// left the book do.
pub(super) fn steps(book: &TodoBook, id: &str) -> (usize, usize) {
    let left = book.todo(id).and_then(|t| t.left).map_or(0, |left| left.steps as usize);
    let mut count = (left, left);
    for step in book.todos.iter().filter(|t| t.level == Level::Step && t.parent.as_deref() == Some(id) && !matches!(t.status, Status::Canceled | Status::Proposed)) {
        count.1 += 1;
        count.0 += usize::from(step.status == Status::Done);
    }
    count
}

/// Where a goal or request is, as a mark and a word (never a colour alone).
pub(super) fn state(todo: &Todo, (done, all): (usize, usize)) -> (&'static str, String) {
    match todo.status {
        Status::Proposed => ("◇", "proposed".into()),
        Status::InReview => ("◆", "look at it".into()),
        Status::Done => ("✓", "done".into()),
        Status::Canceled => ("✗", "canceled".into()),
        Status::InProgress if all > 0 => ("◐", format!("in work {done}/{all}")),
        Status::InProgress => ("◐", "in work".into()),
        Status::Backlog | Status::Todo if done > 0 => ("◐", format!("in work {done}/{all}")),
        Status::Backlog | Status::Todo => ("○", "asked".into()),
    }
}

/// The list as it shows.
pub(super) fn lines(app: &App, width: usize) -> Vec<Line> {
    let Some((book, filter)) = views::filtered(app) else { return Vec::new() };
    let rows = list(book, &app.bus.rounds, app.tasks.people_done, &filter);
    let mut out = vec![Line::default()];
    if rows.is_empty() {
        let words = if filter.active() { "Nothing here matches the filter." } else { "Nothing asked yet. N: a request, G: a goal." };
        views::words(&mut out, 1, width.saturating_sub(2), words, fg(MUTED));
        out.push(Line::default());
        out.push(views::buttons(1, vec![primary("New request", Action::NewRequest(None)), button("New goal", Action::NewGoal)]));
        return out;
    }
    // Counted once for all rows.
    let mut count: HashMap<&str, (usize, usize)> = book.todos.iter().filter_map(|t| Some((t.id.as_str(), t.left?.steps as usize))).map(|(id, left)| (id, (left, left))).collect();
    for step in book.todos.iter().filter(|t| t.level == Level::Step && !matches!(t.status, Status::Canceled | Status::Proposed)) {
        if let Some(parent) = step.parent.as_deref() {
            let c = count.entry(parent).or_default();
            c.1 += 1;
            c.0 += usize::from(step.status == Status::Done);
        }
    }
    let by_id: HashMap<&str, &Todo> = book.todos.iter().map(|t| (t.id.as_str(), t)).collect();
    let mut under = 1;
    for row in rows {
        let head = !matches!(row, Row::Request(_));
        if head && out.len() > 1 {
            out.push(Line::default());
        }
        match row {
            Row::Round { label, open, .. } => {
                out.push(Line::of(vec![text(format!(" ◷ {label}"), bold(ACCENT)), text(format!(" · {open} open"), fg(MUTED))]));
                under = 3;
            }
            Row::Goal(id) => {
                let Some(goal) = by_id.get(id.as_str()) else { continue };
                let proven = goal.done_when.iter().filter(|l| l.state == DoneState::Proven).count();
                let right = if goal.done_when.is_empty() { String::new() } else { format!("{proven} of {} proven", goal.done_when.len()) };
                out.push(Line::row(Pick::Todo(id), vec![text(" ◎ ", bold(ACCENT)), text(goal.title.clone(), bold(TEXT))]).right(right));
                under = 3;
            }
            Row::NoGoal => {
                out.push(Line::of(vec![text(" No goal", bold(GRAY))]));
                under = 3;
            }
            Row::Done { count, open } => {
                out.push(Line::of(vec![views::Piece { text: format!(" {} Done ({count})", if open { "▾" } else { "▸" }), style: bold(GRAY), hit: Some(super::Hit::Do(Action::ShowDone(!open))) }]));
                under = 3;
            }
            Row::Request(id) => {
                let Some(todo) = by_id.get(id.as_str()) else { continue };
                let (mark, word) = state(todo, count.get(id.as_str()).copied().unwrap_or_default());
                let style = match todo.status {
                    Status::InReview => bold(ATTENTION),
                    Status::Done => fg(ACCENT),
                    Status::Canceled => fg(NEGATIVE),
                    _ => fg(GRAY),
                };
                // Narrow: the mark alone, so that the title stays readable.
                let state = if width < 60 { format!("{mark} ") } else { format!("{mark} {word}{} ", " ".repeat(13usize.saturating_sub(text_width(&word)))) };
                let pad = " ".repeat(under);
                let indent = under + text_width(&state);
                let title = if todo.status.closed() { fg(GRAY) } else { fg(TEXT) };
                let marks = todo.priority.marks();
                let goal = if todo.level == Level::Goal { "◎ " } else { "" };
                out.push(Line::row(Pick::Todo(id.clone()), vec![text(pad, fg(TEXT)), text(state, style), text(format!("{goal}{}", todo.title), title)]).right(marks.to_owned()));
                let notes = sources::notes(app, todo);
                let notes = (!notes.is_empty()).then(|| text(notes.join(" · "), fg(ATTENTION)));
                for about in notes.into_iter().chain(views::asked_by(app, todo).map(|who| text(who, fg(MUTED)))) {
                    out.push(Line::row(Pick::Todo(id.clone()), vec![text(" ".repeat(indent), fg(MUTED)), about]));
                }
            }
        }
    }
    out.push(Line::default());
    out.push(views::buttons(1, vec![button("New request", Action::NewRequest(None)), button("New goal", Action::NewGoal)]));
    out
}

/// The goal that a new request goes under: the selected one, or that of the
/// selected request.
fn goal_here(app: &App) -> Option<String> {
    let book = book::book(app)?;
    let todo = book.todo(app.tasks.selected.as_deref()?)?;
    let open = |t: &&Todo| t.level == Level::Goal && t.status.open();
    Some(todo).filter(open).or_else(|| todo.parent.as_deref().and_then(|p| book.todo(p)).filter(open)).map(|t| t.id.clone())
}

pub(super) fn key(app: &mut App, key: KeyEvent) -> bool {
    if key.modifiers.intersects(Modifiers::CONTROL | Modifiers::ALT) {
        return false;
    }
    let selected = app.tasks.selected.clone();
    if key.modifiers.contains(Modifiers::SHIFT) && matches!(key.code, KeyCode::Up | KeyCode::Down) {
        if let Some(id) = selected {
            move_goal(app, &id, key.code == KeyCode::Down);
        }
        return true;
    }
    let action = match (key.code, selected) {
        (KeyCode::Char('n' | 'N'), _) => Action::NewRequest(goal_here(app)),
        (KeyCode::Char('g' | 'G'), _) => Action::NewGoal,
        (KeyCode::Char('a' | 'A'), Some(id)) => Action::Accept(id),
        (KeyCode::Char('x' | 'X'), Some(id)) => Action::NotRight(id),
        _ => return false,
    };
    flows::run(app, action);
    true
}

/// Shift+Up and Shift+Down: a goal before or after its neighbour on its board.
fn move_goal(app: &mut App, id: &str, down: bool) {
    let op = {
        let Some(book) = book::book(app) else { return };
        let Some(goal) = book.todo(id).filter(|t| t.level == Level::Goal) else { return };
        let goals: Vec<&Todo> = book.goals().into_iter().filter(|g| g.board == goal.board).collect();
        let Some(at) = goals.iter().position(|g| g.id == goal.id) else { return };
        let to = if down { goals.get(at + 1) } else { at.checked_sub(1).and_then(|i| goals.get(i)) };
        let Some(to) = to.map(|t| t.id.clone()) else { return };
        let (after, before) = if down { (Some(to), None) } else { (None, Some(to)) };
        TodoOp::Move { id: goal.id.clone(), status: None, board: None, after, before, rank: None }
    };
    book::apply(app, op);
    app.tasks.list_follow = true;
}

/// *Accept as done*: the person looked at it and it is good.
pub(super) fn accept(app: &mut App, id: &str) {
    let Some(rev) = book::book(app).and_then(|b| b.todo(id)).map(|t| t.rev) else { return };
    book::apply(app, TodoOp::Verdict { id: id.to_owned(), verdict: VerdictKind::Good, comment: None, rev: Some(rev) });
}
