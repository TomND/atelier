//! What the service does to the routed canvas's todo book by itself, a
//! little at a time and with no client connected: steps in review whose
//! pull request was merged are closed (also those nobody watches: their
//! host is asked, slowly, with your own `gh` / `az`), and once a day the
//! steps nobody touched go to the archive, and what a factory closed long
//! ago leaves the book. It starts no agent.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use canvas_model::prs::{PrRef, PrState};
use canvas_model::todos::{ARCHIVE_DAYS, Actor, TodoBook};
use serde_json::json;

use crate::todos_cli::LEFT;
use super::super::prs::{PollError, PrFacts};
use super::super::{Shared, lock, log};
use super::Hub;
use crate::bus::{Event, Routing};

const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;
/// Pull requests asked about in one minute.
const A_MINUTE: usize = 5;
/// Todos changed in one pass: an old book drains in small batches.
const CHANGES: usize = 20;
/// Between two looks at the book.
const PASS: u64 = 5_000;
/// A question without an answer is asked again after this long.
const LOST: u64 = 10 * MINUTE;

/// Asks a pull request's host for its state.
pub(in crate::service) type Probe = dyn Fn(&PrRef) -> Result<PrState, PollError> + Send + Sync;

/// One pull request that was asked about.
#[derive(Clone, Copy, Default)]
struct Asked {
    /// When it may be asked about again.
    next: u64,
    /// In a row.
    failures: u32,
    /// When it was asked about.
    at: u64,
    /// The newest change of a todo that names it, at that time.
    touched: u64,
}

/// What was asked and when to ask again.
#[derive(Default)]
pub(in crate::service) struct Upkeep {
    canvas: String,
    /// The next look at the book.
    next_pass: u64,
    /// By the key of the pull request.
    asked: BTreeMap<String, Asked>,
    /// The start of the minute being counted, and what was asked in it.
    minute: (u64, usize),
    /// Nothing is asked until then (no `gh`, not signed in).
    rest_until: u64,
    /// The last day (since 1970) the archive ran.
    archived_day: Option<u64>,
    /// A batch is being asked about right now.
    busy: bool,
    /// Answers "merged" whose todos were not all changed yet.
    merged: Vec<PrRef>,
    /// Pull request key → closed without a merge (else open), as last answered.
    seen: BTreeMap<String, bool>,
}

impl Upkeep {
    /// The pull requests to ask about now: of steps in review, not known by
    /// the PR monitor (`known`), at most 5 a minute. One that was closed is
    /// asked about like an open one: it can be opened again. A todo that names it
    /// and changed since the question is a reason to ask at once: a step that
    /// merged it has just ended.
    pub(super) fn due(&mut self, book: &TodoBook, known: &PrFacts, now: u64) -> Vec<PrRef> {
        if now < self.rest_until {
            return Vec::new();
        }
        if now.saturating_sub(self.minute.0) >= MINUTE {
            self.minute = (now, 0);
        }
        let mut out = Vec::new();
        let mut touched: BTreeMap<String, u64> = BTreeMap::new();
        if self.minute.1 < A_MINUTE && !book.awaited_prs().is_empty() {
            for todo in book.todos.iter().filter(|todo| todo.updated_ms.saturating_add(DAY) > now) {
                for (pr, _) in todo.pull_requests() {
                    let at = touched.entry(pr.key()).or_default();
                    *at = todo.updated_ms.max(*at);
                }
            }
        }
        for pr in book.awaited_prs().iter().filter_map(|l| PrRef::parse(l).ok()) {
            if self.minute.1 >= A_MINUTE {
                break;
            }
            let key = pr.key();
            let last = self.asked.get(&key).copied().unwrap_or_default();
            let touched = touched.get(&key).copied().unwrap_or_default().max(last.touched);
            let news = touched > last.touched && last.failures == 0 && now.saturating_sub(last.at) >= MINUTE;
            if known.merged.contains(&key) || known.unmerged.contains(&key) || (now < last.next && !news) {
                continue;
            }
            self.asked.insert(key, Asked { next: now + LOST, failures: last.failures, at: now, touched });
            self.minute.1 += 1;
            out.push(pr);
        }
        out
    }

    /// What the host said: not merged → asked again after 6 hours, and after 10
    /// minutes while a todo of it is that new (a host can be late); an error →
    /// after 1, 2, 4 … 24 hours; no way to ask → nothing for an hour.
    pub(super) fn answered(&mut self, pr: &PrRef, state: &Result<PrState, PollError>, now: u64) {
        let Asked { failures, touched, .. } = self.asked.get(&pr.key()).copied().unwrap_or_default();
        match state {
            Ok(PrState::Merged) => _ = self.seen.remove(&pr.key()),
            Ok(state) => _ = self.seen.insert(pr.key(), state.ended()),
            Err(_) => {}
        }
        let (next, failures) = match state {
            Ok(PrState::Merged) => {
                if !self.merged.contains(pr) {
                    self.merged.push(pr.clone());
                }
                (now + 6 * HOUR, 0)
            }
            Ok(_) => (now + if now.saturating_sub(touched) < LOST { LOST } else { 6 * HOUR }, 0),
            Err(PollError::Unavailable(_)) => {
                self.rest_until = now + HOUR;
                (now + HOUR, failures)
            }
            Err(PollError::Failed(_)) => (now + (HOUR << failures.min(5)).min(DAY), failures + 1),
        };
        self.asked.insert(pr.key(), Asked { next, failures, at: now, touched });
    }

