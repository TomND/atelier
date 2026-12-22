//! A ticket and the request that a person made from it. The todo book says
//! which request uses which ticket (`Todo::origin`); the store knows the
//! ticket's words. The source owns title and text, Atelier all the rest.
//!
//! Nothing here holds the hub's lock while it changes the book (see `mod.rs`).

use std::collections::BTreeMap;
use std::sync::Mutex;

use canvas_model::bus::Event;
use canvas_model::todos::{Actor, ActorKind, Applied, Ctx, Level, NewTodo, Origin, RequestedBy, Resolution, Status, Todo, TodoBook, TodoOp};
use canvas_model::works::ask::{AskKind, NewAsk};
use canvas_model::works::sources::{Ticket, TicketState};
use serde::{Deserialize, Serialize};

use super::rules::{Sync, decide};
use super::{Hub, contract, polls};
use crate::service::lock;

/// The canvas's todo book. In the service: `todos::with_book`.
pub(super) trait Book {
    /// Changes it, all or nothing.
    fn change(&self, f: &mut dyn FnMut(&mut TodoBook) -> Result<(), String>) -> Result<(), String>;
}

/// Questions for the person. In the service: the asks of the factory.
pub(super) trait Asks {
    /// Raises an ask in a canvas group (an open one with an equal key is the same).
    fn raise(&self, group: &str, ask: NewAsk) -> Result<(), String>;
}

/// The service around the sources.
pub(super) struct World<'a> {
    pub canvas: &'a str,
    pub now: u64,
    pub book: &'a dyn Book,
    pub asks: &'a dyn Asks,
    /// Sends an event on the bus.
    pub emit: &'a dyn Fn(Event),
}

/// What the store remembers of a linked ticket's request.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct Link {
    /// Our state, and since when: what is older than the switch is not sent.
    pub ours: TicketState,
    pub since_ms: u64,
    /// The key of the ask that was raised last.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub asked: String,
}

/// A request's state as its source would say it.
pub(super) fn state_of(todo: &Todo) -> TicketState {
    match (todo.status, todo.resolution) {
        (Status::Done, _) => TicketState::Done,
        (Status::Canceled, _) => TicketState::Declined,
        _ => TicketState::Open,
    }
}

fn word(state: TicketState) -> &'static str {
    match state {
        TicketState::Open => "open",
        TicketState::Done => "done",
        TicketState::Declined => "declined",
        TicketState::Unknown => "unknown",
    }
}

fn state_named(text: &str) -> Option<TicketState> {
    [TicketState::Open, TicketState::Done, TicketState::Declined].into_iter().find(|s| word(*s) == text)
}

/// The board new requests go to: the one asked for, else the book's first.
pub(super) fn board_for(book: &TodoBook, wanted: &str) -> Result<String, String> {
    if !wanted.is_empty() {
        return Ok(wanted.to_owned());
    }
    book.boards.iter().find(|b| b.parent.is_none()).map(|b| b.id.clone()).ok_or_else(|| "this canvas has no todo board: make one first".into())
}

/// The bus events of an applied operation.
pub(super) fn events(world: &World, book: &TodoBook, applied: &Applied, actor: &Actor) -> Vec<Event> {
    let event = |e: &canvas_model::todos::TodoEvent| Event { kind: e.kind.clone(), group: book.event_group(&e.board).unwrap_or_default().to_owned(), source_name: actor.label(), canvas: world.canvas.to_owned(), data: e.data.clone(), ..Default::default() };
    applied.events.iter().map(event).collect()
}

/// A todo whose fields the service set itself counts as changed.
pub(super) fn touch(book: &mut TodoBook, id: &str, now: Option<u64>) {
    book.rev += 1;
    let rev = book.rev;
    if let Some(todo) = book.todos.iter_mut().find(|t| t.id == id) {
        todo.rev = rev;
        todo.updated_ms = now.unwrap_or(todo.updated_ms);
    }
}

pub(super) fn todo_of<'a>(book: &'a TodoBook, source: &str, key: &str) -> Option<&'a Todo> {
    book.todos.iter().find(|t| t.origin.as_ref().is_some_and(|o| o.source == source && o.key == key))
}

/// Title and body of a request, as a todo can hold them.
fn words(ticket: &Ticket) -> (String, String) {
    let title = contract::clean_line(&ticket.title, canvas_model::todos::MAX_TITLE);
    (if title.is_empty() { format!("Ticket {}", ticket.key) } else { title }, ticket.text.trim_end().to_owned())
}

