//! The Tasks space's four views and the tab bar above them: *People* (goals
//! and requests), *Agents* (the board of steps), *Intake* (proposals) and
//! *Sources* (connected ticket lists). A book of version 1 (an older
//! service) has no levels: then there is no tab bar and the board shows
//! every todo, as before.
//!
//! People, Intake and Sources are lists: they make [`Line`]s, and the
//! drawing, scrolling, selection and mouse are here.

use canvas_model::todos::{Level, Status, TodoBook};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use super::book::{self, book};
use super::{Action, Hit, canvas, flows, intake, people, sources};
use crate::app::App;
use crate::input::{KeyCode, KeyEvent, Modifiers, MouseEvent, MouseEventKind};
use crate::paint::{GRAY, MUTED, PANEL, SELECT, TEXT, USER_BG, bold, fg, fill, put, text_width, truncate};
use crate::side::RightDetail;

/// The first book version with levels.
const LEVELS: u32 = 2;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum View {
    #[default]
    People,
    Agents,
    Intake,
    Sources,
}

impl View {
    pub const ALL: [View; 4] = [View::People, View::Agents, View::Intake, View::Sources];

    pub fn label(self) -> &'static str {
        match self {
            View::People => "People",
            View::Agents => "Agents",
            View::Intake => "Intake",
            View::Sources => "Sources",
        }
    }
}

/// The view that shows (`None`: a book without levels, only the board).
pub(crate) fn shown(app: &App) -> Option<View> {
    book(app).filter(|b| b.version >= LEVELS).map(|_| app.tasks.view)
}

/// The todo board shows (else a list does).
pub(crate) fn board_shows(app: &App) -> bool {
    matches!(shown(app), None | Some(View::Agents))
}

/// The view a todo lives in.
pub fn for_todo(book: &TodoBook, id: &str) -> View {
    match book.todo(id) {
        Some(t) if t.status == Status::Proposed => View::Intake,
        Some(t) if matches!(t.level, Level::Goal | Level::Request) => View::People,
        _ => View::Agents,
    }
}

/// Shows a view (its list from the top).
pub(crate) fn show(app: &mut App, view: View) {
    if app.tasks.view != view {
        app.tasks.view = view;
        app.tasks.list_scroll = 0;
        app.tasks.picks.clear();
        app.tasks.press = None;
        if view == View::Sources {
            app.tasks.selected = None;
            if matches!(app.right_detail, Some(RightDetail::Todo(_))) {
                app.right_detail = None;
            }
        }
    }
    app.needs_draw = true;
}

/// What a row of a list stands for.
#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    Todo(String),
    /// A connected source (its id).
    Source(String),
    /// A ticket (its key) of the source whose tickets show.
    Ticket(String),
    /// A question about a ticket (the key of the ask).
    Ask(String),
}

/// A piece of a list's line: text, style and maybe what a click does.
pub(super) struct Piece {
    pub text: String,
    pub style: Style,
    pub hit: Option<Hit>,
}

pub(super) fn text(text: impl Into<String>, style: Style) -> Piece {
    Piece { text: text.into(), style, hit: None }
}

pub(super) fn button(label: &str, action: Action) -> Piece {
    Piece { text: format!(" {label} "), style: fg(TEXT).bg(crate::paint::PANEL_HI), hit: Some(Hit::Do(action)) }
}

pub(super) fn primary(label: &str, action: Action) -> Piece {
    Piece { text: format!(" {label} "), style: bold(ratatui::style::Color::Black).bg(crate::paint::ACCENT), hit: Some(Hit::Do(action)) }
}

/// A line of a list. The lines of one row have the same `pick`; the first
/// of them carries the `▸` when the row is selected.
#[derive(Default)]
pub(super) struct Line {
    pub pieces: Vec<Piece>,
    /// At the right edge, when there is room.
    pub right: String,
    pub pick: Option<Pick>,
}

impl Line {
    pub fn of(pieces: Vec<Piece>) -> Line {
        Line { pieces, ..Default::default() }
    }

    pub fn row(pick: Pick, pieces: Vec<Piece>) -> Line {
        Line { pieces, pick: Some(pick), ..Default::default() }
    }

    pub fn right(mut self, text: String) -> Line {
        self.right = text;
        self
    }
}

/// Buttons with a space between them.
pub(super) fn buttons(indent: usize, buttons: Vec<Piece>) -> Line {
    let mut pieces = vec![text(" ".repeat(indent), fg(TEXT))];
    for b in buttons {
        pieces.push(b);
        pieces.push(text(" ", fg(TEXT)));
    }
    Line::of(pieces)
}

