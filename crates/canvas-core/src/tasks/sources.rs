//! *Sources*: the connected ticket lists (their state, what came from them)
//! and the tickets of the selected one. The changes go to the service as
//! [`SourceOp`]s; no source is known by name here.

use canvas_model::todos::Todo;
use canvas_model::works::Msg;
use canvas_model::works::ask::NewAsk;
use canvas_model::works::sources::{SourceOp, SourceState, SourceSummary, Ticket, TicketState};

use super::forms::{ConnectForm, NewText};
use super::views::{self, Line, Pick, button, primary, text};
use super::{Action, Dialog, book, chat, flows};
use crate::app::{App, AppEvent};
use crate::dialogs::{Action as AppAction, Confirm, Modal};
use crate::input::{KeyCode, KeyEvent, Modifiers};
use crate::paint::{ACCENT, ATTENTION, GRAY, MUTED, NEGATIVE, TEXT, bold, fg, truncate};
use crate::rpc::{Request, Response};
use ratatui::style::Style;

/// Request id and, for Use, the source and ticket to show on a stale press.
pub(super) type Pending = (String, Option<(String, String)>);

/// The tickets of a source as last asked for.
#[derive(Clone, Debug, PartialEq)]
pub enum Tickets {
    Asked,
    Got(Vec<Ticket>),
    Failed(String),
}

/// One ticket whole, as last asked for.
#[derive(Clone, Debug, PartialEq)]
pub enum TicketText {
    Asked,
    Got(Box<Ticket>),
    Failed(String),
}

fn all(app: &App) -> &[SourceSummary] {
    app.bus.sources.as_deref().unwrap_or_default()
}

fn source<'a>(app: &'a App, id: &str) -> Option<&'a SourceSummary> {
    all(app).iter().find(|s| s.id == id)
}

/// The source that the selection is in.
fn here(app: &App) -> Option<String> {
    match &app.tasks.source_pick {
        Some(Pick::Source(id)) => Some(id.clone()),
        Some(Pick::Ask(key)) => all(app).iter().find(|s| s.asks.iter().any(|a| a.key == *key)).map(|s| s.id.clone()),
        Some(Pick::Ticket(_)) => app.tasks.tickets.as_ref().map(|(id, _)| id.clone()),
        _ => match all(app) {
            [one] => Some(one.id.clone()),
            _ => None,
        },
    }
}

fn state_line(source: &SourceSummary) -> Vec<views::Piece> {
    let bad = matches!(source.state, SourceState::Failed | SourceState::NoAccess | SourceState::Newer);
    let waits = matches!(source.state, SourceState::SignIn | SourceState::ReadOnly);
    let style = if bad { bold(NEGATIVE) } else if waits { bold(ATTENTION) } else { fg(GRAY) };
    // Nobody reads a chat, so nothing can be up to date.
    let word = if source.chat && source.state == SourceState::Ok { "connected" } else { source.state.word() };
    let mut about = vec![source.kind.clone()];
    if !source.config.target.is_empty() {
        about.push(source.config.target.clone());
    }
    about.retain(|t| !t.is_empty());
    let mut out = vec![text(format!(" {} ", source.name), bold(TEXT)), text(format!("{} {}", source.state.glyph(), word), style)];
    if !about.is_empty() {
        out.push(text(format!(" · {}", about.join(" · ")), fg(MUTED)));
    }
    out
}

fn facts(source: &SourceSummary, now: u64) -> String {
    let mut out = vec![source.open_words()];
    if source.linked > 0 {
        out.push(format!("{} used by requests", source.linked));
    }
    if source.missing > 0 {
        out.push(format!("{} missing there", source.missing));
    }
    if !source.asks.is_empty() {
        out.push(format!("{} for you to answer", source.asks.len()));
    }
    if let Some(last) = source.last_ms {
        out.push(format!("checked {} ago", views::span(now.saturating_sub(last))));
    }
    if let Some(next) = source.next_ms.filter(|n| *n > now) {
        out.push(format!("next check in {}", views::span(next - now)));
    }
    out.join(" · ")
}

