//! Sources: the outside boards and chats of the routed canvas
//! (docs/superpowers/specs/2026-12-21-factory-design.md §4).
//!
//! The service holds their store and is its only writer:
//! `<home>/canvas-agents/<canvas id>/sources/config.json` (the sources, their
//! switches and state), `<source id>.json` (tickets and how far they are
//! read), `outbox.json` (what waits to be sent back) and `intake.json` (the
//! chat messages that were taken). A file of a newer version, or one that
//! cannot be read, is never written.
//!
//! One thread ([`run`]) reads each board through one trait
//! ([`contract::Connection`]), follows what changed in the todo book
//! (`link.rs`) and sends states back where a person allowed it
//! (`write_back.rs`). Chats hand their messages over (`intake.rs`). Looking
//! at a source or ticket reads the store and calls nothing.
//!
//! The place that was connected and each ticket keep their lasting ids: when
//! a name or a key leads to another one, that is said and nothing is read
//! into the store or written.
//!
//! Locks: the hub's lock is never held while a source is called, a file is
//! written ([`flush`]), or the todo book is changed (its change sends a
//! snapshot, which reads [`lines`]).

mod contract;
mod github;
pub(super) mod intake;
mod link;
mod rules;
mod sorter;
mod write_back;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use canvas_host::server::Client;
use canvas_model::bus::Routing;
use canvas_model::todos::{Actor, TodoBook};
use canvas_model::works::ask::NewAsk;
use canvas_model::works::sources::{ChatView, SourceConfig, SourceOp, SourceState, SourceSummary, Ticket, TicketState};
use serde::{Deserialize, Serialize};

use super::{Shared, lock, log};
use crate::paths::now_ms;
use crate::protocol::ServiceMsg;
use contract::{Connection, SourceError};
pub(crate) use contract::{clean, clean_line, clean_link};
use link::World;
use rules::Cursor;

/// The version of every file of the store.
const VERSION: u32 = 1;
const MINUTE_MS: u64 = 60_000;
const HOUR_MS: u64 = 60 * MINUTE_MS;
const DAY_MS: u64 = 24 * HOUR_MS;
/// Changes are read again from this long before the newest one known.
const OVERLAP_MS: u64 = 2 * MINUTE_MS;
/// A closed ticket that no request uses leaves the store after this long.
const KEEP_CLOSED_MS: u64 = 14 * DAY_MS;
/// Pages, and tickets one by one, that a pass reads at most.
const PAGES: u32 = 10;
const GETS: usize = 20;
/// Tickets of one source, and the pages of open ones that can fill them.
const MAX_TICKETS: usize = 5_000;
const LIST_PAGES: u32 = 50;
const MAX_SOURCES: usize = 50;
/// Seconds between passes instead of a source's own interval (tests).
const POLL_SECS_ENV: &str = "ATELIER_SOURCE_POLL_SECS";

/// A source as it is stored.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Stored {
    config: SourceConfig,
    state: SourceState,
    /// Why, in words for the person.
    error: String,
    last_ms: u64,
    next_ms: u64,
    /// Its open tickets were read to the end once, and are on the disk.
    listed: bool,
    /// No call before this time (the source's rate limit).
    limited_ms: u64,
    /// Failures in a row.
    failures: u32,
    /// The source refused a change of ours: none is sent until the person
    /// switches it on again.
    read_only: String,
    /// The lasting id of the place (`Connection::identity`), from the first
    /// read: another one under the same name is neither read nor written.
    place: String,
    /// The person waits for this pass: windows see that it runs.
    #[serde(skip)]
    asked: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct ConfigFile {
    version: u32,
    sources: Vec<Stored>,
}

/// The reading of the whole list of open tickets, page by page.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Listing {
    page: u32,
    started_ms: u64,
    seen: BTreeSet<String>,
}

/// One source's tickets.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Board {
    version: u32,
    /// By key. `Ticket::todo` says which request uses it (the todo book decides that).
    tickets: BTreeMap<String, Ticket>,
    cursor: Option<Cursor>,
    listing: Option<Listing>,
    /// When the last whole list was begun.
    listed_ms: u64,
    /// When each linked ticket was last read by itself.
    checked: BTreeMap<String, u64>,
    /// Tickets that a whole list did not have: read by themselves next.
    doubted: BTreeSet<String>,
    /// What is remembered of the requests that use tickets.
    links: BTreeMap<String, link::Link>,
    /// What the person is asked and did not answer, by its key.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    asks: BTreeMap<String, NewAsk>,
    /// Requests (todo ids) that the sorting agent looked at.
    sorted: BTreeSet<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct OutboxFile {
    version: u32,
    outgoing: Vec<write_back::Outgoing>,
}

/// A file that must not be written, and why.
type Locked = (SourceState, String);

#[derive(Debug, Default)]
struct Held {
    board: Board,
    locked: Option<Locked>,
    dirty: bool,
}

/// The sources of the canvas they belong to.
#[derive(Debug, Default)]
pub(super) struct Hub {
    canvas: String,
    sources: Vec<Stored>,
    boards: BTreeMap<String, Held>,
    /// What waits to be sent back.
    outbox: Vec<write_back::Outgoing>,
    /// The messages of chats that were taken.
    taken: intake::Taken,
    pace: sorter::Pace,
    locked: Option<Locked>,
    /// The texts of the small files as they are stored.
    saved: String,
    outbox_saved: String,
    taken_dirty: bool,
    /// Sources that were removed: their files go.
    gone: Vec<String>,
    /// The source that is read now.
    busy: Option<String>,
}

/// What a pass found.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Change {
    /// A new ticket, or one that says something else now.
    Ticket { source: String, key: String },
    Missing { source: String, key: String },
    State { source: String, state: SourceState },
}

/// Makes the connection of a source.
type Connect<'a> = dyn Fn(&SourceConfig) -> Result<Box<dyn Connection>, String> + 'a;

/// What a pass works with.
pub(super) struct Env<'a> {
    pub home: &'a Path,
    pub canvas: &'a str,
    pub now: u64,
    pub connect: &'a Connect<'a>,
}

/// Why a pass ended early.
enum Stop {
    /// The source was removed, or another canvas is held now.
    Gone,
    Error(SourceError),
}

impl From<SourceError> for Stop {
    fn from(error: SourceError) -> Self {
        Stop::Error(error)
    }
}

fn sources_dir(home: &Path, canvas: &str) -> PathBuf {
    crate::canvas_wide::canvas_dir(home, canvas).join("sources")
}

