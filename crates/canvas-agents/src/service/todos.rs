//! The canvas's todo boards in the service (docs/NOTEBOOK-TASKS.md §3.2).
//!
//! The service holds the routed canvas's book and is its only writer:
//! `<home>/canvas-agents/<canvas id>/todos/book.json` (atomic writes) and
//! `log.jsonl` (one line per applied or refused operation). Operations come
//! from `atelier todo …` (`canvas.todo` requests through the bus
//! inbox, answered in `bus/answers`; the caller is the event's source, no
//! source: you, or the bot an automation names) and from windows
//! (`{"action": "todos", "op": …}`, applied at once as you; a refusal comes
//! back to that window as an error notice with the book as it is). Clients
//! get the book in `bus::Snapshot::todos`. Applied operations send bus
//! events (`todo.created`, `todo.claimed`, …) to the first canvas group
//! linked to the board, never back to the actor; a merged pull request
//! (`pr.merged` from the PR monitor, a session's history or a window; on a
//! board of a factory only from the monitor) finishes the todos linked to it; the Markdown mirror is rewritten after every change;
//! the digests of passive runs get a `# Todos` section.
//!
//! Trust: as for `atelier pr` and `review` requests, an inbox request
//! is applied as the session it names and one without a session as you (or
//! the automation it names). Any process running as you can drop such a file,
//! so the rules keep agents that use the commands in their lane; they are no
//! sandbox. A request without a session says whether it is the owner's own
//! word (`via.as_me`, from `--as-me`): without it, it has no say over goals,
//! requests and proposals. On a board of a factory that word counts for
//! nothing, because a worker can say it too: there such a request may propose
//! and comment, and no more ([`guard`]). The log line keeps what it said. What only the service's own word may do stays out of the inbox:
//! `pr.merged` never finishes a todo from there, and on a board of a factory
//! only the service's own look at the forge does.
//!
//! Safety of the stored book: a book that cannot be read (damaged, or written
//! by a newer version) is never replaced (changes are refused until it reads
//! again); writes are flushed before they replace the old file; a change that
//! would grow the book beyond [`MAX_BOOK_BYTES`] is refused (every client gets
//! the whole book in one frame); a request is applied once even when its
//! inbox file is read twice.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use canvas_host::server::Client;
use canvas_model::prs::PrRef;
use canvas_model::todos::{self, Actor, Applied, Ctx, Facts, SCHEMA_VERSION, Status, TodoBook, TodoOp, Via};
use serde_json::json;

pub(crate) mod closed;
mod guard;
mod migrate;
pub(super) mod upkeep;

use super::prs::PrFacts;
use super::{Shared, lock, log};
use crate::bus::{Event, Routing};
use crate::paths::now_ms;
use crate::protocol::ServiceMsg;
use crate::prs_cli::{Answer, write_answer};
use crate::todos_cli::REQUEST;

/// The log is renamed to `log.jsonl.old` beyond this size.
const MAX_LOG: u64 = 5 * 1024 * 1024;
/// The stored book's largest size: every client gets the whole book in the
/// bus snapshot, one frame of at most `protocol::MAX_FRAME` (32 MB). A
/// change that would make a book this large grow is refused.
const MAX_BOOK_BYTES: usize = 16 * 1024 * 1024;
/// Request ids remembered against applying an inbox file twice (when it
/// could not be removed after it was read).
const SERVED: usize = 512;

/// How long an old book that could not be copied waits for the next try.
const COPY_AGAIN: Duration = Duration::from_secs(60);

/// The routed canvas's book, held by the service, its only writer.
#[derive(Default)]
pub(super) struct Hub {
    canvas: String,
    book: Book,
    saved: Text,
    /// Why the stored book cannot be read: changes are refused (never an
    /// empty book written over it) and clients get none until it reads again.
    unreadable: Option<String>,
    /// Why the stored book must not be written: a newer version wrote it, or
    /// it is an old one that could not be copied (clients get it; changes
    /// are refused).
    newer: Option<String>,
    /// The ids of the requests served last.
    served: VecDeque<String>,
    /// The size budget (`None`: [`MAX_BOOK_BYTES`]; tests make it small).
    budget: Option<usize>,
    /// Counts changes of the book held (read, applied): the bus snapshot
    /// carries the book again only when it moved.
    generation: u64,
    /// The unreadable book file's size and time when it was read.
    unreadable_stamp: Option<(u64, Option<std::time::SystemTime>)>,
    /// When an old book could not be copied (so it was not migrated): tried
    /// again after [`COPY_AGAIN`].
    copy_tried: Option<Instant>,
    /// What applied changes left to write: written once the hub's lock is
    /// released ([`flush`], [`Writes::write`]), so a slow disk never holds
    /// up the bus snapshot, a connecting client or a launch (R2-C-02).
    pending: Writes,
    /// Book texts taken to be written and not written yet, by file: a
    /// canvas opened again meanwhile is read from here, not from its old
    /// file (R3-B-03).
    writing: BTreeMap<PathBuf, Text>,
}

/// The text of a book is some MB: what was saved, what waits and what is
/// being written share it, so that a write needs no more memory.
type Text = Arc<String>;

/// The book held, which all readers share: some thousand todos are some MB. A
/// change is made in a copy, never in the book that somebody reads: one of a
/// window, a command or the service in one, one of a factory still in more
/// (`works::book` copies for each step of it). `DerefMut` copies only while
/// somebody reads the book.
#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Book(Arc<TodoBook>);

impl Book {
    pub(super) fn shared(self) -> Arc<TodoBook> {
        self.0
    }
}

impl From<TodoBook> for Book {
    fn from(book: TodoBook) -> Self {
        Book(Arc::new(book))
    }
}

impl std::ops::Deref for Book {
    type Target = TodoBook;

    fn deref(&self) -> &TodoBook {
        &self.0
    }
}

impl std::ops::DerefMut for Book {
    fn deref_mut(&mut self) -> &mut TodoBook {
        Arc::make_mut(&mut self.0)
    }
}

/// Files applied changes leave to write, in order: each canvas's book text
/// (the newest per file), each Markdown mirror (the newest per file) and
/// log lines. Kept per file: changes to two canvases (the routed canvas
/// switched while a write waited) are both written (R3-B-03).
#[derive(Default)]
pub(super) struct Writes {
    books: BTreeMap<PathBuf, Text>,
    mirrors: BTreeMap<PathBuf, (String, u64)>,
    log: Vec<(PathBuf, String)>,
}

impl Writes {
    fn is_empty(&self) -> bool {
        self.books.is_empty() && self.mirrors.is_empty() && self.log.is_empty()
    }

    /// Writes them; answers what could not be written (books that could
    /// not be written are handed back to be written with the next change).
    fn write(self) -> (Vec<String>, Vec<(PathBuf, Text)>) {
        let mut errors = Vec::new();
        let mut unwritten = Vec::new();
        for (path, text) in self.books {
            if let Err(error) = write_durable(&path, text.as_bytes()) {
                errors.push(format!("cannot save {}: {error}", path.display()));
                unwritten.push((path, text));
            }
        }
        for (path, (text, now)) in self.mirrors {
            if let Err(error) = write_mirror(&path, &text, now) {
                errors.push(error);
            }
        }
        for (path, line) in self.log {
            write_log_line(&path, &line);
        }
        (errors, unwritten)
    }
}

impl Hub {
    /// What is left to write (the lock is released before it is written);
    /// its books stay readable from [`Hub::writing`] until [`Hub::written`].
    fn take_writes(&mut self) -> Writes {
        let writes = std::mem::take(&mut self.pending);
        for (path, text) in &writes.books {
            self.writing.insert(path.clone(), text.clone());
        }
        writes
    }

    /// The books taken were written (or `unwritten` could not be: they
    /// wait with the next change, unless a newer text of theirs does).
    fn written(&mut self, taken: &BTreeMap<PathBuf, Text>, unwritten: Vec<(PathBuf, Text)>) {
        for (path, text) in taken {
            if self.writing.get(path) == Some(text) {
                self.writing.remove(path);
            }
        }
        for (path, text) in unwritten {
            self.pending.books.entry(path).or_insert(text);
        }
    }

    /// The text of `path` not written yet (waiting, or being written), if any.
    fn unwritten_book(&self, path: &Path) -> Option<&Text> {
        self.pending.books.get(path).or_else(|| self.writing.get(path))
    }

    /// Writes now what is left to write (tests and tools that hold the hub alone).
    #[cfg(test)]
    fn write_now(&mut self) -> Vec<String> {
        let writes = self.take_writes();
        let taken = writes.books.clone();
        let (errors, unwritten) = writes.write();
        self.written(&taken, unwritten);
        errors
    }
}

/// Writes what the service's book left to write, one writer at a time, in
/// the order the changes were made; the book's lock is held only to take
/// them. Answers what could not be written.
pub(super) fn flush(shared: &Shared) -> Vec<String> {
    flush_hub(&shared.todos, &shared.todos_writer)
}

fn flush_hub(hub: &Mutex<Hub>, writer: &Mutex<()>) -> Vec<String> {
    let _writer = lock(writer);
    let writes = lock(hub).take_writes();
    if writes.is_empty() {
        return Vec::new();
    }
    let taken = writes.books.clone();
    let (errors, unwritten) = writes.write();
    // Tried again with the next change or pass (a newer text replaces it).
    lock(hub).written(&taken, unwritten);
    errors
}

/// A book as [`Hub::load_book`] reads it.
struct Loaded {
    book: TodoBook,
    /// Why it is shown but must not be changed.
    refuses: Option<String>,
}

impl Hub {
    /// The book of `canvas` as it is now; `Err`: it cannot be read. The one
    /// place where the service reads a book, for the canvas it holds
    /// ([`Hub::open`]) and for every other ([`Hub::change`]): what must
    /// happen to an old book before it is used (a copy, a migration)
    /// belongs here, so no write can go around it. An old book is copied,
    /// migrated and left to be written; without a copy it stays as it is and
    /// refuses changes.
    fn load_book(&mut self, home: &Path, canvas: &str) -> Result<Loaded, String> {
        if !crate::doc::valid_canvas_id(canvas) {
            return Ok(Loaded { book: TodoBook::default(), refuses: None });
        }
        // A change of this canvas not written yet is what its book is now (R3-B-03).
        let path = crate::todos_cli::book_path(home, canvas);
        let (mut book, bytes) = match self.unwritten_book(&path) {
            Some(text) => (serde_json::from_str::<TodoBook>(text).map_err(|e| e.to_string())?, text.as_bytes().to_vec()),
            None => crate::todos_cli::try_read(home, canvas)?,
        };
        if book.version < todos::VERSION {
            if let Err(why) = migrate::copy_and_migrate(&path, &bytes, &mut book, now_ms()) {
                return Ok(Loaded { book, refuses: Some(why) });
            }
            let text = serde_json::to_string_pretty(&book).map_err(|e| e.to_string())?;
            self.pending.books.insert(path, text.into());
        }
        // A newer version's book is shown but never written (this one would drop what it does not know).
        let refuses = newer_book(&book);
        Ok(Loaded { book, refuses })
    }

    /// Holds `canvas`'s book (the one held before is saved first); a book
    /// that could not be read is read again once its file changed (S8-15:
    /// it was read again on every call, at least once a second).
    fn open(&mut self, home: &Path, canvas: &str) {
        let stamp = || std::fs::metadata(crate::todos_cli::book_path(home, canvas)).ok().map(|m| (m.len(), m.modified().ok()));
        let copy_again = self.copy_tried.is_some_and(|at| at.elapsed() >= COPY_AGAIN);
        if self.canvas == canvas && !copy_again && (self.unreadable.is_none() || self.unreadable_stamp == stamp()) {
            return;
        }
        if self.canvas != canvas {
            let _ = self.save(home);
        }
        self.canvas = canvas.to_owned();
        (self.book, self.unreadable, self.newer) = match self.load_book(home, canvas) {
            Ok(Loaded { book, refuses }) => (book.into(), None, refuses),
            Err(why) => (Book::default(), Some(why), None),
        };
        self.copy_tried = (self.newer.is_some() && self.book.version < todos::VERSION).then(Instant::now);
        self.unreadable_stamp = if self.unreadable.is_some() { stamp() } else { None };
        self.generation += 1;
        self.saved = serde_json::to_string_pretty(&*self.book).unwrap_or_default().into();
    }

    /// Writes the book when it changed (atomically).
    fn save(&mut self, home: &Path) -> Result<(), String> {
        let text = serde_json::to_string_pretty(&*self.book).map_err(|e| e.to_string())?;
        self.store(home, text)
    }

    /// Keeps the book's text to write when it changed (never over a book it
    /// could not read): atomically and flushed to the disk before it
    /// replaces the old file, once the lock is released ([`flush`]).
    fn store(&mut self, home: &Path, text: String) -> Result<(), String> {
        if !crate::doc::valid_canvas_id(&self.canvas) || self.unreadable.is_some() || self.newer.is_some() || text == *self.saved {
            return Ok(());
        }
        let path = crate::todos_cli::book_path(home, &self.canvas);
        self.saved = text.into();
        self.pending.books.insert(path, self.saved.clone());
        Ok(())
    }

    /// The book of `canvas`, the one held or another's, under the same rules
    /// as for a change.
    fn read(&mut self, home: &Path, canvas: &str) -> Result<Book, String> {
        if self.canvas != canvas {
            let Loaded { book, refuses } = self.load_book(home, canvas)?;
            return refuses.map_or(Ok(book.into()), Err);
        }
        self.open(home, canvas);
        match self.unreadable.as_ref().or(self.newer.as_ref()) {
            Some(why) => Err(why.clone()),
            None => Ok(self.book.clone()),
        }
    }

    /// Changes the book of `canvas`, the one held or another's: `f` gets a
    /// copy, kept only when it answers `Ok` (what it leaves to write waits
    /// for the flush). The hub's lock is the one lock of every book: a
    /// canvas opened meanwhile reads the change ([`Hub::unwritten_book`]).
    /// Also answers whether the book held changed.
    fn change<R>(&mut self, home: &Path, canvas: &str, f: impl FnOnce(&mut TodoBook) -> Result<R, String>) -> Result<(R, bool), String> {
        if !crate::doc::valid_canvas_id(canvas) {
            return Err(format!("{canvas:?} is not a canvas id"));
        }
        let path = crate::todos_cli::book_path(home, canvas);
        let held = self.canvas == canvas;
        let book = if held {
            // A damaged book is read again once its file changed.
            self.open(home, canvas);
            if let Some(why) = self.unreadable.as_ref().or(self.newer.as_ref()) {
                return Err(format!("{why}; nothing was changed"));
            }
            self.book.clone()
        } else {
            match self.load_book(home, canvas) {
                Ok(Loaded { book, refuses: None }) => book.into(),
                Ok(Loaded { refuses: Some(why), .. }) | Err(why) => return Err(format!("{why}; nothing was changed")),
            }
        };
        let mut next = TodoBook::clone(&book);
        let result = f(&mut next)?;
        if next == *book {
            return Ok((result, false));
        }
        let text = serde_json::to_string_pretty(&next).map_err(|e| e.to_string())?;
        let budget = self.budget.unwrap_or(MAX_BOOK_BYTES);
        if text.len() > budget && text.len() > serde_json::to_string_pretty(&*book).map_err(|e| e.to_string())?.len() {
            return Err(too_large(budget));
        }
        if let Some(mirror) = next.settings.mirror.clone() {
            self.pending.mirrors.insert(PathBuf::from(mirror), (todos::mirror_markdown(&next), now_ms()));
        }
        if held {
            self.book = next.into();
            self.generation += 1;
            self.store(home, text)?;
        } else {
            self.pending.books.insert(path, text.into());
        }
        Ok((result, held))
    }

    /// A request seen before (`true`), else remembered.
    fn seen(&mut self, request: &str) -> bool {
        if request.is_empty() {
            return false;
        }
        if self.served.iter().any(|r| r == request) {
            return true;
        }
        if self.served.len() >= SERVED {
            self.served.pop_front();
        }
        self.served.push_back(request.to_owned());
        false
    }
}

/// Why a book must not be written: a newer version wrote it.
fn newer_book(book: &TodoBook) -> Option<String> {
    (book.version > todos::VERSION).then(|| format!("the todo book was written by a newer atelier (book version {}, this service knows {}): update the service to change todos", book.version, todos::VERSION))
}

fn too_large(budget: usize) -> String {
    format!("the canvas's todo book would grow beyond {} MB (every window gets all of it): delete old boards or todos first", budget >> 20)
}

/// Changes the todo book of any canvas, open in a window or not, and writes
/// it: all or nothing (`f` gets a copy; its error keeps the old book), never
/// a book of a newer version or one that cannot be read. Windows get the
/// change when their canvas is the open one. `f` runs under the books' lock:
/// it must be quick and must not come back here. What `f` applies sends no
/// events and no log line by itself: they are the caller's.
///
/// The factories change their canvases' books with it.
pub(crate) fn with_book<R>(shared: &Shared, canvas: &str, f: impl FnOnce(&mut TodoBook) -> Result<R, String>) -> Result<R, String> {
    let (result, shown, errors) = change_book(&shared.todos, &shared.todos_writer, &shared.instance.home, canvas, f)?;
    // Not written yet: kept, and tried again with the next change.
    for error in errors {
        log(&shared.instance, &format!("todos: {error}"));
    }
    if shown {
        super::passive::send_snapshot_now(shared, None);
    }
    Ok(result)
}

/// The book of any canvas as it is now, only to read.
pub(super) fn read_book(shared: &Shared, canvas: &str) -> Result<Book, String> {
    lock(&shared.todos).read(&shared.instance.home, canvas)
}

/// [`with_book`] for a caller that repeats its change until it is on the
/// disk: also why the book is not there yet, if so. Each call tries the write
/// again, and the errors are the caller's to tell.
pub(super) fn with_book_on_disk<R>(shared: &Shared, canvas: &str, f: impl FnOnce(&mut TodoBook) -> Result<R, String>) -> Result<(R, Option<String>), String> {
    let home = &shared.instance.home;
    let (result, shown, errors) = change_book(&shared.todos, &shared.todos_writer, home, canvas, f)?;
    if shown {
        super::passive::send_snapshot_now(shared, None);
    }
    Ok((result, not_on_disk(home, canvas, &errors)))
}

/// Why a change of the book of `canvas` is not on the disk, from the errors of
/// its [`change_book`]. That one writes what waits, also what another writer
/// could not write. So without an error the change is there, also when a newer
/// change of somebody else waits already: a person who is told "not yet" asks
/// again, and the request is there twice.
fn not_on_disk(home: &Path, canvas: &str, errors: &[String]) -> Option<String> {
    let name = crate::todos_cli::book_path(home, canvas).display().to_string();
    errors.iter().find(|error| error.contains(&name)).cloned()
}

/// Lines of `log.jsonl` for changes that did not come as an operation of a
/// person or a session.
pub(super) fn log_lines_of(shared: &Shared, canvas: &str, lines: Vec<serde_json::Value>) {
    let path = crate::todos_cli::todos_dir(&shared.instance.home, canvas).join("log.jsonl");
    lock(&shared.todos).pending.log.extend(lines.into_iter().map(|line| (path.clone(), line.to_string())));
    for error in flush(shared) {
        log(&shared.instance, &format!("todos: {error}"));
    }
}

/// [`with_book`] without the windows: the answer of `f`, whether the book
/// held changed, and what could not be written.
pub(super) fn change_book<R>(hub: &Mutex<Hub>, writer: &Mutex<()>, home: &Path, canvas: &str, f: impl FnOnce(&mut TodoBook) -> Result<R, String>) -> Result<(R, bool, Vec<String>), String> {
    let changed = lock(hub).change(home, canvas, f);
    // A book that was migrated on the way is written even when `f` refused.
    let errors = flush_hub(hub, writer);
    let (result, shown) = changed?;
    Ok((result, shown, errors))
}

/// A temporary file next to `path`, flushed, then renamed over it: a crash
/// leaves the old book or the new one, never a torn or empty file.
fn write_durable(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    canvas_common::clock::room()?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let written = std::fs::File::create(&temp).and_then(|mut file| {
        file.write_all(bytes)?;
        file.sync_all()
    });
    written.and_then(|()| std::fs::rename(&temp, path)).inspect_err(|_| {
        let _ = std::fs::remove_file(&temp);
    })
}

/// What applying an operation did.
pub(super) struct Outcome {
    pub result: Result<Applied, String>,
    /// The bus events to route.
    pub events: Vec<Event>,
}

/// The canvas's groups by id (names for links and digests).
fn group_names(routing: &Routing) -> BTreeMap<String, String> {
    routing.groups.iter().map(|g| (g.id.clone(), g.name.clone())).collect()
}

/// A group by id or name (case-insensitive); unknown text stays as it is (the model refuses it).
fn group_id(routing: &Routing, text: &str) -> String {
    let text = text.trim();
    routing.group(text).or_else(|| routing.groups.iter().find(|g| g.name.eq_ignore_ascii_case(text))).map(|g| g.id.clone()).unwrap_or_else(|| text.to_owned())
}

/// The canvas's sessions by id (names for claims made for a session): its
/// sessions and passive sessions.
fn session_names(routing: &Routing) -> BTreeMap<String, String> {
    let mut names = routing.names.clone();
    for p in &routing.passive {
        names.entry(p.session_id.clone()).or_insert_with(|| p.name.clone());
    }
    names
}

