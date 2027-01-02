//! A view of the canvas terminal. Only the optional composer needs delivery state.
use std::time::{Duration, Instant};
use crate::app::{App, Focus};
use crate::protocol::{ClientMsg, Input, Key, SUBMIT_AFTER_PASTE_MS};
use crate::spaces::Space;
use super::{Action, TellKind, data, mentions, tell};
use ratatui::layout::Rect;

#[derive(Clone, Debug)]
pub(super) struct Delivery {
    feedback: bool,
    factory: String,
    draft: String,
    waiting: Option<String>,
    since: Instant,
    sent_ms: u64,
    echoed: bool,
    paste: Option<(Instant, u64)>,
}

#[derive(Clone, Debug)]
pub(super) struct Receipt {
    pub note: String,
    pub error: bool,
    recover: Option<String>,
    answer: Option<AnswerWatch>,
}

#[derive(Clone, Debug)]
struct AnswerWatch {
    sent: Instant,
    sent_ms: u64,
    words: String,
    checked: u64,
    reading: bool,
    next: Instant,
}

pub(super) fn pin(app: &mut App) {
    let key = tell::topic(app);
    if !app.works.no_context.contains(&key) && !app.works.pinned_context.contains_key(&key) {
        let context = mentions::context(app, "");
        app.works.pinned_context.insert(key, context);
    }
}

pub(super) fn context(app: &App) -> String {
    app.works.pinned_context.get(&tell::topic(app)).cloned().unwrap_or_else(|| mentions::context(app, ""))
}

pub(super) fn plain(app: &App) -> String {
    let words = &app.works.tell.input.text;
    if app.works.no_context.contains(&tell::topic(app)) { return words.clone(); }
    let mut parts = vec![context(app)];
    mentions::references(app, words, &mut parts);
    format!("{words}\n\nThe owner looks at: {}", parts.join(" · "))
}

fn receipt(app: &mut App, id: &str, note: String, error: bool, recover: Option<String>) {
    app.works.receipts.insert(id.into(), Receipt { note, error, recover, answer: None });
    app.needs_draw = true;
}

pub(super) fn stop(app: &mut App) {
    let Some(id) = panel(app).map(str::to_owned) else { return };
    if app.owned_alive(&id) && app.queue(ClientMsg::Input { id: id.clone(), input: Input::Key { key: Key::Esc, mods: 0 } }) {
        receipt(app, &id, "■ Interrupt sent · Factory unchanged".into(), false, None);
    }
}

pub(crate) fn find(app: &mut App, id: &str, query: &str) -> Result<(), String> {
    let view = app.views.get(id).filter(|_| panel(app) == Some(id)).ok_or("No terminal output available")?;
    if query.is_empty() { return Err("Enter text to find".into()); }
    let lower = query.to_lowercase();
    let mut lines: Vec<_> = (0..view.lines.len()).map(|i| view.row_cells(i).concat()).filter(|s| s.to_lowercase().contains(&lower)).collect();
    if lines.is_empty() { lines.push("No matches on this screen".into()); }
    super::info(app, "Find in terminal", lines);
    Ok(())
}

pub(crate) fn id(app: &App) -> Option<&str> {
    let page = data::current(app)?;
    if !page.chat.terminal { return None; }
    Some(app.works.thread.get(&page.id).map_or(page.chat.session.as_str(), String::as_str))
}

pub(crate) fn panel(app: &App) -> Option<&str> {
    if app.space != Space::Works || !app.works.chat_open || app.right_detail.is_some() { return None; }
    id(app)
}

pub(crate) fn full(app: &App) -> bool { panel(app).is_some() && !app.works.chat_side }

