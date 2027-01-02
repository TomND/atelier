//! A view of the canvas terminal. Only the optional composer needs delivery state.
use std::time::{Duration, Instant};
use crate::app::{App, Focus};
use crate::protocol::{ClientMsg, Input, Key, SUBMIT_AFTER_PASTE_MS};
use crate::spaces::Space;
use super::{Action, TellKind, data, mentions, tell};
use ratatui::layout::Rect;

#[derive(Clone, Debug)]
pub(super) struct Delivery {
    pub id: String,
    factory: String,
    draft: String,
    feedback: bool,
    paste: Option<(Instant, u64)>,
}

pub(crate) fn id(app: &App) -> Option<&str> {
    let chat = &data::current(app)?.chat;
    chat.terminal.then_some(chat.session.as_str())
}

pub(crate) fn panel(app: &App) -> Option<&str> {
    if app.space != Space::Works || !app.works.chat_open || app.right_detail.is_some() { return None; }
    id(app)
}

pub(crate) fn full(app: &App) -> bool { panel(app).is_some() && !app.works.chat_side }

fn header(app: &App, width: u16) -> super::rows::Rows {
    let mut head = super::rows::Rows::new(width);
    head.title("Factory lead", buttons(app, panel(app).unwrap_or_default()));
    head
}

pub(crate) fn terminal_area(app: &App, canvas: Rect) -> Rect {
    let room = canvas.height.saturating_sub(tell::height(app, canvas));
    let top = (header(app, canvas.width).len() as u16).min(room.saturating_sub(3));
    Rect { y: canvas.y + top, height: room - top, ..canvas }
}

pub(crate) fn draw_full(app: &mut App, buf: &mut ratatui::buffer::Buffer, canvas: Rect) -> Option<(u16, u16)> {
    let head = header(app, canvas.width);
    let screen = app.works.screen;
    let selected = app.works.selected.remove(&screen);
    let scroll = app.works.scroll.remove(&screen);
    let top = terminal_area(app, canvas).y - canvas.y;
    super::rows::draw(app, buf, Rect { height: top, ..canvas }, &head);
    if let Some(id) = selected { app.works.selected.insert(screen, id); }
    if let Some(row) = scroll { app.works.scroll.insert(screen, row); }
    let height = tell::height(app, canvas);
    if height == 0 { return None; }
    tell::draw(app, buf, Rect { y: canvas.bottom() - height, height, ..canvas })
}

pub(super) fn buttons(app: &App, id: &str) -> Vec<super::rows::Button> {
    use super::rows::Button;
    let mut buttons = vec![Button::new(if app.owned_alive(id) { "Focus" } else { "Start / Resume" }, Action::LeadStart)];
    buttons.push(if full(app) { Button::new("Side panel", Action::LeadPanel(true)) } else { Button::new("Full screen", Action::Chat(true)) });
    buttons.push(Button::new("Show box", Action::ViewNode(id.into())));
    buttons.push(Button::new("Close", Action::LeadPanel(false)));
    buttons
}

pub(super) fn focus(app: &mut App) {
    if app.works.chat_open && id(app).is_some() { app.right_detail = None; }
    if let Some(id) = panel(app).map(str::to_owned) {
        app.focused_term = Some(id.clone());
        if app.owned_alive(&id) && app.works.tell.input.text.is_empty() {
            app.works.tell.active = false;
            app.set_focus(Focus::Terminal);
        }
    } else if app.space == Space::Works && app.focus == Focus::Terminal { app.set_focus(Focus::Canvas); }
}

pub(crate) fn close(app: &mut App) {
    let action = if app.works.chat_side { Action::LeadPanel(false) } else { Action::Chat(false) };
    super::run(app, action);
}

pub(super) fn start(app: &mut App, words: Option<&str>) {
    let Some(page) = data::current(app) else { return app.notify("No factory selected. Select one and retry.", true) };
    let factory = page.id.clone();
    send(app, factory, words, false);
}

/// A receipt addresses the original factory even if the reader has moved on.
pub(super) fn feedback(app: &mut App, factory: String, message: &str) {
    send(app, factory, Some(message), true);
}

