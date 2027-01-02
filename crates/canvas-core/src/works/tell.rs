//! The Factory composer. What is typed goes out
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
use crate::input::{KeyCode, KeyEvent, Modifiers};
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
        TellKind::Chat => "Chat",
    }
}

/// What the factory does with it.
fn meaning(kind: TellKind) -> &'static str {
    match kind {
        TellKind::Live => "Work that starts first, while you wait",
        TellKind::Task => "Work that goes into the queue",
        TellKind::Question => "An agent answers it. Nothing is changed",
        TellKind::Rule => "It goes into the rules that all agents follow",
        TellKind::Chat => "Talk to the lead · /read for discussion only · /request to queue directly",
    }
}

#[derive(Clone, Debug)]
pub struct Tell {
    pub input: TextInput,
    pub kind: TellKind,
    /// The input has the keyboard.
    pub active: bool,
    history: usize,
    saved: String,
}

impl Default for Tell {
    fn default() -> Tell {
        Tell { input: TextInput::default(), kind: TellKind::Live, active: false, history: 0, saved: String::new() }
    }
}

/// The subject of a text that is on its way ([`data::busy`]).
pub(crate) const SUBJECT: &str = "tell";

pub(super) fn available(app: &App) -> bool {
    data::current(app).is_some_and(|p| !p.chat.agent.is_empty())
}

pub(super) fn default_kind(app: &mut App) {
    destination(app, if available(app) { TellKind::Chat } else { TellKind::Live });
}

pub(super) fn topic(app: &App) -> String {
    if app.works.tell.kind == TellKind::Chat && let Some(id) = super::lead::id(app) { return id.into(); }
    app.works.factory.clone()
}

pub(super) fn park(app: &mut App) {
    let key = topic(app);
    let tell = &mut app.works.tell;
    tell.history = 0;
    tell.saved.clear();
    if !tell.input.text.is_empty() {
        app.works.drafts.insert((key, kind_name(tell.kind)), std::mem::take(&mut tell.input));
    }
}

pub(super) fn switch_factory(app: &mut App, factory: String) {
    park(app);
    app.works.factory = factory;
    app.works.tell.active = false;
    app.works.tell.kind = if available(app) { TellKind::Chat } else { TellKind::Live };
    restore(app);
}

pub(super) fn restore(app: &mut App) {
    let key = (topic(app), kind_name(app.works.tell.kind));
    app.works.tell.input = app.works.drafts.remove(&key).unwrap_or_default();
}

pub(super) fn destination(app: &mut App, kind: TellKind) {
    if app.works.tell.kind == kind { return; }
    park(app);
    app.works.tell.kind = kind;
    restore(app);
}