fn header(app: &App, width: u16) -> super::rows::Rows {
    let mut head = super::rows::Rows::new(width);
    let id = panel(app).unwrap_or_default();
    let status = if !app.connected { "! Offline" } else if app.owned_alive(id) { "● Connected" } else if app.launching.contains_key(id) { "⋯ Starting" } else { "○ Not connected" };
    head.title(&format!(">_ Factory lead · {status}"), buttons(app, id));
    let updated = data::current(app).map_or(0, |p| p.chat.context_ms);
    let name = app.doc.node(id).map(|n| n.name.strip_prefix("Factory lead · ").unwrap_or(&n.name)).filter(|s| !s.trim().is_empty());
    let thread = name.map(|s| crate::paint::truncate(&super::rows::clean(s), 24)).unwrap_or_else(|| id.chars().take(8).collect());
    let age = if updated == 0 { "Context age unknown".into() } else { format!("Context {} ago", crate::paths::format_age(updated, data::now(app))) };
    use super::rows::Button;
    let mut controls = vec![Button::new("Find", Action::LeadFind)];
    if !app.owned_alive(id) && !app.launching.contains_key(id) { controls.push(Button::new("Start / Resume", Action::LeadStart)); }
    controls.push(Button::new("■ Stop turn", Action::LeadStop).off_when(!app.owned_alive(id), "The terminal is not running."));
    head.title(&format!("Private · {thread} · {age}"), controls);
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
    let previous = std::mem::take(&mut app.works.drawn);
    let reveal = app.works.reveal;
    let scroll = app.works.scroll.remove(&screen);
    let top = terminal_area(app, canvas).y - canvas.y;
    super::rows::draw(app, buf, Rect { height: top, ..canvas }, &head);
    if !full(app) { app.works.drawn = previous; }
    app.works.reveal = reveal;
    if let Some(id) = selected { app.works.selected.insert(screen, id); }
    if let Some(row) = scroll { app.works.scroll.insert(screen, row); }
    let height = tell::height(app, canvas);
    if height == 0 { return None; }
    tell::draw(app, buf, Rect { y: canvas.bottom() - height, height, ..canvas })
}

pub(super) fn buttons(app: &App, _id: &str) -> Vec<super::rows::Button> {
    use super::rows::Button;
    vec![Button::new("Threads", Action::Threads),
        if full(app) { Button::new("Side panel", Action::LeadPanel(true)) } else { Button::new("Full screen ↗", Action::Chat(true)) },
        Button::new("Close", Action::LeadPanel(false))]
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
    let Some(id) = id(app).filter(|s| !s.is_empty()).map(str::to_owned) else { return app.notify("No lead session. Check the configured chat agent and retry.", true) };
    send(app, factory, id, words.map(|_| plain(app)), false);
}

/// A storage receipt belongs to the report's factory even after navigation.
pub(super) fn feedback(app: &mut App, factory: String, message: &str) {
    let Some(page) = app.works.factory(&factory) else { return };
    let id = page.chat.session.clone();
    if !page.chat.terminal || !page.feedback_enabled || page.emergency || data::off(app,page).is_some()
        || app.works.delivery.contains_key(&id) || app.has_terminal_draft(&id) || app.pending_prompts.contains_key(&id) || app.launching.contains_key(&id) {
        return app.notify("Feedback saved. The lead can read it in the feedback list; no terminal input sent.", false);
    }
    send(app, factory, id, Some(message.into()), true);
}