fn send(app: &mut App, factory: String, words: Option<&str>, feedback: bool) {
    let Some(page) = app.works.factory(&factory) else { return };
    if !page.chat.terminal || page.chat.session.is_empty() { return app.notify("No lead session. Check the configured chat agent and retry.", true) }
    let id = page.chat.session.clone();
    if feedback && (app.works.delivery.is_some() || app.has_terminal_draft(&id) || app.pending_prompts.contains_key(&id) || app.launching.contains_key(&id) || page.emergency || !page.feedback_enabled || data::off(app, page).is_some()) {
        return app.notify("Feedback saved. The lead can read it in the feedback list; no terminal input sent.", false);
    }
    if !app.connected || app.resync_terms || app.restarting.is_some() || app.reconnecting {
        return app.notify("Wait for the service to reconnect, then retry. Draft kept.", true);
    }
    if page.emergency || super::looks_only(app) { return app.notify("Lead unavailable during emergency stop or in a read-only window. Draft kept.", true); }
    if let Some(d) = &app.works.delivery {
        return app.notify(if d.paste.is_none() { "Lead is starting with your message. Draft kept until it opens." } else { "Sending: the text is in the terminal. Waiting to press Enter." }, false);
    }
    if app.launching.contains_key(&id) { return app.notify("Lead is starting. Retry when its prompt appears. Draft kept.", false); }
    let Some(node) = app.doc.node(&id) else { return app.notify("No lead box yet. Refresh the factory and retry. Draft kept.", true) };
    if node.source.as_deref() != Some("factory-lead") || node.command.is_some() { return app.notify("This session is not the factory lead. Check the canvas and retry.", true); }
    let text = words.map(|w| if feedback { w.to_owned() } else { format!("{w}\n\nThe owner looks at: {}", mentions::context(app, w)) });
    if !feedback && !app.works.chat_open { super::run(app, Action::LeadPanel(true)); }
    let mut delivery = Delivery { id: id.clone(), factory, draft: app.works.tell.input.text.clone(), feedback, paste: None };
    if app.owned_alive(&id) {
        let Some(text) = text else {
            app.show_terminal(&id);
            app.works.tell.active = false;
            return app.set_focus(Focus::Terminal);
        };
        let started = app.terms[&id].started_ms;
        if !app.queue(ClientMsg::Input { id: id.clone(), input: Input::Paste(text) }) {
            return app.notify("The terminal input queue is unavailable. Retry. Draft kept.", true);
        }
        delivery.paste = Some((app.last_input_at[&id], started));
        app.works.delivery = Some(delivery);
    } else {
        if let Some(text) = text {
            app.pending_prompts.insert(id.clone(), text);
            app.works.delivery = Some(delivery);
        }
        app.start_node(&id);
        if !app.launching.contains_key(&id) {
            let why = app.node_errors.get(&id).cloned().unwrap_or_else(|| "session could not start".into());
            failed(app, &id, &why);
        }
    }
}

pub(crate) fn failed(app: &mut App, id: &str, why: &str) {
    if app.works.delivery.as_ref().is_some_and(|d| d.id == id) {
        let feedback = app.works.delivery.take().is_some_and(|d| d.feedback);
        app.pending_prompts.remove(id);
        if feedback { return app.notify(format!("Feedback saved. Lead delivery uncertain: {why}"), true); }
        if panel(app) == Some(id) { app.set_focus(Focus::Canvas); app.works.tell.active = true; }
        app.notify(format!("Lead: {why}. Draft kept. Check the terminal, then retry."), true);
    }
}

pub(crate) fn started(app: &mut App, id: &str) {
    if app.works.delivery.as_ref().is_some_and(|d| d.id == id && d.paste.is_none()) { finish(app); }
}

fn finish(app: &mut App) {
    let Some(d) = app.works.delivery.take() else { return };
    if d.feedback { return; }
    let history = app.works.history.entry(d.factory.clone()).or_default();
    history.push(d.draft.clone());
    if history.len() > 20 { history.remove(0); }
    if app.works.factory == d.factory && app.works.tell.kind == TellKind::Chat && app.works.tell.input.text == d.draft {
        app.works.tell.input = Default::default();
    } else {
        let key = (d.factory, tell::kind_name(TellKind::Chat));
        if app.works.drafts.get(&key).is_some_and(|s| s.text == d.draft) { app.works.drafts.remove(&key); }
    }
    app.needs_draw = true;
}

pub(super) fn tick(app: &mut App, now: Instant) {
    let Some(d) = app.works.delivery.as_ref() else { return };
    let id = d.id.clone();
    if !app.connected || app.resync_terms || app.restarting.is_some() { return failed(app, &id, "service reconnecting; delivery uncertain"); }
    let Some((when, started)) = d.paste else {
        if !app.launching.contains_key(&id) { failed(app, &id, "start was not confirmed"); }
        return;
    };
    if !app.terms.get(&id).is_some_and(|t| t.alive && t.started_ms == started) { return failed(app, &id, "terminal exited before Enter"); }
    if app.last_input_at.get(&id) != Some(&when) || (!d.feedback && app.works.factory != d.factory)
        || app.works.factory(&d.factory).is_none_or(|p| p.emergency || p.chat.session != id || d.feedback && !p.feedback_enabled) {
        return failed(app, &id, "input or factory changed; Enter not sent");
    }
    if now.saturating_duration_since(when) < Duration::from_millis(SUBMIT_AFTER_PASTE_MS) { return; }
    if app.queue(ClientMsg::Input { id: id.clone(), input: Input::Key { key: Key::Enter, mods: 0 } }) { finish(app); }
    else { failed(app, &id, "Enter not sent; text may already be in the prompt"); }
}