/// Makes the linked request of a ticket (a person asked for it), once.
pub(super) fn use_ticket(hub: &Mutex<Hub>, home: &std::path::Path, world: &World, source: &str, key: &str) -> Result<String, String> {
    let (ticket, config) = {
        let hub = lock(hub);
        if let Some((_, why)) = hub.locked_of(source) {
            return Err(format!("{why}; nothing was changed"));
        }
        let config = hub.source(source).map(|s| s.config.clone()).ok_or("that source is not connected (any more)")?;
        (hub.ticket(source, key).cloned().ok_or("the source has no such ticket")?, config)
    };
    let (title, body) = words(&ticket);
    let mut done = (String::new(), String::new(), Vec::new());
    world.book.change(&mut |book| {
        // A stop between the two stores must not make a second request.
        if let Some(todo) = todo_of(book, source, key) {
            done = (todo.id.clone(), format!("{} uses this ticket already.", todo.id), Vec::new());
            return Ok(());
        }
        if ticket.missing || ticket.state != TicketState::Open {
            return Err(format!("the ticket is {} in “{}”: only an open one can be used", if ticket.missing { "missing" } else { word(ticket.state) }, config.name));
        }
        let origin = Origin { source: source.to_owned(), key: key.to_owned(), base: ticket.state, ..Default::default() };
        let asker = RequestedBy { person: ticket.author.clone(), source: config.kind.clone(), link: ticket.url.clone(), words: String::new() };
        let new = NewTodo { board: board_for(book, &config.board)?, title: title.clone(), body: body.clone(), level: Some(Level::Request), requested_by: Some(asker.clone()), ..Default::default() };
        let actor = Actor::human();
        let applied = book.apply(TodoOp::Add(Box::new(new)), &actor, &Ctx::at(world.now))?;
        let id = applied.created.clone().ok_or("the request was not made")?;
        // Only the service says where a request came from.
        if let Some(todo) = book.todos.iter_mut().find(|t| t.id == id) {
            (todo.level, todo.requested_by, todo.origin) = (Level::Request, Some(asker.clone()), Some(origin));
        }
        done = (id, applied.message.clone(), events(world, book, &applied, &actor));
        Ok(())
    })?;
    let (id, message, events) = done;
    events.into_iter().for_each(world.emit);
    let mut hub = lock(hub);
    if let Some(held) = hub.boards.get_mut(source)
        && let Some(ticket) = held.board.tickets.get_mut(key)
    {
        ticket.todo = Some(id);
        held.dirty = true;
        // The request is there; the link is found again in the book.
        let _ = hub.save(home);
    }
    Ok(message)
}

/// A linked request, as the book has it.
struct Linked {
    id: String,
    origin: Origin,
    ours: TicketState,
    done_ms: Option<u64>,
    title: String,
    body: String,
    links: Vec<String>,
    group: String,
}

fn linked(book: &TodoBook, source: &str) -> Vec<Linked> {
    let of = |t: &Todo| {
        let origin = t.origin.clone().filter(|o| o.source == source)?;
        let links = t.links.iter().map(|l| l.target.clone()).chain(t.proof.iter().map(|p| p.target.clone())).collect();
        Some(Linked { id: t.id.clone(), origin, ours: state_of(t), done_ms: t.done_ms, title: t.title.clone(), body: t.body.clone(), links, group: book.event_group(&t.board).unwrap_or_default().to_owned() })
    };
    book.todos.iter().filter_map(of).collect()
}

/// What changes in one request.
struct Update {
    id: String,
    was: Origin,
    origin: Origin,
    title: Option<String>,
    body: Option<String>,
}

