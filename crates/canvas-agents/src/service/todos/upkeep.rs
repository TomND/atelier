//! What the service does to the routed canvas's todo book by itself, a
//! little at a time and with no client connected: steps in review whose
//! pull request was merged are closed (also those nobody watches: their
//! host is asked, a few a minute, with your own `gh` / `az`), and once a day the
//! steps nobody touched go to the archive, and what a factory closed long
//! ago leaves the book. It starts no agent.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

use canvas_model::prs::{PrRef, PrState};
use canvas_model::todos::{ARCHIVE_DAYS, Actor, Status, Todo, TodoBook};
use serde_json::json;

use crate::todos_cli::LEFT;
use super::super::prs::{PollError, PrFacts};
use super::super::{Shared, lock, log};
use super::Hub;
use crate::bus::{Event, Routing};

const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;
const DAY: u64 = 24 * HOUR;
/// Pull requests asked about in one minute, one request for each, for all factories and
/// boards together: at most 600 in an hour. 30 open ones are 360 in an hour, and up to 50
/// are each asked about every 5 minutes.
const A_MINUTE: usize = 10;
/// A step that waits for its pull request: the next question about it.
const WAIT: u64 = 5 * MINUTE;
/// Questions in a row without an answer that end a batch: the host is away.
const SILENT: u32 = 2;
/// Todos changed in one pass: an old book drains in small batches.
const CHANGES: usize = 20;
/// Between two looks at the book.
const PASS: u64 = 5_000;
/// A question without an answer is asked again after this long.
const LOST: u64 = 10 * MINUTE;

/// Asks a pull request's host for its state.
pub(in crate::service) type Probe = dyn Fn(&PrRef) -> Result<PrState, PollError> + Send + Sync;

/// One pull request that was asked about.
#[derive(Clone, Default)]
struct Asked {
    server: String,
    /// When it may be asked about again.
    next: u64,
    /// In a row, how often its host said that there is none.
    missing: u32,
    /// When it was asked about.
    at: u64,
    /// The newest change that says something about it ([`touched`]), at that time.
    touched: u64,
}

/// By the key of a pull request, the newest change in the last day of a todo that names
/// it, or the newest end of a step that needs such a todo, directly or through others: a
/// step can merge more than the one that it names.
fn touched(book: &TodoBook, now: u64) -> BTreeMap<String, u64> {
    let new = |todo: &Todo| todo.updated_ms.saturating_add(DAY) > now;
    // Even an old, finished step can connect a merge to a step still in review.
    let by_id: HashMap<&str, &Todo> = book.todos.iter().map(|todo| (todo.id.as_str(), todo)).collect();
    let mut at: HashMap<&str, u64> = by_id.values().filter(|todo| new(todo)).map(|todo| (todo.id.as_str(), todo.updated_ms)).collect();
    let mut ended: Vec<(&Todo, u64)> = by_id.values().filter(|todo| new(todo) && matches!(todo.status, Status::InReview | Status::Done)).map(|todo| (*todo, todo.updated_ms)).collect();
    while let Some((todo, end)) = ended.pop() {
        for before in todo.blocked_by().filter_map(|id| by_id.get(id).copied()) {
            let known = at.entry(before.id.as_str()).or_default();
            if *known < end {
                *known = end;
                ended.push((before, end));
            }
        }
    }
    let mut out = BTreeMap::new();
    for (id, at) in at {
        for (pr, _) in by_id[id].pull_requests() {
            let newest = out.entry(pr.key()).or_default();
            *newest = at.max(*newest);
        }
    }
    out
}

/// What was asked and when to ask again.
#[derive(Default)]
pub(in crate::service) struct Upkeep {
    canvas: String,
    /// The next look at the book.
    next_pass: u64,
    /// Last wall time used for polling, including replies during a slow batch.
    last_poll_ms: u64,
    /// By the key of the pull request.
    asked: BTreeMap<String, Asked>,
    /// One reservation per request in the last minute, shared by all books.
    minute: Vec<u64>,
    /// Nothing is asked of this server until then (no CLI, not signed in).
    rest_until: BTreeMap<String, u64>,
    /// The last day (since 1970) the archive ran.
    archived_day: Option<u64>,
    /// A batch is being asked about right now.
    busy: bool,
    /// Unanswered calls since each server last replied, across batches.
    silent: BTreeMap<String, u32>,
    /// Answers "merged" whose todos were not all changed yet.
    merged: Vec<PrRef>,
    /// Pull request key → closed without a merge (else open), as last answered.
    seen: BTreeMap<String, bool>,
}