fn send(app: &mut App, factory: String, id: String, text: Option<String>, feedback: bool) {
    let Some(page) = app.works.factory(&factory) else { return };
    if !app.connected || app.resync_terms || app.restarting.is_some() || app.reconnecting { return refuse(app, &id, "Wait for the service to reconnect"); }
    if page.emergency || super::looks_only(app) { return refuse(app, &id, "Emergency stop or read-only window"); }
    if let Some(d) = app.works.delivery.get(&id) {
        return app.notify(if d.paste.is_none() { "Lead is starting with your message. Draft kept until it opens." } else { "Sending: the text is in the terminal. Waiting to press Enter." }, false);
    }
    let Some(node) = app.doc.node(&id) else { return refuse(app, &id, "No lead box yet. Refresh Factory") };
    if !super::threads::belongs(node, page) { return app.notify("This session is not the factory lead. Check the canvas and retry.", true); }
    let starting = app.launching.contains_key(&id) || app.preparing.contains(&id) || app.bus.restore.as_ref().is_some_and(|r| r.is_resuming(&id));
    let busy = app.owned_alive(&id) && matches!(app.node_status(node), crate::status::Status::Working | crate::status::Status::Waiting);
    if !feedback && panel(app).is_none() { super::run(app, Action::LeadPanel(true)); }
    let mut delivery = Delivery { factory, feedback, draft: if feedback { String::new() } else { app.works.tell.input.text.clone() }, paste: None, waiting: None, since: Instant::now(), sent_ms: data::now(app), echoed: false };
    if starting || busy && text.is_some() {
        if text.is_some() {
            delivery.waiting = text;
            app.works.delivery.insert(id.clone(), delivery);
            receipt(app, &id, if starting { "⋯ Waiting for the session to start" } else { "⋯ Waiting for the current turn to end" }.into(), false, None);
        }
        return;
    }
    if app.owned_alive(&id) {
        let Some(text) = text else {
            app.show_terminal(&id);
            app.works.tell.active = false;
            return app.set_focus(Focus::Terminal);
        };
        paste(app, &id, delivery, text);
    } else {
        if let Some(text) = text {
            app.pending_prompts.insert(id.clone(), text);
            app.works.delivery.insert(id.clone(), delivery);
            receipt(app, &id, "⋯ Waiting for the session to start".into(), false, None);
        }
        app.start_node(&id);
        if !app.launching.contains_key(&id) {
            let why = app.node_errors.get(&id).cloned().unwrap_or_else(|| "session could not start".into());
            failed(app, &id, &why);
        }
    }
}

fn paste(app: &mut App, id: &str, mut delivery: Delivery, text: String) {
    delivery.sent_ms = data::now(app);
    let started = app.terms[id].started_ms;
    if !app.queue(ClientMsg::Input { id: id.into(), input: Input::Paste(text) }) { return refuse(app, id, "Terminal input unavailable"); }
    delivery.paste = Some((Instant::now(), started));
    app.works.delivery.insert(id.into(), delivery);
    receipt(app, id, "⋯ Sending · Typing into terminal…".into(), false, None);
}

fn refuse(app: &mut App, id: &str, why: &str) {
    let note = format!("! Not sent · {why}. Draft kept; retry.");
    receipt(app, id, note.clone(), true, None);
    app.notify(note, true);
}

pub(crate) fn intervened(app: &mut App, id: &str) {
    if app.works.delivery.contains_key(id) { failed(app, id, "Terminal input changed; Enter not sent"); }
}

pub(crate) fn input_error(app: &mut App, why: &str) {
    let id = app.works.receipts.keys().find(|id| !id.is_empty() && why.contains(id.as_str())).cloned();
    if let Some(id) = id { failed(app, &id, why); }
}

pub(crate) fn failed(app: &mut App, id: &str, why: &str) {
    let active = app.works.delivery.remove(id);
    let late = app.works.receipts.get_mut(id).and_then(|r| r.recover.take());
    if active.is_none() && late.is_none() { return; }
    app.pending_prompts.remove(id);
    if let Some(once) = app.launch_once.get_mut(id) { once.prompt = None; }
    if active.is_some_and(|d| d.feedback) { return app.notify(format!("Feedback saved. Lead delivery uncertain: {why}"), true); }
    if let Some(draft) = late {
        let input = if tell::topic(app) == id { &mut app.works.tell.input } else { app.works.drafts.entry((id.into(), tell::kind_name(TellKind::Chat))).or_default() };
        if input.text.is_empty() { input.set(&draft); }
    }
    if panel(app) == Some(id) { app.set_focus(Focus::Canvas); app.works.tell.active = true; }
    let note = format!("! {why}. Draft kept. Check terminal before retry.");
    receipt(app, id, note.clone(), true, None);
    app.notify(note, true);
}