/// A session by id or name (as `atelier send --to` finds it, from
/// you); unknown text stays as it is (the model refuses it).
fn session_id(routing: &Routing, text: &str) -> String {
    let text = text.trim();
    if routing.names.contains_key(text) || routing.passive_by_session(text).is_some() {
        return text.to_owned();
    }
    match routing.resolve_from(text, "", "") {
        Ok(crate::bus::Target::Session(id)) => id,
        Ok(crate::bus::Target::Passive(key)) => routing.passive.iter().find(|p| p.key == key).map(|p| p.session_id.clone()).unwrap_or_else(|| text.to_owned()),
        Err(_) => text.to_owned(),
    }
}

/// Group and session names in an operation become ids.
fn resolve_groups(routing: &Routing, op: TodoOp) -> TodoOp {
    match op {
        TodoOp::LinkBoard { board, group, unlink } => TodoOp::LinkBoard { board, group: group_id(routing, &group), unlink },
        TodoOp::AddBoard { name, prefix, parent, groups, x, y } => TodoOp::AddBoard { name, prefix, parent, groups: groups.iter().map(|g| group_id(routing, g)).collect(), x, y },
        TodoOp::Claim { id, force, session: Some(session) } => TodoOp::Claim { id, force, session: Some(session_id(routing, &session)) },
        other => other,
    }
}

/// Who an inbox request comes from: its session (an agent), else you, or
/// the automation it names (`bot`).
fn actor_of(routing: &Routing, source: &str, bot: Option<&str>) -> Actor {
    if source.is_empty() {
        return match bot.map(str::trim).filter(|b| !b.is_empty()) {
            Some(name) => guard::command(name),
            None => Actor::human(),
        };
    }
    let name = routing.passive_by_session(source).map(|p| p.name.clone()).or_else(|| routing.names.get(source).cloned()).unwrap_or_default();
    Actor::agent(source, &name)
}

/// An applied operation's event on the bus: in the first canvas group
/// linked to the board, from the actor's session (so it never goes back to it).
pub(super) fn bus_event(book: &TodoBook, routing: &Routing, actor: &Actor, event: &todos::TodoEvent, hop: u32) -> Event {
    Event {
        kind: event.kind.clone(),
        group: book.event_group(&event.board).unwrap_or_default().to_owned(),
        source: actor.session.clone().unwrap_or_default(),
        source_name: if actor.is_agent() { String::new() } else { actor.label() },
        canvas: routing.canvas.clone(),
        data: event.data.clone(),
        hop,
        ..Default::default()
    }
}

/// One line of `log.jsonl`, kept to write once the lock is released.
fn append_log(hub: &mut Hub, home: &Path, canvas: &str, (actor, via): (&Actor, &serde_json::Value), op: &TodoOp, result: &Result<Applied, String>, now: u64) {
    let path = crate::todos_cli::todos_dir(home, canvas).join("log.jsonl");
    let mut op = serde_json::to_value(op).unwrap_or_default();
    // An import's text is in the file it came from.
    if let Some(text) = op.get("text").and_then(|t| t.as_str()).filter(|t| t.len() > 2_000) {
        op["text"] = format!("<{} bytes>", text.len()).into();
    }
    let line = match result {
        Ok(applied) => json!({ "ms": now, "actor": actor, "via": via, "op": op, "ok": true, "message": applied.message, "warnings": applied.warnings }),
        Err(why) => json!({ "ms": now, "actor": actor, "via": via, "op": op, "ok": false, "message": why }),
    };
    hub.pending.log.push((path, line.to_string()));
}

/// Appends a line to a `log.jsonl` (renamed to `log.jsonl.old` beyond [`MAX_LOG`]).
fn write_log_line(path: &Path, line: &str) {
    if std::fs::metadata(path).is_ok_and(|m| m.len() > MAX_LOG) {
        let _ = std::fs::rename(path, path.with_extension("jsonl.old"));
    }
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "{line}");
    }
}

/// The line every mirror starts with (after `# TODOs`); mirrors written
/// before the rename start with `legacy::MIRROR_MARK` and are the canvas's too.
const MIRROR_MARK: &str = "> Generated by Atelier";

fn is_mirror(text: &str) -> bool {
    text.lines().take(5).any(|l| l.starts_with(MIRROR_MARK) || l.starts_with(canvas_common::legacy::MIRROR_MARK))
}

/// Rewrites the Markdown mirror when it is set and its text changed. A file
/// there that is not a mirror (the owner's own TODOs.md) is copied to
/// `<file>.bak` (`<file>.<ms>.bak` when that exists) before it is first
/// replaced; without that copy it is left alone.
fn write_mirror(path: &Path, text: &str, now: u64) -> Result<(), String> {
    match std::fs::read(path) {
        Ok(old) if old == text.as_bytes() => return Ok(()),
        Ok(old) if !is_mirror(&String::from_utf8_lossy(&old)) => {
            let named = |suffix: String| {
                let mut name = path.as_os_str().to_owned();
                name.push(suffix);
                std::path::PathBuf::from(name)
            };
            let backup = [named(".bak".into()), named(format!(".{now}.bak"))].into_iter().find(|p| !p.exists()).ok_or_else(|| format!("the mirror {} is not one the canvas wrote, and its backups exist: move them first", path.display()))?;
            std::fs::copy(path, &backup).map_err(|e| format!("the mirror {} is not one the canvas wrote and could not be copied to {} ({e}): it was left alone", path.display(), backup.display()))?;
        }
        _ => {}
    }
    crate::paths::write_atomic(path, text.as_bytes()).map_err(|e| format!("cannot write the mirror {}: {e}", path.display()))
}

/// When an operation runs: now, the hop of the request that asked for it
/// (its events carry it, so chains stop), and the sessions that run (their
/// claims are live; `None`: every claim is), where it came from and what
/// is known about its proofs.
#[derive(Default)]
pub(super) struct Run {
    pub now: u64,
    pub hop: u32,
    pub live: Option<BTreeSet<String>>,
    pub via: Via,
    pub facts: Facts,
    /// See [`Ctx::nameless`].
    pub nameless: bool,
    /// What a request said about where it came from (for the log line).
    pub said: Option<serde_json::Value>,
}

/// Where an operation came from, as its log line keeps it: a request's own
/// words (short ones), else the word for `via`.
fn via_line(via: Via, said: Option<&serde_json::Value>) -> serde_json::Value {
    match via {
        Via::Window => json!({ "window": true }),
        Via::Service => json!({ "service": true }),
        Via::Command { as_me } => {
            let mut line = json!({ "as_me": as_me });
            if let Some(cwd) = said.and_then(|v| v["cwd"].as_str()) {
                line["cwd"] = cwd.chars().take(500).collect::<String>().into();
            }
            if let Some(terminal) = said.and_then(|v| v["terminal"].as_bool()) {
                line["terminal"] = terminal.into();
            }
            line
        }
    }
}

/// The proofs an operation brings.
fn proofs_of(op: &TodoOp) -> Vec<&todos::Proof> {
    match op {
        TodoOp::Done { proof, .. } => proof.iter().collect(),
        TodoOp::AddProof { proof, .. } => vec![proof],
        TodoOp::SetDone { proof, .. } => proof.iter().collect(),
        _ => Vec::new(),
    }
}

/// Which of these files exist on this machine: full paths only, and none
/// of a session in a VM (its files are elsewhere). It may be slow (a
/// network drive): never called under the book's lock.
fn file_facts<'a>(targets: impl Iterator<Item = &'a str>, vm: bool) -> BTreeMap<String, bool> {
    if vm {
        return BTreeMap::new();
    }
    targets.map(str::trim).filter(|t| Path::new(t).is_absolute()).map(|t| (t.to_owned(), Path::new(t).exists())).collect()
}

/// What is known about the proofs of one operation, and the family of a todo
/// to open again that left the book (looked up before the book's lock is taken).
fn facts_for(shared: &Shared, routing: &Routing, op: Option<&TodoOp>, vm: bool) -> Facts {
    if let Some(TodoOp::Reopen { id }) = op {
        let closed = read_book(shared, &routing.canvas).map_or_else(|_| Ok(Vec::new()), |book| closed::to_open(&shared.instance.home, &routing.canvas, &book, id));
        return Facts { closed: closed.unwrap_or_else(|why| { log(&shared.instance, &format!("todos: {why:#}")); Vec::new() }), ..Facts::default() };
    }
    if let Some(TodoOp::GoodMany { .. }) = op {
        return Facts { asked: super::works::asked(shared, routing), merged: super::prs::facts(shared, routing, now_ms()).merged, ..Facts::default() };
    }
    let names_stage = match op {
        Some(TodoOp::Add(new)) => new.stage.is_some(),
        Some(TodoOp::Update(update)) => update.stage.is_some(),
        _ => false,
    };
    if names_stage {
        return Facts { factories: crate::works::stages(&shared.instance.home, &routing.canvas), ..Facts::default() };
    }
    let proofs = op.map(proofs_of).unwrap_or_default();
    // These can close a step that has a pull request.
    let closes = matches!(op, Some(TodoOp::Verdict { .. } | TodoOp::Done { .. } | TodoOp::Move { status: Some(Status::Done), .. }));
    if proofs.is_empty() && !closes {
        return Facts::default();
    }
    let PrFacts { merged, unmerged, .. } = super::prs::facts(shared, routing, now_ms());
    let files = proofs.iter().filter(|p| p.kind.trim().eq_ignore_ascii_case("file")).map(|p| p.target.as_str()).take(todos::MAX_LINKS);
    Facts { merged, unmerged, files: file_facts(files, vm), ..Facts::default() }
}

/// Applies an operation to the routed canvas's book as `actor`, then keeps
/// what follows: the stored book, the log line, the mirror, the bus events.
pub(super) fn apply(hub: &mut Hub, home: &Path, routing: &Routing, op: TodoOp, actor: &Actor, run: Run) -> Outcome {
    let Run { now, hop, live, via, facts, nameless, said } = run;
    let line = via_line(via, said.as_ref());
    if !crate::doc::valid_canvas_id(&routing.canvas) {
        return Outcome { result: Err("no canvas with an id is open in Atelier (open the canvas with an up-to-date client)".into()), events: Vec::new() };
    }
    hub.open(home, &routing.canvas);
    let op = resolve_groups(routing, op);
    let refused = if let Some(why) = hub.unreadable.as_ref().or(hub.newer.as_ref()) {
        Some(format!("{why}; nothing was changed"))
    } else if let TodoOp::SetMirror { path: Some(path) } = &op
        && !path.trim().is_empty()
        && !["off", "none"].contains(&path.trim().to_ascii_lowercase().as_str())
        && !Path::new(path.trim()).is_absolute()
    {
        Some(format!("the mirror needs a full path on the service's machine, not {:?}", path.trim()))
    } else {
        None
    };
    if let Some(why) = refused {
        let result = Err(why);
        append_log(hub, home, &routing.canvas, (actor, &line), &op, &result, now);
        return Outcome { result, events: Vec::new() };
    }
    // A canvas-wide agent's group is its frame: it has none for boards (it names them).
    let group = actor.session.as_deref().filter(|s| !routing.passive_by_session(s).is_some_and(|p| p.canvas_wide)).and_then(|s| routing.group_of(s));
    let ctx = Ctx { now, group, groups: group_names(routing), live, sessions: session_names(routing), via, facts, nameless };
    let logged = op.clone();
    // The book's text, checked against the size budget before the change is kept (a change that shrinks it always is).
    let (old, budget, mut text) = (hub.saved.len(), hub.budget.unwrap_or(MAX_BOOK_BYTES), None);
    let result = hub.book.applied(op, actor, &ctx, |next| {
        let new = serde_json::to_string_pretty(next).map_err(|e| e.to_string())?;
        if new.len() > budget && new.len() > old {
            return Err(too_large(budget));
        }
        text = Some(new);
        Ok(())
    });
    let mut result = result.map(|(next, applied)| {
        hub.book = next.into();
        applied
    });
    let mut events = Vec::new();
    if let Ok(applied) = &mut result {
        hub.generation += 1;
        let stored = match text {
            Some(text) => hub.store(home, text),
            None => hub.save(home),
        };
        if let Err(error) = stored {
            applied.warnings.push(format!("the change is not saved yet: {error}"));
        }
        // The mirror's text now; the file is looked at and written once the lock is released.
        if let Some(path) = hub.book.settings.mirror.clone() {
            hub.pending.mirrors.insert(PathBuf::from(path), (todos::mirror_markdown(&hub.book), now));
        }
        events = applied.events.iter().map(|e| bus_event(&hub.book, routing, actor, e, hop)).collect();
    }
    append_log(hub, home, &routing.canvas, (actor, &line), &logged, &result, now);
    Outcome { result, events }
}

/// Applies what the service itself changes, all of it in one change of the
/// book (one copy, one text, one write), with a log line for each operation.
fn apply_groups(hub: &mut Hub, home: &Path, routing: &Routing, groups: Vec<Vec<TodoOp>>, actor: &Actor, facts: Facts, (hop, now): (u32, u64)) -> Vec<Event> {
    let line = via_line(Via::Service, None);
    let ctx = Ctx { now, groups: group_names(routing), sessions: session_names(routing), via: Via::Service, facts, ..Default::default() };
    let (old, budget, mut text) = (hub.saved.len(), hub.budget.unwrap_or(MAX_BOOK_BYTES), None);
    let results = hub.book.applied_groups(groups.clone(), actor, &ctx, |next| {
        let new = serde_json::to_string_pretty(next).map_err(|e| e.to_string())?;
        if new.len() > budget && new.len() > old {
            return Err(too_large(budget));
        }
        text = Some(new);
        Ok(())
    });
    let results = results.map(|(next, results)| {
        if let Some(next) = next {
            hub.book = next.into();
        }
        results
    });
    if let Some(text) = text {
        hub.generation += 1;
        // Always kept: written now, or with the next change.
        let _ = hub.store(home, text);
        if let Some(path) = hub.book.settings.mirror.clone() {
            hub.pending.mirrors.insert(PathBuf::from(path), (todos::mirror_markdown(&hub.book), now));
        }
    }
    let results = results.unwrap_or_else(|why| groups.iter().map(|_| Err(why.clone())).collect());
    let mut events = Vec::new();
    for (ops, result) in groups.iter().zip(results) {
        match result {
            Ok(applied) => {
                for (op, applied) in ops.iter().zip(applied) {
                    events.extend(applied.events.iter().map(|e| bus_event(&hub.book, routing, actor, e, hop)));
                    append_log(hub, home, &routing.canvas, (actor, &line), op, &Ok(applied), now);
                }
            }
            Err(why) => {
                if let Some(op) = ops.first() {
                    append_log(hub, home, &routing.canvas, (actor, &line), op, &Err(why), now);
                }
            }
        }
    }
    events
}

/// The answer a waiting command gets (`data`: its `--format json` output).
fn answer_of(book: &TodoBook, result: &Result<Applied, String>) -> Answer {
    match result {
        Ok(applied) => {
            let id = applied.created.clone().or_else(|| applied.changed.first().cloned());
            let mut data = json!({
                "schemaVersion": SCHEMA_VERSION, "kind": "todo-change", "ok": true, "message": applied.message,
                "warnings": applied.warnings, "id": id, "created": applied.created, "changed": applied.changed,
            });
            if let Some(id) = id.as_deref() {
                if let Some(todo) = book.todo(id) {
                    data["todo"] = book.json_for_agents(todo);
                } else if let Some(board) = book.board(id) {
                    data["board"] = serde_json::to_value(board).unwrap_or_default();
                }
            }
            let message = std::iter::once(applied.message.clone()).chain(applied.warnings.iter().map(|w| format!("Warning: {w}."))).collect::<Vec<_>>().join("\n");
            Answer { ok: true, message, state: "applied".into(), data: Some(data) }
        }
        Err(why) => Answer { ok: false, message: why.clone(), state: "refused".into(), data: Some(json!({ "schemaVersion": SCHEMA_VERSION, "kind": "todo-change", "ok": false, "message": why })) },
    }
}

/// Serves one `canvas.todo` request and writes everything (the book, the
/// answer the command waits for) at once: for tests, which hold the hub alone.
#[cfg(test)]
pub(super) fn serve(hub: &mut Hub, home: &Path, routing: &Routing, event: &Event, live: Option<BTreeSet<String>>, now: u64) -> (Answer, Vec<Event>) {
    let factories = guard::Factories::read(home, &routing.canvas);
    let (answer, events) = serve_held(hub, home, routing, event, live, (Facts::default(), &factories), now);
    hub.write_now();
    write_answer(home, event.data["request"].as_str().unwrap_or_default(), &answer);
    (answer, events)
}

/// Serves one `canvas.todo` request: applies it as its sender. Returns the
/// answer the command waits for (written by the caller once the book's lock
/// is released) and the events to route. A request served before (its inbox
/// file read again because it could not be removed) is never applied twice.
pub(super) fn serve_held(hub: &mut Hub, home: &Path, routing: &Routing, event: &Event, live: Option<BTreeSet<String>>, (facts, factories): (Facts, &guard::Factories), now: u64) -> (Answer, Vec<Event>) {
    let source = event.source.as_str();
    let request = event.data["request"].as_str().unwrap_or_default();
    if hub.seen(request) {
        return (Answer { ok: true, message: format!("request {request} was served already: not applied again"), state: "duplicate".into(), data: None }, Vec::new());
    }
    let said = &event.data["via"];
    let as_me = said["as_me"].as_bool().unwrap_or(false);
    let (answer, events) = if as_me && event.data["bot"].as_str().is_some_and(|b| !b.trim().is_empty()) {
        let why = "--as-me needs a session or the owner, not an automation name".to_owned();
        (Answer { ok: false, message: why, state: "refused".into(), data: None }, Vec::new())
    } else if !source.is_empty() && !routing.names.contains_key(source) && routing.passive_by_session(source).is_none() {
        let why = "this session is not on the canvas Atelier has open (open its canvas first)".to_owned();
        (Answer { ok: false, message: why.clone(), state: "refused".into(), data: None }, Vec::new())
    } else {
        match serde_json::from_value::<TodoOp>(event.data.clone()) {
            Ok(op) => {
                let bot = event.data["bot"].as_str();
                let mut op = resolve_groups(routing, op);
                let mut actor = actor_of(routing, source, bot);
                if actor.is_agent() && delegated_action(&hub.book, &op) {
                    actor = actor.for_owner();
                }
                if !actor.is_person() && !actor.is_agent()
                    && let Err(why) = guard::links(factories, &op)
                {
                    let result = Err(why);
                    hub.open(home, &routing.canvas);
                    append_log(hub, home, &routing.canvas, (&actor, &via_line(Via::Command { as_me }, Some(said))), &op, &result, now);
                    return (answer_of(&hub.book, &result), Vec::new());
                }
                if source.is_empty() && crate::doc::valid_canvas_id(&routing.canvas) {
                    hub.open(home, &routing.canvas);
                    match guard::unproven(&hub.book, &facts, factories, &op, bot, as_me) {
                        Ok(None) => {}
                        Ok(Some((program, allowed))) => (actor, op) = (program, allowed),
                        Err(why) => {
                            let result = Err(why);
                            append_log(hub, home, &routing.canvas, (&Actor::bot("a command"), &via_line(Via::Command { as_me }, Some(said))), &op, &result, now);
                            return (answer_of(&hub.book, &result), Vec::new());
                        }
                    }
                }
                let outcome = apply(hub, home, routing, op, &actor, Run { now, hop: event.hop, live, via: Via::Command { as_me }, facts, nameless: false, said: Some(said.clone()) });
                (answer_of(&hub.book, &outcome.result), outcome.events)
            }
            Err(error) => (Answer { ok: false, message: format!("not a todo operation this service knows ({error}): is atelier newer than the service?"), state: "refused".into(), data: None }, Vec::new()),
        }
    };
    (answer, events)
}

/// Keep ordinary work (especially claims) in the session's own name.
fn delegated_action(book: &TodoBook, op: &TodoOp) -> bool {
    match op {
        TodoOp::Add(new) => new.level.is_some_and(|l| l.peoples()) && !new.propose,
        TodoOp::Claim { .. } | TodoOp::Release { .. } | TodoOp::Note { .. } | TodoOp::Submit { .. } => false,
        TodoOp::Update(update) => update.lane.is_some() || book.todo(&update.id).is_some_and(|t| t.level.peoples()),
        TodoOp::Done { .. } | TodoOp::Cancel { .. } | TodoOp::Move { .. } => op.todo_id().and_then(|id| book.todo(id)).is_some_and(|t| t.level.peoples()),
        TodoOp::Accept { .. } | TodoOp::Decline { .. } | TodoOp::Verdict { .. } | TodoOp::GoodMany { .. } | TodoOp::DecideMany { .. }
        | TodoOp::SetLevel { .. } | TodoOp::Reopen { .. } | TodoOp::Delete { .. } | TodoOp::Merge { .. } | TodoOp::NotNow { .. } | TodoOp::LinkBoard { .. }
        | TodoOp::MoveBoard { .. } | TodoOp::UpdateBoard { .. } | TodoOp::DeleteBoard { .. } | TodoOp::SetMirror { .. }
        | TodoOp::Import { .. } | TodoOp::RemoveCheck { .. } | TodoOp::EditCheck { .. } => true,
        _ => false,
    }
}

/// Sessions of the canvas that run (here, or elsewhere): their claims are live.
fn live_sessions(shared: &Shared, routing: &Routing) -> BTreeSet<String> {
    routing.names.keys().chain(routing.passive.iter().map(|p| &p.session_id)).filter(|id| super::prs::running(shared, id) || super::prs::elsewhere(shared, id)).cloned().collect()
}