pub(super) fn lines(app: &App, width: usize) -> Vec<Line> {
    let wide = width.saturating_sub(2);
    let mut out = vec![Line::default()];
    if all(app).is_empty() {
        out.push(Line::of(vec![text(" No source is connected.", bold(TEXT))]));
        out.push(Line::default());
        views::words(&mut out, 1, wide, "A source is a list of tickets outside Atelier, for example the issues of a repository. Atelier reads it and shows its tickets here. A ticket becomes a request only when you choose Use.", fg(MUTED));
        out.push(Line::default());
        if app.bus.sources.is_some() {
            views::words(&mut out, 1, wide, "To connect one: choose Connect, give its kind, what to read there and the board for its requests. The service reads it with the sign-in that is on its machine. Nothing is written to the source before you turn on Send back.", fg(MUTED));
            out.push(Line::default());
            out.push(views::buttons(1, vec![primary("Connect…", Action::ConnectSource), button("Connect a chat…", Action::ConnectChat)]));
        } else {
            views::words(&mut out, 1, wide, "The service of this canvas cannot connect sources yet: update Atelier on its machine, then choose Connect here.", fg(MUTED));
        }
        return out;
    }
    let now = crate::paths::now_ms();
    for source in all(app) {
        let pick = Pick::Source(source.id.clone());
        out.push(Line::row(pick.clone(), state_line(source)));
        let facts = if source.chat { chat::facts(app, source, now) } else { facts(source, now) };
        out.push(Line::row(pick, vec![text(format!("   {facts}"), fg(MUTED))]));
        if !source.error.is_empty() {
            views::words(&mut out, 3, wide, &source.error, fg(if source.state == SourceState::Failed { NEGATIVE } else { ATTENTION }));
        }
        let (id, config) = (source.id.clone(), &source.config);
        let on = |on: bool| if on { "on" } else { "off" };
        let sort = button(&format!("Sort: {}", on(config.sort)), send_op(SourceOp::SetSort { source: id.clone(), on: !config.sort }));
        if source.chat {
            // Nobody asks a chat for its messages, and nothing is written there.
            out.push(views::buttons(3, vec![button("Accounts and test…", Action::Chat(id.clone())), sort, button("Disconnect…", Action::RemoveSource(id.clone()))]));
            source.asks.iter().for_each(|ask| ask_rows(ask, wide, &mut out));
            out.push(Line::default());
            continue;
        }
        out.push(views::buttons(
            3,
            vec![
                button("Tickets", Action::Tickets(id.clone())),
                button("Check now", send_op(SourceOp::CheckNow { source: id.clone() })),
                button(&format!("Send back: {}", on(config.write_back)), Action::SendBack { source: id.clone(), on: !config.write_back }),
                sort,
                button("Remove…", Action::RemoveSource(id.clone())),
            ],
        ));
        for ask in &source.asks {
            ask_rows(ask, wide, &mut out);
        }
        if let Some((_, tickets)) = app.tasks.tickets.as_ref().filter(|(of, _)| *of == source.id) {
            ticket_lines(app, source, tickets, wide, &mut out);
        }
        out.push(Line::default());
    }
    out.push(views::buttons(1, vec![button("Connect…", Action::ConnectSource), button("Connect a chat…", Action::ConnectChat)]));
    out.push(Line::default());
    views::words(&mut out, 1, wide, "C connect · H connect a chat · K check now · B send back · S sort · Enter tickets, or answer · U use a ticket · N its new text", fg(MUTED));
    out
}

/// A question whole: what the person says yes to stands here word by word.
fn ask_rows(ask: &NewAsk, wide: usize, out: &mut Vec<Line>) {
    let pick = Pick::Ask(ask.key.clone());
    for (i, part) in views::whole(&ask.title, wide.saturating_sub(5)).into_iter().enumerate() {
        out.push(Line::row(pick.clone(), vec![text(if i == 0 { "   ◆ " } else { "     " }, bold(ATTENTION)), text(part, bold(TEXT))]));
    }
    for (part, style) in about(ask, wide.saturating_sub(5)) {
        out.push(Line::row(pick.clone(), vec![text("     ", fg(TEXT)), text(part, style)]));
    }
    let mut row = views::buttons(5, choices(ask).into_iter().map(|(label, action)| button(&label, action)).collect());
    row.pick = Some(pick);
    out.push(row);
}

/// The text of a question, whole, and what happens without an answer.
pub(super) fn about(ask: &NewAsk, width: usize) -> Vec<(String, Style)> {
    let mut out: Vec<(String, Style)> = views::whole(&ask.reason, width).into_iter().map(|l| (l, fg(TEXT))).collect();
    if !ask.no_answer.is_empty() {
        out.extend(views::whole(&format!("No answer: {}", ask.no_answer), width).into_iter().map(|l| (l, fg(MUTED))));
    }
    out
}