pub(crate) fn started(app: &mut App, id: &str) {
    if app.works.delivery.get(id).is_some_and(|d| d.paste.is_none() && d.waiting.is_none()) {
        let d = app.works.delivery.remove(id).unwrap();
        finish(app, id, d, "Session started · Check first prompt");
    }
}

fn finish(app: &mut App, id: &str, d: Delivery, note: &str) {
    if d.feedback { return receipt(app, id, note.into(), false, None); }
    super::threads::first_title(app, id, &d.draft);
    app.works.pinned_context.remove(id);
    app.works.no_context.remove(id);
    let history = app.works.history.entry(id.into()).or_default();
    history.push(d.draft.clone());
    if history.len() > 20 { history.remove(0); }
    if tell::topic(app) == id && app.works.tell.kind == TellKind::Chat && app.works.tell.input.text == d.draft {
        app.works.tell.input = Default::default();
    } else {
        let key = (id.into(), tell::kind_name(TellKind::Chat));
        if app.works.drafts.get(&key).is_some_and(|s| s.text == d.draft) { app.works.drafts.remove(&key); }
    }
    let note = if d.echoed { "✓ In terminal · Waiting for agent" } else { note };
    receipt(app, id, note.into(), false, Some(d.draft.clone()));
    if let Some(r) = app.works.receipts.get_mut(id) {
        r.answer = Some(AnswerWatch { sent: d.since, sent_ms: d.sent_ms, words: d.draft, checked: 0, reading: false, next: Instant::now() });
    }
}

pub(crate) fn frame(app: &mut App, id: &str) {
    if app.works.delivery.get(id).is_some_and(|d| d.waiting.is_some()) { advance(app, id, Instant::now()); }
    let words = app.works.delivery.get(id).filter(|d| d.paste.is_some() && !d.echoed).map(|d| &d.draft)
        .or_else(|| app.works.receipts.get(id)?.recover.as_ref());
    if let Some(words) = words && let Some(view) = app.views.get(id) {
        let probe = words.split_whitespace().collect::<String>();
        let visible: String = view.lines.iter().flatten().flat_map(|run| run.text.split_whitespace()).collect();
        if !probe.is_empty() && visible.contains(&probe) {
            if let Some(d) = app.works.delivery.get_mut(id) { d.echoed = true; }
            else if let Some(r) = app.works.receipts.get_mut(id) {
                r.note = "✓ In terminal · Waiting for agent".into();
                r.recover = None;
            }
        }
    }
}

/// Working can mean only a tool call or a user event. Require assistant text
/// after the current prompt, never a changed screen, spinner or progress flag.
pub(super) fn answered(entries: &[canvas_model::transcript::Entry], words: &str, since: u64) -> bool {
    use canvas_model::transcript::EntryKind;
    let Some(at) = entries.iter().rposition(|e| e.kind == EntryKind::User) else { return false };
    let user = &entries[at];
    let text = user.text.replace("\r\n", "\n");
    let text = text.split_once("\n\nOwner message: ").map_or(text.as_str(), |(_, body)| body);
    let prompt = text.split_once("\n\nThe owner looks at: ").map_or(text, |(prompt, _)| prompt);
    user.ms >= since && user.ms != 0 && prompt.trim() == words.trim() && entries[at + 1..].iter().any(|e| {
        e.kind == EntryKind::Assistant && !e.failed && !e.text.trim().is_empty() && (e.ms == 0 || e.ms >= user.ms)
    })
}