/// A source's id is the name of its file.
fn valid_id(id: &str) -> bool {
    (1..=60).contains(&id.len()) && !id.starts_with('-') && !["config", "outbox", "intake"].contains(&id) && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Reads one file of the store: its data (default: there is none), and why
/// it must not be written.
fn read_file<T: Default + serde::de::DeserializeOwned>(path: &Path) -> (T, Option<Locked>) {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return (T::default(), None),
        Err(error) => return (T::default(), Some((SourceState::Failed, format!("{} cannot be read ({error}): it is left as it is", path.display())))),
    };
    let value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(value) => value,
        Err(error) => return (T::default(), Some((SourceState::Failed, format!("{} is damaged ({error}): it is left as it is", path.display())))),
    };
    let newer = value["version"].as_u64().unwrap_or(0) > u64::from(VERSION);
    match serde_json::from_value(value) {
        Ok(data) if newer => (data, Some((SourceState::Newer, "a newer Atelier wrote its store: update Atelier".into()))),
        Ok(data) => (data, None),
        Err(_) if newer => (T::default(), Some((SourceState::Newer, "a newer Atelier wrote its store: update Atelier".into()))),
        Err(error) => (T::default(), Some((SourceState::Failed, format!("{} is damaged ({error}): it is left as it is", path.display())))),
    }
}

/// Writes a file whole or not at all, flushed before it replaces the old
/// one: what is noted before a call is there after any stop.
fn write_file(path: &Path, text: &str) -> Result<(), String> {
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let written = path.parent().map_or(Ok(()), std::fs::create_dir_all).and_then(|()| std::fs::File::create(&temp)).and_then(|mut file| {
        file.write_all(text.as_bytes())?;
        let home = path.ancestors().nth(4).unwrap_or(path);
        trace(home, "before sync");
        let result = file.sync_all();
        trace(home, "after sync");
        result
    });
    written.and_then(|()| std::fs::rename(&temp, path)).map_err(|e| {
        let _ = std::fs::remove_file(&temp);
        format!("cannot save {}: {e}", path.display())
    })
}

/// One write of the store at a time. Nobody waits for it with the hub's lock
/// held: a slow disk holds up no window and no snapshot.
static WRITER: Mutex<()> = Mutex::new(());

/// One change of the store's folder.
enum Unsaved {
    Board(String, Box<Board>),
    Outbox(String),
    Taken(intake::Taken),
    Config(String),
    Gone(String),
}

/// Writes what changed, and only that. `Err`: the rest stays to be written.
/// The caller does not hold the hub's lock.
fn flush(hub: &Mutex<Hub>, home: &Path) -> Result<(), String> {
    let _turn = lock(&WRITER);
    flush_in_turn(hub, home)
}

fn flush_in_turn(hub: &Mutex<Hub>, home: &Path) -> Result<(), String> {
    let (canvas, mut files) = {
        let mut hub = lock(hub);
        (hub.canvas.clone(), std::collections::VecDeque::from(hub.unsaved()))
    };
    let dir = sources_dir(home, &canvas);
    while let Some(file) = files.front() {
        let written = match file {
            Unsaved::Board(id, board) => serde_json::to_string(board).map_err(|e| e.to_string()).and_then(|text| write_file(&dir.join(format!("{id}.json")), &text)),
            Unsaved::Outbox(text) => write_file(&dir.join("outbox.json"), text),
            Unsaved::Taken(taken) => serde_json::to_string(taken).map_err(|e| e.to_string()).and_then(|text| write_file(&dir.join("intake.json"), &text)),
            Unsaved::Config(text) => write_file(&dir.join("config.json"), text),
            Unsaved::Gone(id) => {
                // Without its line in the config nothing reads it again.
                let _ = std::fs::remove_file(dir.join(format!("{id}.json")));
                Ok(())
            }
        };
        if let Err(error) = written {
            lock(hub).not_written(&canvas, files);
            return Err(error);
        }
        files.pop_front();
    }
    Ok(())
}

/// Holds `canvas`'s sources (those held before are saved first).
pub(super) fn open(hub: &Mutex<Hub>, home: &Path, canvas: &str) {
    if lock(hub).canvas == canvas {
        return;
    }
    let _turn = lock(&WRITER);
    // A change that comes between the write and the exchange is written too.
    for last in [false, false, true] {
        if lock(hub).canvas == canvas {
            return;
        }
        let failed = flush_in_turn(hub, home).is_err();
        let next = Hub::load(home, canvas);
        let mut hub = lock(hub);
        if last || failed || !hub.is_unsaved() {
            *hub = next;
            return;
        }
    }
}

/// A window's operation, on the disk before it is answered.
fn change(hub: &Mutex<Hub>, home: &Path, op: SourceOp, now: u64, check: &dyn Fn(&SourceConfig) -> Result<(), String>) -> Result<String, String> {
    let message = lock(hub).change(op, now, check)?;
    flush(hub, home)?;
    Ok(message)
}

/// Milliseconds between two passes of a source.
fn interval_ms(config: &SourceConfig) -> u64 {
    let test = canvas_common::env::var(POLL_SECS_ENV).ok().and_then(|s| s.parse::<u64>().ok()).filter(|s| *s > 0);
    test.unwrap_or(config.every_secs.max(60)).saturating_mul(1_000)
}

/// Whether two answers say the same (their time and comments apart).
fn same_words(a: &Ticket, b: &Ticket) -> bool {
    (&a.title, &a.text, &a.author, &a.url, a.state, &a.labels, &a.moved_to, a.missing) == (&b.title, &b.text, &b.author, &b.url, b.state, &b.labels, &b.moved_to, b.missing)
}

/// What [`Board::take`] did with a ticket.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Took {
    /// It is new, or says something else.
    news: bool,
    /// The board changed.
    stored: bool,
    /// Another ticket has this key now: nothing was taken.
    other: bool,
}

/// What is said of a ticket whose key names another one now.
fn another_ticket(key: &str) -> SourceError {
    SourceError::Changed(format!("ticket {} is another one now than the one that is known: it is neither read nor written", contract::clean_line(key, 40)))
}

impl Board {
    /// Takes a ticket as the source has it now (`whole`: read by itself, with
    /// its comments).
    fn take(&mut self, mut ticket: Ticket, whole: bool) -> Took {
        ticket.missing = ticket.moved_to.is_some();
        let Some(old) = self.tickets.get(&ticket.key) else {
            self.tickets.insert(ticket.key.clone(), ticket);
            return Took { news: true, stored: true, other: false };
        };
        if ticket.missing {
            // Its new place may give it another id.
            ticket.uid.clone_from(&old.uid);
        } else if !old.uid.is_empty() && old.uid != ticket.uid {
            return Took { other: true, ..Default::default() };
        }
        if !whole {
            // An older page: what is known came later.
            if ticket.updated_ms < old.updated_ms {
                return Took::default();
            }
            ticket.comments.clone_from(&old.comments);
            if ticket.updated_ms != old.updated_ms {
                // It is read by itself soon, for its comments.
                self.checked.remove(&ticket.key);
            }
        }
        ticket.todo.clone_from(&old.todo);
        let took = Took { news: !same_words(old, &ticket), stored: *old != ticket, other: false };
        self.tickets.insert(ticket.key.clone(), ticket);
        took
    }