/// The answers to a question. The key of the ask stands for its exact text.
pub(super) fn choices(ask: &NewAsk) -> Vec<(String, Action)> {
    (0u8..).zip(&ask.choices).map(|(choice, label)| (label.clone(), send_op(SourceOp::Answer { ask: ask.key.clone(), choice }))).collect()
}

/// The questions about a todo.
pub(super) fn asks_of<'a>(app: &'a App, todo: &str) -> impl Iterator<Item = &'a NewAsk> {
    all(app).iter().flat_map(|s| &s.asks).filter(move |a| a.todo == todo)
}

/// What a request's row says about its ticket: a mark and a word each.
pub(super) fn notes(app: &App, todo: &Todo) -> Vec<&'static str> {
    let Some(origin) = &todo.origin else { return Vec::new() };
    let asked = asks_of(app, &todo.id).next().is_some();
    let there = match origin.offered {
        // The question says both states.
        _ if asked => None,
        Some(TicketState::Open) => Some("○ open there"),
        Some(TicketState::Done) => Some("✓ done there"),
        Some(TicketState::Declined) => Some("– declined there"),
        Some(TicketState::Unknown) | None => None,
    };
    [(asked, "◆ a question for you"), (there.is_some(), there.unwrap_or_default()), (origin.new_text, "≠ new text"), (origin.same_id, "≠ two messages have this id"), (origin.missing, "? missing there")].into_iter().filter(|(on, _)| *on).map(|(_, words)| words).collect()
}

/// The source of a todo's ticket, as windows know it.
pub(super) fn source_of<'a>(app: &'a App, todo: &Todo) -> Option<&'a SourceSummary> {
    source(app, &todo.origin.as_ref()?.source)
}

fn ticket_lines(app: &App, source: &SourceSummary, tickets: &Tickets, wide: usize, out: &mut Vec<Line>) {
    let list = match tickets {
        Tickets::Asked => return out.push(Line::of(vec![text("   Reading the tickets…", fg(MUTED))])),
        Tickets::Failed(why) => return views::words(out, 3, wide, &format!("The tickets could not be read: {why}"), fg(NEGATIVE)),
        // Not "none": nobody knows that before the first read ended.
        Tickets::Got(list) if source.first_read && list.is_empty() => return views::words(out, 3, wide, first_read(source), fg(ATTENTION)),
        Tickets::Got(list) if list.is_empty() => return out.push(Line::of(vec![text("   No tickets.", fg(MUTED))])),
        Tickets::Got(list) => list,
    };
    for ticket in list {
        let state = match ticket.state {
            _ if ticket.missing => "missing",
            TicketState::Open => "open",
            TicketState::Done => "done",
            TicketState::Declined => "declined",
            TicketState::Unknown => "unknown",
        };
        let mut pieces = vec![text(format!("   {} ", ticket.key), fg(ACCENT))];
        match &ticket.todo {
            Some(todo) => pieces.push(views::Piece { text: format!(" → {todo} "), style: fg(ACCENT).bg(crate::paint::PANEL_HI), hit: Some(super::Hit::Todo(todo.clone())) }),
            None if ticket.state == TicketState::Open && !ticket.missing => pieces.push(button("Use", use_ticket(&source.id, ticket))),
            None => {}
        }
        if has_new_text(app, ticket) {
            pieces.push(text(" ", fg(TEXT)));
            pieces.push(button("≠ New text…", Action::NewText { source: source.id.clone(), key: ticket.key.clone() }));
        }
        // Before the title: a long one is cut at the edge.
        if let Some(labels) = labels(ticket) {
            pieces.push(text(format!(" {labels}"), fg(GRAY)));
        }
        pieces.push(text(format!(" {}", ticket.title), fg(TEXT)));
        out.push(Line::row(Pick::Ticket(ticket.key.clone()), pieces).right(state.to_owned()));
    }
    if source.first_read {
        views::words(out, 3, wide, first_read(source), fg(ATTENTION));
    }
    // The service gives the newest open ones only.
    let shown = list.iter().filter(|t| t.state == TicketState::Open && !t.missing).count();
    if source.items > shown {
        views::words(out, 3, wide, &format!("The newest {shown} of {} open tickets are here. An older one comes here when it changes at the source, for example by a comment.", source.items), fg(ATTENTION));
    }
}