/// Brings the requests of a source and its tickets together: words from the
/// source, states by [`decide`]. Safe to repeat. Answers what did not work.
pub(super) fn reconcile(hub: &Mutex<Hub>, home: &std::path::Path, world: &World, source: &str) -> Vec<String> {
    let mut errors = Vec::new();
    let mut requests = Vec::new();
    if let Err(error) = world.book.change(&mut |book| {
        requests = linked(book, source);
        Ok(())
    }) {
        return vec![error];
    }
    let (updates, asks) = {
        let mut hub = lock(hub);
        if hub.canvas != world.canvas || hub.locked_of(source).is_some() || !hub.source(source).is_some_and(|s| polls(&s.config.kind)) {
            return errors;
        }
        let found = settle(&mut hub, world, source, &requests);
        // What is to be sent is on the disk before anything says that it is.
        if let Err(error) = hub.save(home) {
            return vec![error];
        }
        found
    };
    if !updates.is_empty() {
        let changed = world.book.change(&mut |book| {
            for update in &updates {
                let Some(todo) = book.todos.iter_mut().find(|t| t.id == update.id && t.origin.as_ref() == Some(&update.was)) else { continue };
                todo.origin = Some(update.origin.clone());
                if let Some(title) = &update.title {
                    todo.title.clone_from(title);
                }
                if let Some(body) = &update.body {
                    todo.body.clone_from(body);
                }
                touch(book, &update.id, (update.title.is_some() || update.body.is_some()).then_some(world.now));
            }
            Ok(())
        });
        errors.extend(changed.err());
    }
    for (key, group, ask) in asks {
        let name = ask.key.clone();
        match world.asks.raise(&group, ask) {
            Ok(()) => {
                let mut hub = lock(hub);
                if let Some(held) = hub.boards.get_mut(source)
                    && let Some(link) = held.board.links.get_mut(&key)
                {
                    link.asked = name;
                    held.dirty = true;
                    errors.extend(hub.save(home).err());
                }
            }
            Err(error) => errors.push(error),
        }
    }
    errors
}

/// The store's side of [`reconcile`]: what changes in the book, and the asks
/// to raise (ticket key, group, ask).
fn settle(hub: &mut Hub, world: &World, source: &str, requests: &[Linked]) -> (Vec<Update>, Vec<(String, String, NewAsk)>) {
    let (mut updates, mut asks) = (Vec::new(), Vec::new());
    let Some(config) = hub.source(source).map(|s| s.config.clone()) else { return (updates, asks) };
    let mut plans = Vec::new();
    let mut dropped = Vec::new();
    let Some(held) = hub.boards.get_mut(source) else { return (updates, asks) };
    let by_key: BTreeMap<&str, &Linked> = requests.iter().rev().map(|r| (r.origin.key.as_str(), r)).collect();
    for ticket in held.board.tickets.values_mut().filter(|t| t.todo.is_some() && !by_key.contains_key(t.key.as_str())) {
        // Its request was deleted.
        ticket.todo = None;
        held.dirty = true;
    }
    held.board.links.retain(|key, _| by_key.contains_key(key.as_str()));
    for (key, request) in by_key {
        // Not in the store (it was lost): the next pass reads it.
        let ticket = held.board.tickets.entry(key.to_owned()).or_insert_with(|| {
            held.dirty = true;
            Ticket { key: key.to_owned(), title: request.title.clone(), text: request.body.clone(), state: request.origin.base, missing: request.origin.missing, ..Default::default() }
        });
        if ticket.todo.as_deref() != Some(request.id.as_str()) {
            ticket.todo = Some(request.id.clone());
            held.dirty = true;
        }
        let known = held.board.links.get(key);
        let mut link = known.cloned().unwrap_or(Link { ours: TicketState::Open, ..Default::default() });
        if link.ours != request.ours {
            link.ours = request.ours;
            link.since_ms = request.done_ms.unwrap_or(world.now);
        }
        let mut origin = Origin { offered: None, not_sent: false, missing: ticket.missing, ..request.origin.clone() };
        let (mut title, mut body) = (None, None);
        if ticket.missing {
            // Nothing else changes; its state is not known.
            (origin.offered, origin.not_sent) = (request.origin.offered, request.origin.not_sent);
            dropped.push(key.to_owned());
        } else {
            let (new_title, new_body) = words(ticket);
            (title, body) = (Some(new_title).filter(|t| *t != request.title), Some(new_body).filter(|b| *b != request.body));
            match decide(request.origin.base, request.ours, ticket.state) {
                Sync::Agree(state) => {
                    origin.base = state;
                    dropped.push(key.to_owned());
                }
                Sync::Send(state) => {
                    origin.not_sent = true;
                    if config.write_back && link.since_ms >= config.write_back_since_ms {
                        plans.push((key.to_owned(), request, request.origin.base, state, link.since_ms));
                    }
                }
                Sync::Offer(state) => {
                    origin.offered = Some(state);
                    dropped.push(key.to_owned());
                }
                Sync::Ask { ours, theirs } => {
                    origin.offered = Some(theirs);
                    dropped.push(key.to_owned());
                    let ask = question(&config.name, source, request, request.origin.base, ours, theirs);
                    if link.asked != ask.key {
                        asks.push((key.to_owned(), request.group.clone(), ask));
                    }
                }
            }
        }
        if held.board.links.get(key) != Some(&link) {
            held.board.links.insert(key.to_owned(), link);
            held.dirty = true;
        }
        if origin != request.origin || title.is_some() || body.is_some() {
            updates.push(Update { id: request.id.clone(), was: request.origin.clone(), origin, title, body });
        }
    }
    for key in dropped {
        hub.unplan(source, &key);
    }
    for (key, request, base, state, since_ms) in plans {
        hub.plan(source, &key, &request.id, base, state, since_ms, &request.links);
    }
    (updates, asks)
}