    /// The tickets that are read by themselves now: doubted ones, and each
    /// linked one once a day.
    fn due(&self, now: u64) -> Vec<String> {
        let linked = self.tickets.values().filter(|t| t.todo.is_some()).map(|t| &t.key);
        let linked = linked.filter(|key| self.checked.get(*key).is_none_or(|ms| now.saturating_sub(*ms) >= DAY_MS) && !self.doubted.contains(*key));
        self.doubted.iter().chain(linked).take(GETS).cloned().collect()
    }

    /// The end of a whole list: open tickets that were not on it are doubted.
    fn listed(&mut self, listing: Listing, whole: bool) {
        if whole {
            let gone = self.tickets.values().filter(|t| t.state == TicketState::Open && !t.missing && t.updated_ms < listing.started_ms && !listing.seen.contains(&t.key));
            self.doubted.extend(gone.map(|t| t.key.clone()).collect::<Vec<_>>());
        }
        self.listed_ms = listing.started_ms;
    }

    /// Old closed tickets leave, those that the source no longer has, and
    /// what is more than the store holds
    /// (closed ones first, then the oldest). A linked ticket always stays.
    fn trim(&mut self, now: u64) {
        let closed = |t: &Ticket| matches!(t.state, TicketState::Done | TicketState::Declined);
        self.tickets.retain(|_, t| t.todo.is_some() || (!t.missing && (!closed(t) || now.saturating_sub(t.updated_ms) <= KEEP_CLOSED_MS)));
        let extra = self.tickets.len().saturating_sub(MAX_TICKETS);
        if extra > 0 {
            let mut free: Vec<(bool, u64, String)> = self.tickets.values().filter(|t| t.todo.is_none()).map(|t| (!closed(t), t.updated_ms, t.key.clone())).collect();
            free.sort();
            for (_, _, key) in free.into_iter().take(extra) {
                self.tickets.remove(&key);
            }
        }
        self.checked.retain(|key, _| self.tickets.contains_key(key));
        self.doubted.retain(|key| self.tickets.contains_key(key));
    }

    /// More is to be read at once than one pass may.
    fn behind(&self) -> bool {
        self.listing.is_some() || self.cursor.is_some_and(|c| c.page > 1)
    }
}

impl Hub {
    /// A canvas's store as it is on the disk.
    fn load(home: &Path, canvas: &str) -> Hub {
        let mut hub = Hub { canvas: canvas.to_owned(), ..Default::default() };
        if crate::doc::valid_canvas_id(canvas) {
            hub.read(home);
        }
        hub
    }

    fn read(&mut self, home: &Path) {
        let dir = sources_dir(home, &self.canvas);
        let (file, locked) = read_file::<ConfigFile>(&dir.join("config.json"));
        let (outbox, outbox_locked) = read_file::<OutboxFile>(&dir.join("outbox.json"));
        let (taken, taken_locked) = read_file::<intake::Taken>(&dir.join("intake.json"));
        self.taken = taken;
        self.locked = locked.or(outbox_locked).or(taken_locked);
        self.outbox = outbox.outgoing;
        self.outbox_saved = self.outbox_text();
        self.sources = file.sources.into_iter().filter(|s| valid_id(&s.config.id)).collect();
        self.saved = self.config_text();
        for source in &self.sources {
            let (board, locked) = read_file::<Board>(&dir.join(format!("{}.json", source.config.id)));
            self.boards.insert(source.config.id.clone(), Held { board, locked, dirty: false });
        }
    }

    fn config_text(&self) -> String {
        serde_json::to_string_pretty(&ConfigFile { version: VERSION, sources: self.sources.clone() }).unwrap_or_default()
    }

    fn outbox_text(&self) -> String {
        serde_json::to_string_pretty(&OutboxFile { version: VERSION, outgoing: self.outbox.clone() }).unwrap_or_default()
    }

    /// What is to be written, and counts as written from now on: the tickets
    /// first, so that after a stop in between a source is read again rather
    /// than thought to be read.
    fn unsaved(&mut self) -> Vec<Unsaved> {
        let mut files = Vec::new();
        if !crate::doc::valid_canvas_id(&self.canvas) || self.locked.is_some() {
            return files;
        }
        for (id, held) in self.boards.iter_mut().filter(|(_, h)| h.dirty && h.locked.is_none()) {
            held.dirty = false;
            held.board.version = VERSION;
            files.push(Unsaved::Board(id.clone(), Box::new(held.board.clone())));
        }
        let text = self.outbox_text();
        if text != self.outbox_saved {
            self.outbox_saved.clone_from(&text);
            files.push(Unsaved::Outbox(text));
        }
        if std::mem::take(&mut self.taken_dirty) {
            files.push(Unsaved::Taken(intake::Taken { version: VERSION, chats: self.taken.chats.clone() }));
        }
        let text = self.config_text();
        if text != self.saved {
            self.saved.clone_from(&text);
            files.push(Unsaved::Config(text));
        }
        files.extend(self.gone.drain(..).map(Unsaved::Gone));
        files
    }

    /// Whether something waits to be written.
    fn is_unsaved(&self) -> bool {
        let changed = self.boards.values().any(|h| h.dirty && h.locked.is_none()) || self.taken_dirty || !self.gone.is_empty() || self.outbox_text() != self.outbox_saved || self.config_text() != self.saved;
        changed && self.locked.is_none() && crate::doc::valid_canvas_id(&self.canvas)
    }

    /// These could not be written: the next write tries them again.
    fn not_written(&mut self, canvas: &str, files: impl IntoIterator<Item = Unsaved>) {
        if self.canvas != canvas {
            return;
        }
        for file in files {
            match file {
                Unsaved::Board(id, _) => {
                    if let Some(held) = self.boards.get_mut(&id) {
                        held.dirty = true;
                    }
                }
                Unsaved::Outbox(_) => self.outbox_saved.clear(),
                Unsaved::Taken(_) => self.taken_dirty = true,
                Unsaved::Config(_) => self.saved.clear(),
                Unsaved::Gone(id) => self.gone.push(id),
            }
        }
    }

    fn source(&self, id: &str) -> Option<&Stored> {
        self.sources.iter().find(|s| s.config.id == id)
    }

    fn source_mut(&mut self, id: &str) -> Option<&mut Stored> {
        self.sources.iter_mut().find(|s| s.config.id == id)
    }

    /// Why nothing of a source may change, if so.
    fn locked_of(&self, id: &str) -> Option<&Locked> {
        self.locked.as_ref().or_else(|| self.boards.get(id).and_then(|h| h.locked.as_ref()))
    }