impl Upkeep {
    /// The previous service may have spent the whole minute's allowance just now.
    pub(in crate::service) fn starting(now: u64) -> Self {
        Self { last_poll_ms: now, minute: vec![now; A_MINUTE], ..Default::default() }
    }

    /// Keep the remaining waits and the rolling minute when the clock goes back.
    /// Todo timestamps and archive dates belong to the book, not this schedule.
    fn poll_time(&mut self, now: u64) {
        let back = std::mem::replace(&mut self.last_poll_ms, now).saturating_sub(now);
        if back == 0 {
            return;
        }
        self.next_pass = self.next_pass.saturating_sub(back);
        for time in self.minute.iter_mut().chain(self.rest_until.values_mut()) {
            *time = time.saturating_sub(back);
        }
        for one in self.asked.values_mut() {
            one.at = one.at.saturating_sub(back);
            one.next = one.next.saturating_sub(back);
        }
    }

    /// The pull requests to ask about now: of steps in review, not known by the PR
    /// monitor (`known`), regular checks before early ones, oldest first, at
    /// most 10 a minute. A change ([`touched`]) is a reason to ask at once: a step that
    /// merged it has just ended.
    pub(super) fn due(&mut self, book: &TodoBook, known: &PrFacts, now: u64) -> Vec<PrRef> {
        self.poll_time(now);
        self.minute.retain(|at| now.saturating_sub(*at) < MINUTE);
        self.rest_until.retain(|_, until| now < *until);
        let awaited = if self.minute.len() < A_MINUTE { book.awaited_prs() } else { Vec::new() };
        let touched = if awaited.is_empty() { BTreeMap::new() } else { touched(book, now) };
        let mut found = Vec::new();
        let mut keys = BTreeSet::new();
        for pr in awaited.iter().filter_map(|l| PrRef::parse(l).ok()) {
            let key = pr.key();
            if self.rest_until.contains_key(&pr.server) || !keys.insert(key.clone()) {
                continue;
            }
            let last = self.asked.get(&key).cloned().unwrap_or_default();
            let touched = touched.get(&key).copied().unwrap_or_default().max(last.touched);
            let news = touched > last.touched && now.saturating_sub(last.at) >= MINUTE;
            if known.merged.contains(&key) || known.unmerged.contains(&key) || (now < last.next && !news) {
                continue;
            }
            // A constant stream of changes must not crowd out the regular checks.
            found.push((now < last.next, last.at, pr, Asked { next: now + LOST, at: now, touched, ..last }));
        }
        found.sort_by_key(|(early, at, ..)| (*early, *at));
        let room = A_MINUTE - self.minute.len();
        if found.len() > room {
            // A silent server can leave most of its slots unused. Take turns
            // across servers, keeping oldest first within each round.
            let mut turns = BTreeMap::new();
            for (early, rank, pr, _) in &mut found {
                let turn = turns.entry((*early, pr.server.as_str())).or_insert(0);
                *rank = *turn;
                *turn += 1;
            }
            found.sort_by_key(|(early, rank, ..)| (*early, *rank));
            found.truncate(room);
        }
        self.minute.extend(std::iter::repeat_n(now, found.len()));
        found.into_iter().map(|(_, _, pr, asked)| {
            self.asked.insert(pr.key(), asked);
            pr
        }).collect()
    }