/// Words wrapped to `width`.
pub(super) fn words(out: &mut Vec<Line>, indent: usize, width: usize, words: &str, style: Style) {
    for part in canvas::wrap(words, width.saturating_sub(indent).max(1), usize::MAX) {
        out.push(Line::of(vec![text(" ".repeat(indent), style), text(part, style)]));
    }
}

/// The whole text in lines of `width`: nothing is left out. A line breaks at a
/// space, and a word that is longer than a line (a link) goes on in the next.
pub(super) fn whole(text: &str, width: usize) -> Vec<String> {
    let width = width.max(1);
    let mut out = Vec::new();
    for line in text.lines() {
        let (mut row, mut used) = (String::new(), 0);
        for c in line.chars().flat_map(|c| if c == '\t' { vec![' '; 4] } else { vec![c] }).filter(|c| !c.is_control()) {
            let w = text_width(c.encode_utf8(&mut [0; 4]));
            if used + w > width && !row.is_empty() {
                let rest = if c == ' ' { String::new() } else { row.rfind(' ').map(|at| row.split_off(at + 1)).unwrap_or_default() };
                used = text_width(&rest);
                out.push(std::mem::replace(&mut row, rest));
                if c == ' ' {
                    continue;
                }
            }
            row.push(c);
            used += w;
        }
        out.push(row);
    }
    out
}

/// The selected row of the list that shows.
fn selected(app: &App) -> Option<Pick> {
    if app.tasks.view == View::Sources { app.tasks.source_pick.clone() } else { app.tasks.selected.clone().map(Pick::Todo) }
}

/// Selects a row; the view stays. `details`: they show on the right.
pub(crate) fn pick(app: &mut App, pick: Pick, details: bool) {
    match pick {
        Pick::Todo(id) => {
            let details = details || matches!(app.right_detail, Some(RightDetail::Todo(_)));
            flows::select_todo(app, &id, details, false);
        }
        other => app.tasks.source_pick = Some(other),
    }
    app.needs_draw = true;
}

/// Tasks' main area: the tab bar and the view under it.
pub(crate) fn draw(app: &mut App, buf: &mut Buffer, area: Rect) -> Option<(u16, u16)> {
    let Some(view) = shown(app).filter(|_| area.height > 2) else {
        app.tasks.body_rect = area;
        if board_shows(app) {
            return canvas::draw(app, buf, area);
        }
        fill(buf, area.x as i32, area.y as i32, area.width as i32, area.height as i32, Style::default(), area);
        return None;
    };
    let bar = Rect::new(area.x, area.y, area.width, 1);
    let body = Rect::new(area.x, area.y + 1, area.width, area.height - 1);
    app.tasks.body_rect = body;
    tab_bar(app, buf, bar, view);
    let lines = match view {
        View::Agents => return canvas::draw(app, buf, body),
        View::People => people::lines(app, body.width as usize),
        View::Intake => intake::lines(app, body.width as usize),
        View::Sources => sources::lines(app, body.width as usize),
    };
    paint(app, buf, body, &lines);
    None
}