    /// A ticket as it is stored.
    pub(super) fn ticket(&self, source: &str, key: &str) -> Option<&Ticket> {
        self.boards.get(source)?.board.tickets.get(key)
    }

    /// The sources that are read now.
    fn due(&self, now: u64) -> Vec<String> {
        self.sources.iter().filter(|s| polls(&s.config.kind) && s.next_ms.max(s.limited_ms) <= now && self.locked_of(&s.config.id).is_none()).map(|s| s.config.id.clone()).collect()
    }

    /// Begins a pass; `None`: it is not its time, or it may not be written.
    fn begin(&mut self, env: &Env, id: &str) -> Option<SourceConfig> {
        if self.canvas != env.canvas || self.busy.is_some() || !self.due(env.now).iter().any(|s| s == id) {
            return None;
        }
        self.busy = Some(id.to_owned());
        self.source(id).map(|s| s.config.clone())
    }

    /// The end of a pass: the source's state and when it is read again.
    /// `stored`: what it read is on the disk, where windows read the tickets.
    fn finish(&mut self, env: &Env, id: &str, result: Result<(), Stop>, stored: bool) -> Option<SourceState> {
        if self.busy.as_deref() == Some(id) {
            self.busy = None;
        }
        if self.canvas != env.canvas {
            return None;
        }
        if let Some(held) = self.boards.get_mut(id) {
            let before = held.board.tickets.len();
            held.board.trim(env.now);
            held.dirty |= held.board.tickets.len() != before;
        }
        let behind = self.boards.get(id).is_some_and(|h| h.board.behind());
        let full = self.boards.get(id).is_some_and(|h| h.board.tickets.len() >= MAX_TICKETS);
        let listed = stored && self.boards.get(id).is_some_and(|h| h.board.listed_ms > 0);
        let source = self.source_mut(id)?;
        source.listed |= listed;
        let interval = interval_ms(&source.config);
        let before = source.state;
        source.asked = false;
        match result {
            Err(Stop::Gone) => return None,
            Ok(()) => {
                source.failures = 0;
                source.last_ms = env.now;
                // The rest of a long list does not wait for the whole interval.
                source.next_ms = env.now + if behind { interval.min(MINUTE_MS) } else { interval };
                (source.state, source.error) = if !source.read_only.is_empty() {
                    (SourceState::ReadOnly, source.read_only.clone())
                } else if full {
                    (SourceState::Ok, format!("it has more than {MAX_TICKETS} tickets: the rest is not shown"))
                } else {
                    (SourceState::Ok, String::new())
                };
            }
            Err(Stop::Error(error)) => source.failed(error, env.now),
        }
        let after = source.state;
        (before != after).then_some(after)
    }

    /// Connects, removes and switches (a window's operation; [`SourceOp::Use`]
    /// is `link.rs`'s). `check`: whether a kind knows a target.
    fn change(&mut self, op: SourceOp, now: u64, check: &dyn Fn(&SourceConfig) -> Result<(), String>) -> Result<String, String> {
        if !crate::doc::valid_canvas_id(&self.canvas) {
            return Err("no canvas with an id is open in Atelier".into());
        }
        if let Some((_, why)) = &self.locked {
            return Err(format!("{why}; nothing was changed"));
        }
        let known = |hub: &Self, id: &str| hub.source(id).map(|s| s.config.name.clone()).ok_or_else(|| "that source is not connected (any more)".to_owned());
        let message = match op {
            SourceOp::Connect { kind, name, target, board } => {
                let name = contract::clean_line(&name, 80);
                let config = SourceConfig { id: self.new_id(&name), kind, target: target.trim().to_owned(), board: board.trim().to_owned(), name, ..Default::default() };
                if config.name.is_empty() {
                    return Err("the source needs a name".into());
                }
                if self.sources.len() >= MAX_SOURCES {
                    return Err(format!("a canvas has at most {MAX_SOURCES} sources"));
                }
                if let Some(other) = self.sources.iter().find(|s| s.config.name.eq_ignore_ascii_case(&config.name) || (polls(&config.kind) && s.config.kind == config.kind && place(&s.config) == place(&config))) {
                    return Err(format!("“{}” is connected already", other.config.name));
                }
                check(&config)?;
                let message = format!("“{}” is connected. Nothing is written back to it.", config.name);
                self.boards.insert(config.id.clone(), Held { dirty: true, ..Default::default() });
                // Nobody asks a chat: it is ready at once.
                let state = if polls(&config.kind) { SourceState::New } else { SourceState::Ok };
                self.sources.push(Stored { config, state, asked: true, ..Default::default() });
                message
            }
            SourceOp::Remove { source } => {
                let name = known(self, &source)?;
                self.sources.retain(|s| s.config.id != source);
                self.boards.remove(&source);
                self.drop_outgoing(&source);
                if self.busy.as_deref() == Some(source.as_str()) {
                    self.busy = None;
                }
                self.gone.push(source);
                format!("“{name}” is removed. Its requests stay.")
            }
            SourceOp::SetWriteBack { source, on } => {
                let name = known(self, &source)?;
                let stored = self.source_mut(&source).ok_or("the source went missing")?;
                if !polls(&stored.config.kind) {
                    return Err(format!("“{name}” has no state that could be written"));
                }
                if on && !stored.config.write_back {
                    // Nothing that was closed before is sent.
                    stored.config.write_back_since_ms = now;
                }
                stored.config.write_back = on;
                if !std::mem::take(&mut stored.read_only).is_empty() {
                    (stored.state, stored.error) = (SourceState::Ok, String::new());
                }
                if on {
                    self.retry_refused(&source);
                } else {
                    self.drop_outgoing(&source);
                }
                if on { format!("“{name}” now gets the state and one comment of requests that you close.") } else { format!("Nothing is written back to “{name}”.") }
            }
            SourceOp::SetSort { source, on } => {
                let name = known(self, &source)?;
                self.source_mut(&source).ok_or("the source went missing")?.config.sort = on;
                if on { format!("An agent without tools suggests a goal for requests of “{name}”.") } else { format!("No agent looks at requests of “{name}”.") }
            }
            SourceOp::CheckNow { source } => {
                let name = known(self, &source)?;
                let stored = self.source_mut(&source).ok_or("the source went missing")?;
                if stored.limited_ms > now {
                    return Err(format!("“{name}” limits how often it is asked: it is checked in {} min", (stored.limited_ms - now).div_ceil(MINUTE_MS)));
                }
                stored.next_ms = 0;
                stored.asked = true;
                // Whole: also what was deleted there is seen now, not tomorrow.
                if let Some(held) = self.boards.get_mut(&source) {
                    held.board.listed_ms = 0;
                }
                format!("“{name}” is checked now.")
            }
            SourceOp::SetOwners { .. } | SourceOp::TestMessage { .. } | SourceOp::Use { .. } | SourceOp::TakeText { .. } | SourceOp::KeepText { .. } | SourceOp::ProposeComment { .. } | SourceOp::Answer { .. } => return Err("not supported".into()),
        };
        Ok(message)
    }

