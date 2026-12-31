//! "Tell the factory": the last two rows of the page. What is typed goes out
//! once, as the kind that stands beside it; nothing guesses the kind from the
//! words. The text stays until the service took it.

use canvas_model::works::{Op, TellKind};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Style;

use super::rows::Button;
use super::{Action, Hit, data};
use crate::app::{App, Focus};
use crate::dialogs::TextInput;
use crate::input::{KeyCode, KeyEvent};
use crate::paint::{ACCENT, FAINT, GRAY, MUTED, PANEL_HI, TEXT, bold, fg, fill, put, text_width, truncate};

/// Longest text (characters), and from where the count shows.
pub const LONGEST: usize = 2_000;
const COUNTED: usize = 1_800;

pub const KINDS: [TellKind; 4] = [TellKind::Live, TellKind::Task, TellKind::Question, TellKind::Rule];

pub fn kind_name(kind: TellKind) -> &'static str {
    match kind {
        TellKind::Live => "Do it now",
        TellKind::Task => "Task",
        TellKind::Question => "Question",
        TellKind::Rule => "Rule",
    }
}

/// What the factory does with it.
fn meaning(kind: TellKind) -> &'static str {
    match kind {
        TellKind::Live => "Work that starts first, while you wait",
        TellKind::Task => "Work that goes into the queue",
        TellKind::Question => "An agent answers it. Nothing is changed",
        TellKind::Rule => "It goes into the rules that all agents follow",
    }
}

#[derive(Clone, Debug)]
pub struct Tell {
    pub input: TextInput,
    pub kind: TellKind,
    /// The input has the keyboard.
    pub active: bool,
}

impl Default for Tell {
    fn default() -> Tell {
        Tell { input: TextInput::default(), kind: TellKind::Live, active: false }
    }
}

/// The subject of a text that is on its way ([`data::busy`]).
pub(crate) const SUBJECT: &str = "tell";

/// Two rows: a rule (with what is below the edge) and the input.
pub fn draw(app: &mut App, buf: &mut Buffer, area: Rect) -> Option<(u16, u16)> {
    let rule = "─".repeat(area.width as usize);
    put(buf, area.x as i32, area.y as i32, &rule, fg(FAINT), area);
    let below = app.works.drawn.below.join(" · ");
    if !below.is_empty() {
        put(buf, area.x as i32 + 1, area.y as i32, &truncate(&format!(" ▼ below: {below} "), area.width.saturating_sub(2) as usize), fg(GRAY), area);
    }
    let y = area.y as i32 + 1;
    let ready = data::current(app).is_some();
    let sending = !data::busy(app, SUBJECT).is_empty();
    let kind = format!("{} ▾", kind_name(app.works.tell.kind));
    let send = if sending { "sending…" } else { "[Send]" };
    let mut x = area.right() as i32 - 1 - text_width(send) as i32;
    let end = x;
    put(buf, x, y, send, if ready && !sending { bold(ACCENT).bg(PANEL_HI) } else { fg(MUTED) }, area);
    let mut hit = |x: i32, w: usize, action: Action| app.layout.hits.push((Rect::new(x.max(0) as u16, y as u16, w as u16, 1), crate::dialogs::Hit::Works(Hit::Do(action))));
    if ready && !sending {
        hit(x, text_width(send), Action::TellSend);
    }
    x -= text_width(&kind) as i32 + 2;
    put(buf, x, y, &kind, fg(TEXT), area);
    if ready {
        hit(x, text_width(&kind), Action::TellKind(None));
    }
    let count = app.works.tell.input.text.chars().count();
    if count >= COUNTED {
        let text = format!("{count} of {LONGEST}");
        x -= text_width(&text) as i32 + 2;
        put(buf, x, y, &text, fg(GRAY), area);
    }
    let from = area.x as i32 + 3;
    let width = (x - 2 - from).max(1);
    debug_assert!(end > from);
    put(buf, area.x as i32 + 1, y, "/", fg(if ready { ACCENT } else { MUTED }), area);
    hit(area.x as i32 + 1, (width + 2) as usize, if ready { Action::TellStart(None) } else { Action::Say("Choose a factory first.".into()) });
    let tell = &app.works.tell;
    let active = tell.active && app.focus == Focus::Canvas && ready;
    if tell.input.text.is_empty() && !active {
        let hint = if !ready { "Choose a factory first" } else if area.width < super::overview::NORMAL { "Tell the factory…" } else { "Tell the factory: a task, a question or a rule" };
        put(buf, from, y, &truncate(hint, width as usize), fg(MUTED), area);
        return None;
    }
    fill(buf, from, y, width, 1, Style::default().bg(PANEL_HI), area);
    if tell.input.text.is_empty() {
        put(buf, from + 2, y, &truncate(meaning(tell.kind), (width - 2).max(0) as usize), fg(MUTED).bg(PANEL_HI), area);
    }
    let (visible, cursor) = tell.input.view(width as usize);
    put(buf, from, y, &visible, fg(if sending { MUTED } else { TEXT }).bg(PANEL_HI), area);
    (active && !sending).then_some(((from + cursor as i32) as u16, y as u16))
}

/// A key while the input has the keyboard: everything is text but Enter,
/// Tab and Esc (and what the input does not know, such as F6).
pub fn key(app: &mut App, key: &KeyEvent) -> bool {
    match key.code {
        KeyCode::Esc => app.works.tell.active = false,
        KeyCode::Enter => submit(app),
        KeyCode::Tab => turn(app, 1),
        KeyCode::BackTab => turn(app, KINDS.len() - 1),
        // The text that is on its way is not changed under it.
        _ if !data::busy(app, SUBJECT).is_empty() => {}
        _ => {
            let before = app.works.tell.input.clone();
            let taken = app.works.tell.input.handle(key);
            limit(app, before);
            return taken;
        }
    }
    true
}

pub(crate) fn turn(app: &mut App, by: usize) {
    let at = KINDS.iter().position(|k| *k == app.works.tell.kind).unwrap_or(0);
    app.works.tell.kind = KINDS[(at + by) % KINDS.len()];
}

/// A paste or IME text: one line.
pub fn text(app: &mut App, text: &str) {
    if data::busy(app, SUBJECT).is_empty() {
        let before = app.works.tell.input.clone();
        let line = text.split(['\r', '\n']).map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
        app.works.tell.input.insert(if text.contains(['\r', '\n']) { &line } else { text });
        limit(app, before);
    }
}

fn limit(app: &mut App, before: TextInput) {
    let input = &mut app.works.tell.input;
    if input.text.chars().count() > LONGEST {
        // What fits stays, also of one long paste.
        if before.text.chars().count() >= LONGEST {
            *input = before;
        } else {
            input.text = input.text.chars().take(LONGEST).collect();
            input.cursor = input.cursor.min(LONGEST);
        }
        app.notify(format!("At most {LONGEST} characters. Put more in a note."), false);
    }
}

/// Enter: sends the text once. It stays until the service took it.
pub fn submit(app: &mut App) {
    let text = app.works.tell.input.text.trim().to_owned();
    if text.is_empty() || !data::busy(app, SUBJECT).is_empty() {
        return;
    }
    let Some(factory) = data::current(app).map(|f| f.id.clone()) else { return };
    let op = Op::Tell { factory, kind: app.works.tell.kind, text };
    if super::looks_only(app) && op.decides() {
        return app.notify(super::NOT_HERE, true);
    }
    data::send(app, op);
}

/// The rule button of other screens.
pub(crate) fn rule_button() -> Button {
    Button::new("+ Rule: tell the factory", Action::TellStart(Some(TellKind::Rule)))
}