    /// Adds the last answers to what the monitor knows (which is newer).
    pub(super) fn add_to(&self, known: &mut PrFacts) {
        for (key, closed) in &self.seen {
            if !known.merged.contains(key) && known.unmerged.insert(key.clone()) && *closed {
                known.closed.insert(key.clone());
            }
        }
    }

    /// The archive runs now (true once a day).
    pub(super) fn archive_due(&mut self, now: u64) -> bool {
        let day = Some(now / DAY);
        std::mem::replace(&mut self.archived_day, day) != day
    }

    /// Whether the book is looked at in this pass; another canvas starts anew.
    fn pass(&mut self, canvas: &str, now: u64) -> bool {
        if self.canvas != canvas {
            *self = Upkeep { canvas: canvas.to_owned(), busy: self.busy, rest_until: self.rest_until, minute: self.minute, ..Default::default() };
        }
        let due = now >= self.next_pass;
        if due {
            self.next_pass = now + PASS;
        }
        due
    }
}

/// Puts the quiet steps of the book held in the archive (`days`: board →
/// after how many days, 0: never) and answers the line for the log.
pub(super) fn archive_pass(hub: &mut Hub, home: &Path, now: u64, days: &dyn Fn(&str) -> u32) -> Option<String> {
    if hub.unreadable.is_some() || hub.newer.is_some() {
        return None;
    }
    let count = hub.book.archive(now, days);
    if count == 0 {
        return None;
    }
    hub.generation += 1;
    let spans: BTreeSet<u32> = hub.book.boards.iter().map(|b| days(&b.id)).filter(|d| *d > 0).collect();
    let span = match spans.first() {
        Some(days) if spans.len() == 1 => format!("for {days} days"),
        _ => "for the days of their board".to_owned(),
    };
    let text = format!("{count} step{} nobody touched {span} went to the archive", if count == 1 { "" } else { "s" });
    if let Err(error) = hub.save(home) {
        return Some(format!("{text} (not saved yet: {error})"));
    }
    let line = json!({ "ms": now, "actor": Actor::bot("archive"), "via": { "service": true }, "op": { "op": "archive" }, "ok": true, "message": text });
    let path = crate::todos_cli::todos_dir(home, &hub.canvas).join("log.jsonl");
    hub.pending.log.push((path, line.to_string()));
    Some(text)
}

/// Moves what a factory closed long ago from the book held to [`LEFT`]
/// (`boards`: those of the factories). The file first: a line can be there
/// twice after a crash, and nothing is lost.
pub(super) fn leave_pass(hub: &mut Hub, home: &Path, now: u64, boards: &BTreeSet<String>) -> Option<String> {
    if hub.unreadable.is_some() || hub.newer.is_some() || boards.is_empty() {
        return None;
    }
    let mut next = TodoBook::clone(&hub.book);
    let left = next.leave(now, boards);
    if left.is_empty() {
        return None;
    }
    let path = crate::todos_cli::todos_dir(home, &hub.canvas).join(LEFT);
    let lines: String = left.iter().filter_map(|todo| serde_json::to_string(todo).ok()).map(|line| line + "\n").collect();
    let kept = canvas_common::clock::room().and_then(|()| {
        let mut file = std::fs::File::options().create(true).read(true).append(true).open(&path)?;
        // A line that a crash cut off ends here, else the first new one is lost with it.
        if super::closed::is_cut(&mut file)? {
            std::io::Write::write_all(&mut file, b"\n")?;
        }
        std::io::Write::write_all(&mut file, lines.as_bytes())?;
        file.sync_all()
    });
    if let Err(e) = kept {
        return Some(format!("closed todos stay in the book: {} cannot be written: {e}", path.display()));
    }
    hub.book = next.into();
    hub.generation += 1;
    let text = format!("{} todo{} that a factory closed long ago went to {}", left.len(), if left.len() == 1 { "" } else { "s" }, path.display());
    Some(match hub.save(home) {
        Ok(()) => text,
        Err(error) => format!("{text} (not saved yet: {error})"),
    })
}

/// The boards of the groups with a factory on this canvas.
fn factory_boards(home: &Path, book: &TodoBook, canvas: &str) -> BTreeSet<String> {
    let factories = crate::works::connected(home).unwrap_or_default();
    factories.iter().filter(|one| one.canvas == canvas).flat_map(|one| book.group_board_ids(&one.group)).collect()
}