fn question(name: &str, source: &str, request: &Linked, base: TicketState, ours: TicketState, theirs: TicketState) -> NewAsk {
    NewAsk {
        key: format!("source:{source}:{}:{}:{}", request.origin.key, word(base), word(theirs)),
        kind: AskKind::Decide,
        title: format!("“{}” has two states", contract::clean_line(&request.title, 80)),
        reason: format!("{} is {} here and {} in “{}”.", request.id, word(ours), word(theirs), contract::clean_line(name, 80)),
        choices: vec!["Keep ours".into(), "Take theirs".into()],
        no_answer: "Both sides stay as they are.".into(),
        undo: true,
        todo: request.id.clone(),
        ..Default::default()
    }
}

/// The person answered an ask of [`question`] (its key starts with
/// `source:`): `choice` 0 keeps our state, 1 takes theirs.
pub(super) fn answered(hub: &Mutex<Hub>, home: &std::path::Path, world: &World, ask: &str, choice: usize, actor: &Actor) -> Result<String, String> {
    if actor.kind != ActorKind::Human || actor.session.is_some() {
        return Err("only a person answers this".into());
    }
    // A ticket's key may hold a colon; the ids and states around it do not.
    let parts = ask.strip_prefix("source:").and_then(|rest| rest.split_once(':')).and_then(|(source, rest)| {
        let mut words = rest.rsplitn(3, ':');
        let (theirs, base, key) = (state_named(words.next()?)?, state_named(words.next()?)?, words.next()?);
        Some((source, key, base, theirs))
    });
    let (source, key, base, theirs) = parts.ok_or("not an ask of a source")?;
    if choice > 1 {
        return Err("not one of the choices".into());
    }
    let (mut message, mut sent) = (String::new(), Vec::new());
    world.book.change(&mut |book| {
        let todo = todo_of(book, source, key).ok_or("the request is gone")?;
        let (id, status) = (todo.id.clone(), todo.status);
        if todo.origin.as_ref().is_none_or(|o| o.base != base || o.offered != Some(theirs)) {
            return Err(format!("{id} changed since it was asked: nothing was done"));
        }
        if choice == 1 {
            let ctx = Ctx::at(world.now);
            let mut ops = Vec::new();
            if status.closed() {
                ops.push(TodoOp::Reopen { id: id.clone() });
            }
            match theirs {
                TicketState::Done => ops.push(TodoOp::Done { id: id.clone(), note: None, proof: Vec::new() }),
                TicketState::Declined => ops.push(TodoOp::Cancel { id: id.clone(), reason: None, resolution: Some(Resolution::Declined) }),
                _ => {}
            }
            for op in ops {
                let applied = book.apply(op, actor, &ctx)?;
                sent.extend(events(world, book, &applied, actor));
            }
        }
        if let Some(origin) = book.todos.iter_mut().find(|t| t.id == id).and_then(|t| t.origin.as_mut()) {
            (origin.base, origin.offered) = (theirs, None);
        }
        touch(book, &id, Some(world.now));
        message = if choice == 1 { format!("{id} is now {}.", word(theirs)) } else { format!("{id} keeps its state.") };
        Ok(())
    })?;
    sent.into_iter().for_each(world.emit);
    let mut hub = lock(hub);
    if let Some(held) = hub.boards.get_mut(source)
        && let Some(link) = held.board.links.get_mut(key)
    {
        link.asked.clear();
        // The person decided now: that is what the switch looks at.
        link.since_ms = world.now;
        held.dirty = true;
        hub.save(home)?;
    }
    Ok(message)
}