    /// What the host said. A step waits for each of them, so it is asked again after 5
    /// minutes, also when it gave no answer. Slowly only what no step can wait for:
    /// closed without a merge (it can be opened again) after 6 hours, and one that the
    /// host does not have after 5, 10, 20 … minutes, up to a day.
    pub(super) fn answered(&mut self, pr: &PrRef, state: &Result<PrState, PollError>, now: u64) {
        let Asked { missing, touched, .. } = self.asked.get(&pr.key()).cloned().unwrap_or_default();
        match state {
            Ok(PrState::Merged) => _ = self.seen.remove(&pr.key()),
            Ok(state) => _ = self.seen.insert(pr.key(), state.ended()),
            Err(_) => {}
        }
        let (wait, missing) = match state {
            Ok(PrState::Merged) => {
                if !self.merged.contains(pr) {
                    self.merged.push(pr.clone());
                }
                (6 * HOUR, 0)
            }
            Ok(state) => (if state.ended() { 6 * HOUR } else { WAIT }, 0),
            Err(PollError::Unavailable(_)) => {
                self.rest_until.insert(pr.server.clone(), now + WAIT);
                (WAIT, missing)
            }
            Err(PollError::Failed(why)) if no_such(why) => ((WAIT << missing.min(9)).min(DAY), missing + 1),
            Err(PollError::Failed(_)) => (WAIT, missing),
        };
        if !answer(state) {
            *self.silent.entry(pr.server.clone()).or_default() += 1;
        } else if self.silent.remove(&pr.server).unwrap_or_default() >= SILENT {
            // The host is back: what it did not have can be there again too.
            for one in self.asked.values_mut().filter(|one| one.missing > 0 && one.server == pr.server) {
                (one.missing, one.next) = (0, one.next.min(now + WAIT));
            }
        }
        self.asked.insert(pr.key(), Asked { server: pr.server.clone(), next: now + wait, missing, at: now, touched });
    }

    #[cfg(test)]
    pub(super) fn take_merged(&mut self) -> Vec<PrRef> {
        std::mem::take(&mut self.merged)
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
        self.poll_time(now);
        if self.canvas != canvas {
            *self = Upkeep { canvas: canvas.to_owned(), last_poll_ms: now, busy: self.busy, rest_until: std::mem::take(&mut self.rest_until), minute: std::mem::take(&mut self.minute), ..Default::default() };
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
    // Sample under the lock: the bus tick can predate a reply from the worker.
    if !crate::doc::valid_canvas_id(&routing.canvas) || !lock(&shared.todo_upkeep).pass(&routing.canvas, crate::paths::now_ms()) {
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
            ask = upkeep.due(&hub.book, &known, crate::paths::now_ms());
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
            ask_hosts(&worker.todo_upkeep, &ask, &super::super::prs::state, &crate::paths::now_ms);
        });
        if spawned.is_err() {
            lock(&shared.todo_upkeep).busy = false;
        }
    }
    events
}

/// Whether the host itself says that there is no such pull request (or that this account
/// cannot see it).
fn no_such(why: &str) -> bool {
    let why = why.to_ascii_lowercase();
    ["could not resolve to a", "http 404", "tf401180"].iter().any(|one| why.contains(one))
}

/// Whether the host said something.
fn answer(state: &Result<PrState, PollError>) -> bool {
    match state {
        Ok(_) => true,
        Err(PollError::Failed(why)) => no_such(why),
        Err(PollError::Unavailable(_)) => false,
    }
}