    /// The place of a source is called `target` now. Its shown name follows
    /// when it was the old target; a name that the person gave stays.
    fn renamed(&mut self, id: &str, target: &str) {
        let Some(old) = self.source(id).map(|s| s.config.clone()) else { return };
        let config = SourceConfig { target: target.to_owned(), ..old.clone() };
        if place(&old) == place(&config) {
            return;
        }
        let taken = self.sources.iter().any(|s| s.config.id != id && s.config.name.eq_ignore_ascii_case(target));
        let follows = old.name.eq_ignore_ascii_case(&old.target) && !taken;
        if let Some(stored) = self.source_mut(id) {
            stored.config = SourceConfig { name: if follows { contract::clean_line(target, 80) } else { old.name }, ..config };
        }
    }

    fn new_id(&self, name: &str) -> String {
        let name = canvas_model::todos::slug(name);
        format!("{name}-{}", &uuid::Uuid::new_v4().simple().to_string()[..8])
    }
}

impl Stored {
    /// A failed call: what windows say, and when it is tried again.
    fn failed(&mut self, error: SourceError, now: u64) {
        let (state, why) = match error {
            SourceError::Limited { until_ms } => {
                self.limited_ms = until_ms;
                self.next_ms = until_ms;
                (self.state, self.error) = (SourceState::Waiting, String::new());
                return;
            }
            SourceError::SignIn(why) => (SourceState::SignIn, why),
            SourceError::NoAccess(why) => (SourceState::NoAccess, why),
            SourceError::Missing => (SourceState::Failed, "the source does not know its own list".into()),
            SourceError::Changed(why) | SourceError::Failed(why) => (SourceState::Failed, why),
        };
        self.failures = self.failures.saturating_add(1);
        self.next_ms = now + rules::wait_ms(self.failures, interval_ms(&self.config));
        (self.state, self.error) = (state, contract::clean_line(&why, 300));
    }
}

/// Reads what is new in one source, when it is time. The hub's lock is free
/// while a call runs; a source that is removed meanwhile stays removed.
pub(super) fn pass(hub: &Mutex<Hub>, env: &Env, source: &str) -> Vec<Change> {
    let Some(config) = lock(hub).begin(env, source) else { return Vec::new() };
    let mut found = BTreeMap::new();
    let mut result = match (env.connect)(&config) {
        Ok(connection) => read(hub, env, source, connection.as_ref(), &mut found),
        Err(why) => Err(Stop::Error(SourceError::Failed(why))),
    };
    // The tickets are on the disk before anything says that they were read:
    // windows read them there.
    let stored = flush(hub, env.home);
    let is_stored = stored.is_ok();
    if let (Ok(()), Err(why)) = (&result, stored) {
        result = Err(Stop::Error(SourceError::Failed(why)));
    }
    let state = lock(hub).finish(env, source, result, is_stored);
    if let Err(why) = flush(hub, env.home) {
        let mut hub = lock(hub);
        if hub.canvas == env.canvas
            && let Some(source) = hub.source_mut(source)
        {
            source.error = why;
        }
    }
    let source = || source.to_owned();
    let changes = found.into_iter().map(|(key, missing)| if missing { Change::Missing { source: source(), key } } else { Change::Ticket { source: source(), key } });
    changes.chain(state.map(|state| Change::State { source: source(), state })).collect()
}

/// Whether `connection` still leads to the place that was connected; the
/// first read (`pin`) says which one that is. A place that was renamed is
/// known by its new name from now on.
fn same_place(hub: &Mutex<Hub>, env: &Env, source: &str, connection: &dyn Connection, pin: bool) -> Result<(), Stop> {
    let contract::Place { id, target } = connection.identity()?;
    let mut hub = lock(hub);
    if hub.canvas != env.canvas {
        return Err(Stop::Gone);
    }
    let known = hub.source(source).is_some_and(|s| s.place == id);
    if known && !target.is_empty() {
        hub.renamed(source, &target);
    }
    let twin = hub.sources.iter().find(|s| s.config.id != source && s.place == id).map(|s| s.config.name.clone());
    let stored = hub.source_mut(source).ok_or(Stop::Gone)?;
    if stored.place == id {
        return Ok(());
    }
    if !stored.place.is_empty() || !pin {
        return Err(SourceError::Changed(format!("{} is another place now than the one that was connected: nothing is read or written. Remove the source and connect it again if that is right", contract::clean_line(&stored.config.target, 100))).into());
    }
    if let Some(twin) = twin {
        return Err(SourceError::Changed(format!("it is the same place as “{twin}”: remove one of them")).into());
    }
    stored.place = id;
    Ok(())
}

/// Works on a source's board, if it is still there. `f` sets `dirty` when it
/// changed something.
fn with_board<R>(hub: &Mutex<Hub>, env: &Env, source: &str, f: impl FnOnce(&mut Held) -> R) -> Result<R, Stop> {
    let mut hub = lock(hub);
    if hub.canvas != env.canvas {
        return Err(Stop::Gone);
    }
    let held = hub.boards.get_mut(source).ok_or(Stop::Gone)?;
    Ok(f(held))
}