fn check_answer(app: &mut App, now: Instant) {
    use canvas_model::agent::{agent_of, native_id};
    let Some(id) = panel(app) else { return };
    let Some(watch) = app.works.receipts.get(id).and_then(|r| r.answer.as_ref()) else { return };
    if watch.reading || now < watch.next || !app.connected || !app.owned_alive(id) { return; }
    let Some(node) = app.doc.node(id) else { return };
    let Some(summary) = app.summary(node) else { return };
    let event = summary.last_event_ms.max(summary.finished_ms.unwrap_or_default());
    if event < watch.sent_ms || event <= watch.checked { return; }
    let request = crate::rpc::Request::Transcript { agent: agent_of(node), session: native_id(node).into(), cwd: node.cwd.clone(), parent: None, agent_key: None, limit: 32 };
    let id = id.to_owned();
    let (sent, since, words) = (watch.sent, watch.sent_ms, watch.words.clone());
    let watch = app.works.receipts.get_mut(&id).unwrap().answer.as_mut().unwrap();
    watch.reading = true;
    watch.checked = event;
    watch.next = now + Duration::from_millis(500);
    app.in_background(move |backend| backend.transcript(request).map(|t| answered(&t.entries, &words, since)).ok(), move |result| crate::app::AppEvent::Run(Box::new(move |app| {
        let Some(r) = app.works.receipts.get_mut(&id) else { return };
        let Some(watch) = r.answer.as_mut().filter(|w| w.sent == sent) else { return };
        watch.reading = false;
        if result == Some(true) {
            r.note = "✓ Agent started its answer".into();
            r.answer = None;
            r.recover = None;
            app.needs_draw = true;
        }
    })));
}

pub(super) fn tick(app: &mut App, now: Instant) {
    for id in app.works.delivery.keys().cloned().collect::<Vec<_>>() { advance(app, &id, now); }
    check_answer(app, now);
}

fn advance(app: &mut App, id: &str, now: Instant) {
    let Some(d) = app.works.delivery.get(id) else { return };
    if d.feedback && app.works.factory(&d.factory).is_none_or(|p| !p.feedback_enabled || p.chat.session != id) { return failed(app,id,"Factory changed"); }
    if !app.connected || app.resync_terms || app.restarting.is_some() || app.reconnecting { return failed(app, id, "Service reconnecting; delivery uncertain"); }
    if app.works.factory(&d.factory).is_none_or(|p| p.emergency || !p.chat.terminal || app.doc.node(id).is_none_or(|node| !super::threads::belongs(node, p))) || super::looks_only(app) { return failed(app, id, "Factory unavailable"); }
    if d.waiting.is_some() {
        if now.saturating_duration_since(d.since) > Duration::from_secs(120) { return failed(app, id, "Session not ready"); }
        if !app.owned_alive(id) || !app.views.get(id).is_some_and(|v| v.modes & crate::protocol::MODE_BRACKETED_PASTE != 0 || v.cursor.is_some()) { return; }
        if app.doc.node(id).is_none_or(|n| matches!(app.node_status(n), crate::status::Status::Working | crate::status::Status::Waiting | crate::status::Status::Resuming | crate::status::Status::Preparing)) { return; }
        let mut delivery = app.works.delivery.remove(id).unwrap();
        let text = delivery.waiting.take().unwrap();
        return paste(app, id, delivery, text);
    }
    let Some((when, started)) = d.paste else {
        if !app.launching.contains_key(id) { failed(app, id, "start was not confirmed"); }
        return;
    };
    if !app.terms.get(id).is_some_and(|t| t.alive && t.started_ms == started) { return failed(app, id, "terminal exited before Enter"); }
    if app.doc.node(id).is_none_or(|n| app.node_status(n) == crate::status::Status::Waiting) { return failed(app, id, "Check the terminal question; Enter not sent"); }
    if now.saturating_duration_since(when) < Duration::from_millis(SUBMIT_AFTER_PASTE_MS) { return; }
    let d = app.works.delivery.remove(id).unwrap();
    if app.queue(ClientMsg::Input { id: id.into(), input: Input::Key { key: Key::Enter, mods: 0 } }) { finish(app, id, d, "Enter sent · Check terminal"); }
    else { app.works.delivery.insert(id.into(), d); failed(app, id, "Enter not sent; text may already be in the prompt"); }
}