/// Asks about each (no lock is held meanwhile) and keeps the answers for the next pass;
/// stops when there is no way to ask, or the host is away.
pub(super) fn ask_hosts(upkeep: &std::sync::Mutex<Upkeep>, ask: &[PrRef], probe: &Probe, now: &dyn Fn() -> u64) {
    let mut silent = BTreeMap::new();
    for (n, pr) in ask.iter().enumerate() {
        let count = silent.entry(&pr.server).or_insert(0);
        if *count >= SILENT {
            if let Some(one) = lock(upkeep).asked.get_mut(&pr.key()) {
                (one.next, one.at) = (0, 0);
            }
            continue;
        }
        let state = probe(pr);
        *count = match &state {
            Err(PollError::Unavailable(_)) => SILENT,
            _ if answer(&state) => 0,
            _ => *count + 1,
        };
        let mut upkeep = lock(upkeep);
        let at = now();
        upkeep.poll_time(at);
        // Only one batch runs at a time. Charge its slots through the actual calls,
        // even when the first one took most of a minute.
        if let Some(start) = upkeep.minute.len().checked_sub(ask.len()) {
            upkeep.minute[start + n] = at;
        }
        upkeep.answered(pr, &state, at);
    }
    lock(upkeep).busy = false;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_clock_correction_keeps_the_pass_and_the_server_rest_on_schedule() {
        let mut upkeep = Upkeep::default();
        let pr = PrRef::parse("o/r#1").unwrap();
        assert!(upkeep.pass("book", 2 * DAY));
        upkeep.answered(&pr, &Err(PollError::Unavailable("offline".into())), 2 * DAY);
        assert!(!upkeep.pass("book", DAY));
        assert!(upkeep.pass("book", DAY + PASS));
        assert_eq!(upkeep.rest_until[&pr.server], DAY + WAIT);
    }

    #[test]
    fn a_missing_azure_cli_does_not_hide_a_manual_merge_on_github() {
        let azure = PrRef::parse("https://dev.azure.com/org/project/_git/repo/pullrequest/1").unwrap();
        let github = PrRef::parse("https://github.com/o/r/pull/2").unwrap();
        let upkeep = std::sync::Mutex::new(Upkeep::default());
        ask_hosts(&upkeep, &[azure, github.clone()], &|pr| {
            if pr.server == "github.com" { Ok(PrState::Merged) } else { Err(PollError::Unavailable("no az".into())) }
        }, &|| 1_000);
        assert_eq!(upkeep.into_inner().unwrap().merged, [github]);
    }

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
        assert_eq!((count.load(std::sync::atomic::Ordering::Relaxed), upkeep.busy, upkeep.merged.len(), upkeep.rest_until["github.com"]), (2, false, 1, 1_000 + WAIT));
    }

    #[test]
    fn only_the_same_server_can_end_its_outage_and_reset_its_missing_requests() {
        let github = PrRef::parse("o/r#1").unwrap();
        let other = PrRef::parse("o/r#2").unwrap();
        let azure = PrRef::parse("https://dev.azure.com/org/project/_git/repo/pullrequest/3").unwrap();
        let mut upkeep = Upkeep::default();
        for at in [0, WAIT, 3 * WAIT] {
            upkeep.answered(&github, &Err(PollError::Failed("HTTP 404".into())), at);
            upkeep.answered(&azure, &Err(PollError::Failed("HTTP 404".into())), at);
        }
        let live = PrRef::parse("https://dev.azure.com/org/project/_git/repo/pullrequest/4").unwrap();
        for at in [4 * WAIT, 5 * WAIT] {
            upkeep.answered(&other, &Err(PollError::Failed("HTTP 502".into())), at);
        }
        upkeep.answered(&live, &Ok(PrState::Active), 5 * WAIT);
        assert_eq!(upkeep.asked[&github.key()].next, 7 * WAIT);
        upkeep.answered(&other, &Ok(PrState::Active), 5 * WAIT);
        assert_eq!(upkeep.asked[&github.key()].next, 6 * WAIT);
        assert_eq!(upkeep.asked[&azure.key()].next, 7 * WAIT);
    }

    #[test]
    fn only_what_the_host_does_not_have_is_asked_about_slowly() {
        let pr = |n: u64| PrRef::parse(&format!("https://github.com/o/r/pull/{n}")).unwrap();
        let (one, two) = (pr(1), pr(2));
        let mut upkeep = Upkeep::default();
        assert!(upkeep.pass("c1", 0) && !upkeep.pass("c1", 1) && upkeep.pass("c1", PASS));
        let missing = Err(PollError::Failed("GraphQL: Could not resolve to a PullRequest with the number of 1.".into()));
        for minutes in [5, 10, 20, 40, 80, 160, 320, 640, 1280, 1440, 1440] {
            upkeep.answered(&one, &missing, 0);
            assert_eq!(upkeep.asked[&one.key()].next, minutes * MINUTE);
        }
        // A host that is away (also its name cannot be found) says nothing about one.
        for why in ["error connecting to api.github.com", "dial tcp: could not resolve host: api.github.com", "HTTP 502"] {
            upkeep.answered(&two, &Err(PollError::Failed(why.into())), 0);
            assert_eq!(upkeep.asked[&two.key()].next, WAIT);
        }
        // Its first answer after that starts all waits from the beginning.
        upkeep.answered(&two, &Ok(PrState::Active), MINUTE);
        assert_eq!(upkeep.asked[&one.key()].next, MINUTE + WAIT);
        assert!(upkeep.archive_due(0) && !upkeep.archive_due(1));
        assert!(upkeep.pass("c2", PASS + 1) && upkeep.asked.is_empty() && upkeep.archive_due(1), "each canvas has its own book");
    }
}