/// The calls of a pass. `changes`: the keys of what changed, and whether it is missing.
fn read(hub: &Mutex<Hub>, env: &Env, source: &str, connection: &dyn Connection, changes: &mut BTreeMap<String, bool>) -> Result<(), Stop> {
    let now = env.now;
    let mut pages = PAGES;
    same_place(hub, env, source, connection, true)?;
    let mut others = BTreeSet::new();
    let mut take = |held: &mut Held, t: Ticket, whole: bool| {
        let (key, missing) = (t.key.clone(), t.moved_to.is_some());
        let took = held.board.take(t, whole);
        held.dirty |= took.stored;
        if took.other {
            others.insert(key);
        } else if took.news {
            changes.insert(key, missing);
        }
    };
    // Every open ticket: the first time, and once a day (a ticket that moves
    // on the list while it is read can be lost).
    let mut listing = with_board(hub, env, source, |held| {
        let board = &mut held.board;
        if board.listing.is_none() && (board.listed_ms == 0 || now.saturating_sub(board.listed_ms) >= DAY_MS) {
            board.listing = Some(Listing { page: 1, started_ms: now, ..Default::default() });
            // Old closed tickets are not read.
            board.cursor.get_or_insert(Cursor { since_ms: now.saturating_sub(HOUR_MS), page: 1 });
            held.dirty = true;
        }
        board.listing.as_ref().map(|l| l.page)
    })?;
    while let Some(page) = listing
        && pages > 0
    {
        let found = connection.list(page)?;
        pages -= 1;
        listing = with_board(hub, env, source, |held| {
            held.dirty = true;
            if let Some(listing) = &mut held.board.listing {
                listing.seen.extend(found.tickets.iter().map(|t| t.key.clone()));
                listing.page = page + 1;
            }
            found.tickets.into_iter().for_each(|t| take(held, t, false));
            if found.full && page < LIST_PAGES {
                return Some(page + 1);
            }
            if let Some(listing) = held.board.listing.take() {
                held.board.listed(listing, !found.full);
            }
            None
        })?;
    }
    // What changed since, in every state.
    while pages > 0 && listing.is_none() {
        let cursor = with_board(hub, env, source, |held| held.board.cursor.unwrap_or(Cursor { since_ms: now.saturating_sub(HOUR_MS), page: 1 }))?;
        let found = connection.changes_since(cursor.since_ms.saturating_sub(OVERLAP_MS), cursor.page)?;
        pages -= 1;
        with_board(hub, env, source, |held| {
            found.tickets.into_iter().for_each(|t| take(held, t, false));
            let mut next = rules::advance(cursor, found.newest_ms, found.full);
            // All is read. A quiet source moves on slowly, or the last big
            // change would be read again for ever; a day, because clocks differ.
            if !found.full && now.saturating_sub(DAY_MS) > next.since_ms + HOUR_MS {
                next.since_ms = now - DAY_MS;
            }
            held.dirty |= held.board.cursor != Some(next);
            held.board.cursor = Some(next);
        })?;
        if !found.full {
            break;
        }
    }
    // Tickets by themselves: linked ones once a day, and doubted ones.
    let mut gone = Vec::new();
    for key in with_board(hub, env, source, |held| held.board.due(now))? {
        match connection.get(&key) {
            Ok(found) => with_board(hub, env, source, |held| {
                held.board.checked.insert(key.clone(), now);
                held.board.doubted.remove(&key);
                held.dirty = true;
                take(held, found, true);
            })?,
            Err(SourceError::Missing) => gone.push(key),
            Err(error) => return Err(error.into()),
        }
    }
    if !gone.is_empty() {
        // Only while the board itself still answers: an account that lost its
        // access finds nothing either.
        connection.list(1)?;
        with_board(hub, env, source, |held| {
            held.dirty = true;
            let board = &mut held.board;
            for key in gone {
                board.checked.insert(key.clone(), now);
                board.doubted.remove(&key);
                if let Some(t) = board.tickets.get_mut(&key)
                    && !std::mem::replace(&mut t.missing, true)
                {
                    changes.insert(key, true);
                }
            }
        })?;
    }
    match others.first() {
        Some(key) => Err(another_ticket(key).into()),
        None => Ok(()),
    }
}

/// The sources as windows see them. Reads the store only.
pub(super) fn lines(hub: &Hub, now: u64) -> Vec<SourceSummary> {
    let line = |s: &Stored| {
        let id = &s.config.id;
        let tickets = || hub.boards.get(id).into_iter().flat_map(|h| h.board.tickets.values());
        let (state, error) = match hub.locked_of(id) {
            Some((state, why)) => (*state, why.clone()),
            None if s.asked && hub.busy.as_ref() == Some(id) => (SourceState::Checking, String::new()),
            None if s.limited_ms > now => (SourceState::Waiting, s.error.clone()),
            None => (s.state, s.error.clone()),
        };
        // A source that is read well can still refuse a result.
        let error = if error.is_empty() && state == SourceState::Ok { hub.unsent(id) } else { error };
        SourceSummary {
            id: id.clone(),
            name: s.config.name.clone(),
            kind: s.config.kind.clone(),
            state,
            last_ms: Some(s.last_ms).filter(|ms| *ms > 0),
            next_ms: Some(s.next_ms.max(s.limited_ms)).filter(|ms| *ms > 0 && polls(&s.config.kind)),
            items: tickets().filter(|t| t.state == TicketState::Open && !t.missing).count(),
            linked: tickets().filter(|t| t.todo.is_some()).count(),
            missing: tickets().filter(|t| t.todo.is_some() && t.missing).count(),
            error,
            first_read: polls(&s.config.kind) && !s.listed && hub.locked_of(id).is_none(),
            config: s.config.clone(),
            asks: hub.boards.get(id).into_iter().flat_map(|h| h.board.asks.values().cloned()).collect(),
            chat: s.config.kind == CHAT,
        }
    };
    hub.sources.iter().map(line).collect()
}

/// A kind that hands its messages over (`atelier intake add`): nobody asks it.
const CHAT: &str = "chat";

/// Whether the service asks this kind for changes.
fn polls(kind: &str) -> bool {
    kind != CHAT
}

/// The connection of a source: the only place that knows the kinds.
fn connection(config: &SourceConfig) -> Result<Box<dyn Connection>, String> {
    match config.kind.as_str() {
        "github" => Ok(Box::new(github::GitHub::new(&config.target, Box::new(super::gh::Gh))?)),
        other => Err(format!("this version of Atelier has no connection of the kind {:?}", contract::clean_line(other, 40))),
    }
}

/// What a target names, however it is written: equal for the same place.
fn place(config: &SourceConfig) -> String {
    match (config.kind.as_str(), github::parse_target(&config.target)) {
        ("github", Ok((host, owner, repo))) => format!("{host}/{owner}/{repo}").to_lowercase(),
        _ => config.target.to_lowercase(),
    }
}

/// Whether a new source can be: its kind and its target are known.
fn check(config: &SourceConfig) -> Result<(), String> {
    if polls(&config.kind) {
        return connection(config).map(|_| ());
    }
    // A message names its chat with at most this much (`Message::checked`).
    if contract::clean_line(&config.name, crate::sources_cli::MAX_CHAT) == config.name { Ok(()) } else { Err(format!("the name of a chat has at most {} characters", crate::sources_cli::MAX_CHAT)) }
}

/// The todo book through the service.
struct ServiceBook<'a>(&'a Shared, &'a str);

impl link::Book for ServiceBook<'_> {
    fn change(&self, f: &mut dyn FnMut(&mut TodoBook) -> Result<(), String>) -> Result<(), String> {
        super::todos::with_book(self.0, self.1, f)
    }
}

/// The questions about tickets: kept with their source and shown in Tasks.
struct ServiceAsks<'a>(&'a Shared);

impl link::Asks for ServiceAsks<'_> {
    fn raise(&self, _group: &str, ask: NewAsk) -> Result<(), String> {
        link::raise(&self.0.sources, &self.0.instance.home, ask)?;
        super::passive::send_snapshot_now(self.0, None);
        super::works_page::wake(self.0);
        Ok(())
    }
}