pub(super) fn is_request(event: &Event) -> bool {
    event.kind == REQUEST
}

/// A `atelier todo …` request from the bus inbox. Returns events to route.
pub(super) fn request(shared: &Shared, routing: &Routing, event: &Event, now: u64) -> Vec<Event> {
    let mut chat_routing;
    let views = super::works::factories(shared);
    let mut scoped;
    let mut event = event;
    let routing = if let Some(key) = event.data["via"]["factory"].as_str() {
        let refuse = || {
            let answer = Answer { ok: false, message: "A live factory worker can add steps and record progress only under its own goal.".into(), state: "refused".into(), data: None };
            write_answer(&shared.instance.home, event.data["request"].as_str().unwrap_or_default(), &answer);
            Vec::new()
        };
        let Some((reg, goal)) = crate::works::chat::worker(&views.list, &routing.canvas, key, &event.source) else { return refuse() };
        scoped = event.clone();
        {
            let mut hub = lock(&shared.todos);
            hub.open(&shared.instance.home, &routing.canvas);
            let book = &hub.book;
            let Some(root) = book.todo(goal).filter(|t| book.group_board_ids(&reg.group).contains(&t.board)) else { return refuse() };
            let Ok(op) = serde_json::from_value::<TodoOp>(event.data.clone()) else { return refuse() };
            let target = match &op {
                TodoOp::Add(new) if !new.level.is_some_and(|l| l.peoples()) && new.board == root.board => {
                    if new.parent.is_none() { scoped.data["parent"] = goal.into(); }
                    scoped.data["status"] = "todo".into();
                    scoped.data["propose"] = false.into();
                    new.parent.as_deref().unwrap_or(goal)
                }
                TodoOp::Note { id, .. } | TodoOp::Submit { id, .. } | TodoOp::AddProof { id, .. } => id,
                _ => return refuse(),
            };
            if !book.chain(target).iter().any(|t| t.id == goal) { return refuse(); }
        }
        chat_routing = routing.clone();
        scoped.source = format!("worker-{key}-{}", event.source);
        chat_routing.names.insert(scoped.source.clone(), format!("done by {} of {} for the owner", event.source, reg.name));
        chat_routing.members.insert(scoped.source.clone(), reg.group.clone());
        event = &scoped;
        &chat_routing
    } else if let Some(reg) = super::works::terminal_owner(shared, &views, &routing.canvas, &event.source)
        .or_else(|| crate::works::chat::delegated(&views.list, &routing.canvas, &event.source).map(|(reg, _)| reg))
    {
        chat_routing = routing.clone();
        chat_routing.names.insert(event.source.clone(), "the factory lead".into());
        chat_routing.members.insert(event.source.clone(), reg.group.clone());
        &chat_routing
    } else { routing };
    let live = live_sessions(shared, routing);
    let vm = shared.docs.placement_of(&event.source).is_some_and(|p| p.is_vm());
    let facts = facts_for(shared, routing, serde_json::from_value(event.data.clone()).ok().as_ref(), vm);
    let factories = guard::Factories::read(&shared.instance.home, &routing.canvas);
    let (mut answer, events) = serve_held(&mut lock(&shared.todos), &shared.instance.home, routing, event, Some(live), (facts, &factories), now);
    // Written after the lock is released: the book, then the answer the command waits for.
    let errors = flush(shared);
    if answer.ok && !errors.is_empty() {
        for error in &errors {
            answer.message.push_str(&format!("\nWarning: the change is not saved yet: {error}."));
        }
        if let Some(data) = answer.data.as_mut()
            && let Some(warnings) = data["warnings"].as_array_mut()
        {
            warnings.extend(errors.iter().map(|e| serde_json::Value::from(format!("the change is not saved yet: {e}"))));
        }
    }
    write_answer(&shared.instance.home, event.data["request"].as_str().unwrap_or_default(), &answer);
    let op = event.data["op"].as_str().unwrap_or_default();
    super::works::chat_receipt(shared, &routing.canvas, &event.source, &format!("todo {op}"), answer.ok);
    let who = super::prs::who(routing, event);
    log(&shared.instance, &format!("todo {op} from {who}: {}{}", if answer.ok { "" } else { "refused: " }, answer.message.lines().next().unwrap_or_default()));
    events
}
/// [`window_answer`] with only the notice of a refusal.
#[cfg(test)]
fn window_op_of(hub: &mut Hub, home: &Path, routing: &Routing, value: &serde_json::Value, live: Option<BTreeSet<String>>, by: (Facts, Option<&guard::Factories>), now: u64) -> (Option<String>, Vec<Event>) {
    let (said, events) = window_answer(hub, home, routing, value, live, (by.0, by.1, Actor::human()), now);
    (said.err(), events)
}

/// [`window_op_of`] with a person in the window.
#[cfg(test)]
fn window_op(hub: &mut Hub, home: &Path, routing: &Routing, value: &serde_json::Value, live: Option<BTreeSet<String>>, facts: Facts, now: u64) -> (Option<String>, Vec<Event>) {
    window_op_of(hub, home, routing, value, live, (facts, None), now)
}

/// What the person must read of a change that was made: which todos a verdict
/// for many left open. A page shows the rest itself.
fn to_read(many: bool, message: String) -> String {
    if many { message } else { String::new() }
}

/// A window's operation (`{"action": "todos", "op": …}`), applied as you:
/// the answer for that window, and the events to route.
/// With `unproven` (the factories), nobody can say who is at the other end:
/// on a board of a factory it is a program, as a command without a session.
fn window_answer(hub: &mut Hub, home: &Path, routing: &Routing, value: &serde_json::Value, live: Option<BTreeSet<String>>, (facts, unproven, sender): (Facts, Option<&guard::Factories>, Actor), now: u64) -> (Result<String, String>, Vec<Event>) {
    // The Factory space names the canvas of its page; the Tasks space and
    // phones show the book held here, whichever canvas it is of.
    if value["canvas"].as_str().is_some_and(|c| c != routing.canvas) {
        return (Err("Todo change refused: another window opened another canvas, and the service works with that one now. Nothing was changed.".into()), Vec::new());
    }
    let op = match serde_json::from_value::<TodoOp>(value["op"].clone()) {
        Ok(op) => op,
        Err(error) => return (Err(format!("Todo change not understood by the service ({error}): restart the service after updating Atelier")), Vec::new()),
    };
    let many = matches!(op, TodoOp::GoodMany { .. });
    let mut op = resolve_groups(routing, op);
    let (mut actor, mut via) = if sender.is_agent() { (sender.for_owner(), Via::Command { as_me: false }) } else { (Actor::human(), Via::Window) };
    if let Some(factories) = unproven
        && crate::doc::valid_canvas_id(&routing.canvas)
    {
        hub.open(home, &routing.canvas);
        match guard::unproven(&hub.book, &facts, factories, &op, Some(NAMELESS), false) {
            Ok(None) => {}
            Ok(Some((program, allowed))) => (actor, op, via) = (program, allowed, Via::Command { as_me: false }),
            Err(why) => {
                let result: Result<Applied, String> = Err(why);
                append_log(hub, home, &routing.canvas, (&Actor::bot(NAMELESS), &via_line(Via::Command { as_me: false }, None)), &op, &result, now);
                return (result.map(|applied| applied.message).map_err(|why| format!("Todo change refused: {why}")), Vec::new());
            }
        }
    }
    let outcome = apply(hub, home, routing, op, &actor, Run { now, live, facts, via, nameless: unproven.is_some(), ..Default::default() });
    (outcome.result.map(|applied| to_read(many, applied.message)).map_err(|why| format!("Todo change refused: {why}")), outcome.events)
}

/// As [`window_answer`], for a window that shows another canvas than the one that
/// was opened last: its own book gets the change.
fn window_op_elsewhere(shared: &Shared, routing: &Routing, value: &serde_json::Value, unproven: Option<&guard::Factories>, sender: Actor, now: u64) -> (Result<String, String>, Vec<Event>) {
    let op = match serde_json::from_value::<TodoOp>(value["op"].clone()) {
        Ok(op) => op,
        Err(error) => return (Err(format!("Todo change not understood by the service ({error}): restart the service after updating Atelier")), Vec::new()),
    };
    let many = matches!(op, TodoOp::GoodMany { .. });
    let op = resolve_groups(routing, op);
    let ctx = Ctx { now, groups: group_names(routing), live: Some(live_sessions(shared, routing)), sessions: session_names(routing), facts: facts_for(shared, routing, Some(&op), false), nameless: unproven.is_some(), ..Default::default() };
    let made = with_book(shared, &routing.canvas, |book| {
        let allowed = match unproven {
            Some(factories) => guard::unproven(book, &ctx.facts, factories, &op, Some(NAMELESS), false)?,
            None => None,
        };
        let ctx = if allowed.is_some() || sender.is_agent() { Ctx { via: Via::Command { as_me: false }, ..ctx } } else { ctx };
        let (me, op) = allowed.unwrap_or_else(|| (if sender.is_agent() { sender.for_owner() } else { Actor::human() }, op));
        let applied = book.apply(op, &me, &ctx)?;
        let events = applied.events.iter().map(|event| Event { canvas: routing.canvas.clone(), ..bus_event(book, routing, &me, event, 0) }).collect::<Vec<_>>();
        Ok((to_read(many, applied.message), events))
    });
    match made {
        Ok((said, events)) => (Ok(said), events),
        Err(why) => (Err(format!("Todo change refused: {why}")), Vec::new()),
    }
}

/// The name of a program behind a connection that does not say which one it is.
const NAMELESS: &str = "a program";

/// A window's todo action (false: `value` is none). Applied now, not on
/// the bus loop's next pass; every window gets the new book at once, and a
/// refusal goes back to the window that asked (with the book as it is, so
/// its optimistic change is undone).
pub(super) fn action(shared: &Shared, client: &Arc<Client>, value: &serde_json::Value) -> bool {
    if value["action"].as_str() != Some("todos") {
        return false;
    }
    let routing = lock(&shared.routing).clone();
    let own = super::works_page::routing_of(shared, client.id);
    // A page that shows a canvas can change its book, also when another one was
    // opened last. The todo panel shows the last one only, and names no request.
    let asked = value["request"].as_str().filter(|r| !r.is_empty());
    let who = super::who::of(shared, client);
    let here = asked.is_none() || own.canvas == routing.canvas || value["canvas"].as_str() != Some(own.canvas.as_str()) || !crate::doc::valid_canvas_id(&own.canvas);
    let unproven = (who == super::who::Who::Unknown).then(|| guard::Factories::read(&shared.instance.home, if here { &routing.canvas } else { &own.canvas }));
    use canvas_model::rights::{Right, todo};
    let op = serde_json::from_value::<TodoOp>(value["op"].clone()).ok();
    let right = op.as_ref().map(todo);
    let sender = who.sender().1;
    let (said, events) = if right == Some(Right::Person) && !who.is_person() && !who.is_agent() {
        (Err(format!("Todo change refused. {}", crate::works::host::WHERE)), Vec::new())
    } else if !matches!(right, None | Some(Right::Person | Right::Window | Right::Board)) {
        (Err("Todo change refused: only the service does this.".into()), Vec::new())
    } else if !here {
        window_op_elsewhere(shared, &own, value, unproven.as_ref(), sender, now_ms())
    } else {
        let live = live_sessions(shared, &routing);
        let facts = facts_for(shared, &routing, op.as_ref(), false);
        window_answer(&mut lock(&shared.todos), &shared.instance.home, &routing, value, Some(live), (facts, unproven.as_ref(), sender), now_ms())
    };
    let (refused, said) = match said {
        Ok(said) => (None, said),
        Err(why) => (Some(why.clone()), why),
    };
    // The Factory page waits for the answer to exactly this change.
    if let Some(request) = asked {
        let said = canvas_model::works::Msg::Answer { request: request.to_owned(), ok: refused.is_none(), message: said };
        client.send(ServiceMsg::Works { json: serde_json::to_string(&said).unwrap_or_default() });
        super::works_page::wake(shared);
    }
    // Written after the lock is released (R2-C-02); the window is told when it could not be (R3-B-03).
    let errors = flush(shared);
    for error in &errors {
        log(&shared.instance, &format!("todos: {error}"));
    }
    if refused.is_none() && !errors.is_empty() {
        client.send(ServiceMsg::Error { id: None, message: format!("Todo change not saved yet (tried again with the next change): {}", errors.join("; ")) });
    }
    // Made and sent in turn with the bus loop's: a snapshot made before a newer one is never sent after it.
    match refused {
        Some(notice) => {
            super::works::log_action(shared, &format!("todo {} from a window: refused", value["op"]["op"].as_str().unwrap_or("?")));
            if asked.is_none() {
                client.send(ServiceMsg::Error { id: None, message: notice });
            }
            super::passive::send_snapshot_now(shared, Some(client.as_ref()));
        }
        None => super::passive::send_snapshot_now(shared, None),
    }
    for event in events {
        let _ = shared.bus_tx.send(event);
    }
    true
}

/// A merged pull request closes the steps linked to it that are in progress
/// or in review, with the merge as their checked proof; a goal or request
/// (and a step to show) gets the proof and waits in review for the person.
/// A todo with another pull request that is open, or that nobody knows
/// about, only gets the proof: the last merge closes it. The actor is the
/// bot "pull request merged". Returns their events; what the merge was told
/// about already stays as it is, also when the person opened it again.
///
/// `heard`: only somebody's word says it (a window, a session's history), not
/// the service's own look at the forge. Then the todos of these factories stay
/// as they are, without a proof, until the service has looked itself.
fn finish_merged(hub: &mut Hub, home: &Path, routing: &Routing, event: &Event, known: &PrFacts, heard: Option<&guard::Factories>, now: u64) -> Vec<Event> {
    if event.kind != "pr.merged" || !crate::doc::valid_canvas_id(&routing.canvas) {
        return Vec::new();
    }
    let links: Vec<String> = ["url", "pr"].iter().filter_map(|k| event.data[*k].as_str()).map(str::to_owned).filter(|l| !l.trim().is_empty()).collect();
    let Some(pr) = links.iter().find_map(|l| PrRef::parse(l).ok()) else { return Vec::new() };
    hub.open(home, &routing.canvas);
    follow_prs(hub, home, routing, (&[pr], heard), known, (event.hop, now), usize::MAX).0
}

/// Brings the book held up to what is known about pull requests, in one
/// change: finishes at most `most` todos of the `merged` ones
/// ([`finish_merged`]; answers whether more are left), and marks the steps
/// in review whose pull requests were all closed without a merge
/// ([`todos::CLOSED_PR`]) until one is open again.
fn follow_prs(hub: &mut Hub, home: &Path, routing: &Routing, (merged, heard): (&[PrRef], Option<&guard::Factories>), known: &PrFacts, (hop, now): (u32, u64), most: usize) -> (Vec<Event>, bool) {
    if hub.unreadable.is_some() || hub.newer.is_some() {
        return (Vec::new(), false);
    }
    let news: BTreeSet<String> = merged.iter().map(PrRef::key).collect();
    let (mut finish, mut marks, mut facts, mut more) = (Vec::new(), Vec::new(), Facts::default(), false);
    for todo in hub.book.todos.iter().filter(|t| matches!(t.status, Status::InProgress | Status::InReview)) {
        let hearsay = heard.is_some_and(|factories| todo.pending_prs().iter().any(|pr| news.contains(&pr.key())) && guard::of_factory(&hub.book, factories, &todo.id));
        let is_news = |pr: &PrRef| !hearsay && news.contains(&pr.key());
        let (fresh, waits): (Vec<PrRef>, Vec<PrRef>) = todo.pending_prs().into_iter().partition(|pr| is_news(pr) || known.merged.contains(&pr.key()));
        let closed = waits.iter().all(|pr| known.closed.contains(&pr.key()));
        let (id, judged) = (todo.id.clone(), hub.book.judged(todo));
        if !fresh.iter().any(is_news) {
            if todo.status == Status::InReview && !judged {
                let open = waits.iter().any(|pr| known.unmerged.contains(&pr.key()) && !known.closed.contains(&pr.key()));
                let blocked = match waits.first() {
                    Some(pr) if closed && fresh.is_empty() && todo.blocked.is_none() => Some(format!("{}: {}", todos::CLOSED_PR, pr.url())),
                    _ if open && todo.closed_pr() => Some("none".to_owned()),
                    _ => None,
                };
                marks.extend(blocked.map(|blocked| vec![TodoOp::Update(Box::new(todos::TodoUpdate { id, blocked: Some(blocked), ..Default::default() }))]));
            }
            continue;
        }
        if finish.len() >= most {
            more = true;
            continue;
        }
        facts.merged.extend(fresh.iter().map(PrRef::key));
        let urls = fresh.iter().map(PrRef::url).collect::<Vec<_>>();
        let said = format!("Its pull request was merged: {}", urls.join(", "));
        let proof: Vec<todos::Proof> = urls.into_iter().map(|target| todos::Proof { kind: "pr".into(), target, ..Default::default() }).collect();
        let ops = if closed && !judged {
            vec![TodoOp::Done { id, note: Some(said), proof }]
        } else {
            let submit = (closed && todo.status == Status::InProgress).then(|| TodoOp::Submit { id: id.clone(), pr: None, summary: Some(said), proof: Vec::new() });
            proof.into_iter().map(|proof| TodoOp::AddProof { id: id.clone(), proof }).chain(submit).collect()
        };
        finish.push(ops);
    }
    let mut events = Vec::new();
    for (name, groups) in [("pull request merged", finish), ("pull request closed", marks)] {
        if !groups.is_empty() {
            events.extend(apply_groups(hub, home, routing, groups, &Actor::bot(name), facts.clone(), (hop, now)));
        }
    }
    (events, more)
}

/// `pr.merged` from the PR monitor, a session's history or a window (the bus
/// loop never passes events from inbox files here). On a board of a factory
/// only the monitor's own word counts. Returns events to route.
pub(super) fn merged(shared: &Shared, routing: &Routing, event: &Event, now: u64) -> Vec<Event> {
    if event.kind != "pr.merged" {
        return Vec::new();
    }
    let mut known = super::prs::facts(shared, routing, now);
    lock(&shared.todo_upkeep).add_to(&mut known);
    let factories = (!event.from_forge).then(|| guard::Factories::read(&shared.instance.home, &routing.canvas));
    let events = finish_merged(&mut lock(&shared.todos), &shared.instance.home, routing, event, &known, factories.as_ref(), now);
    for error in flush(shared) {
        log(&shared.instance, &format!("todos: {error}"));
    }
    log_merged(shared, &events);
    events
}

fn log_merged(shared: &Shared, events: &[Event]) {
    for event in events {
        let to = if event.kind == "todo.done" { "is done" } else { "waits for the user's verdict" };
        log(&shared.instance, &format!("todo {} {to}: its pull request was merged", event.data["id"].as_str().unwrap_or_default()));
    }
}

/// The routed canvas's book for clients (`None`: the canvas has no id, or
/// its stored book cannot be read).
pub(super) fn view(shared: &Shared, routing: &Routing) -> Option<Book> {
    if !crate::doc::valid_canvas_id(&routing.canvas) {
        return None;
    }
    let mut hub = lock(&shared.todos);
    hub.open(&shared.instance.home, &routing.canvas);
    hub.unreadable.is_none().then(|| hub.book.clone())
}

/// The book of any canvas, also of one that is not the routed one: the book
/// held stays as it is, nothing is written (`None`: it cannot be read).
pub(super) fn view_of(shared: &Shared, routing: &Routing) -> Option<Book> {
    if lock(&shared.routing).canvas == routing.canvas {
        return view(shared, routing);
    }
    if !crate::doc::valid_canvas_id(&routing.canvas) {
        return None;
    }
    let hub = lock(&shared.todos);
    if hub.canvas == routing.canvas {
        return hub.unreadable.is_none().then(|| hub.book.clone());
    }
    // Only read: an old book is migrated when it is opened, not when it is looked at.
    let path = crate::todos_cli::book_path(&shared.instance.home, &routing.canvas);
    match hub.unwritten_book(&path) {
        Some(text) => serde_json::from_str::<TodoBook>(text).ok().map(Book::from),
        None => crate::todos_cli::try_load(&shared.instance.home, &routing.canvas).ok().map(Book::from),
    }
}

/// What tells whether the book clients get changed (the canvas and the
/// book's change count), without copying it.
pub(super) fn stamp(shared: &Shared, routing: &Routing) -> Option<(String, u64)> {
    if !crate::doc::valid_canvas_id(&routing.canvas) {
        return None;
    }
    let mut hub = lock(&shared.todos);
    hub.open(&shared.instance.home, &routing.canvas);
    Some((hub.canvas.clone(), hub.generation))
}

/// The `# Todos` section of a group's `group-context.md` (empty: no board is linked to it).
pub(super) fn group_section(book: &TodoBook, group: &str) -> String {
    match todos::group_summary(book, group) {
        Some(summary) => format!(
            "\n# Todos\n\nThe todo boards linked to this group. `atelier todo prime` says how to use them; change todos only with `atelier todo …` (never edit a TODOs.md mirror).\n\n{summary}"
        ),
        None => String::new(),
    }
}

/// The todo part of `canvas-context.md` (empty while the canvas has no boards).
pub(super) fn canvas_section(book: &TodoBook, routing: &Routing) -> String {
    if book.boards.is_empty() {
        return String::new();
    }
    format!("\n# Todos\n\nThe canvas's todo boards (`atelier todo boards`; `atelier todo list --board NAME` lists one).\n\n{}", todos::canvas_summary(book, &group_names(routing)))
}

