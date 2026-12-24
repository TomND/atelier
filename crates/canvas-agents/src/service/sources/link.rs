//! A ticket and the request that a person made from it. The todo book says
//! which request uses which ticket (`Todo::origin`); the store knows the
//! ticket's words. A request keeps the words that a person accepted: later
//! ones are only offered (`Origin::new_text`), and no agent gets them before a
//! person takes them.
//!
//! Nothing here holds the hub's lock while it changes the book (see `mod.rs`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use canvas_model::bus::Event;
use canvas_model::todos::{Actor, ActorKind, Applied, Ctx, Level, LogEntry, LogKind, NewTodo, Origin, RelKind, RequestedBy, Resolution, Status, Todo, TodoBook, TodoOp, TodoUpdate, Via, outside};
use canvas_model::works::ask::{AskKind, NewAsk};
use canvas_model::works::sources::{Ticket, TicketState};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::rules::{Sync, decide};
use super::{Hub, contract, flush, polls, write_back};
use crate::service::lock;

/// The canvas's todo book. In the service: `todos::with_book`.
pub(super) trait Book {
    /// Changes it, all or nothing.
    fn change(&self, f: &mut dyn FnMut(&mut TodoBook) -> Result<(), String>) -> Result<(), String>;
}

/// Questions for the person. In the service: [`raise`].
pub(super) trait Asks {
    /// Raises an ask in a canvas group (an open one with an equal key is the same).
    fn raise(&self, group: &str, ask: NewAsk) -> Result<(), String>;
}

/// Why nothing is done for a source.
const GONE: &str = "that source is not connected (any more)";

/// Keeps a question with its source, for the windows to show, until a person
/// answers it ([`answered`]) or it is settled in another way ([`reconcile`]).
/// The caller does not hold the hub's lock.
pub(super) fn raise(hub: &Mutex<Hub>, home: &std::path::Path, ask: NewAsk) -> Result<(), String> {
    ask.validate()?;
    {
        let mut hub = lock(hub);
        let source = source_of(&ask.key).ok_or("not an ask of a source")?;
        let held = hub.boards.get_mut(source).ok_or(GONE)?;
        if held.board.asks.get(&ask.key) != Some(&ask) {
            held.board.asks.insert(ask.key.clone(), ask);
            held.dirty = true;
        }
    }
    flush(hub, home)
}

/// The source in the key of an ask.
fn source_of(ask: &str) -> Option<&str> {
    let rest = ask.strip_prefix(COMMENT).or_else(|| ask.strip_prefix(SAME_ID)).or_else(|| ask.strip_prefix("source:"))?;
    rest.split_once(':').map(|(source, _)| source)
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
    /// The digest of the ticket's words that a person decided about last.
    pub words: String,
    /// A comment with links that the person was asked about, and the one they
    /// approved. It is used once.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub proposed: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub approved: String,
}

/// The ways a request ends that its source hears about: each has a state and
/// one fixed public sentence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum End {
    Done,
    /// A person canceled it.
    WontDo,
    /// A person said no to it.
    Declined,
    Obsolete,
    /// The book does not say why (an old or odd one).
    Unsaid,
}

impl End {
    #[cfg(test)]
    pub const ALL: [End; 5] = [End::Done, End::WontDo, End::Declined, End::Obsolete, End::Unsaid];

    /// The state that the ticket gets (a source knows only these two ends).
    pub fn state(self) -> TicketState {
        match self {
            End::Done => TicketState::Done,
            End::WontDo | End::Declined | End::Obsolete | End::Unsaid => TicketState::Declined,
        }
    }

    /// What everybody can read there. Nothing of the request is in it.
    pub fn sentence(self) -> &'static str {
        match self {
            End::Done => "Done. The request for this ticket was closed.",
            End::WontDo => "Closed. The request for this ticket will not be done.",
            End::Declined => "Declined. The request for this ticket was closed.",
            End::Obsolete => "Closed. The request for this ticket is not needed any more.",
            End::Unsaid => "Closed. The request for this ticket ended without a result.",
        }
    }
}