/// The labels that a ticket has at its source, in brackets; what does not fit
/// is counted.
fn labels(ticket: &Ticket) -> Option<String> {
    let mut shown = String::new();
    for (i, label) in ticket.labels.iter().enumerate() {
        let next = format!("{shown}[{}]", truncate(label, 18));
        if i > 0 && crate::paint::text_width(&next) > 26 {
            return Some(format!("{shown} +{}", ticket.labels.len() - i));
        }
        shown = next;
    }
    (!shown.is_empty()).then_some(shown)
}

/// Why the list of tickets is not whole yet.
fn first_read(source: &SourceSummary) -> &'static str {
    match source.state {
        SourceState::Failed | SourceState::NoAccess | SourceState::SignIn => "The first read did not end: there can be more tickets than the list shows.",
        SourceState::Waiting => "⋯ The first read waits for the limit of the source. More tickets come here by themselves.",
        _ => "◐ The first read is still in progress. The tickets come here by themselves.",
    }
}

/// The service sent its sources: the tickets that show are asked for again
/// when their source was read, or got a result, since (`before`: what was
/// known of it).
pub(crate) fn came(app: &mut App, before: &[SourceSummary]) {
    chat::came(app);
    let Some(id) = app.tasks.tickets.as_ref().map(|(id, _)| id.clone()) else { return };
    let read = |all: &[SourceSummary]| all.iter().find(|s| s.id == id).map(|s| (s.last_ms, s.first_read, s.items, s.linked, s.missing));
    if read(all(app)).is_some_and(|now| Some(now) != read(before)) {
        ask_tickets(app, &id);
    }
}

/// The ticket says something else than its request.
fn has_new_text(app: &App, ticket: &Ticket) -> bool {
    let todo = ticket.todo.as_deref().and_then(|id| book::book(app)?.todo(id));
    todo.and_then(|t| t.origin.as_ref()).is_some_and(|o| o.new_text)
}

fn send_op(op: SourceOp) -> Action {
    Action::Source(op)
}

fn use_ticket(source: &str, ticket: &Ticket) -> Action {
    Action::Source(SourceOp::Use { source: source.into(), key: ticket.key.clone(), words: ticket.words.clone() })
}

pub(super) fn key(app: &mut App, key: KeyEvent) -> bool {
    if key.modifiers.intersects(Modifiers::CONTROL | Modifiers::ALT) {
        return false;
    }
    if let KeyCode::Char(c @ ('c' | 'C' | 'h' | 'H')) = key.code {
        flows::run(app, if c.eq_ignore_ascii_case(&'c') { Action::ConnectSource } else { Action::ConnectChat });
        return true;
    }
    let Some(id) = here(app) else { return false };
    let Some((write_back, sort, is_chat)) = source(app, &id).map(|s| (s.config.write_back, s.config.sort, s.chat)) else { return false };
    let ticket = match &app.tasks.source_pick {
        Some(Pick::Ticket(key)) => Some(key.clone()),
        _ => None,
    };
    if let (KeyCode::Enter, Some(Pick::Ask(ask))) = (key.code, app.tasks.source_pick.clone()) {
        question(app, &ask);
        return true;
    }
    let action = match (key.code, ticket) {
        (KeyCode::Char('u' | 'U'), Some(key)) => {
            let Some(ticket) = ticket_of(app, &key) else { return false };
            use_ticket(&id, ticket)
        }
        (KeyCode::Char('n' | 'N'), Some(key)) => {
            if !ticket_of(app, &key).is_some_and(|t| has_new_text(app, t)) {
                app.notify(format!("Ticket {key} has no new text for a request."), false);
                return true;
            }
            Action::NewText { source: id, key }
        }
        (KeyCode::Enter, Some(key)) => match ticket_of(app, &key).map(|t| t.url.clone()).filter(|u| crate::links::is_url(u)) {
            Some(url) => Action::OpenUrl(url),
            None => return false,
        },
        (KeyCode::Enter, None) if is_chat => Action::Chat(id),
        (KeyCode::Char('k' | 'K' | 'b' | 'B'), _) if is_chat => return false,
        (KeyCode::Enter, None) => Action::Tickets(id),
        (KeyCode::Char('k' | 'K'), _) => Action::Source(SourceOp::CheckNow { source: id }),
        (KeyCode::Char('b' | 'B'), _) => Action::SendBack { source: id, on: !write_back },
        (KeyCode::Char('s' | 'S'), _) => Action::Source(SourceOp::SetSort { source: id, on: !sort }),
        (KeyCode::Delete, None) => Action::RemoveSource(id),
        _ => return false,
    };
    flows::run(app, action);
    true
}

