//! Goals: what the person wants, how much of it is proven, and what works on
//! it. A goal is judged by its proofs, never by a count of todos.

use canvas_model::works::{DoneState, FactoryPage, GoalView, LoopState, calm};
use canvas_model::works::reading::Reading;

use super::overview::{NORMAL, run_line, show};
use super::rows::{Button, Item, Rows, Tone, columns};
use super::{Action, Screen};
use crate::app::App;
use crate::paint::{ATTENTION, GRAY, MUTED, TEXT, bold, fg};

fn open(page: &FactoryPage) -> usize {
    page.goals.iter().filter(|g| !g.rests).count()
}

/// "2 of 5 proven".
pub(crate) fn proven(goal: &GoalView) -> String {
    if goal.done_when.is_empty() {
        return "\"Done when\" is not written yet".into();
    }
    format!("{} of {} proven", goal.done_when.iter().filter(|l| l.state == DoneState::Proven).count(), goal.done_when.len())
}

pub(super) fn state(goal: &GoalView) -> String {
    if goal.rests {
        return "rests".into();
    }
    let requests = goal.open + goal.in_work + goal.ready;
    match (requests, goal.in_work + goal.steps_in_work) {
        (0, 0) => format!("{} · not started", proven(goal)),
        (n, _) => format!("{} · {n} request{}", proven(goal), if n == 1 { "" } else { "s" }),
    }
}

pub(crate) fn selected<'a>(app: &App, page: &'a FactoryPage) -> Option<&'a GoalView> {
    if super::missing(app, page, Screen::Goals) {
        return None;
    }
    let id = super::chosen(app, page, Screen::Goals);
    page.goals.iter().find(|g| Some(&g.id) == id.as_ref()).or_else(|| page.goals.iter().find(|g| app.works.show_history || !super::reading::background(page, &g.id)))
}

pub fn head(_app: &App, _page: &FactoryPage, width: u16) -> Rows {
    let mut rows = Rows::new(width);
    rows.title("Goals", vec![Button::new("+ New goal", Action::NewGoal)]);
    rows
}

pub fn rows(app: &App, page: &FactoryPage, width: u16) -> Rows {
    if page.goals.is_empty() && page.todos_unknown {
        let mut rows = Rows::new(width);
        rows.text("? The goals are not known: the todo book cannot be read.", bold(ATTENTION));
        return rows;
    }
    if page.goals.is_empty() {
        let mut rows = Rows::new(width);
        rows.text("No goals yet.", fg(TEXT));
        rows.text("A goal says what a person can do when it is reached. Agents work on it between your requests.", fg(GRAY));
        return rows;
    }
    let two = width >= NORMAL;
    let left_w = if two { width * 2 / 5 } else { width };
    let mut left = Rows::new(left_w);
    left.heading("YOUR GOALS", Some(open(page) as u32), None);
    let selected = selected(app, page);
    let mut shown = 0;
    for (i, goal) in page.goals.iter().enumerate() {
        if !app.works.show_history && (shown >= 12 || super::reading::background(page, &goal.id)) && selected.is_none_or(|s| s.id != goal.id) { continue; }
        shown += 1;
        left.item(Item {
            id: goal.id.clone(),
            tone: if goal.rests { Tone::Dim } else { Tone::Plain },
            glyph: ["1", "2", "3", "4", "5", "6", "7", "8", "9"].get(i).copied().unwrap_or("·"),
            text: Reading::goal(goal).summary,
            detail: state(goal),
            open: Some(show(Screen::Goals, &goal.id)),
            ..Item::default()
        });
    }
    super::reading::history_link(&mut left, app, page.goals.len() - shown);
    if page.goals_limit > 0 {
        left.text(&format!("At most {} at one time.", page.goals_limit), fg(MUTED));
    }
    let mut right = Rows::new(if two { width - left_w - 2 } else { width });
    if let Some(goal) = selected {
        detail(app, page, goal, &mut right);
    }
    if two {
        return columns(left, right, 2);
    }
    left.rule();
    left.append(right);
    left
}

