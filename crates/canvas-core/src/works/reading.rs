//! The shift handover. The service owns the day boundary and the totals.

use canvas_model::works::{FactoryPage, RunState, reading::{Reading, plain}};
use super::{Action, Screen, overview::show, rows::Rows};
use crate::app::App;
use crate::paint::{ATTENTION, GRAY, TEXT, bold, fg, truncate};

pub(super) fn handover(page: &FactoryPage, rows: &mut Rows) {
    let Some(feed) = &page.reading else { return };
    let active = page.runs.iter().filter(|r| r.live_state() == RunState::Running);
    let n = active.clone().count();
    let names = active.take(3).map(|r| truncate(&Reading::run(r).summary, 38)).collect::<Vec<_>>().join(", ");
    let count = if page.runs_total as usize > page.runs.len() { format!("at least {n}") } else { n.to_string() };
    let noun = if n == 1 { "agent" } else { "agents" };
    let more = if n > 3 { format!(" and {} more", n - 3) } else { String::new() };
    let topics = if names.is_empty() { String::new() } else { format!(" · {names}{more}") };
    rows.text(&format!("Now: {count} {noun}{topics}"), bold(TEXT));
    let known = |s: String| if page.todos_unknown { "unknown".to_owned() } else { s };
    let next = if feed.next.is_empty() { "nothing ready".into() } else { feed.next.iter().map(|s| truncate(s, 48)).collect::<Vec<_>>().join(", ") };
    rows.text(&format!("Next: {}", known(next)), fg(GRAY));
    let block = feed.blocked.first().map(|s| format!("{} · {s}", feed.blocked_total)).unwrap_or_else(|| "none".into());
    rows.text(&format!("Blocked: {}", known(block)), fg(if feed.blocked_total > 0 { ATTENTION } else { GRAY }));
    let needs = if page.needs_unknown { "unknown".into() } else { known(page.needs_total.max(page.needs.len() as u32).to_string()) };
    let unit = if feed.done == 1 { "result" } else { "results" };
    rows.text(&format!("Done today: {} · Needs you: {needs}", known(format!("{} {unit}", feed.done))), bold(TEXT));
}

pub(super) fn activity(app: &App, page: &FactoryPage, rows: &mut Rows) {
    let Some(feed) = &page.reading else { return };
    let all = app.works.show_activity;
    rows.gap();
    rows.heading("ACTIVITY", Some(feed.activity.len() as u32), (feed.activity.len() > 3).then_some((if all { "Show less" } else { "Show all" }, Action::ShowActivity(!all))));
    if feed.activity.is_empty() { rows.text(if page.todos_unknown { "Results unknown." } else { "No recent outcomes." }, fg(GRAY)); }
    let day = feed.minute(app.works.service_now()).div_euclid(1440);
    for event in feed.activity.iter().take(if all { usize::MAX } else { 3 }) {
        let days = day - feed.minute(event.at_ms).div_euclid(1440);
        let date = if days > 0 { format!("{days}d ago ") } else { String::new() };
        let text = format!("{date}{}  {}", event.time, event.text);
        if event.todo.is_empty() { rows.text(&text, fg(if event.quiet { GRAY } else { TEXT })); }
        else { rows.links(&text, vec![("Result", Action::GoTasks(event.todo.clone()))]); }
    }
}

pub(super) fn detail(rows: &mut Rows, reading: &Reading, why: &str, done: &str, next: &str, evidence: Option<(&str, Action)>) {
    let start = rows.len();
    rows.text(&format!("Summary: {}", reading.summary), bold(TEXT));
    rows.text(&format!("Status: {}", reading.status), fg(TEXT));
    rows.text(&format!("Why: {}", plain(why, "No reason recorded")), fg(GRAY));
    rows.text(&format!("What was done: {}", plain(done, "No result yet")), fg(GRAY));
    if let Some((label, action)) = evidence { rows.links("Evidence:", vec![(label, action)]); }
    else { rows.text("Evidence: None recorded", fg(GRAY)); }
    rows.text(&format!("Next: {}", plain(next, "Not specified")), fg(GRAY));
    if !reading.warning.is_empty() { rows.text(&format!("Writing: {}", reading.warning), fg(ATTENTION)); }
    rows.reading_since(start);
}

pub(super) fn background(page: &FactoryPage, id: &str) -> bool {
    page.reading.as_ref().is_some_and(|d| d.background.iter().any(|key| key == id))
}

pub(super) fn history_link(rows: &mut Rows, app: &App, count: usize) {
    if count == 0 && !app.works.show_history { return; }
    let label = if app.works.show_history { "Current work only".into() } else { format!("Show all · {count} more") };
    rows.link(&label, Action::ShowHistory(!app.works.show_history));
}

pub(super) fn step(app: &App, rows: &mut Rows, id: &str, state: &str) {
    let Some(t) = crate::tasks::book(app).and_then(|book| book.todos.iter().find(|t| t.id == id)) else { return };
    let mut reading = Reading::todo(t);
    if !state.is_empty() { reading.status = plain(state, "Waiting"); }
    detail(rows, &reading, &t.body, "", t.try_it.as_deref().unwrap_or_default(), Some(("Task record", Action::GoTasks(id.into()))));
}

pub(super) fn goal_link(rows: &mut Rows, page: &FactoryPage, goal: &str) {
    if let Some(g) = page.goals.iter().find(|g| g.id == goal) {
        rows.link(&Reading::goal(g).summary, show(Screen::Goals, goal));
    } else { rows.text("Other requests", fg(GRAY)); }
}