fn ticket_of<'a>(app: &'a App, key: &str) -> Option<&'a Ticket> {
    match &app.tasks.tickets {
        Some((_, Tickets::Got(list))) => list.iter().find(|t| t.key == key),
        _ => None,
    }
}

/// Sends an operation to the service; its answer comes to [`answered`].
/// `false`: it cannot (why is a notice).
pub(super) fn send(app: &mut App, op: &SourceOp) -> bool {
    if app.demo {
        app.notify("The demo has no sources.", false);
        return false;
    }
    if app.bus.sources.is_none() {
        app.notify("The service of this canvas cannot connect sources yet (update Atelier on its machine).", true);
        return false;
    }
    let used = if let SourceOp::Use { source, key, words } = op {
        if words.is_empty() {
            app.notify("Update and restart the service before using a ticket.", true);
            return false;
        }
        Some((source.clone(), key.clone()))
    } else { None };
    let request = uuid::Uuid::new_v4().to_string();
    app.bus_action(serde_json::json!({ "action": "sources", "request": request, "op": op }));
    app.tasks.source_requests.push((request, used));
    true
}

/// The service's answer to a request of this view (others are not for it).
pub(crate) fn answered(app: &mut App, json: &str) {
    let Ok(Msg::Answer { request, ok, message }) = serde_json::from_str(json) else { return };
    let Some(at) = app.tasks.source_requests.iter().position(|(r, _)| *r == request) else { return };
    let (_, used) = app.tasks.source_requests.remove(at);
    let stale = !ok && message == canvas_model::works::sources::USE_CHANGED;
    chat::answered(app, ok, &message);
    if !message.is_empty() {
        app.notify(message, !ok);
    } else if !ok {
        app.notify("The service refused it.", true);
    }
    // A stale press shows even a body-only change. It never retries Use.
    if stale && let Some((source, key)) = used
        && app.tasks.tickets.as_ref().is_some_and(|(id, _)| id == &source)
    {
        ask_tickets(app, &source);
        show_text(app, &source, &key, true);
    } else if ok && let Some((id, _)) = app.tasks.tickets.clone() {
        ask_tickets(app, &id);
    }
    app.needs_draw = true;
}

/// Shows a source's tickets; again: hides them.
pub(super) fn tickets(app: &mut App, id: &str) {
    if app.tasks.tickets.as_ref().is_some_and(|(of, t)| of == id && !matches!(t, Tickets::Failed(_))) {
        app.tasks.tickets = None;
        app.tasks.source_pick = Some(Pick::Source(id.to_owned()));
        return;
    }
    app.tasks.tickets = Some((id.to_owned(), Tickets::Asked));
    ask_tickets(app, id);
}

/// Asks the service for the tickets it keeps (no call to the source), on a thread.
fn ask_tickets(app: &mut App, id: &str) {
    let canvas = app.doc.canvas_id.clone().unwrap_or_default();
    let (backend, tx, source) = (app.backend.clone(), app.app_tx.clone(), id.to_owned());
    // An older answer that comes late does not replace a newer one.
    app.tasks.tickets_turn += 1;
    let turn = app.tasks.tickets_turn;
    std::thread::spawn(move || {
        let got = match backend.call(Request::SourceTickets { canvas, source: source.clone() }) {
            Ok(Response::SourceTickets(list)) => Tickets::Got(list),
            Ok(Response::Error(why)) => Tickets::Failed(why),
            Ok(_) => Tickets::Failed("an answer this window cannot read".into()),
            Err(e) => Tickets::Failed(format!("{e:#}")),
        };
        let _ = tx.send(AppEvent::Run(Box::new(move |app: &mut App| {
            if let Some((_, shown)) = app.tasks.tickets.as_mut().filter(|(of, _)| *of == source && turn == app.tasks.tickets_turn) {
                *shown = got;
                app.needs_draw = true;
            }
        })));
    });
}

/// Opens a ticket's new text beside the accepted one. The text comes from the
/// service's store (no call to the source), on a thread.
pub(super) fn new_text(app: &mut App, source: &str, key: &str) {
    show_text(app, source, key, false);
}