/// One pass of the bus loop: closes what is known as merged, asks about
/// the rest on a thread of its own, runs the daily archive. Returns events
/// to route.
pub(in crate::service) fn tick(shared: &Arc<Shared>, routing: &Routing, now: u64) -> Vec<Event> {
    if !crate::doc::valid_canvas_id(&routing.canvas) || !lock(&shared.todo_upkeep).pass(&routing.canvas, now) {
        return Vec::new();
    }
    let known = super::super::prs::facts(shared, routing, now);
    let home = &shared.instance.home;
    let (mut archived, mut left, mut ask) = (None, None, Vec::new());
    let events;
    {
        // Always in this order: the upkeep's lock, then the book's.
        let mut upkeep = lock(&shared.todo_upkeep);
        let mut hub = lock(&shared.todos);
        hub.open(home, &routing.canvas);
        if hub.unreadable.is_some() || hub.newer.is_some() {
            return Vec::new();
        }
        let mut merged = std::mem::take(&mut upkeep.merged);
        merged.extend(hub.book.awaited_prs().iter().filter_map(|l| PrRef::parse(l).ok()).filter(|pr| known.merged.contains(&pr.key())));
        let mut all = known.clone();
        upkeep.add_to(&mut all);
        let more;
        (events, more) = super::follow_prs(&mut hub, home, routing, (&merged, None), &all, (0, now), CHANGES);
        if more {
            upkeep.merged = merged;
        }
        if upkeep.archive_due(now) {
            archived = match crate::works::archive_days(home, &hub.book, &routing.canvas) {
                Ok(days) => archive_pass(&mut hub, home, now, &|board| days.get(board).copied().unwrap_or(ARCHIVE_DAYS)),
                // Which boards a factory has is not known.
                Err(why) => Some(format!("nothing went to the archive today: {why}")),
            };
            let boards = factory_boards(home, &hub.book, &routing.canvas);
            left = leave_pass(&mut hub, home, now, &boards);
        }
        if !upkeep.busy {
            ask = upkeep.due(&hub.book, &known, now);
            upkeep.busy = !ask.is_empty();
        }
    }
    for error in super::flush(shared) {
        log(&shared.instance, &format!("todos: {error}"));
    }
    super::log_merged(shared, &events);
    for line in [archived, left].into_iter().flatten() {
        log(&shared.instance, &format!("todos: {line}"));
    }
    if !ask.is_empty() {
        let worker = shared.clone();
        let spawned = std::thread::Builder::new().name("todo-merges".into()).spawn(move || {
            ask_hosts(&worker.todo_upkeep, &ask, &|pr| super::super::prs::poll(pr).map(|p| p.state), &crate::paths::now_ms);
        });
        if spawned.is_err() {
            lock(&shared.todo_upkeep).busy = false;
        }
    }
    events
}

/// Asks about each (no lock is held meanwhile) and keeps the answers for
/// the next pass; stops when there is no way to ask.
fn ask_hosts(upkeep: &std::sync::Mutex<Upkeep>, ask: &[PrRef], probe: &Probe, now: &dyn Fn() -> u64) {
    for pr in ask {
        let state = probe(pr);
        let stop = matches!(state, Err(PollError::Unavailable(_)));
        lock(upkeep).answered(pr, &state, now());
        if stop {
            break;
        }
    }
    lock(upkeep).busy = false;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_wait_for_the_next_pass_and_a_missing_cli_ends_the_batch() {
        let prs: Vec<PrRef> = (1..=3).map(|n| PrRef::parse(&format!("https://github.com/o/r/pull/{n}")).unwrap()).collect();
        let upkeep = std::sync::Mutex::new(Upkeep { busy: true, ..Default::default() });
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = count.clone();
        ask_hosts(&upkeep, &prs, &move |pr| {
            seen.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if pr.number == 1 { Ok(PrState::Merged) } else { Err(PollError::Unavailable("not signed in".into())) }
        }, &|| 1_000);
        let upkeep = upkeep.into_inner().unwrap();
        assert_eq!((count.load(std::sync::atomic::Ordering::Relaxed), upkeep.busy, upkeep.merged.len(), upkeep.rest_until), (2, false, 1, 1_000 + HOUR));
    }

    #[test]
    fn failures_back_off_up_to_a_day_and_another_canvas_starts_anew() {
        let pr = PrRef::parse("https://github.com/o/r/pull/1").unwrap();
        let mut upkeep = Upkeep::default();
        assert!(upkeep.pass("c1", 0) && !upkeep.pass("c1", 1) && upkeep.pass("c1", PASS));
        for hours in [1, 2, 4, 8, 16, 24, 24] {
            upkeep.answered(&pr, &Err(PollError::Failed("x".into())), 0);
            assert_eq!(upkeep.asked[&pr.key()].next, hours * HOUR);
        }
        assert!(upkeep.archive_due(0) && !upkeep.archive_due(1));
        assert!(upkeep.pass("c2", PASS + 1) && upkeep.asked.is_empty() && upkeep.archive_due(1), "each canvas has its own book");
    }
}
