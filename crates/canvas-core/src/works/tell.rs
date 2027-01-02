//! One lead draft per factory. Neither Tab nor navigation can turn it into work.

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

const HINT: &str = "Talk to the lead · /read for discussion only";

#[derive(Clone, Debug)]
pub struct Tell {
    pub input: TextInput,
    pub kind: TellKind,
    /// The input has the keyboard.
    pub active: bool,
}

impl Default for Tell {
    fn default() -> Tell {
        Tell { input: TextInput::default(), kind: TellKind::Chat, active: false }
    }
}

/// The subject of a text that is on its way ([`data::busy`]).
pub(crate) const SUBJECT: &str = "tell";

/// A discussion draft must never become a live work order on navigation.
pub(super) fn chat_mode(app: &mut App, open: bool) {
    if app.works.chat_open == open { return; }
    app.works.chat_open = open;
    app.works.chat_search.clear();
    app.works.tell.active = false;
    app.works.tell.kind = TellKind::Chat;
}

pub(super) fn matches(turn: &canvas_model::works::ChatTurn, search: &str) -> bool {
    search.is_empty() || [&turn.topic, &turn.text, &turn.answer].into_iter().chain(&turn.actions).any(|s| s.to_lowercase().contains(search))
}

pub(super) fn conversation(app: &App, page: &canvas_model::works::FactoryPage, width: u16) -> (super::rows::Rows, super::rows::Rows) {
    use super::rows::Rows;
    let mut head = Rows::new(width);
    let mut body = Rows::new(width);
    let side = app.works.chat_side;
    head.title("Factory chat · Lead", vec![if side { Button::new("Full screen", Action::Chat(true)) } else { Button::new("Side panel", Action::LeadPanel(true)) },
        Button::new("Close", if side { Action::LeadPanel(false) } else { Action::Chat(false) })]);
    let mut buttons = vec![Button::new("New topic", Action::LeadInput("/topic ".into())), Button::new("Search", Action::LeadInput("/search ".into()))];
    if app.doc.node(&page.chat.session).is_some() { buttons.push(Button::new("Show box", Action::ViewNode(page.chat.session.clone()))); }
    for answered in page.answered.iter().filter(|a| a.undo && data::off(app, page).is_none()) {
        let receipt = format!("Answer {}: done by the factory lead for the owner", answered.id);
        if page.chat.turns.iter().any(|t| t.actions.contains(&receipt)) {
            buttons.push(Button::new(&format!("Undo answer · {}", answered.title), Action::Reopen(answered.id.clone())));
        }
    }
    if let Some(turn) = page.chat.turns.last().filter(|t| t.answer.is_empty()) {
        buttons.push(Button::new("Stop", Action::Send(Op::Tell { factory: page.id.clone(), kind: TellKind::Chat, text: format!("/stop {}", turn.id) })));
    }
    head.buttons(buttons);
    head.text(&format!("{} · {} · {}", page.name, page.chat.agent, page.chat.state), bold(ACCENT));
    head.text(HINT, fg(GRAY));
    if !app.works.chat_search.is_empty() { head.text(&format!("Search: {} · /search clears", app.works.chat_search), fg(GRAY)); }
    if page.chat.turns.is_empty() { body.text("Ask about a goal, a wait or the next decision. Sending starts a metered turn.", fg(TEXT)); }
    for (i, turn) in page.chat.turns.iter().rev().enumerate() {
        if !matches(turn, &app.works.chat_search) { continue; }
        if !turn.topic.is_empty() { body.text(&turn.topic, bold(ACCENT)); }
        body.heading("YOU", None, None);
        body.whole(&turn.text, fg(TEXT));
        body.heading("FACTORY", None, None);
        for receipt in &turn.actions { body.text(receipt, bold(ACCENT)); }
        let answer = if i == 0 && turn.answer.is_empty() { &page.chat.partial } else { &turn.answer };
        for line in answer.lines() { body.whole(line, fg(TEXT)); }
        body.gap();
    }
    (head, body)
}