fn show_text(app: &mut App, source: &str, key: &str, read_only: bool) {
    let mut form = NewText::new(source.to_owned(), key.to_owned());
    form.read_only = read_only;
    flows::push(app, Dialog::NewText(form));
    let canvas = app.doc.canvas_id.clone().unwrap_or_default();
    let (backend, tx, source, key) = (app.backend.clone(), app.app_tx.clone(), source.to_owned(), key.to_owned());
    std::thread::spawn(move || {
        let got = match backend.call(Request::SourceTicket { canvas, source: source.clone(), key: key.clone() }) {
            Ok(Response::SourceTicket(Some(ticket))) if ticket.words.is_empty() => TicketText::Failed("the service is older than this window: restart it after updating Atelier".into()),
            Ok(Response::SourceTicket(Some(ticket))) => TicketText::Got(ticket),
            Ok(Response::SourceTicket(None)) => TicketText::Failed("the source has no such ticket".into()),
            Ok(Response::Error(why)) => TicketText::Failed(why),
            Ok(_) => TicketText::Failed("an answer this window cannot read".into()),
            Err(e) => TicketText::Failed(format!("{e:#}")),
        };
        let _ = tx.send(AppEvent::Run(Box::new(move |app: &mut App| {
            for modal in &mut app.modals {
                if let Modal::Tasks(dialog) = modal
                    && let Dialog::NewText(form) = &mut **dialog
                    && (&form.source, &form.key) == (&source, &key)
                {
                    form.ticket = got.clone();
                    app.needs_draw = true;
                }
            }
        })));
    });
}

/// A question about a ticket as a dialog; *Later* is chosen.
pub(super) fn question(app: &mut App, ask: &str) {
    let Some(ask) = all(app).iter().flat_map(|s| &s.asks).find(|a| a.key == ask) else { return app.notify("This is answered already.", false) };
    let mut buttons: Vec<(String, AppAction)> = choices(ask).into_iter().map(|(label, action)| (label, AppAction::Tasks(action))).collect();
    let sel = buttons.len();
    buttons.push(("Later".into(), AppAction::Nothing));
    let body = about(ask, 64).into_iter().map(|(line, _)| line).collect();
    app.modals.push(Modal::Confirm(Confirm { title: truncate(&ask.title, 64), body, buttons, sel }));
}

/// *Send back* writes to a place that others read: it asks first.
pub(super) fn send_back(app: &mut App, id: &str, on: bool) {
    let op = SourceOp::SetWriteBack { source: id.to_owned(), on };
    if !on {
        send(app, &op);
        return;
    }
    let Some(name) = source(app, id).map(|s| s.name.clone()) else { return };
    app.modals.push(Modal::Confirm(Confirm {
        title: format!("Send results back to “{}”?", truncate(&name, 40)),
        body: vec!["Atelier then writes the state and one comment with the result".into(), "to each ticket that a request uses. Others can read it there.".into()],
        buttons: vec![("Send back".into(), AppAction::Tasks(Action::Source(op))), ("Cancel".into(), AppAction::Nothing)],
        sel: 1,
    }));
}

pub(super) fn remove(app: &mut App, id: &str) {
    let Some((name, is_chat)) = source(app, id).map(|s| (s.name.clone(), s.chat)) else { return };
    if is_chat {
        return chat::disconnect(app, id, &name);
    }
    app.modals.push(Modal::Confirm(Confirm {
        title: format!("Remove the source “{}”?", truncate(&name, 40)),
        body: vec!["Atelier stops reading it. The requests made from it stay,".into(), "and the source itself does not change.".into()],
        buttons: vec![("Remove".into(), AppAction::Tasks(Action::Source(SourceOp::Remove { source: id.to_owned() }))), ("Keep it".into(), AppAction::Nothing)],
        sel: 1,
    }));
}

/// The form for a new source, or a new chat.
pub(super) fn connect(app: &mut App, chat: bool) {
    if app.bus.sources.is_none() {
        return app.notify("The service of this canvas cannot connect sources yet (update Atelier on its machine).", true);
    }
    let Some(boards) = book::book(app).map(|b| b.boards.iter().filter(|x| x.parent.is_none()).map(|x| (x.id.clone(), x.name.clone())).collect::<Vec<_>>()) else { return };
    if boards.is_empty() {
        return app.notify("Make a todo board first: the requests from a source go to a board.", true);
    }
    let at = app.tasks.board.as_deref().and_then(|id| boards.iter().position(|(b, _)| b == id)).unwrap_or(0);
    flows::push(app, Dialog::Connect(ConnectForm::new(boards, at, chat)));
}