/// A discussion draft must never become a live work order on navigation.
pub(super) fn chat_mode(app: &mut App, open: bool) {
    if open { destination(app, TellKind::Chat); }
    if app.works.chat_open == open { return; }
    app.works.chat_open = open;
    app.works.chat_search.clear();
    app.works.tell.active = false;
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
    head.text(meaning(TellKind::Chat), fg(GRAY));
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

fn wrapped(input: &TextInput, width: u16) -> (Vec<String>, usize, usize) {
    let max = width.saturating_sub(22).max(1) as usize;
    let mut lines = vec![String::new()];
    let (mut x, mut caret) = (0, None);
    for (i, c) in input.text.chars().enumerate() {
        let cells = text_width(c.encode_utf8(&mut [0; 4]));
        if c != '\n' && x > 0 && x + cells > max { lines.push(String::new()); x = 0; }
        if i == input.cursor { caret = Some((lines.len() - 1, x)); }
        if c == '\n' { lines.push(String::new()); x = 0; } else { lines.last_mut().unwrap().push(c); x += cells; }
    }
    let (row, col) = caret.unwrap_or((lines.len() - 1, x));
    (lines, row, col)
}

pub(super) fn height(app: &App, area: Rect) -> u16 {
    if area.height < 8 { return 0; }
    if app.works.tell.kind != TellKind::Chat { return 2; }
    let lines = wrapped(&app.works.tell.input, area.width).0.len();
    let extra = if super::lead::id(app).is_some() { 3 } else { 1 };
    (extra + lines.min(8) as u16).min(area.height - 6)
}

fn quick(app: &mut App, buf: &mut Buffer, area: Rect) -> Option<(u16, u16)> {
    if super::lead::id(app).is_some() { return composer(app, buf, area); }
    let page = data::current(app)?;
    let chat = &page.chat;
    let busy = !data::busy(app, SUBJECT).is_empty();
    let status = if app.works.uploads.contains_key(&page.id) { "⋯ Attaching" } else if busy { "⋯ Sending" } else if page.emergency { "■ Emergency stop" }
        else if chat.terminal && app.launching.contains_key(&chat.session) { "⋯ Starting" }
        else if chat.terminal && app.owned_alive(&chat.session) { "▶ Terminal" }
        else if chat.terminal { "○ Send to start or resume" }
        else if chat.state.is_empty() { "○ Ready" } else { chat.state.as_str() };
    let latest = if chat.partial.is_empty() { chat.turns.iter().rev().find(|t| !t.answer.is_empty()).map_or("", |t| t.answer.as_str()) } else { &chat.partial };
    let fold = if app.works.chat_side { "▾" } else { "▸" };
    let preview = super::mentions::suggestion(app).map_or_else(|| super::rows::clean(latest), |(_, id, label)| format!("Tab: {id}  {label}"));
    let summary = if chat.terminal && !app.owned_alive(&chat.session) && let Some(why) = app.node_errors.get(&chat.session) {
        format!("{fold} Lead · ! {why} · Send to retry")
    } else { format!("{fold} Lead · {status}  {preview}") };
    let (x, y) = (i32::from(area.x), i32::from(area.y));
    let width = area.width.saturating_sub(22).max(1);
    let input = &app.works.tell.input;
    let (lines, row, col) = wrapped(input, area.width);
    let visible = area.height.saturating_sub(1) as usize;
    let start = (row + 1).saturating_sub(visible);
    let mut hit = |r, a| app.layout.hits.push((r, crate::dialogs::Hit::Works(Hit::Do(a))));
    put(buf, x + 1, y, &truncate(&summary, area.width.saturating_sub(2) as usize), bold(ACCENT), area);
    hit(Rect::new(area.x, area.y, area.width, 1), Action::LeadPanel(!app.works.chat_side));
    fill(buf, x + 1, y + 1, i32::from(width) + 3, visible as i32, Style::default().bg(PANEL_HI), area);
    hit(Rect::new(area.x, area.y + 1, width + 4, visible as u16), Action::TellStart(None));
    if input.text.is_empty() {
        put(buf, x + 3, y + 1, &truncate("Talk to the lead · Ctrl+L · Shift+Enter newline · @ reference", width as usize), fg(MUTED).bg(PANEL_HI), area);
    }
    for (i, line) in lines.iter().skip(start).take(visible).enumerate() {
        put(buf, x + 2, y + 1 + i as i32, line, fg(TEXT).bg(PANEL_HI), area);
    }
    if area.width >= 24 {
        let end = area.right();
        put(buf, i32::from(end) - 16, y + 1, "Chat ▾", fg(TEXT), area);
        hit(Rect::new(end - 16, area.y + 1, 6, 1), Action::TellKind(None));
        put(buf, i32::from(end) - 7, y + 1, "[Send]", bold(if busy { MUTED } else { ACCENT }), area);
        if !busy { hit(Rect::new(end - 7, area.y + 1, 6, 1), Action::TellSend); }
    }
    (app.works.tell.active && app.focus == Focus::Canvas && !busy && area.width > 3).then_some((area.x + 2 + col as u16, area.y + 1 + (row - start) as u16))
}

fn composer(app: &mut App, buf: &mut Buffer, area: Rect) -> Option<(u16, u16)> {
    if area.height < 2 || area.width < 8 { return None; }
    let id = topic(app);
    let busy = app.works.delivery.contains_key(&id);
    let receipt = app.works.receipts.get(&id);
    let error = receipt.is_some_and(|r| r.error);
    let input = &app.works.tell.input;
    let mut controls = Vec::new();
    let mut button = |x: u16, y: u16, label: &str, action: Action| {
        let rect = Rect::new(x, y, text_width(label) as u16, 1).intersection(area);
        if rect.width > 0 { controls.push((rect, label.to_owned(), action)); }
    };
    let x = area.x + 1;
    let y = area.y;
    let context = super::lead::context(app);
    let subject = context.split(" · ").nth(1).unwrap_or(&context);
    let chip = if app.works.no_context.contains(&id) { "+ Add context".into() } else { format!("You look at: {subject} ×") };
    let chip = truncate(&chip, area.width.saturating_sub(30).max(8) as usize);
    button(x, y, &chip, Action::LeadContext);
    button(x + text_width(&chip) as u16 + 2, y, "@ Reference", Action::LeadReference);
    if area.width >= 40 { button(area.right() - 13, y, "Preview text", Action::LeadPreview); }
    let (lines, row, col) = wrapped(input, area.width);
    let visible = area.height.saturating_sub(3).max(1) as usize;
    let start = (row + 1).saturating_sub(visible);
    let width = area.width.saturating_sub(12).max(1);
    let edit = Rect::new(x, y + 1, width, visible as u16);
    fill(buf, x.into(), (y + 1).into(), width.into(), visible as i32, Style::default().bg(PANEL_HI), area);
    app.layout.hits.push((edit, crate::dialogs::Hit::Works(Hit::Do(Action::TellStart(Some(TellKind::Chat))))));
    if input.text.is_empty() { put(buf, (x + 1).into(), (y + 1).into(), "Talk to the lead · Ctrl+L", fg(MUTED).bg(PANEL_HI), edit); }
    for (i, line) in lines.iter().skip(start).take(visible).enumerate() {
        put(buf, (x + 1).into(), i32::from(y) + 1 + i as i32, line, fg(TEXT).bg(PANEL_HI), edit);
    }
    if area.width >= 14 { button(area.right() - 9, y + 1, if busy { "Typing…" } else if error { "Retry ↵" } else { "Send ↵" }, Action::TellSend); }
    if area.height >= 3 {
        let note = if !app.connected { "! Offline · Draft kept" } else if app.works.uploads.contains_key(&id) { "⋯ Attaching" }
            else if input.text.chars().count() > LONGEST { "! Over 2000 characters · Shorten or attach a file" }
            else if let Some(r) = receipt { &r.note } else if input.text.is_empty() { "Types into the terminal" } else { "Draft saved" };
        put(buf, x.into(), (area.bottom() - 1).into(), &truncate(note, area.width.saturating_sub(2) as usize), bold(if error { crate::paint::ATTENTION } else { ACCENT }), area);
    }
    if area.height >= 4 {
        let line = area.bottom() - 2;
        if let Some((_, tag, title)) = super::mentions::suggestion(app) { put(buf, x.into(), line.into(), &format!("Tab: {tag} · {title}"), fg(TEXT), area); }
        else {
            button(x, line, "Copy draft", Action::LeadCopy);
            if area.width >= 51 { put(buf, (area.right() - 38).into(), line.into(), "Enter sends · Shift+Enter adds a line", fg(GRAY), area); }
        }
    }
    for (rect, label, action) in controls {
        put(buf, rect.x.into(), rect.y.into(), &label, bold(ACCENT).bg(PANEL_HI), rect);
        app.layout.hits.push((rect, crate::dialogs::Hit::Works(Hit::Do(action))));
    }
    (app.works.tell.active && app.focus == Focus::Canvas && !busy).then_some((x + 1 + col as u16, y + 1 + (row - start) as u16))
}

pub fn draw(app: &mut App, buf: &mut Buffer, area: Rect) -> Option<(u16, u16)> {
    if app.works.tell.kind == TellKind::Chat { return quick(app, buf, area); }
    let rule = "─".repeat(area.width as usize);
    put(buf, area.x as i32, area.y as i32, &rule, fg(FAINT), area);
    let below = app.works.drawn.below.join(" · ");
    if !below.is_empty() {
        put(buf, area.x as i32 + 1, area.y as i32, &truncate(&format!(" ▼ below: {below} "), area.width.saturating_sub(2) as usize), fg(GRAY), area);
    }
    let y = area.y as i32 + 1;
    let current = data::current(app);
    let ready = current.is_some();
    let can_chat = area.width >= 36 && current.is_some_and(|f| !f.chat.agent.is_empty());
    let sending = !data::busy(app, SUBJECT).is_empty();
    let kind = if app.works.reading.is_empty() { format!("{} ▾", kind_name(app.works.tell.kind)) } else { "Lead".into() };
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
    if app.works.screen == super::Screen::Overview && !app.works.chat_open && can_chat {
        x -= 8;
        put(buf, x, y, "[Chat]", bold(ACCENT).bg(PANEL_HI), area);
        hit(x, 6, Action::Chat(true));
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
    if !active && (tell.input.text.is_empty() || !app.works.reading.is_empty() && !app.works.chat_open) {
        let hint = if !ready { "Choose a factory first" } else if !app.works.reading.is_empty() { "Talk to the lead…" } else if area.width < super::overview::NORMAL { "Tell the factory…" } else { "Tell the factory: a task, a question or a rule" };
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
    let lead = app.works.tell.kind == TellKind::Chat;
    if lead && app.works.delivery.contains_key(&topic(app)) && key.code != KeyCode::Esc { return true; }
    match key.code {
        KeyCode::Char('v' | 'V') if key.modifiers.contains(Modifiers::CONTROL) && super::paste_attachment(app) => {}
        KeyCode::Esc => app.works.tell.active = false,
        KeyCode::Enter if lead && key.modifiers.contains(Modifiers::SHIFT) => text(app, "\n"),
        KeyCode::Up | KeyCode::Down if lead && data::busy(app, SUBJECT).is_empty() => history(app, key.code == KeyCode::Up),
        KeyCode::Enter => submit(app),
        KeyCode::Tab if lead && data::busy(app, SUBJECT).is_empty() && super::mentions::complete(app) => {}
        KeyCode::Tab => turn(app, 1),
        KeyCode::BackTab => turn(app, KINDS.len() - 1),
        // The text that is on its way is not changed under it.
        _ if !data::busy(app, SUBJECT).is_empty() => {}
        KeyCode::Char(c) if lead && !key.modifiers.contains(Modifiers::CONTROL) => text(app, &c.to_string()),
        _ => {
            let before = app.works.tell.input.clone();
            let taken = app.works.tell.input.handle(key);
            if app.works.tell.input.text != before.text { app.works.tell.history = 0; }
            limit(app, before);
            return taken;
        }
    }
    true
}

fn history(app: &mut App, older: bool) {
    let tell = &app.works.tell;
    let index = if older { tell.history + 1 } else { tell.history.saturating_sub(1) };
    if index == tell.history { return; }
    let value = if index == 0 { tell.saved.clone() } else {
        let Some(value) = app.works.history.get(&topic(app)).and_then(|items| items.iter().rev().nth(index - 1)).cloned()
            .or_else(|| data::current(app)?.chat.turns.iter().rev().nth(index - 1).map(|t| t.text.clone())) else { return };
        value
    };
    let tell = &mut app.works.tell;
    if tell.history == 0 { tell.saved.clone_from(&tell.input.text); }
    tell.history = index;
    tell.input.set(&value);
}

pub(crate) fn turn(app: &mut App, by: usize) {
    if !app.works.reading.is_empty() || super::lead::id(app).is_some() { return; }
    if available(app) {
        if !app.works.tell.input.text.is_empty() { return app.notify("Finish the draft before changing its destination.", false); }
        let kinds = [TellKind::Chat, TellKind::Live, TellKind::Task, TellKind::Question, TellKind::Rule];
        let at = kinds.iter().position(|k| *k == app.works.tell.kind).unwrap_or(0);
        destination(app, kinds[(at + if by == 1 { 1 } else { kinds.len() - 1 }) % kinds.len()]);
        return;
    }
    let at = KINDS.iter().position(|k| *k == app.works.tell.kind).unwrap_or(0);
    app.works.tell.kind = KINDS[(at + by) % KINDS.len()];
}

/// Preserve the owner's paragraphs only in the lead editor.
pub fn text(app: &mut App, text: &str) {
    if app.works.tell.kind == TellKind::Chat {
        let key = topic(app);
        if app.works.delivery.contains_key(&key) { return; }
        if super::lead::id(app).is_some() && app.works.tell.input.text.is_empty() {
            if app.works.reading.is_empty() { app.works.pinned_context.remove(&key); }
            super::lead::pin(app);
        }
        app.works.receipts.remove(&key);
    }
    if data::busy(app, SUBJECT).is_empty() {
        let before = app.works.tell.input.clone();
        if app.works.tell.kind == TellKind::Chat {
            app.works.tell.history = 0;
            let input = &mut app.works.tell.input;
            let clean: String = text.replace("\r\n", "\n").replace('\r', "\n").replace('\t', " ").chars().filter(|c| !c.is_control() || *c == '\n').collect();
            let pos = input.text.char_indices().nth(input.cursor).map_or(input.text.len(), |(i, _)| i);
            input.text.insert_str(pos, &clean);
            input.cursor += clean.chars().count();
        } else {
            let line = text.split(['\r', '\n']).map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>().join(" ");
            app.works.tell.input.insert(if text.contains(['\r', '\n']) { &line } else { text });
        }
        limit(app, before);
    }
}

fn limit(app: &mut App, before: TextInput) {
    let input = &mut app.works.tell.input;
    if input.text.chars().count() > LONGEST {
        if app.works.tell.kind == TellKind::Chat {
            app.notify("Over 2000 characters. Shorten the draft or paste directly into the terminal.", true);
            return;
        }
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
    if !app.works.reading.is_empty() && super::lead::id(app).is_none() && (!app.works.chat_open || app.works.tell.kind != TellKind::Chat) {
        return super::run(app, Action::LeadPanel(true));
    }
    let text = app.works.tell.input.text.trim().to_owned();
    if text.is_empty() { return app.notify("Type a message first.", false); }
    if !data::busy(app, SUBJECT).is_empty() { return app.notify("The last request is still sending. Draft kept; retry shortly.", false); }
    let Some(page) = data::current(app) else { return app.notify("Select a factory and retry. Draft kept.", true) };
    let mut kind = if page.chat.terminal { TellKind::Chat } else { app.works.tell.kind };
    let factory = page.id.clone();
    let mut text = text;
    if kind == TellKind::Chat {
        if app.works.uploads.contains_key(&topic(app)) { return app.notify("Wait for the attachment before sending.", false); }
        if text.chars().count() > LONGEST { return app.notify("Over 2000 characters. Draft kept. Shorten and retry or paste in the terminal.", true); }
        if page.chat.terminal { return super::lead::start(app, Some(&text)); }
        if text == "/search" || text.starts_with("/search ") {
            app.works.chat_search = text[7..].trim().to_lowercase();
            app.works.tell.input = Default::default();
            app.works.scroll.insert(app.works.screen, 0);
            return;
        }
        if page.chat.agent.is_empty() || data::off(app, page).is_some() || page.emergency {
            return app.notify("Factory chat is unavailable. Check Health.", true);
        }
        if let Some(request) = text.strip_prefix("/request ").filter(|_|app.works.reading.is_empty()) {
            kind = TellKind::Task;
            text = request.trim().to_owned();
        } else if page.chat.turns.last().is_some_and(|turn| turn.answer.is_empty()) {
            return app.notify("The factory is still answering.", false);
        }
    }
    let op = Op::Tell { factory, kind, text };
    if super::looks_only(app) && op.decides() {
        return app.notify(super::NOT_HERE, true);
    }
    if data::send(app, op) { app.works.tell.history = 0; }
}

/// The rule button of other screens.
pub(crate) fn rule_button() -> Button {
    Button::new("+ Rule: tell the factory", Action::TellStart(Some(TellKind::Rule)))
}