/// Where a request stands. A joined one (a duplicate) did not end: it follows
/// the request it was joined with, and its ticket stays open so long.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Stand {
    pub end: Option<End>,
    pub joined: bool,
    /// When it ended.
    pub ms: Option<u64>,
}

impl Stand {
    pub fn state(self) -> TicketState {
        self.end.map_or(TicketState::Open, End::state)
    }

    /// The one public comment; `None`: it did not end, so nothing is said.
    pub fn comment(self) -> Option<String> {
        let sentence = self.end?.sentence();
        Some(if self.joined { format!("This ticket was joined with another request. {sentence}") } else { sentence.to_owned() })
    }
}

/// Every status and resolution has its row here: a new one does not compile
/// before somebody says what the source hears.
pub(super) fn stand_of(book: &TodoBook, todo: &Todo) -> Stand {
    let (mut at, mut joined) = (todo, false);
    let mut seen = BTreeSet::from([todo.id.as_str()]);
    loop {
        let end = match at.status {
            Status::Proposed | Status::Backlog | Status::Todo | Status::InProgress | Status::InReview => return Stand { joined, ..Default::default() },
            Status::Done => End::Done,
            Status::Canceled => match at.resolution {
                Some(Resolution::WontDo) => End::WontDo,
                Some(Resolution::Declined) => End::Declined,
                Some(Resolution::Obsolete) => End::Obsolete,
                Some(Resolution::Done) | None => End::Unsaid,
                Some(Resolution::Duplicate) => {
                    joined = true;
                    let other = at.relations.iter().rev().filter(|r| r.kind == RelKind::DuplicateOf).find_map(|r| book.todo(&r.id));
                    match other.filter(|t| seen.insert(&t.id)) {
                        Some(other) => at = other,
                        // Nobody knows with which one: nothing is said.
                        None => return Stand { joined, ..Default::default() },
                    }
                    continue;
                }
            },
        };
        return Stand { end: Some(end), joined, ms: at.done_ms };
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
    let event = |e: &canvas_model::todos::TodoEvent| Event { kind: e.kind.clone(), group: book.event_group(&e.board).unwrap_or_default().to_owned(), source: actor.session.clone().unwrap_or_default(), source_name: actor.label(), canvas: world.canvas.to_owned(), data: e.data.clone(), ..Default::default() };
    applied.events.iter().map(event).collect()
}

/// The service itself does it: only it says where a request came from.
pub(super) fn service(now: u64) -> Ctx {
    Ctx { via: Via::Service, ..Ctx::at(now) }
}

/// A todo whose fields the service set itself counts as changed.
fn touch(book: &mut TodoBook, id: &str, now: u64) {
    book.rev += 1;
    let rev = book.rev;
    if let Some(todo) = book.todos.iter_mut().find(|t| t.id == id) {
        todo.rev = rev;
        todo.updated_ms = now;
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

fn digest_of(title: &str, body: &str) -> String {
    let hash = Sha256::new().chain_update(title.trim()).chain_update([0]).chain_update(body.trim()).finalize();
    hash.iter().take(12).map(|b| format!("{b:02x}")).collect()
}

/// The digest of a ticket's words as a request would hold them.
pub(super) fn digest(ticket: &Ticket) -> String {
    let (title, body) = words(ticket);
    digest_of(&title, &body)
}

/// Whose words a request has: never the person's who accepted it.
fn asker(ticket: &Ticket, kind: &str) -> RequestedBy {
    let person = if ticket.author.trim().is_empty() { "somebody outside".to_owned() } else { ticket.author.clone() };
    let said = contract::clean(&format!("{}\n\n{}", ticket.title, ticket.text), 4 * 1024 - 3);
    RequestedBy { person, source: kind.to_owned(), link: ticket.url.clone(), words: said.trim().to_owned(), ..Default::default() }
}

/// Makes the linked request of a ticket (a person asked for it), once.
pub(super) fn use_ticket(hub: &Mutex<Hub>, home: &std::path::Path, world: &World, source: &str, key: &str, seen: &str) -> Result<String, String> {
    let (ticket, config) = {
        let hub = lock(hub);
        if let Some((_, why)) = hub.locked_of(source) {
            return Err(format!("{why}; nothing was changed"));
        }
        let config = hub.source(source).map(|s| s.config.clone()).ok_or(GONE)?;
        (hub.ticket(source, key).cloned().ok_or("the source has no such ticket")?, config)
    };
    let (title, body) = words(&ticket);
    if seen.is_empty() {
        return Err("Update Atelier in this window before using a ticket.".into());
    }
    if digest_of(&title, &body) != seen {
        return Err(canvas_model::works::sources::USE_CHANGED.into());
    }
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
        if ticket.uid.is_empty() {
            return Err(format!("“{}” gave this ticket no lasting id: check it again first", config.name));
        }
        let origin = Origin { source: source.to_owned(), key: key.to_owned(), base: ticket.state, uid: ticket.uid.clone(), ..Default::default() };
        let new = NewTodo { board: board_for(book, &config.board)?, title: title.clone(), body: body.clone(), level: Some(Level::Request), requested_by: Some(asker(&ticket, &config.kind)), origin: Some(origin), ..Default::default() };
        // The person who accepts it; the words are the asker's.
        let actor = Actor::human();
        let applied = book.apply(TodoOp::Add(Box::new(new)), &actor, &service(world.now))?;
        let id = applied.created.clone().ok_or("the request was not made")?;
        // For the person who chose it: the applied message is for agents.
        let message = format!("{id} is made from ticket {}.", contract::clean_line(key, 40));
        done = (id, message, events(world, book, &applied, &actor));
        Ok(())
    })?;
    let (id, message, events) = done;
    events.into_iter().for_each(world.emit);
    if let Some(held) = lock(hub).boards.get_mut(source)
        && let Some(held_ticket) = held.board.tickets.get_mut(key)
    {
        held_ticket.todo = Some(id);
        held.board.links.entry(key.to_owned()).or_insert_with(|| Link { words: seen.to_owned(), ..Default::default() });
        held.dirty = true;
    }
    // The request is there; the link is found again in the book.
    let _ = flush(hub, home);
    Ok(message)
}

/// The person looked at a ticket's new words (`seen`: their digest) and
/// takes them into the request, or keeps the accepted ones.
pub(super) fn decide_text(hub: &Mutex<Hub>, home: &std::path::Path, world: &World, source: &str, key: &str, seen: &str, take: bool) -> Result<String, String> {
    let (ticket, kind) = {
        let hub = lock(hub);
        if let Some((_, why)) = hub.locked_of(source) {
            return Err(format!("{why}; nothing was changed"));
        }
        let kind = hub.source(source).map(|s| s.config.kind.clone()).ok_or(GONE)?;
        (hub.ticket(source, key).cloned().ok_or("the source has no such ticket")?, kind)
    };
    if ticket.missing || digest(&ticket) != seen {
        return Err("the ticket changed again since you looked at it: look at it once more".into());
    }
    let (title, body) = words(&ticket);
    let actor = Actor::human();
    let (mut message, mut sent) = (String::new(), Vec::new());
    world.book.change(&mut |book| {
        let todo = todo_of(book, source, key).ok_or("no request uses this ticket")?;
        let id = todo.id.clone();
        if !todo.origin.as_ref().is_some_and(|o| o.new_text && o.uid == ticket.uid) {
            return Err(format!("{id} has no new text to decide about"));
        }
        if take {
            let update = TodoUpdate { id: id.clone(), title: Some(title.clone()), body: Some(body.clone()), ..Default::default() };
            let applied = book.apply(TodoOp::Update(Box::new(update)), &actor, &Ctx::at(world.now))?;
            sent = events(world, book, &applied, &actor);
        }
        if let Some(todo) = book.todos.iter_mut().find(|t| t.id == id) {
            if take {
                todo.requested_by = Some(asker(&ticket, &kind));
            }
            if let Some(origin) = &mut todo.origin {
                origin.new_text = false;
            }
            let text = if take { "took the ticket's new text" } else { "kept the accepted text; the ticket has another one" };
            todo.log.push(LogEntry { ms: world.now, by: actor.clone(), kind: LogKind::History, text: text.into() });
        }
        touch(book, &id, world.now);
        message = if take { format!("{id} has the ticket's new text.") } else { format!("{id} keeps its text.") };
        Ok(())
    })?;
    sent.into_iter().for_each(world.emit);
    if let Some(held) = lock(hub).boards.get_mut(source) {
        held.board.links.entry(key.to_owned()).or_default().words = seen.to_owned();
        held.dirty = true;
    }
    flush(hub, home)?;
    Ok(message)
}

/// The person wants the request's web links in its result comment: they are
/// asked about the exact text. Nothing goes out here.
pub(super) fn propose_comment(hub: &Mutex<Hub>, home: &std::path::Path, world: &World, source: &str, key: &str) -> Result<String, String> {
    let name = {
        let hub = lock(hub);
        if let Some((_, why)) = hub.locked_of(source) {
            return Err(format!("{why}; nothing was changed"));
        }
        let config = hub.source(source).map(|s| &s.config).ok_or(GONE)?;
        if !config.write_back {
            return Err(format!("nothing is sent back to “{}”: turn that on first", config.name));
        }
        contract::clean_line(&config.name, 40)
    };
    let mut found = None;
    world.book.change(&mut |book| {
        found = linked(book, source).into_iter().find(|l| l.origin.key == key);
        Ok(())
    })?;
    let request = found.ok_or("no request uses this ticket")?;
    if request.ours != TicketState::Open {
        return Err(format!("{} is closed: its comment was made then", request.id));
    }
    if request.stand.joined {
        return Err(format!("{} was joined with another request: its comment has no link", request.id));
    }
    let text = write_back::linked_comment(&request.links).ok_or_else(|| format!("{} has no public web link", request.id))?;
    {
        let mut hub = lock(hub);
        let held = hub.boards.get_mut(source).ok_or(GONE)?;
        // A question about another text of it is out of date.
        held.board.asks.retain(|ask, _| ask.rsplit_once(':').is_none_or(|(about, _)| about != format!("{COMMENT}{source}:{key}")));
        let link = held.board.links.entry(key.to_owned()).or_default();
        link.proposed.clone_from(&text);
        link.approved.clear();
        held.dirty = true;
    }
    flush(hub, home)?;
    let ask = NewAsk {
        key: comment_key(source, key, &text),
        kind: AskKind::Approve,
        title: format!("Post these links in “{name}” when {} is done?", request.id),
        reason: text,
        choices: vec!["Post this text".into(), "No links".into()],
        no_answer: "The comment has no link.".into(),
        todo: request.id.clone(),
        ..Default::default()
    };
    world.asks.raise(&request.group, ask)?;
    Ok("You are asked about the exact text.".into())
}

/// How the key of an ask of [`propose_comment`] begins. No source has the id
/// `comment`: an id ends in a number of its own.
const COMMENT: &str = "source:comment:";
/// The same for a point about two messages with one id ([`same_id`]).
const SAME_ID: &str = "source:same:";

/// Two messages of a chat came with one id: the person looks at both.
pub(super) fn same_id(source: &str, name: &str, uid: &str, todo: &str, others: &[String]) -> NewAsk {
    let others = others.iter().rev().take(5).cloned().collect::<Vec<_>>().join(", ");
    NewAsk {
        key: format!("{SAME_ID}{source}:{uid}"),
        kind: AskKind::Do,
        title: format!("Two messages of “{}” have one id", contract::clean_line(name, 40)),
        reason: format!("{todo} came with the same message id as {others}, but with other words or from another sender. One of them can be false. Nothing was left out: look at each of them."),
        choices: vec!["I looked at them".into()],
        no_answer: "All of them stay.".into(),
        todo: todo.to_owned(),
        ..Default::default()
    }
}

/// The person looked at the messages with one id: the point goes.
fn seen_same_id(hub: &Mutex<Hub>, home: &std::path::Path, ask: &str) -> Result<String, String> {
    {
        let mut hub = lock(hub);
        let held = source_of(ask).and_then(|source| hub.boards.get_mut(source)).ok_or(GONE)?;
        held.board.asks.remove(ask).ok_or("this was answered already")?;
        held.dirty = true;
    }
    flush(hub, home)?;
    Ok("Noted. The messages stay as they are.".into())
}

/// The key of an ask about a comment: it stands for the exact text.
fn comment_key(source: &str, key: &str, text: &str) -> String {
    format!("{COMMENT}{source}:{key}:{}", digest_of(text, ""))
}

fn comment_answered(hub: &Mutex<Hub>, home: &std::path::Path, rest: &str, choice: usize) -> Result<String, String> {
    let (source, key, asked) = rest.split_once(':').and_then(|(source, rest)| rest.rsplit_once(':').map(|(key, asked)| (source, key, asked))).ok_or("not an ask of a source")?;
    {
        let mut hub = lock(hub);
        let held = hub.boards.get_mut(source).ok_or(GONE)?;
        held.board.asks.remove(&format!("{COMMENT}{rest}"));
        let link = held.board.links.get_mut(key).filter(|l| !l.proposed.is_empty() && digest_of(&l.proposed, "") == asked).ok_or("another text was asked about since: nothing was done")?;
        let text = std::mem::take(&mut link.proposed);
        link.approved = if choice == 0 { text } else { String::new() };
        held.dirty = true;
    }
    flush(hub, home)?;
    Ok(if choice == 0 { "The comment will have exactly this text.".into() } else { "The comment will have no link.".into() })
}

/// A linked request, as the book has it.
struct Linked {
    id: String,
    origin: Origin,
    ours: TicketState,
    stand: Stand,
    title: String,
    body: String,
    links: Vec<String>,
    group: String,
}

fn linked(book: &TodoBook, source: &str) -> Vec<Linked> {
    let of = |t: &Todo| {
        let origin = t.origin.clone().filter(|o| o.source == source)?;
        let links = t.links.iter().map(|l| l.target.clone()).chain(t.proof.iter().map(|p| p.target.clone())).collect();
        let stand = stand_of(book, t);
        Some(Linked { id: t.id.clone(), origin, ours: stand.state(), stand, title: t.title.clone(), body: t.body.clone(), links, group: book.event_group(&t.board).unwrap_or_default().to_owned() })
    };
    book.todos.iter().filter_map(of).collect()
}

/// What changes in one request.
struct Update {
    id: String,
    was: Origin,
    origin: Origin,
}

/// Brings the requests of a source and its tickets together: states by
/// [`decide`], and a mark where the ticket has new words. Safe to repeat. Answers what did not work.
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
        settle(&mut hub, world, source, &requests)
    };
    // What is to be sent is on the disk before anything says that it is.
    if let Err(error) = flush(hub, home) {
        return vec![error];
    }
    if !updates.is_empty() {
        let name = lock(hub).source(source).map(|s| s.config.name.clone()).unwrap_or_default();
        let mut refused = Vec::new();
        let changed = world.book.change(&mut |book| {
            // One that changed since it was looked at is looked at again.
            let still = updates.iter().filter(|u| book.todo(&u.id).is_some_and(|t| t.origin.as_ref() == Some(&u.was)));
            let ops = still.map(|u| vec![TodoOp::SourceChanged { id: u.id.clone(), origin: Some(u.origin.clone()), suggestion: None }]).collect();
            let results = book.apply_groups(ops, &Actor::bot(&name), &service(world.now), |_| Ok(()))?;
            refused = results.into_iter().filter_map(Result::err).collect();
            Ok(())
        });
        errors.extend(changed.err());
        errors.append(&mut refused);
    }
    for (group, ask) in asks {
        errors.extend(world.asks.raise(&group, ask).err());
    }
    errors
}