/// `1 People 4 · 2 Agents 31 · 3 Intake 2 · 4 Sources`: the view that shows
/// is bold and underlined. Narrow, or when the notices of the Agents view
/// need the room: only its name, and the numbers.
fn tab_bar(app: &mut App, buf: &mut Buffer, bar: Rect, view: View) {
    fill(buf, bar.x as i32, bar.y as i32, bar.width as i32, 1, Style::default().bg(PANEL), bar);
    let Some(book) = book(app) else { return };
    let open = |people: bool| book.todos.iter().filter(|t| t.archived_ms.is_none() && t.status.open() && matches!(t.level, Level::Goal | Level::Request) == people).count();
    let counts = [open(true), open(false), book.intake(crate::paths::now_ms()).len() + book.candidates().len(), app.bus.sources.as_ref().map_or(0, Vec::len)];
    let (orphans, stuck) = (book.orphans().len(), book.stuck().len());
    // The steps in review that nothing closes any more, and those that no goal or request explains: long, short and very short words.
    let noun = |n: usize, one: &str, more: &str| format!("{n} {}", if n == 1 { one } else { more });
    let mut notices = Vec::new();
    for (count, on, words, [short, tiny], action) in [
        (stuck, app.tasks.stuck, noun(stuck, "step in review waits for nobody", "steps in review wait for nobody"), [format!("{stuck} stuck"), format!("{stuck} stuck")], Action::Stuck(!app.tasks.stuck)),
        (orphans, app.tasks.orphans, noun(orphans, "step has no parent", "steps have no parent"), [format!("{orphans} no parent"), format!("{orphans}")], Action::Orphans(!app.tasks.orphans)),
    ] {
        if view == View::Agents && (count > 0 || on) {
            notices.push(([words, short, tiny].map(|w| format!("{w} · ")), if on { " All " } else { " Show " }, action));
        }
    }
    let label = |narrow: bool, i: usize, tab: View| match (narrow && tab != view, counts[i]) {
        (true, _) => format!("{}", i + 1),
        (false, 0) => format!("{} {}", i + 1, tab.label()),
        (false, n) => format!("{} {} {n}", i + 1, tab.label()),
    };
    let between = |narrow: bool| if narrow { "  " } else { " · " };
    let tabs_width = |narrow: bool| View::ALL.into_iter().enumerate().map(|(i, tab)| text_width(&label(narrow, i, tab)) + if i > 0 { text_width(between(narrow)) } else { 0 }).sum::<usize>();
    let notices_width = |short: usize| notices.iter().map(|(words, button, _)| text_width(&words[short]) + text_width(button) + 2).sum::<usize>();
    // All in words where that fits; the button's words get short first, then the tabs.
    let room = (bar.width as usize).saturating_sub(2);
    let (narrow, short) = [(false, 0), (false, 1), (true, 0), (true, 1), (true, 2)].into_iter().find(|(narrow, short)| !(bar.width < 60 && !narrow) && tabs_width(*narrow) + notices_width(*short) <= room).unwrap_or((true, 2));
    let mut hits = Vec::new();
    let mut x = bar.x as i32 + 1;
    for (i, tab) in View::ALL.into_iter().enumerate() {
        if i > 0 {
            x = put(buf, x, bar.y as i32, between(narrow), fg(MUTED).bg(PANEL), bar);
        }
        let on = tab == view;
        let label = label(narrow, i, tab);
        let style = if on { bold(SELECT).bg(PANEL).add_modifier(Modifier::UNDERLINED) } else { fg(GRAY).bg(PANEL) };
        let end = put(buf, x, bar.y as i32, &label, style, bar);
        if end > x {
            hits.push((Rect::new(x as u16, bar.y, (end - x) as u16, 1), Hit::Do(Action::Show(tab))));
        }
        x = end;
    }
    // From the right; in a very narrow bar only what fits.
    let mut right = bar.right() as i32 - 1;
    for (words, button, action) in notices {
        let words = &words[short];
        let at = right - (text_width(words) + text_width(button)) as i32;
        if at > x {
            let bx = put(buf, at, bar.y as i32, words, fg(MUTED).bg(PANEL), bar);
            let end = put(buf, bx, bar.y as i32, button, fg(TEXT).bg(crate::paint::PANEL_HI), bar);
            hits.push((Rect::new(bx as u16, bar.y, (end - bx) as u16, 1), Hit::Do(action)));
            right = at - 2;
        }
    }
    app.layout.hits.extend(hits.into_iter().map(|(r, h)| (r, crate::dialogs::Hit::Tasks(h))));
}

