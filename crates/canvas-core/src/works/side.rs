//! The Factory sidebar: the factories, the screens of the one shown with
//! what waits there, and what it is made from.

use canvas_model::works::{FactoryPage, LoopState, NoteState, PageSource, RunState, calm};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;

use super::data::{self, Condition};
use super::{Action, Hit, Screen};
use crate::app::{App, Focus};
use crate::input::{KeyCode, KeyEvent, Modifiers};
use crate::paint::{ACCENT, ATTENTION, GRAY, MUTED, NEGATIVE, PANEL, PANEL_HI, TEXT, bold, fg, fill, put, text_width, truncate};

/// A row of the sidebar.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Row {
    Gap,
    Head(&'static str),
    Factory { id: String, glyph: &'static str, name: String, right: String, shown: bool },
    /// A group's file that waits for an approval.
    Connect { group: String, name: String },
    Add,
    Screen { screen: Screen, name: String, right: String, shown: bool },
    /// A dim line.
    Note(String),
}

impl Row {
    fn action(&self) -> Option<Action> {
        match self {
            Row::Factory { id, .. } => Some(Action::Show { factory: id.clone(), screen: Screen::Overview, item: String::new() }),
            Row::Screen { screen, .. } => Some(Action::Show { factory: String::new(), screen: *screen, item: String::new() }),
            Row::Add => Some(Action::Add),
            Row::Connect { group, .. } => Some(Action::Connect(group.clone())),
            _ => None,
        }
    }
}

/// The page is of now, and so are its counts.
fn fresh(app: &App, page: &FactoryPage) -> bool {
    data::condition(app) == Condition::Shown && calm::news(page, data::now(app)) == calm::News::Fresh
}

/// What waits on a screen: a mark and a number (empty: nothing, or not known now).
fn count(app: &App, page: &FactoryPage, screen: Screen) -> String {
    if !fresh(app, page) {
        return String::new();
    }
    let mark = |glyph: &str, n: usize| if n == 0 { String::new() } else { format!("{glyph}{n}") };
    match screen {
        Screen::Round => mark("▷", page.rounds.iter().flat_map(|r| &r.notes).filter(|n| n.state == NoteState::Ready).count()),
        Screen::Needs => mark("◆", (page.needs_total as usize).max(page.needs.len())),
        Screen::Feedback => mark("●", page.feedback.iter().filter(|t| t.state != canvas_model::works::feedback::State::Acted).count()),
        Screen::Loops => mark("✗", page.loops.iter().filter(|l| matches!(l.state, LoopState::Missed | LoopState::Failed)).count()),
        // In words: with a number behind it the sign looks like one more digit.
        Screen::Queue if !page.queue_counts.is_empty() || page.backlog_total > 0 => format!("{} queued", page.queue_total),
        Screen::Queue if page.held_total > 0 => format!("{} on hold", page.held_total),
        _ => String::new(),
    }
}

pub(crate) fn rows(app: &App) -> Vec<Row> {
    let mut rows = Vec::new();
    let current = data::current(app);
    for page in app.works.page.iter().flat_map(|p| &p.factories) {
        let known = fresh(app, page);
        rows.push(Row::Factory {
            id: page.id.clone(),
            glyph: if known { canvas_model::works::calm::state(page).0 } else { RunState::Unknown.glyph() },
            name: canvas_model::reports::clean_line(&page.name, 60),
            right: count(app, page, Screen::Needs),
            shown: current.is_some_and(|c| c.id == page.id),
        });
    }
    for file in app.works.page.iter().flat_map(|p| &p.unconnected) {
        rows.push(Row::Connect { group: file.group.clone(), name: canvas_model::reports::clean_line(&file.name, 60) });
    }
    if let Some(more) = app.works.page.as_ref().map(|p| p.more).filter(|n| *n > 0) {
        rows.push(Row::Note(format!("and {more} more group{}: not shown", if more == 1 { "" } else { "s" })));
    }
    rows.push(Row::Add);
    let Some(page) = current else { return rows };
    rows.push(Row::Gap);
    rows.push(Row::Head("THIS FACTORY"));
    // Only a factory that runs here has a queue that a person can change.
    for screen in Screen::ALL.into_iter().filter(|s| *s != Screen::Queue || page.source == PageSource::Engine) {
        if screen == Screen::Feedback && !page.feedback_enabled { continue; }
        rows.push(Row::Screen { screen, name: screen.name(page), right: count(app, page, screen), shown: screen == app.works.screen });
    }
    rows.push(Row::Gap);
    rows.push(Row::Head("MADE FROM"));
    match page.source {
        PageSource::Engine => rows.push(Row::Note("factory.yaml".into())),
        PageSource::Watched => rows.push(Row::Note("factory.yaml + its status file".into())),
        PageSource::Group => rows.push(Row::Note("this group: sessions, passive agents, automations".into())),
        PageSource::Unknown => rows.push(Row::Note("? not known".into())),
    }
    rows
}

fn selectable(rows: &[Row]) -> Vec<usize> {
    rows.iter().enumerate().filter(|(_, r)| r.action().is_some()).map(|(i, _)| i).collect()
}

/// The highlight goes to the screen shown.
pub(crate) fn follow(app: &mut App) {
    let rows = rows(app);
    if let Some(at) = selectable(&rows).iter().position(|i| matches!(rows[*i], Row::Screen { shown: true, .. })) {
        app.works.side_sel = at;
    }
}

pub(crate) fn draw(app: &mut App, buf: &mut Buffer, area: Rect) {
    let base = Style::default().bg(PANEL);
    fill(buf, area.x as i32, area.y as i32, area.width as i32, area.height as i32, base, area);
    let focused = app.focus == Focus::Sidebar;
    put(buf, area.x as i32 + 1, area.y as i32, crate::spaces::Space::Works.side().1, super::title_style(focused).bg(PANEL), area);
    let rows = rows(app);
    let chosen = selectable(&rows);
    let sel = chosen.get(app.works.side_sel.min(chosen.len().saturating_sub(1))).copied();
    let height = area.height.saturating_sub(1) as usize;
    // Long notes wrap; everything else is one line.
    let width = area.width.saturating_sub(3) as usize;
    let mut lines: Vec<(usize, String)> = Vec::new();
    for (i, row) in rows.iter().enumerate() {
        match row {
            Row::Note(text) => lines.extend(crate::ui_side::wrap(text, width).into_iter().map(|l| (i, l))),
            _ => lines.push((i, String::new())),
        }
    }
    let mut top = app.works.side_scroll.min(lines.len().saturating_sub(height));
    if focused && let Some(at) = sel.and_then(|s| lines.iter().position(|(i, _)| *i == s)) {
        top = top.clamp((at + 1).saturating_sub(height), at);
    }
    app.works.side_scroll = top;
    for (line, (i, note)) in lines.iter().enumerate().skip(top).take(height) {
        let y = area.y as i32 + 1 + (line - top) as i32;
        let row = &rows[*i];
        let lit = focused && sel == Some(*i);
        let (shown, mark, text, right) = match row {
            Row::Gap => continue,
            Row::Head(text) => {
                put(buf, area.x as i32 + 1, y, text, bold(GRAY).bg(PANEL), area);
                continue;
            }
            Row::Note(_) => {
                put(buf, area.x as i32 + 2, y, &truncate(note, width), fg(MUTED).bg(PANEL), area);
                continue;
            }
            Row::Add => (false, "+ ", "Add a factory".to_owned(), ""),
            Row::Connect { name, .. } => (false, "◇", name.clone(), "approve"),
            Row::Factory { glyph, name, right, shown, .. } => (*shown, *glyph, name.clone(), right.as_str()),
            Row::Screen { name, right, shown, .. } => (*shown, "", name.clone(), right.as_str()),
        };
        let bg = if lit || shown { PANEL_HI } else { PANEL };
        fill(buf, area.x as i32, y, area.width as i32, 1, Style::default().bg(bg), area);
        if shown {
            put(buf, area.x as i32, y, "▎", fg(ACCENT).bg(bg), area);
        }
        let mut x = area.x as i32 + 1;
        if !mark.is_empty() {
            x = put(buf, x, y, mark.trim_end(), fg(if mark == "!" { NEGATIVE } else { GRAY }).bg(bg), area) + 1;
        }
        let room = (area.right() as i32 - 1 - x - if right.is_empty() { 0 } else { text_width(right) as i32 + 1 }).max(0) as usize;
        let style = if lit { bold(TEXT) } else { fg(TEXT) };
        put(buf, x, y, &truncate(&text, room), style.bg(bg), area);
        if !right.is_empty() {
            let color = match right.chars().next() {
                Some('✗') => NEGATIVE,
                // What is on hold asks for nothing.
                Some('0'..='9') => GRAY,
                _ => ATTENTION,
            };
            put(buf, area.right() as i32 - 1 - text_width(right) as i32, y, right, bold(color).bg(bg), area);
        }
        if let Some(action) = row.action() {
            app.layout.hits.push((Rect::new(area.x, y as u16, area.width, 1), crate::dialogs::Hit::Works(Hit::Do(action))));
        }
    }
}

pub(crate) fn key(app: &mut App, key: &KeyEvent) -> bool {
    if key.modifiers.intersects(Modifiers::CONTROL | Modifiers::ALT) {
        return false;
    }
    let rows = rows(app);
    let chosen = selectable(&rows);
    let last = chosen.len().saturating_sub(1);
    let sel = app.works.side_sel.min(last);
    app.works.side_sel = match key.code {
        KeyCode::Up => sel.saturating_sub(1),
        KeyCode::Down => (sel + 1).min(last),
        KeyCode::Home => 0,
        KeyCode::End => last,
        KeyCode::Enter => {
            if let Some(action) = chosen.get(sel).and_then(|i| rows[*i].action()) {
                super::run(app, action);
            }
            return true;
        }
        _ => return false,
    };
    true
}