/// The store's side of [`reconcile`]: what changes in the book, and the asks
/// to raise (group, ask). A question that nobody needs to answer any more goes.
fn settle(hub: &mut Hub, world: &World, source: &str, requests: &[Linked]) -> (Vec<Update>, Vec<(String, NewAsk)>) {
    let (mut updates, mut asks) = (Vec::new(), Vec::new());
    let Some(config) = hub.source(source).map(|s| s.config.clone()) else { return (updates, asks) };
    let mut plans = Vec::new();
    let mut dropped = Vec::new();
    let mut open = BTreeSet::new();
    let Some(held) = hub.boards.get_mut(source) else { return (updates, asks) };
    let by_key: BTreeMap<&str, &Linked> = requests.iter().rev().map(|r| (r.origin.key.as_str(), r)).collect();
    for ticket in held.board.tickets.values_mut().filter(|t| t.todo.is_some() && !by_key.contains_key(t.key.as_str())) {
        // Its request was deleted.
        ticket.todo = None;
        held.dirty = true;
    }
    held.board.links.retain(|key, _| by_key.contains_key(key.as_str()));
    for (key, request) in by_key {
        // Not in the store (it was lost), or the key names another ticket
        // now: what the request knows stands there. The next read fills it,
        // or compares its id and says so.
        let known = held.board.tickets.get(key).is_some_and(|t| request.origin.uid.is_empty() || t.uid == request.origin.uid);
        if !known {
            let ticket = Ticket { key: key.to_owned(), title: request.title.clone(), text: request.body.clone(), state: request.origin.base, missing: request.origin.missing, uid: request.origin.uid.clone(), ..Default::default() };
            held.board.tickets.insert(key.to_owned(), ticket);
            held.board.checked.remove(key);
            held.dirty = true;
        }
        let Some(ticket) = held.board.tickets.get_mut(key) else { continue };
        if ticket.todo.as_deref() != Some(request.id.as_str()) {
            ticket.todo = Some(request.id.clone());
            held.dirty = true;
        }
        let known = held.board.links.get(key);
        let mut link = known.cloned().unwrap_or_default();
        if link.words.is_empty() {
            // Its accepted words are the ones it has.
            link.words = digest_of(&request.title, &request.body);
        }
        if link.ours != request.ours {
            link.ours = request.ours;
            link.since_ms = request.stand.ms.unwrap_or(world.now);
        }
        if request.ours != TicketState::Open || request.stand.joined {
            // Its comment is made now: a later yes is for no comment.
            link.proposed.clear();
        }
        if request.stand.joined {
            // The yes was for the result of this request, not of the other one.
            link.approved.clear();
        }
        if !link.proposed.is_empty() {
            open.insert(comment_key(source, key, &link.proposed));
        }
        let mut origin = Origin { offered: None, not_sent: false, missing: ticket.missing, uid: ticket.uid.clone(), ..request.origin.clone() };
        if ticket.missing {
            // Nothing else changes; its state is not known.
            (origin.offered, origin.not_sent) = (request.origin.offered, request.origin.not_sent);
            open.extend(origin.offered.map(|theirs| question_key(source, key, origin.base, theirs)));
            dropped.push(key.to_owned());
        } else {
            origin.new_text = digest(ticket) != link.words;
            match decide(request.origin.base, request.ours, ticket.state) {
                Sync::Agree(state) => {
                    origin.base = state;
                    dropped.push(key.to_owned());
                }
                Sync::Send(state) => {
                    origin.not_sent = true;
                    if config.write_back && link.since_ms >= config.write_back_since_ms {
                        let approved = Some(link.approved.clone()).filter(|a| !a.is_empty() && state == TicketState::Done);
                        plans.push((key.to_owned(), request, state, link.since_ms, approved));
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
                    open.insert(ask.key.clone());
                    if !held.board.asks.contains_key(&ask.key) {
                        asks.push((request.group.clone(), ask));
                    }
                }
            }
        }
        if held.board.links.get(key) != Some(&link) {
            held.board.links.insert(key.to_owned(), link);
            held.dirty = true;
        }
        if origin != request.origin {
            updates.push(Update { id: request.id.clone(), was: request.origin.clone(), origin });
        }
    }
    let before = held.board.asks.len();
    held.board.asks.retain(|key, _| open.contains(key));
    held.dirty |= held.board.asks.len() != before;
    for key in dropped {
        hub.unplan(source, &key);
    }
    for (key, request, state, since_ms, approved) in plans {
        let comment = approved.or_else(|| request.stand.comment());
        let uid = hub.ticket(source, &key).map(|t| t.uid.clone()).unwrap_or_default();
        hub.plan(write_back::Outgoing { source: source.to_owned(), key, uid, base: request.origin.base, state, comment, ..Default::default() }, &request.id, since_ms);
    }
    (updates, asks)
}

fn question_key(source: &str, key: &str, base: TicketState, theirs: TicketState) -> String {
    format!("source:{source}:{key}:{}:{}", word(base), word(theirs))
}

fn question(name: &str, source: &str, request: &Linked, base: TicketState, ours: TicketState, theirs: TicketState) -> NewAsk {
    NewAsk {
        key: question_key(source, &request.origin.key, base, theirs),
        kind: AskKind::Decide,
        title: format!("{} has two states", outside::quote(&contract::clean_line(&request.title, 80))),
        reason: format!("{} {} {} here and {} in “{}”.", request.id, if request.stand.joined { "was joined with another request. It is" } else { "is" }, word(ours), word(theirs), contract::clean_line(name, 80)),
        choices: vec!["Keep ours".into(), "Take theirs".into()],
        no_answer: "Both sides stay as they are.".into(),
        undo: true,
        todo: request.id.clone(),
        ..Default::default()
    }
}

/// The person answered an ask of [`question`] or [`propose_comment`] (its key
/// starts with `source:`): `choice` 0 keeps our state, or approves the text;
/// 1 takes theirs, or refuses it.
pub(super) fn answered(hub: &Mutex<Hub>, home: &std::path::Path, world: &World, ask: &str, choice: usize, actor: &Actor) -> Result<String, String> {
    if actor.kind != ActorKind::Human || actor.session.is_some() {
        return Err("only a person answers this".into());
    }
    if choice > 1 {
        return Err("not one of the choices".into());
    }
    if let Some((_, why)) = source_of(ask).and_then(|source| lock(hub).locked_of(source).cloned()) {
        return Err(format!("{why}; nothing was changed"));
    }
    if let Some(rest) = ask.strip_prefix(COMMENT) {
        return comment_answered(hub, home, rest, choice);
    }
    if ask.starts_with(SAME_ID) {
        return if choice == 0 { seen_same_id(hub, home, ask) } else { Err("not one of the choices".into()) };
    }
    // A ticket's key may hold a colon; the ids and states around it do not.
    let parts = ask.strip_prefix("source:").and_then(|rest| rest.split_once(':')).and_then(|(source, rest)| {
        let mut words = rest.rsplitn(3, ':');
        let (theirs, base, key) = (state_named(words.next()?)?, state_named(words.next()?)?, words.next()?);
        Some((source, key, base, theirs))
    });
    let (source, key, base, theirs) = parts.ok_or("not an ask of a source")?;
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
        touch(book, &id, world.now);
        message = if choice == 1 { format!("{id} is now {}.", word(theirs)) } else { format!("{id} keeps its state.") };
        Ok(())
    })?;
    sent.into_iter().for_each(world.emit);
    if let Some(held) = lock(hub).boards.get_mut(source) {
        held.board.asks.remove(ask);
        if let Some(link) = held.board.links.get_mut(key) {
            // The person decided now: that is what the switch looks at.
            link.since_ms = world.now;
        }
        held.dirty = true;
    }
    flush(hub, home)?;
    Ok(message)
}