/// Draws a list from its scroll offset and registers its clicks.
fn paint(app: &mut App, buf: &mut Buffer, area: Rect, lines: &[Line]) {
    fill(buf, area.x as i32, area.y as i32, area.width as i32, area.height as i32, Style::default(), area);
    let (height, chosen) = (area.height as usize, selected(app));
    let mut picks: Vec<Pick> = Vec::new();
    for pick in lines.iter().filter_map(|l| l.pick.as_ref()) {
        if picks.last() != Some(pick) {
            picks.push(pick.clone());
        }
    }
    let max = lines.len().saturating_sub(height);
    let mut scroll = app.tasks.list_scroll.min(max);
    if std::mem::take(&mut app.tasks.list_follow)
        && let Some(first) = lines.iter().position(|l| l.pick.is_some() && l.pick == chosen)
    {
        let last = lines.iter().rposition(|l| l.pick == chosen).unwrap_or(first);
        if first < scroll {
            scroll = first;
        } else if last >= scroll + height {
            scroll = (last + 1).saturating_sub(height).min(first);
        }
        // The headings above the first row come along.
        if picks.first() == chosen.as_ref() {
            scroll = 0;
        }
    }
    app.tasks.list_scroll = scroll;
    app.tasks.picks = picks;
    let mut hits = Vec::new();
    let mut before = lines[..scroll].iter().rev().find_map(|l| l.pick.clone());
    for (i, line) in lines.iter().skip(scroll).take(height).enumerate() {
        let y = area.y as i32 + i as i32;
        let on = line.pick.is_some() && line.pick == chosen;
        if on {
            fill(buf, area.x as i32, y, area.width as i32, 1, Style::default().bg(USER_BG), area);
        }
        let shade = |style: Style| if on && style.bg.is_none() { style.bg(USER_BG) } else { style };
        if let Some(pick) = &line.pick {
            // The whole line; a button on it is found first.
            hits.push((Rect::new(area.x, y as u16, area.width, 1), Hit::Pick(pick.clone())));
            if on && before.as_ref() != Some(pick) {
                put(buf, area.x as i32, y, "▸", bold(SELECT).bg(USER_BG), area);
            }
            before = Some(pick.clone());
        }
        let right_w = if line.right.is_empty() { 0 } else { text_width(&line.right) as i32 + 1 };
        let right_w = if right_w * 3 > area.width as i32 { 0 } else { right_w };
        let limit = area.right() as i32 - 1 - right_w;
        let mut x = area.x as i32 + 1;
        for piece in &line.pieces {
            let end = put(buf, x, y, &truncate(&piece.text, (limit - x).max(0) as usize), shade(piece.style), area);
            if let Some(hit) = &piece.hit
                && end > x
            {
                hits.push((Rect::new(x as u16, y as u16, (end - x) as u16, 1), hit.clone()));
            }
            x = end;
        }
        if right_w > 0 {
            put(buf, limit + 1, y, &line.right, shade(fg(MUTED)), area);
        }
    }
    if max > 0 {
        let more = format!(" {} {}/{} ", if scroll < max { "↓" } else { "↑" }, scroll + 1, max + 1);
        put(buf, area.right() as i32 - text_width(&more) as i32, area.bottom() as i32 - 1, &more, fg(MUTED).bg(PANEL), area);
    }
    // Buttons before the lines they stand on: the first hit under the pointer counts.
    hits.sort_by_key(|(_, h)| matches!(h, Hit::Pick(_)));
    app.layout.hits.extend(hits.into_iter().map(|(r, h)| (r, crate::dialogs::Hit::Tasks(h))));
}

/// Scrolls the list that shows (positive: down).
pub(crate) fn scroll(app: &mut App, rows: i32) {
    app.tasks.list_scroll = app.tasks.list_scroll.saturating_add_signed(rows as isize);
    app.needs_draw = true;
}

/// A mouse event in the main area while a list shows (presses on its rows
/// and buttons are hits).
pub(crate) fn mouse(app: &mut App, mouse: MouseEvent) {
    match mouse.kind {
        MouseEventKind::ScrollUp => scroll(app, -3),
        MouseEventKind::ScrollDown => scroll(app, 3),
        _ => {}
    }
}

/// A key while the main area has the keyboard.
pub(crate) fn key(app: &mut App, key: KeyEvent) -> bool {
    let Some(view) = shown(app) else { return canvas::key(app, key) };
    if let KeyCode::Char(c @ '1'..='4') = key.code
        && !key.modifiers.intersects(Modifiers::CONTROL | Modifiers::ALT)
    {
        show(app, View::ALL[c as usize - '1' as usize]);
        return true;
    }
    match view {
        View::Agents => canvas::key(app, key),
        View::People => people::key(app, key) || list_key(app, key),
        View::Intake => intake::key(app, key) || list_key(app, key),
        View::Sources => sources::key(app, key) || list_key(app, key),
    }
}

/// Moves the selection by `step` rows of the list as last drawn.
fn walk(app: &mut App, step: isize) {
    let last = app.tasks.picks.len().saturating_sub(1);
    let at = selected(app).and_then(|s| app.tasks.picks.iter().position(|p| *p == s));
    let next = match at {
        Some(at) => at.saturating_add_signed(step).min(last),
        None if step < 0 => last,
        None => 0,
    };
    walk_to(app, next);
}

/// Selects the line `at` of the list, if there is one.
fn walk_to(app: &mut App, at: usize) {
    if let Some(to) = app.tasks.picks.get(at).cloned() {
        pick(app, to, false);
        app.tasks.list_follow = true;
    }
}