/// Runs `f` with this service around it, the sources of `canvas` held.
fn with_world<R>(shared: &Shared, canvas: &str, now: u64, f: impl FnOnce(&World) -> R) -> R {
    open(&shared.sources, &shared.instance.home, canvas);
    let emit = |event| {
        let _ = shared.bus_tx.send(event);
    };
    f(&World { canvas, now, book: &ServiceBook(shared, canvas), asks: &ServiceAsks(shared), emit: &emit })
}

/// What the person is asked about the tickets of one source.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Questions {
    pub name: String,
    /// The board of its requests.
    pub board: String,
    pub asks: Vec<NewAsk>,
    /// Its store cannot be read: what it asks is not known.
    pub unknown: bool,
}

/// The open questions of `canvas`'s sources, the canvas held here or another
/// (`None`: its sources cannot be read). Nothing is written.
pub(super) fn questions(shared: &Shared, canvas: &str) -> Option<Vec<Questions>> {
    let hub = lock(&shared.sources);
    if hub.canvas == canvas {
        return questions_of(&hub);
    }
    drop(hub);
    questions_of(&Hub::load(&shared.instance.home, canvas))
}

fn questions_of(hub: &Hub) -> Option<Vec<Questions>> {
    if hub.locked.is_some() {
        return None;
    }
    let of = |s: &Stored| {
        let held = hub.boards.get(&s.config.id);
        Questions { name: s.config.name.clone(), board: s.config.board.clone(), asks: held.into_iter().flat_map(|h| h.board.asks.values().cloned()).collect(), unknown: held.is_some_and(|h| h.locked.is_some()) }
    };
    Some(hub.sources.iter().map(of).collect())
}

/// Stands for all that a question says: a question that changed has another one.
pub(super) fn rev_of(ask: &NewAsk) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    serde_json::to_string(ask).unwrap_or_default().hash(&mut hasher);
    hasher.finish() >> 11
}

/// The person's answer on the factory page, to the question as they saw it (`rev`).
fn answer_seen(hub: &Mutex<Hub>, home: &Path, world: &link::World, ask: &str, rev: u64, choice: u8) -> Result<String, String> {
    let same = lock(hub).boards.values().find_map(|h| h.board.asks.get(ask)).map(|a| rev_of(a) == rev);
    match same {
        None => Err("This is answered already.".into()),
        Some(false) => Err("The question changed. Look again.".into()),
        // Only a window comes here: it is the person's answer.
        Some(true) => link::answered(hub, home, world, ask, choice.into(), &Actor::human()),
    }
}

/// [`answer_seen`] for the sources of `canvas`, which is the routed one.
pub(super) fn answer_on_page(shared: &Shared, canvas: &str, ask: &str, rev: u64, choice: u8) -> Result<String, String> {
    let result = with_world(shared, canvas, now_ms(), |world| answer_seen(&shared.sources, &shared.instance.home, world, ask, rev, choice));
    log(&shared.instance, if result.is_ok() { "sources: answer from the factory page accepted" } else { "sources: answer from the factory page refused" });
    super::passive::send_snapshot_now(shared, None);
    result
}

/// The connection of a chat.
fn chat_of(hub: &Hub, source: &str) -> Result<SourceConfig, String> {
    hub.source(source).filter(|s| s.config.kind == CHAT).map(|s| s.config.clone()).ok_or_else(|| "that chat is not connected (any more)".to_owned())
}

/// A window's operation: the text for that window.
pub(super) fn window_op(shared: &Shared, op: SourceOp) -> Result<String, String> {
    let canvas = lock(&shared.routing).canvas.clone();
    let home = &shared.instance.home;
    with_world(shared, &canvas, now_ms(), |world| match op {
        SourceOp::Use { source, key, words } => link::use_ticket(&shared.sources, home, world, &source, &key, &words),
        SourceOp::TakeText { source, key, words } => link::decide_text(&shared.sources, home, world, &source, &key, &words, true),
        SourceOp::KeepText { source, key, words } => link::decide_text(&shared.sources, home, world, &source, &key, &words, false),
        SourceOp::ProposeComment { source, key } => link::propose_comment(&shared.sources, home, world, &source, &key),
        // Only a window comes here: it is the person's answer.
        SourceOp::Answer { ask, choice } => link::answered(&shared.sources, home, world, &ask, choice.into(), &Actor::human()),
        SourceOp::TestMessage { source } => {
            let chat = chat_of(&lock(&shared.sources), &source)?;
            intake::test(&shared.sources, home, world, &chat.name)
        }
        SourceOp::SetOwners { source, seen, owners } => {
            let chat = chat_of(&lock(&shared.sources), &source)?;
            let book = crate::todos_cli::try_load(home, &canvas)?;
            let said = crate::works::owners::set(home, &canvas, &book, &chat.name, &chat.board, Some(&seen), &owners)?;
            Ok(if said.is_empty() { "The file says this already.".into() } else { said })
        }
        SourceOp::Remove { source } => {
            let chat = chat_of(&lock(&shared.sources), &source).ok();
            let message = change(&shared.sources, home, SourceOp::Remove { source }, world.now, &check)?;
            let Some(chat) = chat else { return Ok(message) };
            // Without this its accounts go on to count for messages that name a board.
            let book = crate::todos_cli::try_load(home, &canvas);
            Ok(match book.and_then(|book| crate::works::owners::set(home, &canvas, &book, &chat.name, &chat.board, None, &[])) {
                Ok(said) if said.is_empty() => message,
                Ok(_) => format!("{message} Its accounts are out of the factory's file."),
                Err(why) => format!("{message} Its accounts can still be in the factory's file and count: remove them there. {why}"),
            })
        }
        op => change(&shared.sources, home, op, world.now, &check),
    })
}

fn allowed(op: &SourceOp, who: &super::who::Who) -> Result<(), String> {
    use canvas_model::rights::{Right, source};
    match source(op) {
        Right::Person if who.is_person() => Ok(()),
        Right::Window if !who.is_agent() => Ok(()),
        _ if who.is_agent() => Err("Only a person does this, in a window of Atelier. Nothing was changed.".into()),
        _ => Err(crate::works::host::WHERE.into()),
    }
}

#[test]
fn a_run_cannot_answer_or_edit_the_accounts_that_count() {
    use super::who::Who;
    let callers = [Who::Window(1), Who::Device("phone".into()), Who::Unknown, Who::Run("r1".into(), 2), Who::Session("s1".into(), 3)];
    let rights = |op| callers.each_ref().map(|who| allowed(&op, who).is_ok());
    for op in [SourceOp::Answer { ask: "a".into(), choice: 0 }, SourceOp::SetOwners { source: "chat".into(), seen: "v1".into(), owners: vec![] }, SourceOp::SetSort { source: "issues".into(), on: true }] {
        assert_eq!(rights(op), [true, true, false, false, false]);
    }
    assert_eq!(rights(SourceOp::SetSort { source: "issues".into(), on: false }), [true, true, true, false, false]);
}