fn detail(app: &App, page: &FactoryPage, goal: &GoalView, rows: &mut Rows) {
    if page.reading.is_some() {
        super::reading::detail(rows, &Reading::goal(goal), &goal.text, &proven(goal), "Check the remaining conditions", Some(("Goal record", Action::GoTasks(goal.id.clone()))));
    } else {
        rows.whole(&goal.title, bold(TEXT));
        rows.quote(&goal.text, fg(GRAY));
    }
    rows.gap();
    rows.heading("DONE WHEN, WITH PROOF", None, None);
    if goal.done_when.is_empty() {
        rows.text("! \"Done when\" is not written yet. Without it, nobody can say that the goal is reached.", bold(ATTENTION));
    }
    for (i, line) in goal.done_when.iter().enumerate() {
        rows.item(Item {
            id: format!("{}:{i}", goal.id),
            glyph: calm::done_glyph(line.state),
            tone: if line.state == DoneState::Proven { Tone::Good } else { Tone::Plain },
            text: line.text.clone(),
            right: if line.proof.trim().is_empty() { "no proof yet".into() } else { line.proof.clone() },
            ..Item::default()
        });
    }
    rows.gap();
    let some = |parts: &[(u32, &str, &str)]| parts.iter().filter(|(n, ..)| *n > 0).map(|(n, glyph, word)| format!("{glyph} {n} {word}")).collect::<Vec<_>>().join(" · ");
    let tasks = || vec![("open in Tasks", Action::GoTasks(goal.id.clone()))];
    let requests = goal.open + goal.in_work + goal.ready;
    rows.heading("REQUESTS", Some(requests), None);
    rows.links(&if requests == 0 { "none".into() } else { some(&[(goal.in_work, "◐", "in work"), (goal.ready, "▷", "ready"), (goal.open, "○", "not started")]) }, tasks());
    let list: Vec<_> = page.requests.iter().filter(|r| !r.goal.is_empty() && r.goal == goal.id).collect();
    let mut shown = 0;
    for request in &list {
        if !app.works.show_history && (shown >= 6 || super::reading::background(page, &request.id)) { continue; }
        rows.item(super::overview::request_line(request, super::data::now(app)));
        shown += 1;
    }
    if shown < list.len() { super::reading::history_link(rows, app, list.len() - shown); }
    if goal.steps > 0 {
        rows.heading("STEPS OF THE AGENTS", Some(goal.steps), None);
        let counts = some(&[(goal.steps_in_work, "◐", "in work"), (goal.steps_blocked, "⚑", "blocked")]);
        rows.text(&if counts.is_empty() { "nothing in work".into() } else { counts }, fg(GRAY));
    }
    let runs: Vec<_> = page.runs.iter().filter(|r| r.goal == goal.id || goal.runs.contains(&r.id)).collect();
    if !runs.is_empty() {
        rows.gap();
        rows.heading("LIVE NOW", Some(runs.len() as u32), None);
        for run in runs.into_iter().take(6) {
            rows.item(run_line(app, run, true));
        }
    }
    let loops: Vec<_> = page.loops.iter().filter(|l| l.goal == goal.id || goal.loops.contains(&l.id)).collect();
    if !loops.is_empty() {
        rows.gap();
        rows.heading("LOOPS", Some(loops.len() as u32), None);
        for l in loops {
            let bad = matches!(l.state, LoopState::Missed | LoopState::Failed);
            rows.item(Item { id: format!("loop:{}", l.id), glyph: l.state.glyph(), tone: if bad { Tone::Wrong } else { Tone::Plain }, text: l.name.clone(), right: l.state.word().into(), open: Some(show(Screen::Loops, &l.id)), ..Item::default() });
        }
    }
}

/// Opens the dialog of a new goal, or says that there are enough.
pub(crate) fn new_goal(app: &mut App) {
    let Some(page) = super::data::current(app) else { return };
    let n = open(page);
    if page.goals_limit > 0 && n >= page.goals_limit as usize {
        return super::info(app, "New goal", vec![format!("You have {n} goals. Close or rest one first.")]);
    }
    super::form(app, super::forms::Form::goal());
}