/// Two rows: a rule (with what is below the edge) and the input.
pub fn draw(app: &mut App, buf: &mut Buffer, area: Rect) -> Option<(u16, u16)> {
    let rule = "─".repeat(area.width as usize);
    put(buf, area.x as i32, area.y as i32, &rule, fg(FAINT), area);
    let below = app.works.drawn.below.join(" · ");
    if !below.is_empty() {
        put(buf, area.x as i32 + 1, area.y as i32, &truncate(&format!(" ▼ below: {below} "), area.width.saturating_sub(2) as usize), fg(GRAY), area);
    }
    let y = area.y as i32 + 1;
    let current = data::current(app);
    let ready = current.is_some();
    let sending = !data::busy(app, SUBJECT).is_empty();
    let send = if sending { "sending…" } else { "[Send]" };
    let mut x = area.right() as i32 - 1 - text_width(send) as i32;
    let end = x;
    put(buf, x, y, send, if ready && !sending { bold(ACCENT).bg(PANEL_HI) } else { fg(MUTED) }, area);
    let mut hit = |x: i32, w: usize, action: Action| app.layout.hits.push((Rect::new(x.max(0) as u16, y as u16, w as u16, 1), crate::dialogs::Hit::Works(Hit::Do(action))));
    if ready && !sending {
        hit(x, text_width(send), Action::TellSend);
    }
    if ready && area.width >= 36 && !app.works.chat_open {
        x -= 8;
        put(buf, x, y, "[Lead]", bold(ACCENT).bg(PANEL_HI), area);
        hit(x, 6, Action::LeadPanel(true));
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
        let hint = if !ready { "Choose a factory first" } else { "Talk to the lead…" };
        put(buf, from, y, &truncate(hint, width as usize), fg(MUTED), area);
        return None;
    }
    fill(buf, from, y, width, 1, Style::default().bg(PANEL_HI), area);
    if tell.input.text.is_empty() {
        put(buf, from + 2, y, &truncate(HINT, (width - 2).max(0) as usize), fg(MUTED).bg(PANEL_HI), area);
    }
    let (visible, cursor) = tell.input.view(width as usize);
    put(buf, from, y, &visible, fg(if sending { MUTED } else { TEXT }).bg(PANEL_HI), area);
    (active && !sending).then_some(((from + cursor as i32) as u16, y as u16))
}

/// A key while the input has the keyboard: everything is text but Enter,
/// Tab and Esc (and what the input does not know, such as F6).
pub fn key(app: &mut App, key: &KeyEvent) -> bool {
    match key.code {
        KeyCode::Char('v' | 'V') if key.modifiers.contains(crate::input::Modifiers::CONTROL) && app.platform.clipboard_has_image() && super::lead_target(app).is_some() => app.lead_upload(Vec::new()),
        KeyCode::Esc => app.works.tell.active = false,
        KeyCode::Enter => submit(app),
        KeyCode::Tab | KeyCode::BackTab => {}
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
    let Some(page) = data::current(app) else { return };
    let factory = page.id.clone();
    if data::is_now(app) {
        if text == "/search" || text.starts_with("/search ") {
            app.works.chat_search = text[7..].trim().to_lowercase();
            app.works.tell.input = Default::default();
            app.works.scroll.insert(app.works.screen, 0);
            return;
        }
        if page.chat.agent.is_empty() || data::off(app, page).is_some() || page.emergency {
            return app.notify("Factory chat is unavailable. Check Health.", true);
        }
        if page.chat.turns.last().is_some_and(|turn| turn.answer.is_empty()) {
            return app.notify("The factory is still answering.", false);
        }
    }
    let op = Op::Tell { factory, kind:TellKind::Chat, text };
    if super::looks_only(app) && op.decides() {
        return app.notify(super::NOT_HERE, true);
    }
    if data::send(app, op) && !app.works.chat_open {
        super::run(app, Action::LeadPanel(true));
    }
}

/// The rule button of other screens.
pub(crate) fn rule_button() -> Button {
    Button::new("+ Rule: tell the factory", Action::TellStart(Some(TellKind::Rule)))
}