fn trace(home: &Path, text: &str) {
    if std::env::var_os("ATELIER_FAKE_PRS").is_some() && let Ok(mut out) = std::fs::OpenOptions::new().create(true).append(true).open(home.join("trace")) {
        let _ = writeln!(out, "{} {text}", now_ms());
    }
}

/// A window's source action (`{"action": "sources", "request": …, "op": …}`;
/// false: `value` is none). Only windows' messages come here, never a file of
/// the bus inbox: this is the person's word.
pub(super) fn action(shared: &Shared, client: &Arc<Client>, value: &serde_json::Value) -> bool {
    if value["action"].as_str() != Some("sources") {
        return false;
    }
    trace(&shared.instance.home, &format!("received {}", value["request"]));
    let who = super::who::of(shared, client);
    trace(&shared.instance.home, "identified");
    let result = match serde_json::from_value::<SourceOp>(value["op"].clone()) {
        Ok(op) => allowed(&op, &who).and_then(|()| window_op(shared, op)),
        Err(_) => Err("the service does not know this: restart it after updating Atelier".into()),
    };
    let (ok, message) = match result {
        Ok(message) => (true, message),
        Err(why) => (false, why),
    };
    super::works::log_action(shared, &format!("sources: {} from a window through {}: {}", value["op"]["op"].as_str().unwrap_or("?"), who.words(), if ok { "done" } else { "refused" }));
    let answer = canvas_model::works::Msg::Answer { request: value["request"].as_str().unwrap_or_default().to_owned(), ok, message };
    let sent = client.send(ServiceMsg::Works { json: serde_json::to_string(&answer).unwrap_or_default() });
    trace(&shared.instance.home, &format!("queued {sent}"));
    super::passive::send_snapshot_now(shared, None);
    super::works_page::wake(shared);
    true
}

/// The routed canvas's sources for the bus snapshot. An empty list says that
/// this service can connect one; `None` is what an older service says.
pub(super) fn view(shared: &Shared, routing: &Routing) -> Option<Vec<SourceSummary>> {
    let hub = lock(&shared.sources);
    (hub.canvas == routing.canvas && crate::doc::valid_canvas_id(&hub.canvas)).then(|| lines(&hub, now_ms()))
}

pub(crate) fn stored_lines(home: &Path, canvas: &str, now: u64) -> Vec<SourceSummary> {
    lines(&Hub::load(home, canvas), now)
}

/// The tickets of a source for a window: the newest 100 open ones and every
/// linked one, newest first, without text and comments.
pub(crate) fn stored_tickets(home: &Path, canvas: &str, source: &str) -> Vec<Ticket> {
    let mut found: Vec<Ticket> = Hub::load(home, canvas).boards.remove(source).map(|h| h.board.tickets.into_values().collect()).unwrap_or_default();
    found.sort_by(|a, b| b.updated_ms.cmp(&a.updated_ms).then_with(|| a.key.cmp(&b.key)));
    let mut open = 0;
    found.retain(|t| {
        let shown = t.state == TicketState::Open && !t.missing && open < 100;
        open += usize::from(shown);
        shown || t.todo.is_some()
    });
    found.into_iter().map(|t| Ticket { words: link::digest(&t), text: String::new(), comments: Vec::new(), ..t }).collect()
}

/// One ticket whole, with the digest of its words.
pub(crate) fn stored_ticket(home: &Path, canvas: &str, source: &str, key: &str) -> Option<Ticket> {
    let ticket = Hub::load(home, canvas).ticket(source, key).cloned()?;
    Some(Ticket { words: link::digest(&ticket), ..ticket })
}

/// A connected chat for the window that sets it up. Reads files only.
pub(crate) fn stored_chat(home: &Path, canvas: &str, source: &str) -> Option<ChatView> {
    let chat = chat_of(&Hub::load(home, canvas), source).ok()?;
    Some(match crate::todos_cli::try_load(home, canvas) {
        Ok(book) => crate::works::owners::view(home, canvas, &book, &chat.name, &chat.board),
        Err(problem) => ChatView { problem, ..Default::default() },
    })
}

/// The thread of the sources: what is due is read, requests follow, what a
/// person allowed goes out, and one request is sorted.
pub(super) fn run(shared: Arc<Shared>) {
    let stopping = || shared.shutting_down.load(Ordering::Relaxed);
    let home = shared.instance.home.clone();
    // What the requests were last brought together with.
    let mut followed = None;
    let mut said: Vec<String> = Vec::new();
    loop {
        std::thread::sleep(Duration::from_secs(1));
        if stopping() {
            return;
        }
        let routing = lock(&shared.routing).clone();
        let canvas = routing.canvas.as_str();
        if !crate::doc::valid_canvas_id(canvas) {
            continue;
        }
        open(&shared.sources, &home, canvas);
        let ids: Vec<String> = lock(&shared.sources).sources.iter().map(|s| s.config.id.clone()).collect();
        if ids.is_empty() {
            continue;
        }
        let env = |now| Env { home: &home, canvas, now, connect: &connection };
        // Taken out of the loop's line: the lock must be free inside it.
        let due = lock(&shared.sources).due(now_ms());
        for id in due {
            if stopping() {
                return;
            }
            for change in pass(&shared.sources, &env(now_ms()), &id) {
                followed = None;
                if let Change::State { state, .. } = change {
                    log(&shared.instance, &format!("source {id}: {}", state.word()));
                }
            }
        }
        // Whenever a ticket, a source or the todo book changed.
        let stamp = Some((super::todos::stamp(&shared, &routing), ids.clone()));
        if followed != stamp {
            let errors: Vec<String> = with_world(&shared, canvas, now_ms(), |world| ids.iter().flat_map(|id| link::reconcile(&shared.sources, &home, world, id)).collect());
            for error in errors.iter().filter(|e| !said.contains(e)) {
                log(&shared.instance, &format!("sources: {error}"));
            }
            said = errors;
            // Its own changes are looked at once more, and then it rests.
            followed = stamp;
        }
        let waiting = lock(&shared.sources).to_send(&env(now_ms()));
        for id in waiting {
            if stopping() {
                return;
            }
            write_back::send(&shared.sources, &env(now_ms()), &id);
            followed = None;
        }
        let sorts = lock(&shared.sources).sources.iter().any(|s| s.config.sort);
        if sorts
            && let Some(program) = sorter::program()
        {
            with_world(&shared, canvas, now_ms(), |world| sorter::turn(&shared.sources, &home, world, &sorter::run, program));
        }
    }
}

#[cfg(test)]
mod follow_tests;
#[cfg(test)]
mod tests;