/// The keys that every list has.
fn list_key(app: &mut App, key: KeyEvent) -> bool {
    if key.modifiers.intersects(Modifiers::CONTROL | Modifiers::ALT) {
        return false;
    }
    let todo = app.tasks.selected.clone().filter(|_| app.tasks.view != View::Sources);
    match key.code {
        KeyCode::Up => walk(app, -1),
        KeyCode::Down => walk(app, 1),
        KeyCode::Home => walk_to(app, 0),
        KeyCode::End => walk_to(app, app.tasks.picks.len().saturating_sub(1)),
        KeyCode::PageUp => app.tasks.detail_scroll = app.tasks.detail_scroll.saturating_sub(10),
        KeyCode::PageDown => app.tasks.detail_scroll = app.tasks.detail_scroll.saturating_add(10),
        KeyCode::Char('/') if app.side_view == crate::side::SideView::Sessions && app.doc.ui.sidebar_visible => {
            app.tasks.filter_active = true;
            app.set_focus(crate::app::Focus::Sidebar);
        }
        KeyCode::Esc if app.tasks.selected.is_some() || app.tasks.source_pick.is_some() || matches!(app.right_detail, Some(RightDetail::Todo(_))) => {
            app.tasks.source_pick = None;
            flows::run(app, Action::CloseDetail);
        }
        _ => {
            let Some(id) = todo else { return false };
            match key.code {
                KeyCode::Enter => pick(app, Pick::Todo(id), true),
                KeyCode::Char(' ') => flows::run(app, Action::Peek(id)),
                KeyCode::Char('e' | 'E') => flows::run(app, Action::EditBody(id)),
                KeyCode::Char('r' | 'R') => flows::run(app, Action::Ask(super::Ask::RenameTodo(id))),
                KeyCode::Delete => flows::run(app, Action::ConfirmCancel(id)),
                _ => return false,
            }
        }
    }
    true
}

/// A todo that leaves the list that shows: the row after it (else the one
/// before) is selected.
pub(crate) fn leave(app: &mut App, id: &str) {
    let gone = Pick::Todo(id.to_owned());
    let at = app.tasks.picks.iter().position(|p| *p == gone);
    let next = at.and_then(|at| app.tasks.picks.get(at + 1).or_else(|| at.checked_sub(1).and_then(|b| app.tasks.picks.get(b)))).cloned();
    app.tasks.picks.retain(|p| *p != gone);
    if app.tasks.selected.as_deref() != Some(id) {
        return;
    }
    match next {
        Some(next) => {
            pick(app, next, false);
            app.tasks.list_follow = true;
        }
        None => flows::run(app, Action::CloseDetail),
    }
}

/// `4 min`, `3 h`, `12 d`: how long ago.
/// How long ago; the demo's clock stands at its book's newest change, so its
/// ages stay as they are.
pub(super) fn age(app: &App, ms: u64) -> String {
    let newest = || book::book(app).and_then(|b| b.todos.iter().map(|t| t.updated_ms).max());
    let now = if app.demo { newest() } else { None }.unwrap_or_else(crate::paths::now_ms);
    span(now.saturating_sub(ms))
}

pub(super) fn span(ms: u64) -> String {
    match ms / 60_000 {
        0 => "less than a minute".into(),
        m @ 1..=59 => format!("{m} min"),
        m @ 60..=1_439 => format!("{} h", m / 60),
        m => format!("{} d", m / 1_440),
    }
}

/// Who a todo came from and who wrote it down, when that was not you.
pub(super) fn asked_by(app: &App, todo: &canvas_model::todos::Todo) -> Option<String> {
    let recorder = (!todo.created_by.is_person()).then(|| match todo.created_by.session.as_deref().and_then(|s| app.doc.node(s)) {
        Some(node) => node.name.clone(),
        None => todo.created_by.label(),
    });
    let person = todo.requested_by.as_ref().map(|r| match (r.person.is_empty(), r.source.is_empty()) {
        (false, false) => format!("{} · {}", r.person, r.source),
        (false, true) => r.person.clone(),
        (true, _) => r.source.clone(),
    });
    let person = person.filter(|p| !p.is_empty());
    if let Some(via) = todo.requested_by.as_ref().map(|r| r.via.as_str()).filter(|v| !v.is_empty()) {
        // It names the session itself.
        return Some(person.into_iter().chain([format!("handed over by {via}")]).collect::<Vec<_>>().join(" · "));
    }
    match (person, recorder) {
        (Some(person), Some(recorder)) => Some(format!("{person} · recorded by {recorder}")),
        (Some(person), None) => Some(person),
        (None, Some(recorder)) => Some(format!("recorded by {recorder}")),
        (None, None) => None,
    }
}

/// The book, and which of its todos the sidebar's filters let through.
pub(super) fn filtered(app: &App) -> Option<(&TodoBook, super::layout::Filter<'_>)> {
    book::book(app).map(|b| (b, canvas::filter(app)))
}