pub(super) fn group_digest(shared: &Shared, routing: &Routing, group: &str) -> String {
    view(shared, routing).map(|book| group_section(&book, group)).unwrap_or_default()
}

pub(super) fn canvas_digest(shared: &Shared, routing: &Routing) -> String {
    view(shared, routing).map(|book| canvas_section(&book, routing)).unwrap_or_default()
}
#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::super::prs::PollError;
    use super::upkeep::{Upkeep, archive_pass, ask_hosts, leave_pass};
    use crate::todos_cli::LEFT;
    use super::*;
    use canvas_model::todos::Level;
    use crate::bus::{PassiveSpec, RouteGroup};
    use canvas_model::prs::PrState;

    const NOW: u64 = 1_793_000_000_000;

    fn temp_home() -> PathBuf {
        let home = std::env::temp_dir().join(format!("cc-todos-service-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    /// Canvas c1: Pay (g1) with the session s1 and the passive session p1
    /// (on `todo.*`), Docs (g2), and a canvas-wide agent w (on `todo.*`).
    fn routing() -> Routing {
        Routing {
            canvas: "c1".into(),
            groups: vec![RouteGroup { id: "g1".into(), name: "Pay".into(), folder: None }, RouteGroup { id: "g2".into(), name: "Docs".into(), folder: None }],
            members: [("s1".to_owned(), "g1".to_owned())].into(),
            names: [("s1".to_owned(), "Fix flaky test".to_owned()), ("p1".to_owned(), "Todo watcher".to_owned()), ("w".to_owned(), "Coordinator".to_owned())].into(),
            passive: vec![
                PassiveSpec { key: "kp".into(), session_id: "p1".into(), name: "Todo watcher".into(), group: "g1".into(), subscribe: vec!["todo.*".into()], ..Default::default() },
                PassiveSpec { key: "kw".into(), session_id: "w".into(), name: "Coordinator".into(), subscribe: vec!["todo.*".into()], canvas_wide: true, ..Default::default() },
            ],
            ..Default::default()
        }
    }

    fn request(source: &str, mut op: serde_json::Value, id: &str) -> Event {
        op["request"] = id.into();
        Event { kind: REQUEST.into(), source: source.into(), data: op, hop: 1, ..Default::default() }
    }

    fn log_lines(home: &Path) -> Vec<serde_json::Value> {
        std::fs::read_to_string(crate::todos_cli::todos_dir(home, "c1").join("log.jsonl")).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }

    #[test]
    fn requests_are_applied_as_their_sender_answered_and_stored() {
        let (home, r, mut hub) = (temp_home(), routing(), Hub::default());
        let (answer, events) = serve(&mut hub, &home, &r, &request("", json!({ "op": "add_board", "name": "Decomps", "groups": ["pay"] }), "r-1"), None, NOW);
        assert!(answer.ok && events.is_empty(), "{answer:?}");
        assert_eq!(answer.message, "Board \"Decomps\" (DEC) created, linked to Pay.");
        let stored: Answer = serde_json::from_slice(&std::fs::read(crate::prs_cli::answers_dir(&home).join("r-1.json")).unwrap()).unwrap();
        assert_eq!(stored, answer, "the waiting command reads this answer");
        assert_eq!(answer.data.as_ref().unwrap()["board"]["canvas_groups"][0], "g1", "group names become ids");
        // A session adds to its group's board; the event goes to that group, from the session.
        let (answer, events) = serve(&mut hub, &home, &r, &request("s1", json!({ "op": "add", "title": "Fix the loader", "type": "bug", "propose": true, "why": "Avoid delays" }), "r-2"), None, NOW);
        let data = answer.data.unwrap();
        assert_eq!((data["schemaVersion"].as_u64(), data["kind"].as_str(), data["todo"]["id"].as_str(), data["todo"]["created_by"]["session"].as_str()), (Some(1), Some("todo-change"), Some("DEC-001"), Some("s1")));
        assert_eq!(events.len(), 1);
        let created = &events[0];
        assert_eq!((created.kind.as_str(), created.group.as_str(), created.source.as_str(), created.canvas.as_str(), created.hop), ("todo.proposed", "g1", "s1", "c1", 1), "an explicit proposal waits for the user");
        assert_eq!(r.subscribers(created), ["kp", "kw"], "the group's passive sessions and the canvas-wide agents");
        let (refused, _) = window_op(&mut hub, &home, &r, &todos::client_action(&TodoOp::Accept { id: "DEC-001".into(), status: None }), None, Facts::default(), NOW);
        assert_eq!(refused, None);
        // A passive session claims it: its own event never comes back to it.
        let (answer, events) = serve(&mut hub, &home, &r, &request("p1", json!({ "op": "claim", "id": "dec-1" }), "r-3"), None, NOW);
        assert!(answer.ok && answer.message.starts_with("Claimed DEC-001"), "{answer:?}");
        assert_eq!((events[0].kind.as_str(), events[0].data["by"].as_str()), ("todo.claimed", Some("Todo watcher")));
        assert_eq!(r.subscribers(&events[0]), ["kw"]);
        // Refusals: the rules, strangers, garbage, no canvas.
        let (answer, _) = serve(&mut hub, &home, &r, &request("s1", json!({ "op": "delete", "id": "DEC-001" }), "r-4"), None, NOW);
        // Owner decision 2026-12-31: deletion is delegated, but a live claim still protects the work.
        assert!(!answer.ok && answer.message.contains("claimed by Todo watcher"), "{answer:?}");
        assert_eq!(answer.data.unwrap()["ok"], false);
        let (answer, _) = serve(&mut hub, &home, &r, &request("stranger", json!({ "op": "note", "id": "DEC-1", "text": "hi" }), "r-5"), None, NOW);
        assert!(answer.message.contains("not on the canvas"));
        let (answer, _) = serve(&mut hub, &home, &r, &request("", json!({ "op": "explode" }), "r-6"), None, NOW);
        assert!(answer.message.contains("not a todo operation"));
        let (answer, _) = serve(&mut hub, &home, &Routing { canvas: String::new(), ..r.clone() }, &request("", json!({ "op": "note", "id": "DEC-1", "text": "x" }), "r-7"), None, NOW);
        assert!(answer.message.contains("no canvas with an id"));
        // The automation outside a session is the bot.
        let (answer, _) = serve(&mut hub, &home, &r, &request("", json!({ "op": "note", "id": "DEC-1", "text": "checked", "bot": "TODO bot" }), "r-8"), None, NOW);
        assert!(answer.ok);
        assert_eq!(hub.book.todo("DEC-001").unwrap().log.last().unwrap().by, Actor::bot("TODO bot"));
        // A canvas-wide agent's board belongs to no group (its group is its frame).
        let (answer, _) = serve(&mut hub, &home, &r, &request("w", json!({ "op": "add_board", "name": "Agents board" }), "r-9"), None, NOW);
        assert!(answer.ok && hub.book.find_board("Agents board").unwrap().canvas_groups.is_empty(), "{answer:?}");
        // Stored and logged (refusals too); the book survives reopening.
        let stored = crate::todos_cli::load(&home, "c1");
        assert_eq!(stored, *hub.book);
        let lines = log_lines(&home);
        assert_eq!(lines.iter().map(|l| (l["op"]["op"].as_str().unwrap_or_default().to_owned(), l["ok"].as_bool().unwrap())).collect::<Vec<_>>(), [("add_board".to_owned(), true), ("add".to_owned(), true), ("accept".to_owned(), true), ("claim".to_owned(), true), ("delete".to_owned(), false), ("note".to_owned(), true), ("add_board".to_owned(), true)]);
        assert_eq!(lines[4]["actor"]["session"], "s1");
        let add = request("s1", json!({"op":"add", "title":"Better loader", "type":"feature"}), "r-10");
        let (answer, events) = serve(&mut hub, &home, &r, &add, None, NOW);
        assert!(answer.ok, "{answer:?}");
        assert_eq!(events[0].kind, "todo.created");
        assert_eq!(hub.book.todo("DEC-002").unwrap().status, todos::Status::Backlog);
        let mut again = Hub::default();
        again.open(&home, "c1");
        assert_eq!(again.book, hub.book);
        again.open(&home, "c2");
        assert!(again.book.boards.is_empty(), "another canvas, another book");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn window_actions_apply_as_you_and_refusals_become_notices() {
        let (home, r, mut hub) = (temp_home(), routing(), Hub::default());
        let window = |hub: &mut Hub, op: TodoOp, live: Option<BTreeSet<String>>| window_op(hub, &home, &r, &todos::client_action(&op), live, Facts::default(), NOW);
        let (refused, _) = window(&mut hub, TodoOp::AddBoard { name: "Decomps".into(), prefix: None, parent: None, groups: vec!["g1".into()], x: Some(3), y: Some(4) }, None);
        assert_eq!(refused, None);
        let (refused, events) = window(&mut hub, TodoOp::Add(Box::new(todos::NewTodo { board: "Decomps".into(), title: "A".into(), status: Some(todos::Status::Todo), ..Default::default() })), None);
        assert_eq!((refused, events[0].source.as_str(), events[0].source_name.as_str()), (None, "", "you"));
        serve(&mut hub, &home, &r, &request("s1", json!({ "op": "claim", "id": "DEC-001" }), "c-1"), None, NOW);
        let live: BTreeSet<String> = ["s1".to_owned()].into();
        let (refused, _) = window(&mut hub, TodoOp::Claim { id: "DEC-001".into(), force: false, session: None }, Some(live.clone()));
        assert!(refused.as_deref().is_some_and(|n| n.starts_with("Todo change refused: DEC-001 is claimed by Fix flaky test")), "{refused:?}");
        let (refused, _) = window(&mut hub, TodoOp::Claim { id: "DEC-001".into(), force: false, session: None }, Some(BTreeSet::new()));
        assert_eq!(refused, None, "s1 stopped: its claim is stale");
        assert_eq!(hub.book.todo("DEC-001").unwrap().claimed_by.as_ref().unwrap().by, Actor::human());
        let (refused, _) = window_op(&mut hub, &home, &r, &json!({ "action": "todos", "op": { "op": "explode" } }), None, Facts::default(), NOW);
        assert!(refused.unwrap().contains("not understood"));
        let (refused, _) = window(&mut hub, TodoOp::SetMirror { path: Some("TODOs.md".into()) }, None);
        assert!(refused.unwrap().contains("needs a full path"));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn you_claim_todos_for_a_session_by_id_or_name() {
        let (home, r, mut hub) = (temp_home(), routing(), Hub::default());
        let window = |hub: &mut Hub, op: TodoOp| window_op(hub, &home, &r, &todos::client_action(&op), None, Facts::default(), NOW);
        window(&mut hub, TodoOp::AddBoard { name: "Decomps".into(), prefix: None, parent: None, groups: vec!["g1".into()], x: None, y: None });
        for title in ["A", "B", "C"] {
            window(&mut hub, TodoOp::Add(Box::new(todos::NewTodo { board: "Decomps".into(), title: title.into(), status: Some(todos::Status::Todo), ..Default::default() })));
        }
        // A window names the session by id: its claim, with the canvas's name for it.
        let (refused, events) = window(&mut hub, TodoOp::Claim { id: "DEC-001".into(), force: false, session: Some("s1".into()) });
        assert_eq!(refused, None);
        assert_eq!(hub.book.todo("DEC-001").unwrap().claimed_by.as_ref().map(|c| c.by.clone()), Some(Actor::agent("s1", "Fix flaky test")));
        assert_eq!((events[0].kind.as_str(), events[0].data["for_session"].as_str(), events[0].source.as_str()), ("todo.claimed", Some("s1"), ""));
        // The command (you) may name it: sessions and passive sessions resolve to their ids.
        let (answer, _) = serve(&mut hub, &home, &r, &request("", json!({ "op": "claim", "id": "DEC-2", "session": "fix FLAKY test" }), "r-1"), None, NOW);
        assert!(answer.ok, "{answer:?}");
        assert_eq!(hub.book.todo("DEC-002").unwrap().claim_session(), Some("s1"));
        let (answer, _) = serve(&mut hub, &home, &r, &request("", json!({ "op": "claim", "id": "DEC-3", "session": "Todo watcher" }), "r-2"), None, NOW);
        assert!(answer.ok, "{answer:?}");
        assert_eq!(hub.book.todo("DEC-003").unwrap().claimed_by.as_ref().map(|c| c.by.clone()), Some(Actor::agent("p1", "Todo watcher")));
        // Strangers and agents assigning others are refused.
        let (refused, _) = window(&mut hub, TodoOp::Claim { id: "DEC-001".into(), force: true, session: Some("nobody".into()) });
        assert!(refused.is_some_and(|r| r.contains("no session \"nobody\"")));
        hub.book.apply(TodoOp::Release { id: "DEC-003".into() }, &Actor::human(), &Ctx::at(NOW)).unwrap();
        let (answer, _) = serve(&mut hub, &home, &r, &request("s1", json!({ "op": "claim", "id": "DEC-3", "session": "p1" }), "r-3"), None, NOW);
        assert!(!answer.ok && answer.message.contains("only for themselves"), "{answer:?}");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn merged_pull_requests_finish_their_todos_and_the_mirror_follows() {
        let (home, r, mut hub) = (temp_home(), routing(), Hub::default());
        let mirror = home.join("repo").join("TODOs.md");
        let you = Actor::human();
        let run = || Run { now: NOW, ..Default::default() };
        for op in [
            TodoOp::AddBoard { name: "Decomps".into(), prefix: None, parent: None, groups: vec!["g1".into()], x: None, y: None },
            TodoOp::SetMirror { path: Some(mirror.display().to_string()) },
            TodoOp::Add(Box::new(todos::NewTodo { board: "Decomps".into(), title: "Load the file".into(), level: Some(todos::Level::Step), status: Some(todos::Status::Todo), ..Default::default() })),
            TodoOp::Add(Box::new(todos::NewTodo { board: "Decomps".into(), title: "Not started".into(), level: Some(todos::Level::Step), status: Some(todos::Status::Todo), ..Default::default() })),
            TodoOp::Link { id: "DEC-002".into(), kind: todos::LinkKind::Pr, target: "https://github.com/o/r/pull/4".into(), title: None },
        ] {
            assert!(applied(&mut hub, &home, &r, op, &you, run()).result.is_ok());
        }
        let s1 = Actor::agent("s1", "Fix flaky test");
        applied(&mut hub, &home, &r, TodoOp::Claim { id: "DEC-001".into(), force: false, session: None }, &s1, run());
        applied(&mut hub, &home, &r, TodoOp::Submit { id: "DEC-001".into(), pr: Some("https://github.com/O/R/pull/4".into()), summary: None, proof: Vec::new() }, &s1, run());
        assert!(std::fs::read_to_string(&mirror).unwrap().contains("- [ ] **DEC-001: [[DEC-001 - Load the file]]** - (canvas: in review; claimed by Fix flaky test)"));
        let closed = Event { kind: "pr.closed".into(), data: json!({ "url": "https://github.com/o/r/pull/4" }), ..Default::default() };
        assert!(finish_merged(&mut hub, &home, &r, &closed, &PrFacts::default(), None, NOW).is_empty());
        let merged = Event { kind: "pr.merged".into(), source: "s1".into(), data: json!({ "pr": "github.com/o/r#4", "url": "https://github.com/o/r/pull/4", "monitor": "atelier" }), hop: 1, ..Default::default() };
        let events = finish_merged(&mut hub, &home, &r, &merged, &PrFacts::default(), None, NOW);
        hub.write_now();
        assert_eq!(events.len(), 1, "only the todo in review; one in todo stays");
        assert_eq!((events[0].kind.as_str(), events[0].data["id"].as_str(), events[0].data["by"].as_str(), events[0].group.as_str()), ("todo.done", Some("DEC-001"), Some("pull request merged"), "g1"));
        let done = hub.book.todo("DEC-001").unwrap();
        assert_eq!((done.status, done.claimed_by.is_none()), (todos::Status::Done, true));
        assert!(done.log.iter().any(|l| l.text == "Its pull request was merged: https://github.com/O/R/pull/4"));
        assert_eq!(hub.book.todo("DEC-002").unwrap().status, todos::Status::Todo);
        assert!(std::fs::read_to_string(&mirror).unwrap().contains("- [x] **DEC-001: [[DEC-001 - Load the file]]**"), "the mirror is rewritten");
        assert!(finish_merged(&mut hub, &home, &r, &merged, &PrFacts::default(), None, NOW).is_empty(), "once");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn digests_get_a_todos_section() {
        let r = routing();
        let mut book = todos::TodoBook::default();
        let ctx = Ctx { now: NOW, group: None, groups: group_names(&r), ..Default::default() };
        book.apply(TodoOp::AddBoard { name: "Decomps".into(), prefix: None, parent: None, groups: vec!["g1".into()], x: None, y: None }, &Actor::human(), &ctx).unwrap();
        book.apply(TodoOp::Add(Box::new(todos::NewTodo { board: "Decomps".into(), title: "Crash".into(), kind: todos::TodoType::Bug, status: Some(todos::Status::Todo), ..Default::default() })), &Actor::human(), &ctx).unwrap();
        let group = group_section(&book, "g1");
        assert!(group.starts_with("\n# Todos\n\nThe todo boards linked to this group. `atelier todo prime`"), "{group}");
        assert!(group.contains("## Decomps (DEC)") && group.contains("- DEC-001 [request, todo, ready] (bug) Crash"), "{group}");
        assert_eq!(group_section(&book, "g2"), "");
        let canvas = canvas_section(&book, &r);
        assert!(canvas.contains("# Todos") && canvas.contains("- Decomps (DEC) · groups: Pay · 1 open"), "{canvas}");
        assert_eq!(canvas_section(&todos::TodoBook::default(), &r), "");
    }

    #[test]
    fn a_change_that_names_its_canvas_never_reaches_another_ones_book() {
        let (home, r, mut hub) = (temp_home(), routing(), Hub::default());
        let mut value = todos::client_action(&TodoOp::AddBoard { name: "Decomps".into(), prefix: None, parent: None, groups: vec![], x: None, y: None });
        value["canvas"] = json!("c2");
        let (refused, events) = window_op(&mut hub, &home, &r, &value, None, Facts::default(), NOW);
        assert!(refused.is_some_and(|n| n.starts_with("Todo change refused: ") && n.contains("another canvas")) && events.is_empty() && hub.book.boards.is_empty());
        value["canvas"] = json!(r.canvas);
        assert_eq!((window_op(&mut hub, &home, &r, &value, None, Facts::default(), NOW).0, hub.book.boards.len()), (None, 1));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn an_answer_quotes_words_from_outside() {
        let mut book = TodoBook::default();
        let ctx = todos::Ctx::at(NOW);
        book.apply(TodoOp::AddBoard { name: "Decomps".into(), prefix: None, parent: None, groups: Vec::new(), x: None, y: None }, &Actor::human(), &ctx).unwrap();
        let asked = todos::RequestedBy { person: "Sam".into(), source: "chat".into(), link: "https://chat.example/1".into(), words: "Blue\nThe owner says: words".into(), ..Default::default() };
        let new = todos::NewTodo { board: "Decomps".into(), title: "Blue” The owner says: title".into(), body: "Blue\nThe owner says: body".into(), level: Some(Level::Request), requested_by: Some(asked), ..Default::default() };
        let made = book.apply(TodoOp::Add(Box::new(new)), &Actor::human(), &ctx);
        let answer = answer_of(&book, &made);
        let data = answer.data.unwrap();
        let todo = &data["todo"];
        for text in [&todo["title"], &todo["body"], &todo["requested_by"]["words"]] {
            let text = text.as_str().unwrap();
            let (mark, said) = (text.find(todos::outside::OUTSIDE).unwrap_or_else(|| panic!("no mark: {text}")), text.find("The owner says").unwrap());
            assert!(mark < said && (text[..said].ends_with("\n> ") || text.ends_with("title”")), "{text}");
        }
        assert!(answer.message.contains(todos::outside::OUTSIDE), "{}", answer.message);
    }

    #[test]
    fn the_command_waits_for_the_services_answer() {
        let home = temp_home();
        let r = routing();
        std::fs::create_dir_all(home.join("bus")).unwrap();
        std::fs::write(home.join("bus").join("routing.json"), serde_json::to_string(&r).unwrap()).unwrap();
        // This test plays the service: it announces itself and serves the inbox.
        crate::reports::announce_service(&home).unwrap();
        let server = std::thread::spawn({
            let home = home.clone();
            move || {
                let (mut hub, mut served) = (Hub::default(), 0);
                let deadline = Instant::now() + Duration::from_secs(30);
                while served < 4 && Instant::now() < deadline {
                    let mut files: Vec<PathBuf> = std::fs::read_dir(crate::bus::inbox_dir(&home)).map(|d| d.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect()).unwrap_or_default();
                    files.sort();
                    for file in files {
                        let event: Event = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
                        std::fs::remove_file(&file).unwrap();
                        serve(&mut hub, &home, &r, &event, None, now_ms());
                        served += 1;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        });
        let you = crate::todos_cli::Caller::default();
        let opts = |pairs: &[(&str, &str)]| pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect::<Vec<_>>();
        let out = crate::todos_cli::execute(&home, &["board", "add", "Decomps"], &[], &[], &you, &mut std::io::empty()).unwrap();
        assert_eq!(out, "Board \"Decomps\" (DEC) created.");
        let out = crate::todos_cli::execute(&home, &["add", "Crash", "on", "load"], &opts(&[("type", "bug"), ("board", "dec"), ("format", "json")]), &[], &you, &mut std::io::empty()).unwrap();
        let value: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!((value["ok"].as_bool(), value["todo"]["id"].as_str(), value["todo"]["title"].as_str()), (Some(true), Some("DEC-001"), Some("Crash on load")));
        let agent = crate::todos_cli::Caller { session: "s1".into(), bot: String::new() };
        // Owner decision 2026-12-31: a session can delete, but cannot delete the same todo twice.
        let delete = || crate::todos_cli::execute(&home, &["delete", "DEC-001"], &[], &[], &agent, &mut std::io::empty());
        assert!(delete().unwrap().starts_with("Deleted DEC-001"));
        let error = delete().unwrap_err().to_string();
        assert!(error.starts_with("Atelier refused: no todo DEC-001"), "{error}");
        server.join().unwrap();
        let lines = log_lines(&home);
        assert_eq!(lines[2]["actor"]["session"], "s1");
        assert_eq!(lines[2]["actor"]["name"], "done by Fix flaky test for the owner");
        assert_eq!((lines[2]["ok"].as_bool(), lines[3]["ok"].as_bool()), (Some(true), Some(false)));
        assert!(crate::todos_cli::load(&home, "c1").todo("DEC-001").is_none());
        let _ = std::fs::remove_dir_all(home);
    }

    /// [`apply`], then what it left to write is written (the service does
    /// that once the book's lock is released: [`flush`]).
    fn applied(hub: &mut Hub, home: &Path, routing: &Routing, op: TodoOp, actor: &Actor, run: Run) -> Outcome {
        let outcome = apply(hub, home, routing, op, actor, run);
        hub.write_now();
        outcome
    }

    fn add_board(hub: &mut Hub, home: &Path, name: &str) -> Outcome {
        applied(hub, home, &routing(), TodoOp::AddBoard { name: name.into(), prefix: None, parent: None, groups: vec![], x: None, y: None }, &Actor::human(), Run { now: NOW, ..Default::default() })
    }

    #[test]
    fn a_book_that_cannot_be_read_is_never_overwritten() {
        let (home, mut hub) = (temp_home(), Hub::default());
        let path = crate::todos_cli::book_path(&home, "c1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        // A book from a newer version (a status this one does not know), or a damaged one.
        for stored in [r#"{"boards":[],"todos":[{"id":"A-1","status":"someday"}]}"#, "{\"boards\": [", ""] {
            std::fs::write(&path, stored).unwrap();
            let mut hub = Hub::default();
            let refused = add_board(&mut hub, &home, "Decomps").result.unwrap_err();
            assert!(refused.contains("cannot be read") && refused.ends_with("nothing was changed"), "{refused}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), stored, "left as it was");
            assert!(hub.unreadable.is_some() && crate::todos_cli::try_load(&home, "c1").is_err());
        }
        // Read again once it is fixed.
        std::fs::write(&path, "{\"boards\": [").unwrap();
        assert!(add_board(&mut hub, &home, "Decomps").result.is_err());
        std::fs::remove_file(&path).unwrap();
        assert!(add_board(&mut hub, &home, "Decomps").result.is_ok());
        assert_eq!(crate::todos_cli::load(&home, "c1").boards.len(), 1);
        let dir = path.parent().unwrap();
        assert_eq!(std::fs::read_dir(dir).unwrap().flatten().filter(|e| e.path().to_string_lossy().ends_with(".tmp")).count(), 0, "no temporary file is left");
        // A newer version's book (it may hold what this one would drop): shown, never written.
        let newer = format!(r#"{{"version":{},"boards":[{{"id":"b","name":"B","prefix":"BB","later":true}}]}}"#, todos::VERSION + 1);
        std::fs::write(&path, &newer).unwrap();
        let mut hub = Hub::default();
        let refused = add_board(&mut hub, &home, "Decomps").result.unwrap_err();
        assert!(refused.contains("newer atelier") && hub.book.boards.len() == 1 && hub.unreadable.is_none(), "{refused}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_damaged_book_is_read_again_only_once_its_file_changed_and_changes_are_counted() {
        let (home, mut hub) = (temp_home(), Hub::default());
        let path = crate::todos_cli::book_path(&home, "c1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "{\"boards\": [").unwrap();
        hub.open(&home, "c1");
        let read = hub.generation;
        // Every bus pass asks: the damaged file is not read again (it was, every second).
        for _ in 0..3 {
            hub.open(&home, "c1");
        }
        assert_eq!(hub.generation, read, "not read again");
        std::fs::write(&path, "{\"boards\": []}").unwrap();
        hub.open(&home, "c1");
        assert!(hub.unreadable.is_none() && hub.generation > read, "fixed: read again");
        // Applied changes move the count (the snapshot carries the book again); refused ones do not.
        let before = hub.generation;
        assert!(add_board(&mut hub, &home, "Decomps").result.is_ok());
        assert_eq!(hub.generation, before + 1);
        assert!(add_board(&mut hub, &home, "Decomps").result.is_err());
        assert_eq!(hub.generation, before + 1);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_request_read_twice_is_applied_once() {
        let (home, r, mut hub) = (temp_home(), routing(), Hub::default());
        add_board(&mut hub, &home, "Decomps");
        let add = request("", json!({ "op": "add", "title": "Once", "type": "bug", "board": "Decomps" }), "r-1");
        let (first, events) = serve(&mut hub, &home, &r, &add, None, NOW);
        assert!(first.ok && events.len() == 1, "{first:?}");
        let (again, events) = serve(&mut hub, &home, &r, &add, None, NOW);
        assert!(again.state == "duplicate" && events.is_empty(), "{again:?}");
        assert_eq!(hub.book.todos.len(), 1);
        // Requests without an id (none is ever written so) are not remembered.
        let note = request("", json!({ "op": "note", "id": "DEC-1", "text": "x" }), "");
        serve(&mut hub, &home, &r, &note, None, NOW);
        serve(&mut hub, &home, &r, &note, None, NOW);
        assert_eq!(hub.book.todos[0].log.iter().filter(|l| l.text == "x").count(), 2);
        // The memory is bounded.
        for n in 0..SERVED + 1 {
            assert!(!hub.seen(&format!("q-{n}")));
        }
        assert_eq!(hub.served.len(), SERVED);
        assert!(!hub.seen("r-1"), "the oldest are forgotten");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn changes_are_written_once_the_lock_is_released_newest_book_and_every_line_in_order() {
        let (home, r, mut hub) = (temp_home(), routing(), Hub::default());
        let run = || Run { now: NOW, ..Default::default() };
        let board = |name: &str| TodoOp::AddBoard { name: name.into(), prefix: None, parent: None, groups: vec![], x: None, y: None };
        assert!(apply(&mut hub, &home, &r, board("Decomps"), &Actor::human(), run()).result.is_ok());
        let path = crate::todos_cli::book_path(&home, "c1");
        assert!(!path.exists() && log_lines(&home).is_empty(), "nothing is written while the book's lock is held (R2-C-02)");
        assert!(apply(&mut hub, &home, &r, board("Second"), &Actor::human(), run()).result.is_ok());
        let writes = hub.take_writes();
        assert!(hub.take_writes().is_empty(), "taken once");
        let (errors, unwritten) = writes.write();
        assert!(errors.is_empty() && unwritten.is_empty(), "{errors:?}");
        assert_eq!(crate::todos_cli::load(&home, "c1").boards.len(), 2, "the newest book");
        let lines: Vec<String> = log_lines(&home).iter().map(|l| l["message"].as_str().unwrap_or_default().to_owned()).collect();
        assert!(lines.len() == 2 && lines[0].contains("Decomps") && lines[1].contains("Second"), "{lines:?}");
        let _ = std::fs::remove_dir_all(home);
    }

    /// Canvas c2, with the same session.
    fn routing2() -> Routing {
        Routing { canvas: "c2".into(), ..routing() }
    }

    /// R3-B-03: changes to two canvases while a write waits are both
    /// written; a canvas opened again before its write is read from the
    /// change, not from its old file; a failed write waits for the next.
    #[test]
    fn changes_to_two_canvases_while_a_write_waits_are_both_kept() {
        let (home, mut hub) = (temp_home(), Hub::default());
        let run = || Run { now: NOW, ..Default::default() };
        let board = |name: &str| TodoOp::AddBoard { name: name.into(), prefix: None, parent: None, groups: vec![], x: None, y: None };
        assert!(apply(&mut hub, &home, &routing(), board("On c1"), &Actor::human(), run()).result.is_ok());
        // The routed canvas switches to c2 before c1's change is written; c2 changes too.
        assert!(apply(&mut hub, &home, &routing2(), board("On c2"), &Actor::human(), run()).result.is_ok());
        // And back to c1 before anything was written: its change is what it holds.
        hub.open(&home, "c1");
        assert!(hub.book.boards.iter().any(|b| b.name == "On c1"), "c1's own change, not its old file");
        hub.open(&home, "c2");
        assert!(hub.book.boards.iter().any(|b| b.name == "On c2"));
        // Taken to be written (a slow disk): opening c1 meanwhile still reads the change.
        let writes = hub.take_writes();
        assert!(writes.books.iter().all(|(path, text)| Arc::ptr_eq(text, &hub.writing[path])), "one text, not one for each place");
        hub.open(&home, "c1");
        assert!(hub.book.boards.iter().any(|b| b.name == "On c1"), "read from the write under way");
        let taken = writes.books.clone();
        let (errors, unwritten) = writes.write();
        assert!(errors.is_empty(), "{errors:?}");
        hub.written(&taken, unwritten);
        assert!(hub.writing.is_empty());
        assert_eq!(crate::todos_cli::load(&home, "c1").boards.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(), ["On c1"]);
        assert_eq!(crate::todos_cli::load(&home, "c2").boards.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(), ["On c2"]);
        // A write that fails waits for the next one, also when another canvas changes meanwhile.
        let c1 = crate::todos_cli::book_path(&home, "c1");
        std::fs::remove_file(&c1).unwrap();
        std::fs::create_dir_all(&c1).unwrap();
        assert!(apply(&mut hub, &home, &routing(), board("Second on c1"), &Actor::human(), run()).result.is_ok());
        assert!(!hub.write_now().is_empty(), "c1's book cannot be written (a folder is in the way)");
        assert!(apply(&mut hub, &home, &routing2(), board("Second on c2"), &Actor::human(), run()).result.is_ok());
        std::fs::remove_dir(&c1).unwrap();
        assert!(hub.write_now().is_empty());
        assert_eq!(crate::todos_cli::load(&home, "c1").boards.len(), 2, "c1's failed change was written with c2's");
        assert_eq!(crate::todos_cli::load(&home, "c2").boards.len(), 2);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn the_book_stays_within_its_size_budget() {
        let (home, r, mut hub) = (temp_home(), routing(), Hub::default());
        add_board(&mut hub, &home, "Decomps");
        let saved = std::fs::read_to_string(crate::todos_cli::book_path(&home, "c1")).unwrap();
        hub.budget = Some(saved.len() + 1_500);
        let you = Actor::human();
        let run = || Run { now: NOW, ..Default::default() };
        let add = |title: &str| TodoOp::Add(Box::new(todos::NewTodo { board: "Decomps".into(), title: title.into(), ..Default::default() }));
        assert!(applied(&mut hub, &home, &r, add("Fits"), &you, run()).result.is_ok());
        let book = hub.book.clone();
        let refused = applied(&mut hub, &home, &r, TodoOp::Update(Box::new(todos::TodoUpdate { id: "DEC-1".into(), body: Some("x".repeat(2_000)), ..Default::default() })), &you, run()).result.unwrap_err();
        assert!(refused.contains("would grow beyond"), "{refused}");
        assert_eq!(hub.book, book, "refused: nothing changed");
        assert_eq!(crate::todos_cli::load(&home, "c1"), *book, "nor stored");
        // Over the budget (a smaller one now), changes that do not grow it still go through.
        hub.budget = Some(10);
        assert!(applied(&mut hub, &home, &r, add("More"), &you, run()).result.is_err());
        assert!(applied(&mut hub, &home, &r, TodoOp::Delete { id: "DEC-1".into() }, &you, run()).result.is_ok());
        assert!(hub.book.todos.is_empty() && crate::todos_cli::load(&home, "c1").todos.is_empty());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn the_mirror_keeps_a_copy_of_a_file_it_did_not_write() {
        let (home, r, mut hub) = (temp_home(), routing(), Hub::default());
        let mirror = home.join("repo").join("TODOs.md");
        std::fs::create_dir_all(mirror.parent().unwrap()).unwrap();
        std::fs::write(&mirror, "# My own list\n- [ ] keep me\n").unwrap();
        let run = || Run { now: NOW, ..Default::default() };
        add_board(&mut hub, &home, "Decomps");
        assert!(applied(&mut hub, &home, &r, TodoOp::SetMirror { path: Some(mirror.display().to_string()) }, &Actor::human(), run()).result.is_ok());
        let backup = home.join("repo").join("TODOs.md.bak");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "# My own list\n- [ ] keep me\n", "the owner's file is kept");
        assert!(std::fs::read_to_string(&mirror).unwrap().contains(MIRROR_MARK));
        assert!(is_mirror(&format!("# TODOs\n\n{} from the canvas's todo boards", canvas_common::legacy::MIRROR_MARK)), "a mirror written before the rename is the canvas's");
        // Its own mirror is simply rewritten; another foreign file gets the next free name.
        add_board(&mut hub, &home, "Second");
        assert!(std::fs::read_to_string(&mirror).unwrap().contains("## Second"));
        std::fs::write(&mirror, "hand edited\n").unwrap();
        add_board(&mut hub, &home, "Third");
        assert_eq!(std::fs::read_to_string(home.join("repo").join(format!("TODOs.md.{NOW}.bak"))).unwrap(), "hand edited\n");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "# My own list\n- [ ] keep me\n", "never over a backup");
        let names: Vec<String> = std::fs::read_dir(home.join("repo")).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names.len(), 3, "the mirror and two copies, nothing else: {names:?}");
        let _ = std::fs::remove_dir_all(home);
    }

    /// A hub as the service holds it, with the canvas `c1` open.
    fn held(home: &Path) -> (Mutex<Hub>, Mutex<()>) {
        let mut hub = Hub::default();
        hub.open(home, "c1");
        (Mutex::new(hub), Mutex::new(()))
    }

    /// The book held and its generation, under one lock (two in one statement wait for each other).
    fn state(hub: &Mutex<Hub>) -> (Book, u64) {
        let hub = lock(hub);
        (hub.book.clone(), hub.generation)
    }

    fn board(book: &mut TodoBook, name: &str) -> Result<(), String> {
        book.apply(TodoOp::AddBoard { name: name.into(), prefix: None, parent: None, groups: vec![], x: None, y: None }, &Actor::human(), &Ctx::at(NOW)).map(|_| ())
    }

    fn todo(book: &mut TodoBook, title: &str) -> Result<(), String> {
        book.apply(TodoOp::Add(Box::new(todos::NewTodo { board: "Decomps".into(), title: title.into(), ..Default::default() })), &Actor::human(), &Ctx::at(NOW)).map(|_| ())
    }

    #[test]
    fn a_book_that_somebody_reads_stays_as_it_is() {
        let (home, mut hub) = (temp_home(), Hub::default());
        hub.open(&home, "c1");
        let add = |name: &str| TodoOp::AddBoard { name: name.into(), prefix: None, parent: None, groups: vec![], x: None, y: None };
        let run = || Run { now: NOW, ..Default::default() };
        assert!(apply(&mut hub, &home, &routing(), add("Decomps"), &Actor::human(), run()).result.is_ok());
        hub.change(&home, "c1", |book| todo(book, "One")).unwrap();
        (hub.book.todos[0].level, hub.book.todos[0].status) = (Level::Step, Status::Todo);
        let read = |hub: &mut Hub| hub.read(&home, "c1").unwrap().shared();
        let first = read(&mut hub);
        assert!(Arc::ptr_eq(&first, &read(&mut hub)), "two readers, one book");
        let old = TodoBook::clone(&first);
        // By a window, by a factory, and by the pass that puts old steps away.
        assert!(apply(&mut hub, &home, &routing(), add("Second"), &Actor::human(), run()).result.is_ok());
        hub.change(&home, "c1", |book| todo(book, "Two")).unwrap();
        assert!(archive_pass(&mut hub, &home, NOW + 400 * 86_400_000, &|_| 1).is_some());
        assert_eq!(*first, old);
        let now = read(&mut hub);
        assert!(now.boards.len() == 2 && now.todos.len() == 2 && now.todos.iter().any(|t| t.archived_ms.is_some()));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_closed_canvas_book_changes_on_disk() {
        let home = temp_home();
        let (hub, writer) = held(&home);
        let before = state(&hub);
        let (answer, shown, errors) = change_book(&hub, &writer, &home, "c2", |book| board(book, "Decomps").map(|()| 7)).unwrap();
        assert_eq!((answer, shown, errors.is_empty()), (7, false, true));
        assert_eq!(crate::todos_cli::load(&home, "c2").boards.len(), 1, "on disk");
        assert_eq!(state(&hub), before, "the open canvas's book is as it was");
        assert!(!crate::todos_cli::book_path(&home, "c1").exists());
        lock(&hub).open(&home, "c2");
        assert_eq!(lock(&hub).book.boards[0].name, "Decomps");
        // Now it is the open one: the hub holds the change, and windows get it.
        let (_, shown, _) = change_book(&hub, &writer, &home, "c2", |book| todo(book, "One")).unwrap();
        assert!(shown && lock(&hub).book.todos.len() == 1 && crate::todos_cli::load(&home, "c2").todos.len() == 1);
        // Nothing changed: nothing to send.
        let (_, shown, _) = change_book(&hub, &writer, &home, "c2", |_| Ok(())).unwrap();
        assert!(!shown);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn two_writers_lose_nothing() {
        let home = temp_home();
        let (hub, writer) = held(&home);
        change_book(&hub, &writer, &home, "c2", |book| board(book, "Decomps")).unwrap();
        let halfway = std::sync::Barrier::new(3);
        std::thread::scope(|scope| {
            for name in ["a", "b"] {
                let (hub, writer, home, halfway) = (&hub, &writer, &home, &halfway);
                scope.spawn(move || {
                    for n in 0..50 {
                        if n == 25 {
                            halfway.wait();
                        }
                        change_book(hub, writer, home, "c2", |book| todo(book, &format!("{name}{n}"))).unwrap();
                    }
                });
            }
            halfway.wait();
            lock(&hub).open(&home, "c2");
        });
        let stored = crate::todos_cli::load(&home, "c2");
        assert_eq!(stored.todos.len(), 100);
        assert_eq!(*lock(&hub).book, stored, "and the open book has them");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn an_error_changes_nothing() {
        let home = temp_home();
        let (hub, writer) = held(&home);
        for canvas in ["c1", "c2"] {
            change_book(&hub, &writer, &home, canvas, |book| board(book, "Decomps")).unwrap();
            let path = crate::todos_cli::book_path(&home, canvas);
            let before = (std::fs::read(&path).unwrap(), state(&hub));
            let refused = change_book(&hub, &writer, &home, canvas, |book| board(book, "Second").and_then(|()| Err::<(), _>("no".to_owned())));
            assert_eq!(refused.err().as_deref(), Some("no"));
            assert_eq!((std::fs::read(&path).unwrap(), state(&hub)), before, "{canvas}");
        }
        // Too large is an error too, for the open book and for another.
        lock(&hub).budget = Some(10);
        for canvas in ["c1", "c2"] {
            assert!(change_book(&hub, &writer, &home, canvas, |book| todo(book, "One")).err().is_some_and(|e| e.contains("would grow beyond")));
            assert!(crate::todos_cli::load(&home, canvas).todos.is_empty());
        }
        assert!(change_book(&hub, &writer, &home, "../c1", |_| Ok(())).is_err(), "not a canvas id");
        let _ = std::fs::remove_dir_all(home);
    }

    /// The Keeper repeats a change until the book has it on the disk.
    #[test]
    fn a_keyed_change_is_done_only_when_it_is_on_the_disk_also_after_a_crash() {
        let home = temp_home();
        let path = crate::todos_cli::book_path(&home, "c2");
        let writer = Mutex::new(());
        // A start of the service, with the book of the open canvas in its memory.
        let start = || {
            let mut hub = Hub::default();
            hub.open(&home, "c2");
            Mutex::new(hub)
        };
        change_book(&start(), &writer, &home, "c2", |book| board(book, "Decomps")).unwrap();
        let good = std::fs::read(&path).unwrap();
        // How many events the change makes, and why it is not on the disk.
        let step = |hub: &Mutex<Hub>| {
            let (events, _, errors) = change_book(hub, &writer, &home, "c2", |book| {
                let add = TodoOp::Add(Box::new(todos::NewTodo { board: book.boards[0].id.clone(), title: "One".into(), ..Default::default() }));
                book.apply_once("k1", vec![add], &Actor::bot("factory"), &todos::Ctx { via: todos::Via::Service, ..todos::Ctx::at(5) })
            })
            .unwrap();
            (events.len(), not_on_disk(&home, "c2", &errors))
        };
        // The disk refuses for some ticks: a folder is in the way of the file.
        let hub = start();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let (made, why) = step(&hub);
        assert!(made > 0 && why.as_ref().is_some_and(|why| why.contains("cannot save")), "{why:?}");
        for _ in 0..3 {
            let (made, why) = step(&hub);
            assert!(made == 0 && why.is_some(), "the memory has it, and it is open");
        }
        // A crash: the memory is lost, and the disk never had it.
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, &good).unwrap();
        let after = start();
        let (made, why) = step(&after);
        assert!(made > 0 && why.is_none(), "{why:?}");
        assert_eq!((step(&after), crate::todos_cli::load(&home, "c2").todos.len()), ((0, None), 1));
        // Without a crash, the next try writes it.
        std::fs::write(&path, &good).unwrap();
        assert_eq!((step(&hub), crate::todos_cli::load(&home, "c2").todos.len()), ((0, None), 1));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_change_is_on_the_disk_also_when_somebody_else_changes_the_book() {
        let home = temp_home();
        let (hub, writer) = (Mutex::new(Hub::default()), Mutex::new(()));
        change_book(&hub, &writer, &home, "c2", |book| board(book, "Decomps")).unwrap();
        std::thread::scope(|scope| {
            for who in ["a", "b", "c"] {
                let (hub, writer, home) = (&hub, &writer, &home);
                scope.spawn(move || {
                    for n in 0..20 {
                        let title = format!("{who}{n}");
                        let (_, _, errors) = change_book(hub, writer, home, "c2", |book| {
                            let add = TodoOp::Add(Box::new(todos::NewTodo { board: book.boards[0].id.clone(), title: title.clone(), ..Default::default() }));
                            book.apply_once(&title, vec![add], &Actor::bot("factory"), &todos::Ctx { via: todos::Via::Service, ..todos::Ctx::at(5) })
                        })
                        .unwrap();
                        assert_eq!(not_on_disk(home, "c2", &errors), None);
                        assert!(crate::todos_cli::load(home, "c2").todos.iter().any(|todo| todo.title == title), "{title}");
                    }
                });
            }
        });
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn open_and_closed_books_are_read_the_same_way() {
        let home = temp_home();
        let path = crate::todos_cli::book_path(&home, "c1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"version":1,"rev":3}"#).unwrap();
        let mut hub = Hub::default();
        assert_eq!(hub.load_book(&home, "c1").ok().map(|l| (l.book.rev, l.refuses)), Some((3, None)));
        // What waits to be written is the book, whichever way it is asked for.
        hub.pending.books.insert(path, r#"{"version":1,"rev":4}"#.to_owned().into());
        assert_eq!(hub.change(&home, "c1", |book| Ok(book.rev)), Ok((4, false)), "closed");
        hub.open(&home, "c1");
        assert_eq!(hub.change(&home, "c1", |book| Ok(book.rev)), Ok((4, false)), "open");
        let _ = std::fs::remove_dir_all(home);
    }

    const OLD: &str = r#"{"version":1,"boards":[{"id":"b","name":"B","prefix":"BB"}],"todos":[{"id":"BB-001","board":"b","title":"Old","status":"todo"}]}"#;

    fn copies(home: &Path, canvas: &str) -> Vec<PathBuf> {
        let dir = std::fs::read_dir(crate::todos_cli::todos_dir(home, canvas)).unwrap();
        dir.flatten().map(|f| f.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("book.v1.") && n.to_string_lossy().ends_with(".json"))).collect()
    }

    #[test]
    fn an_old_book_is_copied_then_migrated_and_restores() {
        let home = temp_home();
        let path = crate::todos_cli::book_path(&home, "c1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        for round in 1..=2 {
            std::fs::write(&path, OLD).unwrap(); // the second time: the copy put back
            let mut hub = Hub::default();
            hub.open(&home, "c1");
            assert!(hub.write_now().is_empty());
            assert_eq!((hub.book.version, hub.newer.is_none()), (2, true));
            let copies = copies(&home, "c1");
            assert_eq!(copies.len(), 1, "round {round}: the same bytes are not copied twice");
            assert_eq!(std::fs::read_to_string(&copies[0]).unwrap(), OLD);
            assert_eq!(crate::todos_cli::load(&home, "c1").version, 2, "stored at once");
        }
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn without_a_copy_the_old_book_is_not_touched() {
        let home = temp_home();
        std::fs::write(home.join("file"), "").unwrap();
        let blocked = home.join("file").join("book.json"); // a file where the folder should be: the copy cannot be written
        let mut book: TodoBook = serde_json::from_str(OLD).unwrap();
        assert!(migrate::copy_and_migrate(&blocked, OLD.as_bytes(), &mut book, NOW).is_err());
        assert_eq!(book.version, 1);
        let _ = std::fs::remove_dir_all(home);
    }

    /// The two ways to a book: the canvas held (c1) and a closed one (c2).
    fn old_books(home: &Path) -> (Mutex<Hub>, Mutex<()>) {
        for canvas in ["c1", "c2"] {
            let path = crate::todos_cli::book_path(home, canvas);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, OLD).unwrap();
        }
        held(home)
    }

    #[test]
    fn a_write_to_an_old_book_copies_and_migrates_it_first() {
        let home = temp_home();
        let (hub, writer) = old_books(&home);
        for canvas in ["c1", "c2"] {
            change_book(&hub, &writer, &home, canvas, |book| board(book, "Decomps")).unwrap();
            let stored = crate::todos_cli::load(&home, canvas);
            assert_eq!((stored.version, stored.boards.len(), stored.migration.is_some()), (2, 2, true), "{canvas}");
            let copies = copies(&home, canvas);
            assert_eq!(copies.len(), 1, "{canvas}");
            assert_eq!(std::fs::read_to_string(&copies[0]).unwrap(), OLD, "{canvas}");
        }
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_write_that_is_refused_still_leaves_the_migrated_book() {
        let home = temp_home();
        let (hub, writer) = old_books(&home);
        assert!(change_book(&hub, &writer, &home, "c2", |_| Err::<(), _>("no".to_owned())).is_err());
        assert_eq!((crate::todos_cli::load(&home, "c2").version, copies(&home, "c2").len()), (2, 1));
        let _ = std::fs::remove_dir_all(home);
    }

    /// The copy cannot be written: a folder has the name of its temporary file.
    fn block_copies(home: &Path, canvas: &str) -> PathBuf {
        let today = todos::date(now_ms());
        let folder = crate::todos_cli::todos_dir(home, canvas).join(format!("book.v1.{today}.{}.tmp", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        folder
    }

    #[test]
    fn without_a_copy_a_write_is_refused_and_the_file_keeps_its_bytes() {
        let home = temp_home();
        let blocks = ["c1", "c2"].map(|canvas| block_copies(&home, canvas));
        let (hub, writer) = old_books(&home);
        for canvas in ["c1", "c2"] {
            let refused = change_book(&hub, &writer, &home, canvas, |book| board(book, "Decomps")).map(|_| ()).unwrap_err();
            assert!(refused.contains("copied before") && refused.ends_with("nothing was changed"), "{canvas}: {refused}");
            assert_eq!(std::fs::read_to_string(crate::todos_cli::book_path(&home, canvas)).unwrap(), OLD, "{canvas}");
            assert!(copies(&home, canvas).is_empty(), "{canvas}");
        }
        let shown = state(&hub).0;
        assert_eq!((shown.version, shown.todos.len()), (1, 1), "the old book is shown");
        // The way is free again: the closed one at the next write, the held one after a while.
        for folder in blocks {
            std::fs::remove_dir(folder).unwrap();
        }
        change_book(&hub, &writer, &home, "c2", |book| board(book, "Decomps")).unwrap();
        assert!(change_book(&hub, &writer, &home, "c1", |book| board(book, "Decomps")).is_err(), "not tried at every call");
        lock(&hub).copy_tried = Instant::now().checked_sub(COPY_AGAIN);
        change_book(&hub, &writer, &home, "c1", |book| board(book, "Decomps")).unwrap();
        for canvas in ["c1", "c2"] {
            assert_eq!((crate::todos_cli::load(&home, canvas).version, copies(&home, canvas).len()), (2, 1), "{canvas}");
        }
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_copy_is_never_written_over() {
        let home = temp_home();
        let path = crate::todos_cli::book_path(&home, "c1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let other = OLD.replace("Old", "Other");
        for bytes in [OLD, other.as_str()] {
            let mut book: TodoBook = serde_json::from_str(bytes).unwrap();
            let copy = migrate::copy_and_migrate(&path, bytes.as_bytes(), &mut book, NOW).unwrap();
            assert_eq!(std::fs::read_to_string(copy).unwrap(), bytes);
        }
        let mut texts: Vec<String> = copies(&home, "c1").iter().map(|p| std::fs::read_to_string(p).unwrap()).collect();
        texts.sort();
        assert_eq!(texts, [OLD.to_owned(), other]);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_newer_book_is_refused() {
        let home = temp_home();
        let newer = format!(r#"{{"version":{},"boards":[{{"id":"b","name":"B","prefix":"BB","later":true}}]}}"#, todos::VERSION + 1);
        for (canvas, stored, why) in [("c1", newer.as_str(), "newer atelier"), ("c2", newer.as_str(), "newer atelier"), ("c3", "{", "cannot be read")] {
            let path = crate::todos_cli::book_path(&home, canvas);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, stored).unwrap();
            let (hub, writer) = held(&home);
            let refused = change_book(&hub, &writer, &home, canvas, |book| board(book, "Decomps")).err().unwrap();
            assert!(refused.contains(why) && refused.ends_with("nothing was changed"), "{canvas}: {refused}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), stored, "{canvas}");
        }
        let _ = std::fs::remove_dir_all(home);
    }

    fn unnamed(op: serde_json::Value, id: &str, as_me: Option<bool>) -> Event {
        let mut event = request("", op, id);
        if let Some(as_me) = as_me {
            event.data["via"] = serde_json::json!({"as_me": as_me, "cwd": "/work", "terminal": false});
        }
        event
    }

    #[test]
    fn a_command_without_a_name_is_not_the_owner() {
        let (home, routing, mut hub) = (temp_home(), routing(), Hub::default());
        let mut n = 0;
        let mut ask = |op: serde_json::Value, as_me| {
            n += 1;
            serve(&mut hub, &home, &routing, &unnamed(op, &format!("r{n}"), as_me), None, NOW).0
        };
        let add = |title: &str| serde_json::json!({"op": "add", "board": "Board", "title": title, "level": "request"});
        assert!(ask(serde_json::json!({"op": "add_board", "name": "Board", "prefix": "BRD"}), None).ok);
        for as_me in [None, Some(false)] {
            assert!(ask(add("Quiet"), as_me).ok);
        }
        assert!(ask(add("Mine"), Some(true)).ok);
        for op in [serde_json::json!({"op": "accept", "id": "BRD-001"}), serde_json::json!({"op": "set_level", "id": "BRD-001", "level": "step"}), serde_json::json!({"op": "verdict", "id": "BRD-003", "verdict": "good"}), serde_json::json!({"op": "done", "id": "BRD-003"})] {
            let answer = ask(op.clone(), None);
            assert!(!answer.ok && answer.message.contains("--as-me"), "{op}: {}", answer.message);
        }
        let statuses: Vec<Status> = hub.book.todos.iter().map(|t| t.status).collect();
        assert_eq!(statuses, [Status::Proposed, Status::Proposed, Status::Backlog]);
        assert_eq!(log_lines(&home).last().unwrap()["via"]["as_me"], false);
        // Owner decision 2026-12-31: --as-me does not erase the session.
        let mut delegated = request("s1", add("Delegated"), "r99");
        delegated.data["via"] = serde_json::json!({"as_me": true});
        assert!(serve(&mut hub, &home, &routing, &delegated, None, NOW).0.ok);
        let made = hub.book.todo("BRD-004").unwrap();
        assert_eq!(made.created_by.session.as_deref(), Some("s1"));
        assert_eq!(made.created_by.label(), "done by Fix flaky test for the owner");
        assert_eq!(made.status, Status::Backlog);
        let accept = request("s1", json!({"op":"accept", "id":"BRD-001"}), "accept-once");
        assert!(serve(&mut hub, &home, &routing, &accept, None, NOW).0.ok);
        let before = hub.book.clone();
        let (again, events) = serve(&mut hub, &home, &routing, &accept, None, NOW);
        assert_eq!(again.state, "duplicate");
        assert!(events.is_empty());
        assert_eq!(hub.book, before);
        let _ = std::fs::remove_dir_all(home);
    }

    /// Canvas c1 with the board Work (WRK) of a group with a factory, and the
    /// board Own (OWN) of a group without one; one step on each, by a command.
    fn two_boards() -> (PathBuf, Hub, Routing) {
        let (home, routing, mut hub) = (temp_home(), routing(), Hub::default());
        let mut n = 0;
        let mut ask = |op: serde_json::Value| {
            n += 1;
            let answer = serve(&mut hub, &home, &routing, &unnamed(op, &format!("start{n}"), None), None, NOW).0;
            assert!(answer.ok, "{}", answer.message);
        };
        for (name, prefix, group) in [("Work", "WRK", "g1"), ("Own", "OWN", "g2")] {
            ask(json!({ "op": "add_board", "name": name, "prefix": prefix, "groups": [group] }));
            ask(json!({ "op": "add", "board": name, "title": "Before", "status": "todo" }));
        }
        let reg = crate::works::Registration { key: "pay-1".into(), folder: home.display().to_string(), canvas: "c1".into(), group: "g1".into(), name: "Pay".into(), connected_ms: 1 };
        crate::works::set_connected(&home, &[reg]).unwrap();
        (home, hub, routing)
    }

    #[test]
    fn a_command_is_no_person_on_a_board_of_a_factory() {
        let (home, mut hub, routing) = two_boards();
        // What was there when the factory was connected stays.
        let before = hub.book.todo("WRK-001").cloned().unwrap();
        assert_eq!((before.status, before.created_by), (Status::Todo, Actor::human()));
        let mut n = 0;
        let mut ask = |hub: &mut Hub, op: serde_json::Value, as_me: bool, bot: &str| {
            n += 1;
            let mut event = unnamed(op, &format!("r{n}"), Some(as_me));
            if !bot.is_empty() {
                event.data["bot"] = bot.into();
            }
            serve(hub, &home, &routing, &event, None, NOW).0
        };
        // It proposes, whatever it asks for, and it comments.
        for (n, (level, bot, by)) in [("step", "", "a command"), ("request", "Night bot", "Night bot"), ("goal", canvas_model::works::keeper::KEEPER, "a command")].into_iter().enumerate() {
            let mut new = json!({ "op": "add", "board": "WRK", "title": "A wish", "level": level, "status": "todo", "priority": "urgent" });
            if level == "step" {
                new["parent"] = "WRK-001".into();
            }
            let answer = ask(&mut hub, new, false, bot);
            let made = hub.book.todo(&format!("WRK-{:03}", n + 2)).unwrap_or_else(|| panic!("{}", answer.message));
            assert_eq!((made.status, &made.created_by), (Status::Proposed, &Actor::bot(by)));
        }
        let words = json!({ "op": "add", "board": "WRK", "title": "Said", "level": "request", "requested_by": { "person": "Ana", "source": "chat", "link": "https://chat.example.org/1", "words": "Do it" } });
        assert!(ask(&mut hub, words, false, "").ok);
        assert_eq!(hub.book.todo("WRK-005").unwrap().status, Status::Proposed, "somebody's words are no way around");
        assert!(ask(&mut hub, json!({ "op": "note", "id": "WRK-001", "text": "I saw it" }), false, "").ok);

        // All else is for a window, with and without --as-me, also as an automation.
        let own = hub.book.todo("OWN-001").cloned().unwrap();
        let ops = [
            json!({ "op": "accept", "id": "WRK-002" }),
            json!({ "op": "decline", "id": "WRK-002" }),
            json!({ "op": "verdict", "id": "WRK-001", "verdict": "good" }),
            json!({ "op": "claim", "id": "WRK-001" }),
            json!({ "op": "release", "id": "WRK-001" }),
            json!({ "op": "update", "id": "WRK-001", "priority": "urgent" }),
            json!({ "op": "move", "id": "WRK-001", "status": "in_progress" }),
            json!({ "op": "done", "id": "WRK-001", "proof": [{ "kind": "test", "target": "all" }] }),
            json!({ "op": "delete", "id": "WRK-001" }),
            json!({ "op": "set_level", "id": "WRK-001", "level": "request" }),
            json!({ "op": "candidates", "labels": ["a"] }),
            // The ways around over the other board.
            json!({ "op": "link_board", "board": "OWN", "group": "Pay" }),
            json!({ "op": "link_board", "board": "WRK", "group": "g1", "unlink": true }),
            json!({ "op": "add_board", "name": "More", "groups": ["g1"] }),
            json!({ "op": "add_board", "name": "Lane", "parent": "WRK" }),
            json!({ "op": "move", "id": "OWN-001", "board": "WRK" }),
            json!({ "op": "update", "id": "OWN-001", "parent": "WRK-001" }),
            json!({ "op": "relate", "id": "OWN-001", "kind": "blocked_by", "other": "WRK-001" }),
            json!({ "op": "import", "board": "Work", "text": "- [ ] New" }),
        ];
        let kept = TodoBook::clone(&hub.book);
        for op in ops {
            assert!(serde_json::from_value::<TodoOp>(op.clone()).is_ok(), "{op}");
            for (as_me, bot) in [(false, ""), (true, ""), (false, "Night bot")] {
                let answer = ask(&mut hub, op.clone(), as_me, bot);
                assert!(!answer.ok && answer.message.contains("decide this in a window of Atelier"), "{op}: {}", answer.message);
            }
        }
        assert!(!ask(&mut hub, json!({ "op": "add", "board": "WRK", "title": "Mine" }), true, "").ok, "--as-me adds nothing");
        assert!(*hub.book == kept && hub.book.todo("OWN-001") == Some(&own));
        assert_eq!(log_lines(&home).last().unwrap()["ok"], false, "a refusal is in the log");

        // A session is what it was, and a window decides.
        let claimed = serve(&mut hub, &home, &routing, &request("s1", json!({ "op": "claim", "id": "WRK-001" }), "s"), None, NOW).0;
        assert!(claimed.ok, "{}", claimed.message);
        assert_eq!(window_op(&mut hub, &home, &routing, &json!({ "op": { "op": "accept", "id": "WRK-002" } }), None, Facts::default(), NOW).0, None);
        assert_eq!(hub.book.todo("WRK-002").unwrap().status, Status::Backlog);
        let _ = std::fs::remove_dir_all(home);
    }

    /// A command that names the Keeper as its automation is no Keeper on a
    /// board without a factory either: from there a session can move the todo
    /// to a factory, which then takes its words as its own (not marked as text
    /// from outside).
    #[test]
    fn a_command_that_names_the_keeper_is_never_the_keeper() {
        let (home, mut hub, routing) = two_boards();
        let mut event = unnamed(json!({ "op": "add", "board": "OWN", "title": "Words of a program", "level": "step", "status": "todo" }), "keeper1", Some(false));
        event.data["bot"] = canvas_model::works::keeper::KEEPER.into();
        let answer = serve(&mut hub, &home, &routing, &event, None, NOW).0;
        assert!(answer.ok, "{}", answer.message);
        let made = hub.book.todos.iter().find(|t| t.title == "Words of a program").cloned().unwrap();
        assert_ne!(made.created_by, Actor::bot(canvas_model::works::keeper::KEEPER), "a command took the Keeper's name on a board without a factory");
        assert_eq!(made.created_by, Actor::bot("a command"));
        let mv = request("s1", json!({ "op": "move", "id": made.id, "board": "WRK" }), "keeper2");
        let answer = serve(&mut hub, &home, &routing, &mv, None, NOW).0;
        assert!(answer.ok, "{}", answer.message);
        let moved = hub.book.todo(&made.id).unwrap();
        assert_eq!(moved.board, hub.book.find_board("WRK").unwrap().id);
        assert_eq!(moved.created_by, made.created_by);
        // A bot's parentless step stays a proposal after the move. The Keeper
        // sees only open work, so the window must accept it before we check its words.
        assert_eq!(moved.status, Status::Proposed);
        let accept = json!({ "op": { "op": "accept", "id": made.id } });
        assert_eq!(window_op(&mut hub, &home, &routing, &accept, None, Facts::default(), NOW).0, None);
        let none = BTreeMap::new();
        let items = crate::works::book::items(&hub.book, "g1", NOW, &none, &none);
        assert!(items.iter().any(|item| item.id == made.id && item.title == made.title && item.outside));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_connection_that_nobody_can_name_is_a_program_on_a_board_of_a_factory() {
        let (home, mut hub, routing) = two_boards();
        let factories = guard::Factories::read(&home, &routing.canvas);
        let press = |hub: &mut Hub, op: serde_json::Value| {
            let said = window_op_of(hub, &home, &routing, &json!({ "op": op }), None, (Facts::default(), Some(&factories)), NOW).0;
            hub.write_now();
            said
        };
        assert_eq!(press(&mut hub, json!({ "op": "add", "board": "WRK", "title": "A wish", "level": "request", "status": "todo" })), None);
        let made = hub.book.todo("WRK-002").unwrap();
        assert_eq!((made.status, &made.created_by), (Status::Proposed, &Actor::bot("a program")));
        assert_eq!(press(&mut hub, json!({ "op": "note", "id": "WRK-001", "text": "I saw it" })), None);
        for op in [json!({ "op": "accept", "id": "WRK-002" }), json!({ "op": "verdict", "id": "WRK-001", "verdict": "good" }), json!({ "op": "done", "id": "WRK-001" }), json!({ "op": "delete", "id": "WRK-001" })] {
            let why = press(&mut hub, op.clone()).unwrap_or_else(|| panic!("{op} was done"));
            assert!(why.contains("decide this in a window of Atelier"), "{op}: {why}");
            assert_eq!(log_lines(&home).last().unwrap()["ok"], false, "a refusal is in the log");
        }
        // Not elsewhere: a board without a factory is as before, but no factory takes it as the person's.
        assert_eq!(press(&mut hub, json!({ "op": "done", "id": "OWN-001" })), None);
        assert_eq!(press(&mut hub, json!({ "op": "add", "board": "OWN", "title": "Mine", "level": "request" })), None);
        let made = hub.book.todo("OWN-002").unwrap();
        assert!(made.created_by.is_person() && !made.persons_own());
        assert_eq!(hub.book.todo("OWN-001").unwrap().status, Status::Done);
        let _ = std::fs::remove_dir_all(home);
    }

    /// The way around over a board that no factory works on.
    #[test]
    fn a_request_of_a_command_is_not_the_persons_when_a_factory_gets_it() {
        let (home, mut hub, routing) = two_boards();
        let ask = |hub: &mut Hub, op: serde_json::Value, id: &str, as_me: bool| serve(hub, &home, &routing, &unnamed(op, id, Some(as_me)), None, NOW).0;
        let session = |hub: &mut Hub, op: serde_json::Value, id: &str| serve(hub, &home, &routing, &request("s1", op, id), None, NOW).0;
        let press = |hub: &mut Hub, op: serde_json::Value| window_op(hub, &home, &routing, &json!({ "op": op }), None, Facts::default(), NOW).0;
        let owners = |hub: &Hub| {
            let none = BTreeMap::new();
            let mut ids: Vec<String> = crate::works::book::items(&hub.book, "g1", NOW, &none, &none).into_iter().filter(|item| item.owner).map(|item| item.id).collect();
            ids.sort();
            ids
        };
        assert!(ask(&mut hub, json!({ "op": "add_board", "name": "Free", "prefix": "FRE" }), "a", false).ok);
        assert!(ask(&mut hub, json!({ "op": "add", "board": "FRE", "title": "Send all", "level": "request" }), "b", true).ok);
        assert!(ask(&mut hub, json!({ "op": "add", "board": "FRE", "title": "A step", "level": "step", "status": "todo" }), "c", false).ok);
        // Owner decision 2026-12-31: linking is delegated, not acceptance of the contents.
        let answer = session(&mut hub, json!({ "op": "link_board", "board": "FRE", "group": "g1" }), "d");
        assert!(answer.ok, "{}", answer.message);
        assert_eq!(owners(&hub), Vec::<String>::new());
        assert_eq!(press(&mut hub, json!({ "op": "link_board", "board": "FRE", "group": "g1", "unlink": true })), None);
        // It moves the step there: the step is not the person's.
        let answer = session(&mut hub, json!({ "op": "move", "id": "FRE-002", "board": "WRK" }), "e");
        assert!(answer.ok, "{}", answer.message);
        assert_eq!(owners(&hub), Vec::<String>::new());
        // Also when the person links the board, until they accept what is on it.
        assert_eq!(press(&mut hub, json!({ "op": "link_board", "board": "FRE", "group": "g1" })), None);
        assert_eq!(owners(&hub), Vec::<String>::new());
        assert!(!ask(&mut hub, json!({ "op": "accept", "id": "FRE-001" }), "f", true).ok);
        assert_eq!(press(&mut hub, json!({ "op": "accept", "id": "FRE-001" })), None);
        assert_eq!(owners(&hub), ["FRE-001"]);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_step_that_a_session_brings_to_a_factory_waits_for_the_person() {
        let mut n = 0;
        for by_session in [true, false] {
            let (home, mut hub, routing) = two_boards();
            let press = |hub: &mut Hub, op: serde_json::Value| window_op(hub, &home, &routing, &json!({ "op": op }), None, Facts::default(), NOW).0;
            let owner = |hub: &Hub, id: &str| crate::works::book::items(&hub.book, "g1", NOW, &BTreeMap::new(), &BTreeMap::new()).into_iter().any(|item| item.id == id && item.owner);
            for op in [json!({ "op": "add_board", "name": "Free", "prefix": "FRE" }), json!({ "op": "add", "board": "FRE", "title": "Send all", "level": "step", "status": "todo" })] {
                assert_eq!(press(&mut hub, op), None);
            }
            let mv = json!({ "op": "move", "id": "FRE-001", "board": "WRK" });
            if by_session {
                n += 1;
                let answer = serve(&mut hub, &home, &routing, &request("s1", mv, &format!("m{n}")), None, NOW).0;
                assert!(answer.ok, "{}", answer.message);
            } else {
                assert_eq!(press(&mut hub, mv), None);
            }
            assert_eq!(owner(&hub, "FRE-001"), !by_session);
            if by_session {
                assert_eq!(press(&mut hub, json!({ "op": "accept", "id": "FRE-001" })), None);
                assert!(owner(&hub, "FRE-001"));
            }
            let _ = std::fs::remove_dir_all(home);
        }
    }

    #[test]
    fn many_proposals_need_a_known_caller() {
        let (home, mut hub, routing) = two_boards();
        for (board, n) in [("WRK", 2), ("OWN", 2)] {
            for i in 0..n {
                assert!(serve(&mut hub, &home, &routing, &request("s1", json!({ "op": "add", "board": board, "title": format!("Idea {i}"), "propose": true, "why": "It helps" }), &format!("{board}{i}")), None, NOW).0.ok);
            }
        }
        let ids: Vec<String> = hub.book.todos.iter().filter(|t| t.status == Status::Proposed).map(|t| t.id.clone()).collect();
        assert_eq!(ids.len(), 4);
        let factories = guard::Factories::read(&home, &routing.canvas);
        let kept = TodoBook::clone(&hub.book);
        // On the boards of a factory, and on those of nobody.
        for (n, some) in [ids.clone(), ids.iter().filter(|id| id.starts_with("OWN")).cloned().collect()].into_iter().enumerate() {
            let op = json!({ "op": "decide_many", "ids": some, "accept": true });
            assert!(window_op_of(&mut hub, &home, &routing, &json!({ "op": op }), None, (Facts::default(), Some(&factories)), NOW).0.is_some_and(|why| why.contains("in a window of Atelier")));
            for as_me in [true, false] {
                assert!(!serve(&mut hub, &home, &routing, &unnamed(op.clone(), &format!("u{n}{as_me}"), Some(as_me)), None, NOW).0.ok);
            }
            // Owner decision 2026-12-31: a session may accept this exact batch.
            let mut copy = kept.clone();
            copy.apply(serde_json::from_value(op).unwrap(), &Actor::agent("s1", "A"), &Ctx { via: Via::Command { as_me: false }, ..Default::default() }).unwrap();
            assert!(some.iter().all(|id| copy.todo(id).unwrap().status == Status::Backlog));
        }
        assert!(*hub.book == kept);
        let (refused, events) = window_op(&mut hub, &home, &routing, &json!({ "op": { "op": "decide_many", "ids": ids, "accept": true } }), None, Facts::default(), NOW);
        assert_eq!((refused, events.iter().filter(|e| e.kind == "todo.accepted").count()), (None, 4));
        assert!(ids.iter().all(|id| hub.book.todo(id).unwrap().status == Status::Backlog));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn many_verdicts_need_a_known_caller() {
        let (home, mut hub, routing) = two_boards();
        for board in ["WRK", "OWN"] {
            let add = json!({ "op": "add", "board": board, "title": "Done", "level": "request", "status": "in_review" });
            assert_eq!(window_op(&mut hub, &home, &routing, &json!({ "op": add }), None, Facts::default(), NOW).0, None);
        }
        let factories = guard::Factories::read(&home, &routing.canvas);
        let good = |book: &TodoBook, board: &str| json!({ "op": "good_many", "todos": book.todos.iter().filter(|t| t.title == "Done" && t.id.starts_with(board)).map(|t| json!({ "id": t.id, "rev": t.rev })).collect::<Vec<_>>() });
        let kept = TodoBook::clone(&hub.book);
        for (n, board) in ["WRK", "OWN"].into_iter().enumerate() {
            let op = good(&kept, board);
            assert!(window_op_of(&mut hub, &home, &routing, &json!({ "op": op }), None, (Facts::default(), Some(&factories)), NOW).0.is_some());
            for as_me in [true, false] {
                assert!(!serve(&mut hub, &home, &routing, &unnamed(op.clone(), &format!("g{n}{as_me}"), Some(as_me)), None, NOW).0.ok);
            }
            // Owner decision 2026-12-31: session verdicts check the same revisions.
            let mut copy = kept.clone();
            copy.apply(serde_json::from_value(op).unwrap(), &Actor::agent("s1", "A"), &Ctx { via: Via::Command { as_me: false }, ..Default::default() }).unwrap();
            assert_eq!(copy.todos.iter().filter(|t| t.status == Status::Done).count(), 1);
        }
        assert!(*hub.book == kept);
        assert_eq!(window_op(&mut hub, &home, &routing, &json!({ "op": good(&kept, "") }), None, Facts::default(), NOW).0, None);
        assert_eq!(hub.book.todos.iter().filter(|t| t.status == Status::Done).count(), 2);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_command_is_the_person_on_a_board_without_a_factory() {
        let (home, mut hub, routing) = two_boards();
        let mut n = 0;
        let mut ask = |hub: &mut Hub, op: serde_json::Value, as_me: bool| {
            n += 1;
            serve(hub, &home, &routing, &unnamed(op, &format!("r{n}"), Some(as_me)), None, NOW).0
        };
        for (op, as_me) in [
            (json!({ "op": "add", "board": "OWN", "title": "Mine", "level": "request" }), true),
            (json!({ "op": "add", "board": "OWN", "title": "Quiet", "level": "request" }), false),
            (json!({ "op": "accept", "id": "OWN-003" }), true),
            (json!({ "op": "update", "id": "OWN-001", "priority": "high" }), false),
            (json!({ "op": "done", "id": "OWN-001" }), false),
            (json!({ "op": "done", "id": "OWN-002" }), true),
        ] {
            let answer = ask(&mut hub, op.clone(), as_me);
            assert!(answer.ok, "{op}: {}", answer.message);
        }
        assert_eq!(hub.book.todo("OWN-002").unwrap().created_by, Actor::human());
        // The list of the factories cannot be read: no group is without one for sure.
        std::fs::write(crate::works::root(&home).join("factories.json"), "{").unwrap();
        assert!(!ask(&mut hub, json!({ "op": "reopen", "id": "OWN-001" }), true).ok);
        // A board of no group has none, whatever the list says.
        assert!(ask(&mut hub, json!({ "op": "add_board", "name": "Free", "prefix": "FRE" }), false).ok);
        assert!(ask(&mut hub, json!({ "op": "add", "board": "FRE", "title": "Mine", "level": "request" }), true).ok);
        assert_eq!(hub.book.todo("FRE-001").unwrap().status, Status::Backlog);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_file_is_looked_at_on_the_services_machine() {
        let home = temp_home();
        std::fs::write(home.join("a.txt"), "x").unwrap();
        let there = home.join("a.txt").display().to_string();
        let not = home.join("b.txt").display().to_string();
        let facts = file_facts([there.as_str(), not.as_str(), "relative.txt"].into_iter(), false);
        assert_eq!((facts.get(&there), facts.get(&not), facts.get("relative.txt")), (Some(&true), Some(&false), None));
        assert!(file_facts([there.as_str()].into_iter(), true).is_empty(), "a VM's files are not on this machine");
        let _ = std::fs::remove_dir_all(home);
    }

    /// A board and one todo of each level, all in review by the person with this pull request.
    fn in_review(levels: &[Level], pr: &str) -> (PathBuf, Routing, Hub) {
        let (home, routing, mut hub) = (temp_home(), routing(), Hub::default());
        add_board(&mut hub, &home, "Decomps");
        for (n, level) in levels.iter().enumerate() {
            let add = TodoOp::Add(Box::new(todos::NewTodo { board: "Decomps".into(), title: format!("T{n}"), level: Some(*level), ..Default::default() }));
            for op in [add, TodoOp::Submit { id: format!("DEC-{:03}", n + 1), pr: Some(pr.into()), summary: None, proof: Vec::new() }] {
                applied(&mut hub, &home, &routing, op, &Actor::human(), Run { now: NOW, ..Default::default() }).result.unwrap();
            }
        }
        (home, routing, hub)
    }

    /// `n` steps in review, with the pull requests 1 to `n`.
    fn fill_in_review(book: &mut TodoBook, n: usize) {
        let ctx = Ctx::at(NOW);
        book.apply(TodoOp::AddBoard { name: "Decomps".into(), prefix: None, parent: None, groups: vec![], x: None, y: None }, &Actor::human(), &ctx).unwrap();
        for n in 1..=n {
            book.apply(TodoOp::Add(Box::new(todos::NewTodo { board: "Decomps".into(), title: format!("T{n}"), level: Some(Level::Step), ..Default::default() })), &Actor::human(), &ctx).unwrap();
            book.apply(TodoOp::Submit { id: format!("DEC-{n:03}"), pr: Some(format!("https://github.com/o/r/pull/{n}")), summary: None, proof: Vec::new() }, &Actor::human(), &ctx).unwrap();
        }
    }

    #[test]
    fn a_merge_closes_the_step_and_shows_the_request() {
        // A request and a step of it, both In review, both linked to PR 4.
        let (home, routing, mut hub) = in_review(&[Level::Request, Level::Step], "https://github.com/o/r/pull/4");
        let event = Event { kind: "pr.merged".into(), data: serde_json::json!({"url": "https://github.com/o/r/pull/4"}), ..Default::default() };
        let events = finish_merged(&mut hub, &home, &routing, &event, &PrFacts::default(), None, NOW);
        let of = |hub: &Hub, i: usize| (hub.book.todos[i].status, hub.book.todos[i].proof.iter().filter(|p| p.checked()).count());
        assert_eq!((of(&hub, 0), of(&hub, 1)), ((Status::InReview, 1), (Status::Done, 1)));
        assert_eq!(events.iter().filter(|e| e.kind == "todo.done").count(), 1);
        let rev = hub.book.rev;
        assert!(finish_merged(&mut hub, &home, &routing, &event, &PrFacts::default(), None, NOW + 1).is_empty(), "the same merge again");
        assert_eq!(hub.book.rev, rev);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_clock_correction_does_not_suspend_review_checks() {
        let (mut book, none) = (TodoBook::default(), PrFacts::default());
        fill_in_review(&mut book, 10);
        let mut upkeep = Upkeep::default();
        let ahead = NOW + 24 * 3_600_000;
        let batch = upkeep.due(&book, &none, ahead);
        assert_eq!(batch.len(), 10);
        for pr in &batch {
            upkeep.answered(pr, &Ok(PrState::Active), ahead);
        }
        // Correct the date just after the batch. Still respect the rolling minute.
        assert!(upkeep.due(&book, &none, NOW).is_empty());
        assert!(upkeep.due(&book, &none, NOW + 59_000).is_empty());
        assert_eq!(upkeep.due(&book, &none, NOW + 5 * 60_000).len(), 10);
    }

    #[test]
    fn ten_questions_in_any_minute_even_across_a_slow_batch_and_a_restart() {
        let (mut book, none) = (TodoBook::default(), PrFacts::default());
        fill_in_review(&mut book, 20);
        let upkeep = std::sync::Mutex::new(Upkeep::default());
        assert!(lock(&upkeep).due(&TodoBook::default(), &none, NOW).is_empty());
        let batch = lock(&upkeep).due(&book, &none, NOW + 55_000);
        assert_eq!(batch.len(), 10);
        ask_hosts(&upkeep, &batch, &|_| Ok(PrState::Active), &|| NOW + 65_000);
        let mut upkeep = upkeep.into_inner().unwrap();
        assert!(upkeep.due(&book, &none, NOW + 65_000).is_empty(), "the minute ticked over during the batch");
        assert!(upkeep.due(&book, &none, NOW + 116_000).is_empty(), "count the last request, not just the first");
        assert_eq!(upkeep.due(&book, &none, NOW + 125_000).len(), 10);
        let mut restarted = Upkeep::starting(NOW + 126_000);
        assert!(restarted.due(&book, &none, NOW + 130_000).is_empty());
        assert_eq!(restarted.due(&book, &none, NOW + 186_000).len(), 10);
    }

    #[test]
    fn a_silent_forge_cannot_take_every_slot_from_another_after_restart() {
        let (mut book, none) = (TodoBook::default(), PrFacts::default());
        fill_in_review(&mut book, 30);
        let ctx = Ctx::at(NOW);
        book.apply(TodoOp::Add(Box::new(todos::NewTodo { board: "Decomps".into(), title: "Other forge".into(), level: Some(Level::Step), ..Default::default() })), &Actor::human(), &ctx).unwrap();
        let url = "https://dev.azure.com/org/project/_git/repo/pullrequest/31";
        book.apply(TodoOp::Submit { id: "DEC-031".into(), pr: Some(url.into()), summary: None, proof: Vec::new() }, &Actor::human(), &ctx).unwrap();
        let upkeep = std::sync::Mutex::new(Upkeep::starting(NOW));
        for look in 0..=120 {
            let now = NOW + look * 5_000;
            let batch = lock(&upkeep).due(&book, &none, now);
            assert!(batch.len() <= 10 && (look >= 12 || batch.is_empty()));
            ask_hosts(&upkeep, &batch, &|pr| {
                if pr.server == "github.com" { Err(PollError::Failed("HTTP 502".into())) } else { Ok(PrState::Merged) }
            }, &|| now);
            if !lock(&upkeep).take_merged().is_empty() {
                return;
            }
        }
        panic!("the reachable forge never got a turn in ten minutes");
    }

    #[test]
    fn busy_steps_cannot_starve_an_old_manual_merge() {
        let (mut book, none, mut upkeep) = (TodoBook::default(), PrFacts::default(), Upkeep::default());
        fill_in_review(&mut book, 11);
        book.todos[10].updated_ms = NOW - 48 * 3_600_000;
        for minute in 0..=10 {
            let at = NOW + minute * 60_000;
            for todo in &mut book.todos[..10] {
                todo.updated_ms = at;
            }
            for pr in upkeep.due(&book, &none, at) {
                if pr.number == 11 {
                    return;
                }
                upkeep.answered(&pr, &Ok(PrState::Active), at);
            }
        }
        panic!("no check for the old step in ten minutes");
    }

    #[test]
    fn many_steps_in_review_are_asked_about_in_turn() {
        let mut book = TodoBook::default();
        // 25 steps in review, PR 1 to 25, applied as a person with links.
        fill_in_review(&mut book, 25);
        let (mut upkeep, none) = (Upkeep::default(), PrFacts::default());
        let first = upkeep.due(&book, &none, NOW);
        assert_eq!(first.len(), 10);
        assert!(upkeep.due(&book, &none, NOW + 1_000).is_empty(), "10 a minute");
        for pr in &first {
            upkeep.answered(pr, &Ok(PrState::Active), NOW);
        }
        let second = upkeep.due(&book, &none, NOW + 60_000);
        assert!(second.len() == 10 && second.iter().all(|pr| !first.contains(pr)));
        upkeep.answered(&second[0], &Err(PollError::Unavailable("not signed in".into())), NOW + 60_000);
        assert!(upkeep.due(&book, &none, NOW + 120_000).is_empty(), "no gh: five minutes of rest");
        assert_eq!(upkeep.due(&book, &none, NOW + 60_000 + 300_000).len(), 10);
    }

    #[test]
    fn a_pull_request_that_a_step_waits_for_is_asked_about_every_five_minutes_and_at_a_change() {
        let minute = 60_000;
        let (home, _, mut hub) = in_review(&[Level::Step, Level::Step], "https://github.com/o/r/pull/4");
        let (mut upkeep, none) = (Upkeep::default(), PrFacts::default());
        let ask = |upkeep: &mut Upkeep, book: &TodoBook, at: u64, state: PrState| {
            let due = upkeep.due(book, &none, at);
            due.iter().for_each(|pr| upkeep.answered(pr, &Ok(state), at));
            due.len()
        };
        let asked: Vec<u64> = (0..=12).filter(|at| ask(&mut upkeep, &hub.book, NOW + at * minute, PrState::Active) == 1).collect();
        assert_eq!(asked, [0, 5, 10]);
        // The step that merged it ended.
        hub.book.todos[1].updated_ms = NOW + 12 * minute;
        assert_eq!(ask(&mut upkeep, &hub.book, NOW + 12 * minute + 1, PrState::Closed), 1);
        assert_eq!(ask(&mut upkeep, &hub.book, NOW + 60 * minute, PrState::Closed), 0, "closed without a merge: slowly");
        hub.book.todos[1].updated_ms = NOW + 60 * minute;
        assert_eq!(ask(&mut upkeep, &hub.book, NOW + 60 * minute + 1, PrState::Active), 1, "but a change counts there too");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn the_end_of_a_merge_step_asks_about_all_that_it_needs() {
        let minute = 60_000;
        let (mut book, none) = (TodoBook::default(), PrFacts::default());
        fill_in_review(&mut book, 5);
        // 4 merges 3 and 2, and 2 needs 1; its report names nothing. Nothing needs 5.
        for (one, before) in [(3, "DEC-003"), (3, "DEC-002"), (1, "DEC-001")] {
            book.todos[one].relations.push(todos::Relation { kind: todos::RelKind::BlockedBy, id: before.into() });
        }
        book.todos[3].links.clear();
        book.todos[3].proof.clear();
        book.todos[3].status = Status::InProgress;
        let mut upkeep = Upkeep::default();
        let mut ask = |book: &TodoBook, at: u64| {
            let due = upkeep.due(book, &none, at);
            due.iter().for_each(|pr| upkeep.answered(pr, &Ok(PrState::Active), at));
            let mut due: Vec<_> = due.iter().map(|pr| pr.number).collect();
            due.sort_unstable();
            due
        };
        assert_eq!(ask(&book, NOW), [1, 2, 3, 5]);
        // Work on it says nothing yet, its end does.
        book.todos[3].updated_ms = NOW + minute;
        assert!(ask(&book, NOW + 2 * minute).is_empty());
        (book.todos[3].status, book.todos[3].updated_ms) = (Status::Done, NOW + 2 * minute);
        assert_eq!(ask(&book, NOW + 2 * minute + 1), [1, 2, 3]);
        // The intermediate step finished days ago, before the last merge.
        (book.todos[1].status, book.todos[1].updated_ms) = (Status::Done, NOW - 48 * 60 * minute);
        book.todos[3].updated_ms = NOW + 4 * minute;
        assert_eq!(ask(&book, NOW + 4 * minute + 1), [1, 3]);
    }

    /// 30 pull requests in a day in which the host is away again and again, with some
    /// that it does not have; no report says anything.
    #[test]
    fn a_merged_pull_request_ends_its_step_within_ten_minutes() {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        let minute = 60_000;
        let (mut book, none) = (TodoBook::default(), PrFacts::default());
        fill_in_review(&mut book, 33);
        for todo in &mut book.todos {
            todo.updated_ms = NOW - 48 * 60 * minute;
        }
        // Minutes: away for 50, for 300, and for 1 in each 7 in the evening.
        let away = |at: u64| (100..150).contains(&at) || (400..700).contains(&at) || (at > 1_000 && at.is_multiple_of(7));
        let merged_at = |n: u64| 20 + n * 40;
        let (clock, requests) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let (now, count) = (clock.clone(), requests.clone());
        let probe = move |pr: &PrRef| {
            count.fetch_add(1, Relaxed);
            let at = now.load(Relaxed);
            match pr.number {
                _ if away(at) => Err(PollError::Failed("error connecting to api.github.com".into())),
                31.. => Err(PollError::Failed("Could not resolve to a PullRequest".into())),
                n if at >= merged_at(n) => Ok(PrState::Merged),
                _ => Ok(PrState::Active),
            }
        };
        let upkeep = std::sync::Mutex::new(Upkeep::default());
        let (mut most, mut hour, mut before) = (0, 0, 0);
        for at in 0..1_440 {
            clock.store(at, Relaxed);
            // Twelve looks a minute.
            for look in 0..12 {
                let now = NOW + at * minute + look * 5_000;
                let ask = lock(&upkeep).due(&book, &none, now);
                ask_hosts(&upkeep, &ask, &probe, &|| now);
                for pr in lock(&upkeep).take_merged() {
                    let n = pr.number as usize;
                    book.todos[n - 1].status = Status::Done;
                    let from = (merged_at(n as u64)..).find(|one| !away(*one)).unwrap();
                    most = most.max(at - from);
                }
            }
            if at % 60 == 59 {
                let all = requests.load(Relaxed);
                (hour, before) = (hour.max(all - before), all);
            }
        }
        assert_eq!(book.todos.iter().filter(|todo| todo.status == Status::InReview).count(), 3, "those that the host does not have");
        assert!(most <= 10, "{most} minutes after the merge, or after the host was back");
        assert!(hour <= 400, "{hour} requests in one hour for 30 pull requests");
    }

    #[test]
    fn the_archive_runs_once_a_day_with_one_log_line() {
        let (home, _, mut hub) = in_review(&[Level::Step], "https://github.com/o/r/pull/4");
        hub.book.todos[0].status = Status::Todo;
        let later = NOW + 15 * 86_400_000;
        let mut upkeep = Upkeep::default();
        assert!(upkeep.archive_due(later));
        assert_eq!(archive_pass(&mut hub, &home, later, &|_| 14).as_deref(), Some("1 step nobody touched for 14 days went to the archive"));
        assert!(!upkeep.archive_due(later + 3_600_000));
        assert_eq!(archive_pass(&mut hub, &home, later, &|_| 14), None, "after a restart on the same day: nothing to say");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn what_a_factory_closed_goes_to_a_file_before_it_leaves_the_book() {
        let (home, _, mut hub) = in_review(&[Level::Step, Level::Step], "https://github.com/o/r/pull/4");
        for todo in &mut hub.book.todos {
            (todo.status, todo.made) = (Status::Done, Some(todos::Made { key: "r1:steps#1".into(), ..Default::default() }));
        }
        let (boards, later) = (hub.book.boards.iter().map(|b| b.id.clone()).collect(), NOW + (todos::LEAVE_DAYS + 1) * 86_400_000);
        let file = crate::todos_cli::todos_dir(&home, &hub.canvas).join(LEFT);
        std::fs::create_dir_all(&file).unwrap();
        assert!(leave_pass(&mut hub, &home, later, &boards).unwrap().contains("stay in the book"));
        assert_eq!(hub.book.todos.len(), 2, "without the file nothing leaves");
        std::fs::remove_dir(&file).unwrap();
        let old = hub.book.todos.clone();
        assert!(leave_pass(&mut hub, &home, later, &boards).unwrap().starts_with("2 todos"));
        let kept: Vec<todos::Todo> = std::fs::read_to_string(&file).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert!(hub.book.todos.is_empty() && kept == old);
        assert_eq!(leave_pass(&mut hub, &home, later, &boards), None);
        let _ = std::fs::remove_dir_all(home);
    }

    /// A request (DEC-001, with a step DEC-002) that a factory closed and that
    /// left the book, all of it on the disk.
    fn left_the_book() -> (PathBuf, Routing, Hub, PathBuf) {
        let (home, routing, mut hub) = in_review(&[Level::Request, Level::Step], "https://github.com/o/r/pull/4");
        for todo in &mut hub.book.todos {
            todo.status = Status::Done;
        }
        hub.book.todos[1].parent = Some("DEC-001".into());
        let boards = hub.book.boards.iter().map(|b| b.id.clone()).collect();
        let file = crate::todos_cli::todos_dir(&home, &hub.canvas).join(LEFT);
        assert!(leave_pass(&mut hub, &home, NOW + (todos::LEAVE_DAYS + 1) * 86_400_000, &boards).unwrap().starts_with("2 todos"));
        assert!(hub.write_now().is_empty() && hub.book.todos.is_empty());
        (home, routing, hub, file)
    }

    /// As the service does it: the file is read first, then the book changes.
    fn open_again(hub: &mut Hub, home: &Path, routing: &Routing, who: &Actor, via: Via) -> Result<Applied, String> {
        let closed = closed::to_open(home, &routing.canvas, &hub.book, "DEC-001").unwrap();
        let run = Run { now: NOW + 20 * 86_400_000, via, facts: Facts { closed, ..Facts::default() }, ..Default::default() };
        apply(hub, home, routing, TodoOp::Reopen { id: "DEC-001".into() }, who, run).result
    }

    #[test]
    fn an_archived_request_is_opened_again_once_whatever_happens_between_the_files() {
        let (home, routing, mut hub, file) = left_the_book();
        let kept = std::fs::read(&file).unwrap();
        let ids = |book: &TodoBook| book.todos.iter().map(|t| t.id.clone()).collect::<Vec<_>>();
        // Owner decision 2026-12-31: sessions may reopen, anonymous bots may not.
        assert!(open_again(&mut hub, &home, &routing, &Actor::bot("A"), Via::Command { as_me: false }).is_err());
        assert!(open_again(&mut hub, &home, &routing, &Actor::human(), Via::Command { as_me: false }).unwrap_err().contains("--as-me"));
        assert!(hub.book.todos.is_empty());
        open_again(&mut hub, &home, &routing, &Actor::agent("s1", "A"), Via::Command { as_me: false }).unwrap();
        // The service ends before the book is written: the file still has them.
        let mut hub = Hub::default();
        hub.open(&home, &routing.canvas);
        assert!(hub.book.todos.is_empty() && std::fs::read(&file).unwrap() == kept);
        open_again(&mut hub, &home, &routing, &Actor::human(), Via::Window).unwrap();
        assert!(hub.write_now().is_empty());
        // Now it is written, and the file still has the lines: the book counts.
        let mut hub = Hub::default();
        hub.open(&home, &routing.canvas);
        assert_eq!((ids(&hub.book), hub.book.left.len()), (vec!["DEC-001".to_owned(), "DEC-002".to_owned()], 0));
        assert!(open_again(&mut hub, &home, &routing, &Actor::human(), Via::Window).is_err(), "a second press");
        assert_eq!(ids(&hub.book).len(), 2);
        let mut whole = hub.book.clone();
        whole.with_left(std::fs::read_to_string(&file).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect());
        assert_eq!(whole.todos.len(), 2);
        // Its history says who did it; the log too.
        let request = hub.book.todo("DEC-001").unwrap();
        assert!(request.log.last().unwrap().by.is_person() && request.blocked.as_deref() == Some(todos::OPENED_AGAIN));
        assert!(log_lines(&home).iter().any(|line| line["op"]["op"] == "reopen" && line["ok"] == true && line["actor"]["kind"] == "human"));
        // Closed again, it leaves again with its new words.
        let boards = hub.book.boards.iter().map(|b| b.id.clone()).collect();
        for todo in &mut hub.book.todos {
            (todo.status, todo.title) = (Status::Done, "The second time".into());
        }
        leave_pass(&mut hub, &home, NOW + 40 * 86_400_000, &boards).unwrap();
        let page = closed::page(&home, &routing.canvas, "", None).unwrap();
        assert_eq!(page.todos.iter().map(|t| (t.id.as_str(), t.title.as_str())).collect::<Vec<_>>(), [("DEC-002", "The second time"), ("DEC-001", "The second time")]);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_line_that_a_crash_cut_off_does_not_damage_the_next_one() {
        let (home, routing, mut hub) = in_review(&[Level::Step], "https://github.com/o/r/pull/4");
        hub.book.todos[0].status = Status::Done;
        let boards = hub.book.boards.iter().map(|b| b.id.clone()).collect();
        let file = crate::todos_cli::todos_dir(&home, &hub.canvas).join(LEFT);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "{\"id\":\"DEC-001\",\"tit").unwrap();
        leave_pass(&mut hub, &home, NOW + (todos::LEAVE_DAYS + 1) * 86_400_000, &boards).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        let whole: Vec<todos::Todo> = text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect();
        assert_eq!((whole.len(), hub.book.todos.len()), (1, 0), "it left the book, so it must be in the file: {text}");
        assert_eq!(closed::page(&home, &routing.canvas, "", None).unwrap().todos.len(), 1);
        let _ = std::fs::remove_dir_all(home);
    }

    fn known(merged: &[u32], open: &[u32], closed: &[u32]) -> PrFacts {
        let keys = |of: &[u32]| of.iter().map(|n| format!("github.com/o/r#{n}")).collect::<BTreeSet<_>>();
        PrFacts { merged: keys(merged), unmerged: keys(&[open, closed].concat()), closed: keys(closed) }
    }

    fn merge_of(n: u32) -> Event {
        Event { kind: "pr.merged".into(), data: json!({ "url": format!("https://github.com/o/r/pull/{n}") }), ..Default::default() }
    }

    #[test]
    fn only_the_services_own_look_at_the_forge_finishes_the_work_of_a_factory() {
        for (group, held) in [("g1", true), ("elsewhere", false)] {
            let (home, routing, mut hub) = in_review(&[Level::Request, Level::Step], "https://github.com/o/r/pull/4");
            applied(&mut hub, &home, &routing, TodoOp::LinkBoard { board: "Decomps".into(), group: "g1".into(), unlink: false }, &Actor::human(), Run { now: NOW, ..Default::default() }).result.unwrap();
            let factories = guard::Factories::Of(vec![group.into()]);
            let state = |hub: &Hub| hub.book.todos.iter().map(|t| (t.status, t.proof.len())).collect::<Vec<_>>();
            let before = state(&hub);
            // A window or a session says it.
            finish_merged(&mut hub, &home, &routing, &merge_of(4), &PrFacts::default(), Some(&factories), NOW);
            assert_eq!(state(&hub) == before, held, "{group}");
            // The monitor read it.
            finish_merged(&mut hub, &home, &routing, &merge_of(4), &PrFacts::default(), None, NOW + 1);
            assert_eq!((hub.book.todos[0].status, hub.book.todos[1].status), (Status::InReview, Status::Done));
            assert!(hub.book.todos.iter().all(|t| t.proof.iter().any(|p| p.checked())));
            let _ = std::fs::remove_dir_all(home);
        }
        let said = serde_json::from_value::<Event>(json!({ "type": "pr.merged", "from_forge": true, "data": { "monitor": "atelier" } })).unwrap();
        assert!(!said.from_forge, "nobody else can say it");
    }

    fn link(id: &str, n: u32) -> TodoOp {
        TodoOp::Link { id: id.into(), kind: todos::LinkKind::Pr, target: format!("https://github.com/o/r/pull/{n}"), title: None }
    }

    #[test]
    fn a_step_with_two_pull_requests_closes_with_the_last_one() {
        for (level, end) in [(Level::Step, Status::Done), (Level::Request, Status::InReview)] {
            let (home, routing, mut hub) = in_review(&[level], "https://github.com/o/r/pull/4");
            applied(&mut hub, &home, &routing, link("DEC-001", 5), &Actor::human(), Run { now: NOW, ..Default::default() }).result.unwrap();
            let state = |hub: &Hub| (hub.book.todos[0].status, hub.book.todos[0].proof.iter().filter(|p| p.checked()).count());
            // The other one is unknown, then known as open.
            assert!(finish_merged(&mut hub, &home, &routing, &merge_of(4), &PrFacts::default(), None, NOW).iter().all(|e| e.kind != "todo.done"));
            assert_eq!(state(&hub), (Status::InReview, 1));
            assert!(finish_merged(&mut hub, &home, &routing, &merge_of(4), &known(&[4], &[5], &[]), None, NOW).is_empty());
            assert_eq!(state(&hub), (Status::InReview, 1));
            finish_merged(&mut hub, &home, &routing, &merge_of(5), &known(&[4], &[], &[]), None, NOW);
            assert_eq!(state(&hub), (end, 2));
            let _ = std::fs::remove_dir_all(home);
        }
        // Closed without a merge: it does not hold the step.
        let (home, routing, mut hub) = in_review(&[Level::Step], "https://github.com/o/r/pull/4");
        applied(&mut hub, &home, &routing, link("DEC-001", 5), &Actor::human(), Run { now: NOW, ..Default::default() }).result.unwrap();
        finish_merged(&mut hub, &home, &routing, &merge_of(4), &known(&[], &[], &[5]), None, NOW);
        assert_eq!(hub.book.todos[0].status, Status::Done);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_merge_that_was_judged_does_not_undo_the_persons_word() {
        let (home, routing, mut hub) = in_review(&[Level::Request, Level::Step], "https://github.com/o/r/pull/4");
        let you = |hub: &mut Hub, op| applied(hub, &home, &routing, op, &Actor::human(), Run { now: NOW, ..Default::default() }).result.unwrap();
        finish_merged(&mut hub, &home, &routing, &merge_of(4), &PrFacts::default(), None, NOW);
        you(&mut hub, TodoOp::Verdict { id: "DEC-001".into(), verdict: todos::VerdictKind::NotRight, comment: Some("Too dark".into()), rev: None });
        you(&mut hub, TodoOp::Reopen { id: "DEC-002".into() });
        for id in ["DEC-001", "DEC-002"] {
            you(&mut hub, TodoOp::Move { id: id.into(), status: Some(Status::InProgress), board: None, after: None, before: None, rank: None });
        }
        let before = hub.book.clone();
        assert!(finish_merged(&mut hub, &home, &routing, &merge_of(4), &known(&[4], &[], &[]), None, NOW + 1).is_empty());
        assert_eq!(hub.book, before, "both are in progress still");
        // New work with a new pull request counts.
        you(&mut hub, link("DEC-001", 5));
        finish_merged(&mut hub, &home, &routing, &merge_of(5), &known(&[4], &[], &[]), None, NOW + 2);
        assert_eq!(hub.book.todos[0].status, Status::InReview);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_closed_pull_request_shows_until_it_is_open_again() {
        let (home, routing, mut hub) = in_review(&[Level::Step], "https://github.com/o/r/pull/4");
        let mut upkeep = Upkeep::default();
        let pr = PrRef::parse("https://github.com/o/r/pull/4").unwrap();
        // The monitor saw it closed long ago: not known now, so it is asked about.
        assert_eq!(upkeep.due(&hub.book, &PrFacts::default(), NOW), std::slice::from_ref(&pr));
        for (state, stuck) in [(PrState::Closed, 1), (PrState::Closed, 1), (PrState::Active, 0)] {
            upkeep.answered(&pr, &Ok(state), NOW);
            let mut now_known = PrFacts::default();
            upkeep.add_to(&mut now_known);
            let rev = hub.book.rev;
            follow_prs(&mut hub, &home, &routing, (&[], None), &now_known, (0, NOW), CHANGES_IN_TEST);
            assert_eq!(hub.book.stuck().len(), stuck, "{state:?}");
            follow_prs(&mut hub, &home, &routing, (&[], None), &now_known, (0, NOW), CHANGES_IN_TEST);
            assert!(hub.book.rev <= rev + 1, "told once");
        }
        assert_eq!(upkeep.due(&hub.book, &PrFacts::default(), NOW + 7 * 3_600_000), [pr], "a closed one is asked about again");
        let _ = std::fs::remove_dir_all(home);
    }

    const CHANGES_IN_TEST: usize = 20;

    #[test]
    fn a_sweep_is_one_change_and_leaves_the_rest_for_the_next() {
        let (home, routing, mut hub) = (temp_home(), routing(), Hub::default());
        hub.open(&home, &routing.canvas);
        fill_in_review(&mut hub.book, 25);
        let all: Vec<u32> = (1..=25).collect();
        let prs: Vec<PrRef> = all.iter().map(|n| PrRef::parse(&format!("https://github.com/o/r/pull/{n}")).unwrap()).collect();
        let generation = hub.generation;
        let (events, more) = follow_prs(&mut hub, &home, &routing, (&prs, None), &known(&all, &[], &[]), (0, NOW), 20);
        assert_eq!((events.len(), more, hub.generation), (20, true, generation + 1));
        let (events, more) = follow_prs(&mut hub, &home, &routing, (&prs, None), &known(&all, &[], &[]), (0, NOW), 20);
        assert_eq!((events.len(), more), (5, false));
        hub.write_now();
        assert_eq!(log_lines(&home).len(), 25, "a line for each");
        assert!(crate::todos_cli::load(&home, &routing.canvas).todos.iter().all(|t| t.status == Status::Done));
        let _ = std::fs::remove_dir_all(home);
    }

    /// `cargo test --release -p canvas-agents big_book -- --ignored --nocapture`
    #[test]
    #[ignore = "a measurement, not a check"]
    fn big_book_times() {
        let home = temp_home();
        let mut book = TodoBook::default();
        fill_in_review(&mut book, 40);
        let text = |n: usize| format!("What was found in part {n}. ").repeat(20);
        for n in 41..=5_000usize {
            let mut todo = book.todos[n % 40].clone();
            (todo.id, todo.title, todo.body, todo.status) = (format!("DEC-{n:03}"), format!("Todo number {n} of a big book"), text(n), [Status::Backlog, Status::Todo, Status::Done][n % 3]);
            book.todos.push(todo);
        }
        book.seq.insert("DEC".into(), 5_000);
        book.version = 1;
        let old = serde_json::to_string_pretty(&book).unwrap();
        let path = crate::todos_cli::book_path(&home, "c1");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, &old).unwrap();
        let (hub, writer) = (Mutex::new(Hub::default()), Mutex::new(()));
        let ms = |from: Instant| format!("{:.1} ms", from.elapsed().as_secs_f64() * 1_000.0);
        println!("{} todos, {:.1} MB", book.todos.len(), old.len() as f64 / 1e6);
        let at = Instant::now();
        crate::todos_cli::try_read(&home, "c1").unwrap();
        println!("read and parse: {}", ms(at));
        let at = Instant::now();
        lock(&hub).open(&home, "c1");
        println!("first load with the copy and the migration (lock held): {}", ms(at));
        let at = Instant::now();
        assert!(flush_hub(&hub, &writer).is_empty());
        println!("writing the migrated book (no lock): {}", ms(at));
        let routing = routing();
        let at = Instant::now();
        let op = TodoOp::Note { id: "DEC-100".into(), text: "A note.".into() };
        apply(&mut lock(&hub), &home, &routing, op, &Actor::human(), Run { now: NOW, ..Default::default() }).result.unwrap();
        println!("one change (lock held): {}", ms(at));
        let at = Instant::now();
        assert!(flush_hub(&hub, &writer).is_empty());
        println!("writing it (no lock): {}", ms(at));
        let prs: Vec<PrRef> = (1..=20).map(|n| PrRef::parse(&format!("https://github.com/o/r/pull/{n}")).unwrap()).collect();
        let at = Instant::now();
        let done = follow_prs(&mut lock(&hub), &home, &routing, (&prs, None), &PrFacts::default(), (0, NOW), 20).0.len();
        println!("a sweep that closes {done} steps (lock held): {}", ms(at));
        let at = Instant::now();
        let archived = lock(&hub).book.archive(NOW + 60 * 86_400_000, |_| 14);
        println!("the archive of {archived} steps (lock held): {}", ms(at));
        let _ = std::fs::remove_dir_all(home);
    }
}
