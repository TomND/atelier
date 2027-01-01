//! The reports inbox on disk, per canvas home (`<home>/reports/`):
//!
//! - `spool/<id>.json`: reports `atelier report publish` handed over
//!   (a [`Submission`]); the CLI only ever writes here, atomically, so a report
//!   is never lost while the service is down or restarting.
//! - `items/<id>/meta.json` and `body.md|body.html|body.txt`: stored reports.
//!   Only the service writes them (it checks every submission again first);
//!   a report folder appears by an atomic rename, so readers (the
//!   in-process backend of a local client, `report list`) never see half of one.
//! - `state.json`: read state and reports refused after they were queued.
//! - Reports of a connected factory: only a few reach the inbox
//!   (`canvas_model::reports_route`); the others are filed as read, equal
//!   alerts fold into one thread, and what nobody read for a week is archived.
//! - `service.json`: the running service (the CLI waits for it to store a
//!   report, or says "queued" at once when no service runs).
//!
//! Retention: read reports go after [`KEEP_READ_DAYS`] days or beyond the
//! newest [`KEEP_READ`]; unread ones are never removed automatically (a
//! full inbox refuses new reports instead, loudly).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use canvas_model::bus::Routing;
use canvas_model::reports::{
    self, Content, Format, KEEP_READ, KEEP_READ_DAYS, Link, MAX_BODY, MAX_UNREAD, Rejected, Report, SNAPSHOT_ITEMS, SUBMISSION_VERSION, Snapshot, Submission,
};
use canvas_model::reports_route::{self as route, Place, Wish, Wishes};
use canvas_model::todos::{Level, TodoBook, WorkRefs};
use canvas_model::works::keeper::KEEPER;
use serde::{Deserialize, Serialize};

use crate::paths::now_ms;

/// Refused reports remembered for the inbox and `report list`.
const KEEP_REJECTED: usize = 20;
/// A `.rejected` answer nobody picked up goes after a day.
const STALE_ANSWER: Duration = Duration::from_secs(24 * 3600);

pub fn dir(home: &Path) -> PathBuf {
    home.join("reports")
}

pub fn spool_dir(home: &Path) -> PathBuf {
    dir(home).join("spool")
}

pub fn items_dir(home: &Path) -> PathBuf {
    dir(home).join("items")
}

fn state_path(home: &Path) -> PathBuf {
    dir(home).join("state.json")
}

fn alive_path(home: &Path) -> PathBuf {
    dir(home).join("service.json")
}

/// Where the service answers a refused submission (the waiting CLI reads it).
fn answer_path(home: &Path, id: &str) -> PathBuf {
    spool_dir(home).join(format!("{id}.rejected"))
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
struct State {
    /// Report id → when it was read.
    #[serde(default)]
    read: BTreeMap<String, u64>,
    #[serde(default)]
    rejected: Vec<Rejected>,
    /// Report id → when it was archived unread.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    archived: BTreeMap<String, u64>,
    /// Thread of equal alerts → when it called last.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    called: BTreeMap<String, u64>,
    /// What the person wants less of, or always.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    wishes: Wishes,
}

/// What the service knows of factories when it stores reports.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Context {
    /// Group → its connected factory's key.
    pub factories: BTreeMap<String, String>,
    /// Session → the goal of the step it works on.
    pub goals: BTreeMap<String, String>,
    /// Requests that a person made.
    pub asked: BTreeSet<String>,
}

impl Context {
    pub fn of(factories: BTreeMap<String, String>, book: &TodoBook) -> Context {
        let mut context = Context { factories, ..Context::default() };
        for todo in &book.todos {
            if todo.level == Level::Request && !todo.by_command && (todo.persons_own() || todo.requested_by.as_ref().is_some_and(|r| !r.person.is_empty())) {
                context.asked.insert(todo.id.clone());
            }
            if let Some(session) = todo.claimed_by.as_ref().and_then(|c| c.by.session.clone())
                && let Some(goal) = goal_of(book, &todo.id)
            {
                context.goals.insert(session, goal);
            }
        }
        context
    }
}

/// The goal a todo works for: itself or the nearest one above it.
pub fn goal_of(book: &TodoBook, id: &str) -> Option<String> {
    let mut at = book.todo(id)?;
    // A book with a circle of parents ends the search too.
    for _ in 0..32 {
        if at.level == Level::Goal {
            return Some(at.id.clone());
        }
        at = book.todo(at.parent.as_deref()?)?;
    }
    None
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Alive {
    pub pid: u32,
    #[serde(default)]
    started_ms: u64,
    /// `process::identity`: it stays when the clock is set.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    identity: String,
}

impl Alive {
    /// It is that process, and not a later owner of the number.
    pub fn runs(&self) -> bool {
        if !self.identity.is_empty() {
            return canvas_sys::process::is(self.pid, &self.identity);
        }
        // A file of an older version has only the wall time of the start.
        canvas_sys::process::process_start_ms(self.pid).is_some_and(|started| self.started_ms == 0 || started.abs_diff(self.started_ms) < 2_000)
    }
}

/// The service announces itself (the CLI then waits for it to store reports).
pub fn announce_service(home: &Path) -> Result<()> {
    let pid = std::process::id();
    let alive = Alive { pid, started_ms: canvas_sys::process::process_start_ms(pid).unwrap_or(0), identity: canvas_sys::process::identity(pid).unwrap_or_default() };
    crate::paths::write_atomic(&alive_path(home), &serde_json::to_vec(&alive)?)?;
    Ok(())
}

/// The announced service is `pid` and runs. `false` says nothing about an
/// older version, which announced itself without an identity.
pub(crate) fn announced(home: &Path, pid: u32) -> bool {
    std::fs::read(alive_path(home)).ok().and_then(|b| serde_json::from_slice::<Alive>(&b).ok()).is_some_and(|alive| alive.pid == pid && !alive.identity.is_empty() && alive.runs())
}

/// A service of this home runs (its process, not a recycled pid).
pub fn service_alive(home: &Path) -> bool {
    let Some(alive) = std::fs::read(alive_path(home)).ok().and_then(|b| serde_json::from_slice::<Alive>(&b).ok()) else { return false };
    alive.pid != 0
        && canvas_sys::process::alive(alive.pid)
        && alive.runs()
}

/// The stored reports (newest first) and the state, read only.
fn load(home: &Path) -> (Vec<Report>, State) {
    let mut reports: Vec<Report> = std::fs::read_dir(items_dir(home))
        .map(|entries| {
            entries
                .flatten()
                .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
                .filter_map(|e| std::fs::read(e.path().join("meta.json")).ok())
                .filter_map(|bytes| serde_json::from_slice::<Report>(&bytes).ok())
                .filter(|r| reports::valid_id(&r.id))
                .collect()
        })
        .unwrap_or_default();
    sort(&mut reports);
    let state: State = std::fs::read(state_path(home)).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    for report in &mut reports {
        report.read_ms = state.read.get(&report.id).copied().unwrap_or(0);
        report.archived_ms = state.archived.get(&report.id).copied().unwrap_or(0);
    }
    (reports, state)
}

fn sort(reports: &mut [Report]) {
    reports.sort_by(|a, b| b.created_ms.cmp(&a.created_ms).then_with(|| b.id.cmp(&a.id)));
}

fn snapshot_of(version: u64, reports: &[Report], state: &State) -> Snapshot {
    // Filed and archived reports take only the room that the inbox leaves.
    let mut shown: Vec<Report> = reports.iter().filter(|r| r.in_inbox()).chain(reports.iter().filter(|r| !r.in_inbox())).take(SNAPSHOT_ITEMS).cloned().collect();
    sort(&mut shown);
    Snapshot {
        version,
        reports: shown,
        total: reports.len() as u32,
        unread: reports.iter().filter(|r| waits(r)).count() as u32,
        rejected: state.rejected.clone(),
        rules: state.wishes.clone(),
    }
}

/// It stands unread in the inbox.
fn waits(report: &Report) -> bool {
    report.unread() && report.in_inbox()
}

/// The inbox as stored now (`Request::Reports`; read only).
pub fn read_snapshot(home: &Path) -> Snapshot {
    let (reports, state) = load(home);
    snapshot_of(0, &reports, &state)
}

/// One stored report's body (`Request::ReportContent`; read only).
pub fn content(home: &Path, id: &str) -> Result<Content> {
    anyhow::ensure!(reports::valid_id(id), "invalid report id {id:?}");
    let folder = items_dir(home).join(id);
    let meta: Report = serde_json::from_slice(&std::fs::read(folder.join("meta.json")).with_context(|| format!("report {id} is not in the inbox (deleted?)"))?)
        .with_context(|| format!("report {id} is unreadable"))?;
    let body = std::fs::read(folder.join(meta.format.file())).with_context(|| format!("the body of report {id} is missing"))?;
    Ok(Content { id: id.to_owned(), format: meta.format, body: String::from_utf8_lossy(&body).into_owned() })
}

/// What one pass over the spool did (for the service log).
#[derive(Debug, Default, PartialEq)]
pub struct Ingested {
    pub stored: Vec<Report>,
    /// Those of them that call the person (a filed report and an alert that
    /// called a short time ago do not).
    pub calls: Vec<Report>,
    pub rejected: Vec<Rejected>,
    /// Submissions that could not be written (kept for a later try): (id, why).
    pub failed: Vec<(String, String)>,
    /// Stored reports also filed in their group's folder ([`file_report`]):
    /// (id, the note or why it could not be written).
    pub filed: Vec<(String, std::result::Result<PathBuf, String>)>,
}

impl Ingested {
    pub fn changed(&self) -> bool {
        !self.stored.is_empty() || !self.rejected.is_empty()
    }
}

/// The inbox the service owns: it stores spooled reports and keeps the read state.
pub struct Store {
    home: PathBuf,
    /// Newest first, with their read state.
    reports: Vec<Report>,
    state: State,
    /// Bumped on every change (clients see it in the snapshot).
    pub version: u64,
    /// Submissions whose write failed: when to try again.
    retry: BTreeMap<String, Instant>,
}

impl Store {
    /// Loads the inbox (leftovers of interrupted writes are removed and the
    /// retention applied).
    pub fn open(home: &Path, now: u64) -> Self {
        let (reports, mut state) = load(home);
        state.read.retain(|id, _| reports.iter().any(|r| &r.id == id));
        state.archived.retain(|id, _| reports.iter().any(|r| &r.id == id));
        state.called.retain(|thread, _| reports.iter().any(|r| &r.thread == thread));
        let mut store = Store { home: home.to_owned(), reports, state, version: 1, retry: BTreeMap::new() };
        if let Ok(entries) = std::fs::read_dir(items_dir(home)) {
            for entry in entries.flatten().filter(|e| e.file_name().to_string_lossy().starts_with('.')) {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
        store.archive(now);
        store.retain(now);
        store
    }

    pub fn snapshot(&self) -> Snapshot {
        snapshot_of(self.version, &self.reports, &self.state)
    }

    pub fn reports(&self) -> &[Report] {
        &self.reports
    }

    fn unread(&self) -> usize {
        self.reports.iter().filter(|r| waits(r)).count()
    }

    fn save_state(&self) -> Result<()> {
        crate::paths::write_atomic(&state_path(&self.home), &serde_json::to_vec_pretty(&self.state)?)?;
        Ok(())
    }

    fn changed(&mut self) {
        self.version += 1;
        let _ = self.save_state();
    }

    /// Whether the spool holds anything for [`Store::ingest`] (a report, or
    /// an answer or temporary file left too long): looked at without the
    /// store, so the poll every 250 ms takes no lock while it is empty (R2-C-02).
    pub fn spooled(home: &Path) -> bool {
        let Ok(entries) = std::fs::read_dir(spool_dir(home)) else { return false };
        entries.flatten().any(|entry| match entry.path().extension().and_then(|e| e.to_str()) {
            Some("json") => true,
            Some("rejected") | Some("tmp") => entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > STALE_ANSWER),
            _ => false,
        })
    }

    /// Why no more reports fit (`None`: they do).
    fn full(&self) -> Option<String> {
        let unread = self.unread();
        (unread >= MAX_UNREAD).then(|| format!("the inbox holds {unread} unread reports (at most {MAX_UNREAD}): read or delete some in Atelier › Reports first"))
    }

    /// Routes and writes a report, and files it in its group's folder.
    fn keep(&mut self, mut report: Report, body: &str, (routing, context): (&Routing, &Context), now: u64, done: &mut Ingested) -> Result<()> {
        let calls = self.route(&mut report, context, now);
        self.write(&report, body)?;
        // Also a note in the group's folder; never a reason to refuse the report.
        match file_report(&report, body, routing, &crate::bus::Local::now().date()) {
            Ok(Some(note)) => done.filed.push((report.id.clone(), Ok(note))),
            Ok(None) => {}
            Err(error) => done.filed.push((report.id.clone(), Err(format!("{error:#}")))),
        }
        if report.read_ms != 0 {
            self.state.read.insert(report.id.clone(), report.read_ms);
        }
        if calls {
            done.calls.push(report.clone());
        }
        self.reports.push(report.clone());
        done.stored.push(report);
        Ok(())
    }

    /// After new or refused reports: the order, what is old, and the state.
    fn settle(&mut self, now: u64) {
        sort(&mut self.reports);
        self.archive(now);
        self.retain(now);
        self.changed();
    }

    /// Stores a factory's own report (its brief). The engine in this service
    /// calls it: no file can say that it is one. `Err`: not written, so try
    /// again; the same report a second time changes nothing.
    pub fn publish_own(&mut self, submission: &Submission, factory: &str, now: u64) -> Result<Ingested> {
        check_private(&self.home, submission)?;
        submission.validate()?;
        let mut done = Ingested::default();
        let mut report = stored_report(submission, &Routing::default(), &Context::default(), now);
        report.source_name = reports::clean_line(&submission.source_name, 80);
        report.factory = factory.to_owned();
        report.thread.clone_from(&submission.thread);
        let same = |r: &Report| r.source.is_empty() && r.factory == report.factory && r.thread == report.thread && (r.id == report.id || r.title == report.title);
        if self.reports.iter().any(same) {
            return Ok(done);
        }
        if let Some(why) = self.full() {
            done.rejected.push(self.reject(&report.id, &report.title, &why, now));
            self.settle(now);
            return Ok(done);
        }
        // A program can take the id with a report of its own: no reason to lose this one.
        if self.reports.iter().any(|r| r.id == report.id) || items_dir(&self.home).join(&report.id).exists() {
            report.id = reports::new_id(now);
        }
        self.keep(report, &submission.body, (&Routing::default(), &Context::default()), now, &mut done)?;
        self.settle(now);
        Ok(done)
    }

    /// Stores the reports waiting in the spool (oldest first).
    pub fn ingest(&mut self, routing: &Routing, context: &Context, now: u64) -> Ingested {
        let mut done = Ingested::default();
        let spool = spool_dir(&self.home);
        let Ok(entries) = std::fs::read_dir(&spool) else { return done };
        let mut files: Vec<PathBuf> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let stale = || entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|age| age > STALE_ANSWER);
            match path.extension().and_then(|e| e.to_str()) {
                Some("json") => files.push(path),
                // Answers nobody picked up, and abandoned temporary files.
                Some("rejected") | Some("tmp") if stale() => {
                    let _ = std::fs::remove_file(&path);
                }
                _ => {}
            }
        }
        files.sort();
        for file in files {
            let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            if self.retry.get(&stem).is_some_and(|at| Instant::now() < *at) {
                continue;
            }
            let submission = std::fs::read(&file).map_err(anyhow::Error::from).and_then(|bytes| serde_json::from_slice::<Submission>(&bytes).context("unreadable report file"));
            if let Ok(s) = &submission
                && let Err(error) = check_private(&self.home, s)
            {
                done.rejected.push(self.reject(&stem, "", &error.to_string(), now));
                let _ = std::fs::remove_file(&file);
                continue;
            }
            let checked = submission.and_then(|s| {
                s.validate()?;
                anyhow::ensure!(s.id == stem, "the report file's name does not match its id");
                Ok(s)
            });
            let submission = match checked {
                Ok(s) => s,
                Err(error) => {
                    let title = std::fs::read(&file).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()).and_then(|v| v["title"].as_str().map(reports::clean_title)).unwrap_or_default();
                    done.rejected.push(self.reject(&stem, &title, &format!("{error:#}"), now));
                    let _ = std::fs::remove_file(&file);
                    continue;
                }
            };
            if self.reports.iter().any(|r| r.id == submission.id) {
                // Stored before (the spool file outlived a crash): nothing to do.
                let _ = std::fs::remove_file(&file);
                continue;
            }
            if let Some(why) = self.full() {
                done.rejected.push(self.reject(&submission.id, &reports::clean_title(&submission.title), &why, now));
                let _ = std::fs::remove_file(&file);
                continue;
            }
            let report = stored_report(&submission, routing, context, now);
            match self.keep(report, &submission.body, (routing, context), now, &mut done) {
                Ok(()) => {
                    let _ = std::fs::remove_file(&file);
                    self.retry.remove(&submission.id);
                }
                Err(error) => {
                    self.retry.insert(stem.clone(), Instant::now() + Duration::from_secs(30));
                    done.failed.push((stem, format!("{error:#}")));
                }
            }
        }
        if done.changed() {
            self.settle(now);
        }
        done
    }

    /// Puts a report of a factory where it belongs: filed as read, or in the
    /// inbox, an alert in the thread of its equals. Answers whether it calls
    /// the person.
    fn route(&mut self, report: &mut Report, context: &Context, now: u64) -> bool {
        let wish = self.state.wishes.get(&route::wish_key(report)).copied();
        let asked = !report.asked.is_empty() && context.asked.contains(&report.asked);
        let read = now.max(1);
        match route::place(report, asked, wish) {
            Place::Filed => {
                report.filed = true;
                report.read_ms = read;
                return false;
            }
            Place::Inbox(route::Why::Alert) => {}
            Place::Inbox(_) => return true,
        }
        report.thread = route::alert_thread(report);
        // One of them is unread at most: the newest.
        let mut waited = false;
        for earlier in self.reports.iter_mut().filter(|r| r.thread == report.thread && r.unread()) {
            waited |= earlier.archived_ms == 0;
            earlier.read_ms = read;
            self.state.read.insert(earlier.id.clone(), read);
        }
        let calls = route::calls_again(self.state.called.get(&report.thread).copied().unwrap_or(0), now, wish);
        if calls {
            self.state.called.insert(report.thread.clone(), now);
        } else if !waited {
            report.read_ms = read;
        }
        calls
    }

    /// Inbox reports of factories that nobody read for a week leave the
    /// inbox. Nothing is deleted. True when some did.
    pub fn archive(&mut self, now: u64) -> bool {
        let mut changed = false;
        for report in self.reports.iter_mut().filter(|r| route::to_archive(r, now)) {
            report.archived_ms = now;
            self.state.archived.insert(report.id.clone(), now);
            changed = true;
        }
        if changed {
            self.changed();
        }
        changed
    }

    /// The person wants less of something, or always sees it (`None`: as the
    /// rules say). It counts from the next report on.
    pub fn wish(&mut self, key: &str, wish: Option<Wish>) -> bool {
        let key = reports::clean_line(key, 200);
        let before = self.state.wishes.get(&key).copied();
        if key.is_empty() || before == wish || wish == Some(Wish::Unknown) {
            return false;
        }
        match wish {
            Some(wish) => self.state.wishes.insert(key, wish),
            None => self.state.wishes.remove(&key),
        };
        self.changed();
        true
    }

    /// Records a refused submission (for the waiting CLI and the inbox).
    fn reject(&mut self, id: &str, title: &str, reason: &str, now: u64) -> Rejected {
        let rejected = Rejected { id: id.to_owned(), title: title.to_owned(), reason: reason.to_owned(), ms: now };
        if reports::valid_id(id) {
            let _ = crate::paths::write_atomic(&answer_path(&self.home, id), &serde_json::to_vec(&rejected).unwrap_or_default());
        }
        self.state.rejected.insert(0, rejected.clone());
        self.state.rejected.truncate(KEEP_REJECTED);
        rejected
    }

    /// Writes a report folder under a temporary name, then renames it into place.
    fn write(&self, report: &Report, body: &str) -> Result<()> {
        let items = items_dir(&self.home);
        std::fs::create_dir_all(&items).with_context(|| format!("cannot create {}", items.display()))?;
        let temp = items.join(format!(".{}.tmp", report.id));
        let _ = std::fs::remove_dir_all(&temp);
        std::fs::create_dir_all(&temp)?;
        let written = (|| -> Result<()> {
            std::fs::write(temp.join(report.format.file()), body.as_bytes())?;
            std::fs::write(temp.join("meta.json"), serde_json::to_vec_pretty(report)?)?;
            std::fs::rename(&temp, items.join(&report.id))?;
            Ok(())
        })();
        if written.is_err() {
            let _ = std::fs::remove_dir_all(&temp);
        }
        written.with_context(|| format!("cannot store report {} in {}", report.id, items.display()))
    }

    /// Marks reports read (`read`) or unread; true when anything changed.
    pub fn mark(&mut self, ids: &[String], read: bool, now: u64) -> bool {
        let mut changed = false;
        for report in self.reports.iter_mut().filter(|r| ids.contains(&r.id)) {
            if read && report.read_ms == 0 {
                report.read_ms = now.max(1);
                self.state.read.insert(report.id.clone(), report.read_ms);
                changed = true;
            } else if !read && report.read_ms != 0 {
                report.read_ms = 0;
                self.state.read.remove(&report.id);
                changed = true;
            }
        }
        if changed {
            self.changed();
        }
        changed
    }

    /// Marks every report read.
    pub fn mark_all_read(&mut self, now: u64) -> bool {
        let ids: Vec<String> = self.reports.iter().filter(|r| r.unread()).map(|r| r.id.clone()).collect();
        self.mark(&ids, true, now)
    }

    /// Deletes reports (their folders); answers the ones that went.
    pub fn delete(&mut self, ids: &[String]) -> Vec<String> {
        let mut gone = Vec::new();
        for id in ids.iter().filter(|id| reports::valid_id(id)) {
            let folder = items_dir(&self.home).join(id);
            if !folder.exists() || std::fs::remove_dir_all(&folder).is_ok() {
                gone.push(id.clone());
            }
        }
        self.reports.retain(|r| !gone.contains(&r.id));
        self.state.read.retain(|id, _| !gone.contains(id));
        self.state.archived.retain(|id, _| !gone.contains(id));
        // Refused ones can be dismissed the same way.
        let before = self.state.rejected.len();
        self.state.rejected.retain(|r| !ids.contains(&r.id));
        if !gone.is_empty() || before != self.state.rejected.len() {
            self.changed();
        }
        gone
    }

    /// Read reports older than [`KEEP_READ_DAYS`] or beyond the newest
    /// [`KEEP_READ`] go, and so do filed and archived ones beyond as many
    /// more; unread ones of the inbox always stay. Answers the removed ids.
    pub fn retain(&mut self, now: u64) -> Vec<String> {
        let cutoff = now.saturating_sub(KEEP_READ_DAYS * 86_400_000);
        let (mut kept_read, mut kept_filed) = (0, 0);
        let mut drop = Vec::new();
        for report in &self.reports {
            if waits(report) {
                continue;
            }
            let kept = if report.in_inbox() { &mut kept_read } else { &mut kept_filed };
            *kept += 1;
            if report.created_ms < cutoff || *kept > KEEP_READ {
                drop.push(report.id.clone());
            }
        }
        if drop.is_empty() {
            return drop;
        }
        self.delete(&drop)
    }
}

/// The group of the factory whose worker published it. A worker is no box of
/// the canvas, so it names its factory; a session of the canvas cannot.
fn own_group(s: &Submission, routing: &Routing, context: &Context) -> Option<String> {
    let worker = !s.factory.is_empty() && !s.source.is_empty() && s.passive.is_empty() && !routing.members.contains_key(&s.source);
    context.factories.iter().find(|(_, key)| worker && **key == s.factory).map(|(group, _)| group.clone())
}

/// The stored form of a checked submission: its source resolved through the
/// canvas's routing (the box's name and group when it is on the canvas). Any
/// program can write one, so without a session it is of no factory, and none
/// has the Keeper's name or the thread of the briefs ([`Store::publish_own`]).
fn stored_report(s: &Submission, routing: &Routing, context: &Context, now: u64) -> Report {
    let fallback = |default: &str| -> String {
        let named = reports::clean_line(&s.source_name, 80);
        if named.is_empty() || named.eq_ignore_ascii_case(KEEPER) { default.to_owned() } else { named }
    };
    let (source_name, source_kind, group) = if let Some(spec) = (!s.passive.is_empty()).then(|| routing.passive.iter().find(|p| p.key == s.passive)).flatten() {
        (spec.name.clone(), "passive", spec.group.clone())
    } else if let Some(spec) = (!s.source.is_empty()).then(|| routing.passive_by_session(&s.source)).flatten() {
        (spec.name.clone(), "passive", spec.group.clone())
    } else if let Some(group) = own_group(s, routing, context) {
        (fallback(&format!("run {}", s.source)), "session", group)
    } else if !s.source.is_empty() {
        let name = routing.names.get(&s.source).cloned().unwrap_or_else(|| fallback(&format!("session {}", s.source.chars().take(8).collect::<String>())));
        (name, if s.passive.is_empty() { "session" } else { "passive" }, routing.members.get(&s.source).cloned().unwrap_or_default())
    } else {
        (fallback("outside the canvas"), "external", String::new())
    };
    let factory = context.factories.get(&group).cloned();
    let of_briefs = context.factories.values().any(|key| s.thread == route::brief_thread(key));
    // Work of an agent belongs to the goal of the step it has.
    let mut work = s.work.clone();
    if work.goal.is_empty() {
        work.goal = context.goals.get(&s.source).cloned().unwrap_or_default();
    }
    Report {
        id: s.id.clone(),
        title: reports::clean_title(&s.title),
        format: s.format,
        kind: s.kind.clone(),
        created_ms: if s.created_ms == 0 || s.created_ms > now + 60_000 { now } else { s.created_ms },
        stored_ms: now,
        source: s.source.clone(),
        source_name: reports::clean_line(&source_name, 80),
        source_kind: source_kind.to_owned(),
        group_name: routing.group(&group).map(|g| g.name.clone()).unwrap_or_default(),
        group,
        session: reports::clean_line(&s.session, 200),
        pr: s.pr.clone(),
        links: s.links.clone(),
        thread: if of_briefs { String::new() } else { s.thread.clone() },
        preview: reports::preview(s.format, &s.body),
        size: s.body.len() as u64,
        read_ms: 0,
        work,
        asked: reports::clean_line(&s.asked, 80),
        factory: factory.unwrap_or_default(),
        filed: false,
        archived_ms: 0,
    }
}

/// Files a stored Markdown or HTML report of a canvas session whose group
/// has a folder as a note for you: `<folder>/human-outputs/reports/<date>-<slug>.<md|html>`
/// with provenance (audience human, author ai, the session, its agent as the
/// window routed it, the report id), never over another file. `Ok(None)`:
/// not filed (a message, a report from outside the canvas, a group without
/// a folder).
pub fn file_report(report: &Report, body: &str, routing: &Routing, date: &str) -> Result<Option<PathBuf>> {
    use canvas_model::notebook::{self, Audience, Author, Kind, NewNote};
    let (kind, ext) = match report.format {
        Format::Markdown => (Kind::Markdown, "md"),
        Format::Html => (Kind::Html, "html"),
        Format::Message => return Ok(None),
    };
    let folder = routing.group(&report.group).and_then(|g| g.folder.as_deref()).map(str::trim).filter(|f| !f.is_empty());
    let (Some(folder), false) = (folder, report.source.is_empty()) else { return Ok(None) };
    let folder = notebook::checked_path(folder).map_err(|e| anyhow::anyhow!("the group's folder: {e}"))?;
    let slug = notebook::slug(&report.title);
    let slug = if slug.is_empty() { "report".to_owned() } else { slug };
    let note = NewNote {
        title: report.title.clone(),
        audience: Audience::Human,
        author: Author::Ai,
        agent: routing.agent_of(&report.source),
        session: Some(report.source.clone()),
        created: crate::paths::format_rfc3339_ms(report.created_ms),
        extra: std::iter::once(("report".to_owned(), report.id.clone())).chain(report.work.front_matter()).collect(),
    };
    let text = notebook::new_note_text(kind, body, &note);
    let dir = folder.join(crate::doc::HUMAN_OUTPUTS).join("reports");
    crate::notebook::create_new(&dir, &format!("{date}-{slug}"), ext, text.as_bytes()).map(Some)
}

// ---------- the CLI: atelier report publish|list ----------

/// `atelier report publish` options.
#[derive(Clone, Debug, Default)]
pub struct PublishArgs {
    pub title: Option<String>,
    /// A Markdown file, or `-` for standard input.
    pub markdown: Option<String>,
    /// An HTML file, or `-`.
    pub html: Option<String>,
    pub message: Option<String>,
    pub kind: Option<String>,
    /// `TITLE=URL` each.
    pub links: Vec<String>,
    pub pr: Option<String>,
    pub session: Option<String>,
    pub thread: Option<String>,
    pub source: Option<String>,
    pub goal: Option<String>,
    pub loop_id: Option<String>,
    pub round: Option<String>,
    /// The request of a person that it answers.
    pub asked: Option<String>,
}

/// What became of a published report.
#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// In the inbox now.
    Stored { id: String, title: String },
    /// Stored, but not in the inbox (why).
    Filed { id: String, title: String, why: String },
    /// Kept in the spool until a service stores it (why it was not stored yet).
    Queued { id: String, title: String, why: String, file: PathBuf },
}

impl Outcome {
    pub fn describe(&self) -> String {
        match self {
            Outcome::Stored { id, title } => format!("Report stored in the Atelier inbox: “{title}” ({id}). It shows as unread in Reports."),
            Outcome::Filed { id, title, why } => format!("Report filed: “{title}” ({id}). {why}"),
            Outcome::Queued { id, title, why, file } => format!(
                "Report queued, not stored yet: “{title}” ({id}). {why}; it is kept in {} and appears in Reports when the service takes it (check with `atelier report list`).",
                file.display()
            ),
        }
    }
}

/// Reads a body: a file, or `-` for standard input (at most [`MAX_BODY`] bytes, UTF-8).
fn read_body(source: &str, what: &str) -> Result<String> {
    let mut bytes = Vec::new();
    if source == "-" {
        std::io::stdin().take(MAX_BODY as u64 + 1).read_to_end(&mut bytes).context("cannot read the report from standard input")?;
    } else {
        let size = std::fs::metadata(source).with_context(|| format!("cannot read {what} file {source}"))?.len();
        if size > MAX_BODY as u64 {
            bail!("{source} is {:.1} MiB; a report is at most {} MiB (images count: inline them small, or link to large files)", size as f64 / (1 << 20) as f64, MAX_BODY >> 20);
        }
        std::fs::File::open(source).and_then(|f| f.take(MAX_BODY as u64 + 1).read_to_end(&mut bytes)).with_context(|| format!("cannot read {what} file {source}"))?;
    }
    if bytes.len() > MAX_BODY {
        bail!("the report is larger than {} MiB", MAX_BODY >> 20);
    }
    let text = String::from_utf8(bytes).map_err(|_| anyhow::anyhow!("{} is not UTF-8 text", if source == "-" { "standard input" } else { source }))?;
    Ok(text.strip_prefix('\u{feff}').map(str::to_owned).unwrap_or(text))
}

/// A title from the body when none was given: a message's first line, a
/// Markdown document's first heading, an HTML document's `<title>` or `<h1>`.
fn title_from(format: Format, body: &str) -> String {
    let found = match format {
        Format::Message => body.lines().find(|l| !l.trim().is_empty()).map(str::to_owned),
        Format::Markdown => body.lines().map(str::trim).find(|l| l.starts_with('#')).map(|l| l.trim_start_matches('#').trim().to_owned()),
        Format::Html => {
            let lower = body.to_ascii_lowercase();
            ["<title", "<h1"].iter().find_map(|tag| {
                let start = lower.find(tag)?;
                let open = start + lower[start..].find('>')? + 1;
                let close = open + lower[open..].find('<')?;
                Some(reports::decode_entities(&body[open..close]))
            })
        }
    };
    reports::clean_title(&found.unwrap_or_default())
}

/// Who publishes: the canvas session the CLI runs in (its environment).
#[derive(Clone, Debug, Default)]
pub struct Identity {
    /// `ATELIER_SESSION`: the box id.
    pub session: String,
    /// `ATELIER_PASSIVE`: a passive run's key.
    pub passive: String,
    /// `AUTOMATION_NAME`: a scheduled automation's name (a fallback source name).
    pub automation: String,
    /// What a worker of a factory works on (`ATELIER_WORKS`, `ATELIER_STEP`,
    /// `ATELIER_LOOP`, `ATELIER_ROUND`).
    pub factory: String,
    pub step: String,
    pub loop_id: String,
    pub round: String,
}

impl Identity {
    pub fn from_env() -> Self {
        let env = |name: &str| canvas_common::env::var(name).map(|v| v.trim().to_owned()).unwrap_or_default();
        use canvas_model::works::{ENV_LOOP, ENV_ROUND, ENV_STEP, ENV_WORKS};
        Identity {
            session: env("ATELIER_SESSION"),
            passive: env("ATELIER_PASSIVE"),
            automation: env("AUTOMATION_NAME"),
            factory: env(ENV_WORKS),
            step: env(ENV_STEP),
            loop_id: env(ENV_LOOP),
            round: env(ENV_ROUND),
        }
    }
}

/// What a report or an ask belongs to: the options (`none`: nothing), else
/// what this session works on ([`crate::work_context`]). A goal that no todo
/// book has is refused.
pub fn work_refs(home: &Path, who: &Identity, goal: Option<&str>, loop_id: Option<&str>, round: Option<&str>) -> Result<WorkRefs> {
    use canvas_model::works::{ENV_LOOP, ENV_STEP, ENV_WORKS};
    let given = |option: Option<&str>| option.map(str::trim).unwrap_or_default().to_owned();
    let env = |name: &str| match name {
        ENV_STEP => Some(who.step.clone()),
        ENV_WORKS => Some(who.factory.clone()),
        ENV_LOOP => Some(who.loop_id.clone()),
        "ATELIER_SESSION" => Some(who.session.clone()),
        _ => None,
    };
    let (goal, round) = (given(goal), given(round));
    let mut work = crate::work_context::resolve(home, WorkRefs { goal: goal.clone(), loop_id: given(loop_id), round: round.clone() }, &env);
    if work.round.is_empty() && round.is_empty() {
        work.round = who.round.clone();
    }
    let books = || {
        if who.factory.is_empty() { return crate::todos_cli::stored_books(home); }
        crate::work_context::registration(home, &who.factory).filter(|r| crate::doc::valid_canvas_id(&r.canvas)).map(|r| crate::todos_cli::load(home, &r.canvas)).into_iter().collect()
    };
    if goal.is_empty() && work.goal.is_empty() && !(who.step.is_empty() && who.session.is_empty()) {
        // The step may be on another canvas than the one opened last.
        let claimed = |b: &TodoBook| b.claimed_by_session(&who.session).map(|t| t.id.clone());
        work.goal = books().iter().find_map(|b| goal_of(b, &who.step).or_else(|| goal_of(b, &claimed(b)?))).unwrap_or_default();
    } else if !goal.is_empty() && !work.goal.is_empty() && !books().iter().any(|b| b.todo(&work.goal).is_some_and(|t| t.level == Level::Goal)) {
        bail!("--goal {}: there is no goal with this id (list them with `atelier todo list`)", work.goal);
    }
    Ok(work)
}

/// Checks a report, spools it for the service and, when the service runs,
/// waits (up to `wait`) until it stored or refused it. Every problem is an
/// error (the CLI exits non-zero with it on stderr).
pub fn publish(home: &Path, args: PublishArgs, who: &Identity, wait: Duration) -> Result<Outcome> {
    let bodies = [args.markdown.is_some(), args.html.is_some(), args.message.is_some()].iter().filter(|b| **b).count();
    if bodies != 1 {
        bail!("give exactly one of --markdown FILE, --html FILE (FILE may be - for standard input) or --message TEXT");
    }
    let (format, body) = match (&args.markdown, &args.html, &args.message) {
        (Some(file), _, _) => (Format::Markdown, read_body(file, "Markdown")?),
        (_, Some(file), _) => (Format::Html, read_body(file, "HTML")?),
        (_, _, Some(text)) => (Format::Message, text.clone()),
        _ => unreachable!("one body was given"),
    };
    let title = match args.title.as_deref().map(reports::clean_title) {
        Some(title) if !title.is_empty() => title,
        Some(_) => bail!("--title is empty"),
        None => title_from(format, &body),
    };
    if title.is_empty() {
        bail!("give the report a --title (no heading was found to take it from)");
    }
    let source = who.session.clone();
    let automation = (!who.automation.is_empty()).then(|| who.automation.clone());
    let source_name = args.source.clone().or(automation).unwrap_or_default();
    if source.is_empty() && reports::clean_line(&source_name, 80).is_empty() {
        bail!("this is not an Atelier session: name who publishes with --source NAME (for example --source \"Daily triage\")");
    }
    let kind = args.kind.as_deref().map(|k| k.trim().to_ascii_lowercase()).unwrap_or_else(|| "info".into());
    reports::check_kind(&kind)?;
    let links: Vec<Link> = args.links.iter().map(|l| reports::parse_link(l)).collect::<Result<_>>()?;
    let work = work_refs(home, who, args.goal.as_deref(), args.loop_id.as_deref(), args.round.as_deref())?;
    let now = now_ms();
    let submission = Submission {
        version: SUBMISSION_VERSION,
        id: reports::new_id(now),
        title: title.clone(),
        format,
        kind,
        body,
        created_ms: now,
        source,
        source_name,
        passive: who.passive.clone(),
        session: args.session.clone().unwrap_or_default(),
        pr: args.pr.clone().map(|p| p.trim().to_owned()).unwrap_or_default(),
        links,
        thread: args.thread.clone().map(|t| t.trim().to_owned()).unwrap_or_default(),
        work,
        asked: args.asked.clone().map(|a| a.trim().to_owned()).unwrap_or_default(),
        factory: who.factory.clone(),
    };
    submission.validate()?;
    let file = spool(home, &submission)?;
    let id = submission.id.clone();
    if !service_alive(home) {
        return Ok(Outcome::Queued { id, title, why: "The Atelier service is not running".into(), file });
    }
    let stored = items_dir(home).join(&id).join("meta.json");
    let answer = answer_path(home, &id);
    let deadline = Instant::now() + wait;
    loop {
        if stored.is_file() {
            let meta = std::fs::read(&stored).ok().and_then(|b| serde_json::from_slice::<Report>(&b).ok());
            return Ok(match meta.filter(|r| r.filed) {
                Some(report) => Outcome::Filed { id, title, why: why_filed(&report) },
                None => Outcome::Stored { id, title },
            });
        }
        if let Ok(bytes) = std::fs::read(&answer) {
            let _ = std::fs::remove_file(&answer);
            let reason = serde_json::from_slice::<Rejected>(&bytes).map(|r| r.reason).unwrap_or_else(|_| "no reason given".into());
            bail!("Atelier refused the report: {reason}");
        }
        if Instant::now() >= deadline {
            let why = format!("The service did not take it within {} s (it may be busy, or an older build without reports)", wait.as_secs());
            return Ok(Outcome::Queued { id, title, why, file });
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Why a factory's report is not in the inbox, for the agent that published it.
fn why_filed(report: &Report) -> String {
    let place = [("goal", &report.work.goal), ("loop", &report.work.loop_id), ("round", &report.work.round)].into_iter().find(|(_, id)| !id.is_empty());
    let place = place.map_or("It is on the factory's Outbox page".to_owned(), |(what, id)| format!("It is with the {what} {id}"));
    if report.asked.is_empty() {
        format!("{place}. Only the brief, alerts and reports a person asked for (--asked REQUEST) go to the inbox.")
    } else {
        format!("{place}. --asked {}: no person made a request with this id, so it did not go to the inbox.", report.asked)
    }
}

/// Do not rewrite links, markup or routing fields. Check before spooling and
/// again when the service takes a file, including one from an older client.
fn check_private(home: &Path, submission: &Submission) -> Result<()> {
    let clean = crate::works::secrets::redactor(home).map_err(anyhow::Error::msg)?;
    let value = serde_json::to_value(submission)?;
    anyhow::ensure!(clean.texts(value.clone()) == value, "the report contains a secret or token: remove it before publishing");
    Ok(())
}

/// Writes a checked submission into the spool (a temporary file renamed),
/// where the service's inbox thread stores it; answers the spool file.
pub fn spool(home: &Path, submission: &Submission) -> Result<PathBuf> {
    check_private(home, submission)?;
    let spool = spool_dir(home);
    std::fs::create_dir_all(&spool).with_context(|| format!("cannot create {}", spool.display()))?;
    let file = spool.join(format!("{}.json", submission.id));
    let temp = spool.join(format!("{}.tmp", submission.id));
    std::fs::write(&temp, serde_json::to_vec(submission)?).with_context(|| format!("cannot write {}", temp.display()))?;
    std::fs::rename(&temp, &file)
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&temp);
        })
        .with_context(|| format!("cannot write {}", file.display()))?;
    Ok(file)
}

/// A short message from the canvas itself (the PR monitor, review
/// follow-ups) into the inbox: `source` is the canvas-wide agent it is on
/// behalf of (its box and passive key), else it shows as `source_name`.
#[derive(Clone, Debug, Default)]
pub struct Notice {
    pub title: String,
    pub body: String,
    pub kind: String,
    pub source: String,
    pub passive: String,
    pub source_name: String,
    pub session: String,
    pub pr: String,
    pub links: Vec<Link>,
    pub thread: String,
}

/// Spools a [`Notice`] (cleaned to fit the inbox's rules).
pub fn notice(home: &Path, notice: Notice, now: u64) -> Result<String> {
    let links: Vec<Link> = notice.links.into_iter().filter(|l| reports::parse_link(&format!("{}={}", l.title, l.url)).is_ok()).take(reports::MAX_LINKS).collect();
    let body: String = notice.body.chars().take(reports::MAX_MESSAGE).collect();
    let submission = Submission {
        version: SUBMISSION_VERSION,
        id: reports::new_id(now),
        title: reports::clean_title(&notice.title),
        format: Format::Message,
        kind: notice.kind,
        body: if body.trim().is_empty() { notice.title.clone() } else { body },
        created_ms: now,
        source: notice.source,
        source_name: notice.source_name,
        passive: notice.passive,
        session: notice.session,
        pr: if reports::parse_link(&format!("PR={}", notice.pr)).is_ok() { notice.pr } else { String::new() },
        links,
        thread: notice.thread.chars().take(120).collect(),
        ..Default::default()
    };
    submission.validate()?;
    spool(home, &submission)?;
    Ok(submission.id)
}

/// `atelier report list`: stored reports (newest first), reports
/// still queued, and refused ones.
pub fn list(home: &Path, unread_only: bool, limit: usize) -> Result<String> {
    let (reports, state) = load(home);
    let now = now_ms();
    let queued: Vec<Submission> = std::fs::read_dir(spool_dir(home))
        .map(|entries| {
            let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "json")).collect();
            files.sort();
            files.iter().filter_map(|f| std::fs::read(f).ok()).filter_map(|b| serde_json::from_slice(&b).ok()).collect()
        })
        .unwrap_or_default();
    let unread = reports.iter().filter(|r| r.unread()).count();
    let mut out = vec![format!(
        "Atelier reports in {}: {} stored ({unread} unread), {} queued, {} refused{}",
        dir(home).display(),
        reports.len(),
        queued.len(),
        state.rejected.len(),
        if service_alive(home) { "" } else { " · the service is not running" }
    )];
    for s in &queued {
        out.push(format!("  ◌ queued   {:<8} {}  ({})", "", reports::clean_title(&s.title), s.id));
    }
    for r in &state.rejected {
        out.push(format!("  ✗ refused  {:>7} ago  {}: {}  ({})", crate::paths::format_age(r.ms, now), if r.title.is_empty() { "(no title)" } else { &r.title }, r.reason, r.id));
    }
    for r in reports.iter().filter(|r| !unread_only || r.unread()).take(limit) {
        let from = if r.source_name.is_empty() { String::new() } else { format!(" — from {}", r.source_name) };
        out.push(format!(
            "  {} {:<8} {:>7} ago  {} {}{from}  ({})",
            if r.unread() { "●" } else { " " },
            r.kind,
            crate::paths::format_age(r.created_ms, now),
            reports::kind_glyph(&r.kind),
            r.title,
            r.id
        ));
    }
    Ok(out.join("\n"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use canvas_model::bus::{PassiveSpec, RouteGroup};

    fn home(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cc-reports-{name}-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn routing() -> Routing {
        Routing {
            groups: vec![RouteGroup { id: "g1".into(), name: "Payments".into(), folder: None }],
            members: [("box-1".to_owned(), "g1".to_owned())].into(),
            names: [("box-1".to_owned(), "Fix flaky test".to_owned())].into(),
            passive: vec![PassiveSpec { key: "k1".into(), session_id: "pass-1".into(), name: "Rollout tracker".into(), group: "g1".into(), ..Default::default() }],
            ..Default::default()
        }
    }

    #[test]
    fn the_announced_service_is_known_after_the_clock_was_set() {
        let home = home("alive");
        announce_service(&home).unwrap();
        let me = std::process::id();
        assert!(service_alive(&home) && announced(&home, me) && !announced(&home, me + 1));
        let change = |field: &str, value: serde_json::Value| {
            let mut file: serde_json::Value = serde_json::from_slice(&std::fs::read(alive_path(&home)).unwrap()).unwrap();
            file[field] = value;
            std::fs::write(alive_path(&home), file.to_string()).unwrap();
        };
        // As Linux gives the start after the clock was set by an hour.
        let started = canvas_sys::process::process_start_ms(me).unwrap();
        change("started_ms", (started + 3_600_000).into());
        assert!(service_alive(&home) && announced(&home, me));
        change("identity", "1".into());
        assert!(!service_alive(&home) && !announced(&home, me), "a later owner of the number");
        // An older version wrote no identity.
        change("identity", "".into());
        assert!(!service_alive(&home));
        change("started_ms", started.into());
        assert!(service_alive(&home) && !announced(&home, me));
        std::fs::remove_dir_all(home).unwrap();
    }

    fn args(message: &str) -> PublishArgs {
        PublishArgs { message: Some(message.into()), source: Some("Daily triage".into()), ..Default::default() }
    }

    #[test]
    fn publishing_checks_its_input_and_fails_loudly() {
        let home = home("cli");
        let nobody = Identity::default();
        let fail = |a: PublishArgs| publish(&home, a, &nobody, Duration::ZERO).unwrap_err().to_string();
        assert!(fail(PublishArgs { message: Some("hi".into()), ..Default::default() }).contains("not an Atelier session: name who publishes with --source"));
        assert!(fail(PublishArgs { source: Some("x".into()), ..Default::default() }).contains("exactly one of --markdown FILE"));
        assert!(fail(PublishArgs { message: Some("m".into()), html: Some("x.html".into()), source: Some("x".into()), ..Default::default() }).contains("exactly one"));
        assert!(fail(PublishArgs { markdown: Some(home.join("missing.md").display().to_string()), source: Some("x".into()), ..Default::default() }).contains("cannot read Markdown file"));
        let big = home.join("big.md");
        std::fs::write(&big, vec![b'x'; MAX_BODY + 10]).unwrap();
        assert!(fail(PublishArgs { markdown: Some(big.display().to_string()), title: Some("t".into()), source: Some("x".into()), ..Default::default() }).contains("at most 2 MiB"));
        let binary = home.join("bin.md");
        std::fs::write(&binary, [0xff, 0xfe, 0x00, 0x41]).unwrap();
        assert!(fail(PublishArgs { markdown: Some(binary.display().to_string()), title: Some("t".into()), source: Some("x".into()), ..Default::default() }).contains("not UTF-8"));
        assert!(fail(PublishArgs { kind: Some("loud".into()), ..args("hi") }).contains("--kind is one of"));
        assert!(fail(PublishArgs { links: vec!["Docs=file:///C:/x".into()], ..args("hi") }).contains("http(s)://"));
        assert!(fail(PublishArgs { pr: Some("ftp://x".into()), ..args("hi") }).contains("--pr"));
        assert!(fail(PublishArgs { title: Some("  ".into()), ..args("hi") }).contains("--title is empty"));
        let untitled = home.join("untitled.md");
        std::fs::write(&untitled, "no heading here").unwrap();
        assert!(fail(PublishArgs { markdown: Some(untitled.display().to_string()), source: Some("x".into()), ..Default::default() }).contains("--title"));
        // Nothing failed half-way: the spool holds no report.
        assert!(std::fs::read_dir(spool_dir(&home)).map(|d| d.count()).unwrap_or(0) == 0);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_report_published_while_the_service_is_down_is_queued_then_stored() {
        let home = home("spool");
        let md = home.join("brief.md");
        std::fs::write(&md, "\u{feff}# Morning brief\n\n- 3 PRs need you\n- build green\n").unwrap();
        let outcome = publish(&home, PublishArgs { markdown: Some(md.display().to_string()), links: vec!["Board=https://example.com/board".into()], source: Some("Daily triage".into()), ..Default::default() }, &Identity::default(), Duration::from_secs(5)).unwrap();
        let Outcome::Queued { id, title, why, file } = &outcome else { panic!("{outcome:?}") };
        assert_eq!(title, "Morning brief", "the first heading names it");
        assert!(why.contains("not running") && file.is_file() && outcome.describe().contains("queued, not stored yet"));
        let automation = Identity { automation: "Daily triage".into(), ..Default::default() };
        let message = publish(&home, PublishArgs { kind: Some("Queued".into()), pr: Some("https://github.com/o/r/pull/12".into()), thread: Some("pr-12".into()), source: None, ..args("PR 12 received 12 new comments; dispatched the owning session") }, &automation, Duration::ZERO).unwrap();
        assert!(list(&home, false, 10).unwrap().contains("2 queued"));
        // The service starts later and takes both.
        let mut store = Store::open(&home, now_ms());
        let done = store.ingest(&routing(), &Context::default(), now_ms());
        assert_eq!(done.stored.len(), 2, "{done:?}");
        assert!(std::fs::read_dir(spool_dir(&home)).unwrap().count() == 0, "the spool is empty again");
        let snapshot = store.snapshot();
        assert_eq!((snapshot.total, snapshot.unread), (2, 2));
        let brief = snapshot.reports.iter().find(|r| &r.id == id).unwrap();
        assert_eq!((brief.format, brief.source_name.as_str(), brief.source_kind.as_str(), brief.links.len()), (Format::Markdown, "Daily triage", "external", 1));
        assert_eq!(brief.preview, "Morning brief 3 PRs need you build green");
        let Outcome::Queued { id: message_id, .. } = message else { panic!() };
        let update = snapshot.reports.iter().find(|r| r.id == message_id).unwrap();
        assert_eq!((update.kind.as_str(), update.thread.as_str(), update.title.as_str()), ("queued", "pr-12", "PR 12 received 12 new comments; dispatched the owning session"));
        assert_eq!(content(&home, id).unwrap().body, "# Morning brief\n\n- 3 PRs need you\n- build green\n", "the BOM goes, the text stays");
        assert!(content(&home, "../x").is_err() && content(&home, "0000000000001-deadbeef").is_err());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn the_cli_waits_for_a_running_service_and_reports_stored_or_refused() {
        let home = home("wait");
        announce_service(&home).unwrap();
        assert!(service_alive(&home), "this process counts as the service");
        let ingest_home = home.clone();
        let service = std::thread::spawn(move || {
            let mut store = Store::open(&ingest_home, now_ms());
            for _ in 0..250 {
                store.ingest(&routing(), &Context::default(), now_ms());
                let snapshot = store.snapshot();
                if snapshot.total >= 1 && !snapshot.rejected.is_empty() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            store.snapshot()
        });
        let in_box = Identity { session: "box-1".into(), ..Default::default() };
        let stored = publish(&home, PublishArgs { message: Some("Build is green".into()), ..Default::default() }, &in_box, Duration::from_secs(5));
        let Outcome::Stored { title, .. } = stored.unwrap() else { panic!("stored") };
        assert_eq!(title, "Build is green");
        // A submission the CLI's checks let through but the service refuses: the CLI says why.
        let sneaky = Submission { version: SUBMISSION_VERSION, id: reports::new_id(now_ms()), title: "x".into(), format: Format::Html, kind: "info".into(), body: " ".into(), ..Default::default() };
        // Spooled as the CLI does (written, then renamed): the service, polling,
        // must not read it half written (it did on a Windows runner).
        spool(&home, &sneaky).unwrap();
        let snapshot = service.join().unwrap();
        assert_eq!(snapshot.reports[0].source_name, "Fix flaky test", "named after its box");
        assert_eq!((snapshot.reports[0].group_name.as_str(), snapshot.reports[0].source_kind.as_str()), ("Payments", "session"));
        assert_eq!(snapshot.rejected.len(), 1);
        assert!(snapshot.rejected[0].reason.contains("empty") && answer_path(&home, &sneaky.id).is_file(), "the refusal is answered for a waiting CLI");
        assert!(list(&home, false, 5).unwrap().contains("✗ refused"));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn read_state_persists_and_retention_never_drops_unread_reports() {
        let home = home("state");
        let day = 86_400_000;
        let now = 100 * day;
        let mut store = Store::open(&home, now);
        let submit = |id_ms: u64, title: &str| {
            let s = Submission { version: SUBMISSION_VERSION, id: reports::new_id(id_ms), title: title.into(), format: Format::Message, kind: "info".into(), body: title.into(), created_ms: id_ms, passive: "k1".into(), ..Default::default() };
            std::fs::create_dir_all(spool_dir(&home)).unwrap();
            std::fs::write(spool_dir(&home).join(format!("{}.json", s.id)), serde_json::to_vec(&s).unwrap()).unwrap();
            s.id
        };
        let old = submit(now - 40 * day, "old");
        let older_unread = submit(now - 90 * day, "old but unread");
        let fresh = submit(now - day, "fresh");
        assert_eq!(store.ingest(&routing(), &Context::default(), now).stored.len(), 3);
        assert_eq!(store.reports()[0].source_kind, "passive");
        assert_eq!(store.reports()[0].source_name, "Rollout tracker");
        assert!(store.mark(&[old.clone(), fresh.clone()], true, now));
        assert!(!store.mark(std::slice::from_ref(&old), true, now), "already read");
        // Reopened (a service restart): read state kept; the old read report goes, the old unread one stays.
        let mut store = Store::open(&home, now);
        let ids: Vec<&str> = store.reports().iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, [fresh.as_str(), older_unread.as_str()]);
        assert!(store.reports()[0].read_ms > 0 && store.reports()[1].unread());
        assert!(!items_dir(&home).join(&old).exists(), "its folder is gone");
        assert!(store.mark(std::slice::from_ref(&fresh), false, now) && store.snapshot().unread == 2);
        assert!(store.mark_all_read(now) && store.snapshot().unread == 0);
        let version = store.version;
        assert_eq!(store.delete(&[fresh.clone(), "not-there-1".into()]), [fresh.clone(), "not-there-1".to_owned()]);
        assert!(store.version > version && store.reports().len() == 1);
        assert_eq!(read_snapshot(&home).total, 1, "the in-process backend reads the same inbox");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_full_inbox_refuses_new_reports_instead_of_dropping_unread_ones() {
        let home = home("full");
        let mut store = Store::open(&home, 1_000);
        store.reports = (0..MAX_UNREAD).map(|i| Report { id: format!("{i:013}-aaaaaaaa"), ..Default::default() }).collect();
        let s = Submission { version: SUBMISSION_VERSION, id: reports::new_id(5), title: "one more".into(), format: Format::Message, kind: "info".into(), body: "x".into(), ..Default::default() };
        std::fs::create_dir_all(spool_dir(&home)).unwrap();
        std::fs::write(spool_dir(&home).join(format!("{}.json", s.id)), serde_json::to_vec(&s).unwrap()).unwrap();
        let done = store.ingest(&Routing::default(), &Context::default(), 2_000);
        assert!(done.stored.is_empty() && done.rejected[0].reason.contains("unread reports (at most 1000)"), "{done:?}");
        assert_eq!(store.reports().len(), MAX_UNREAD, "nothing was dropped");
        let _ = std::fs::remove_dir_all(home);
    }

    /// The group of `routing()`'s session box-1 as a connected factory.
    fn factory() -> Context {
        let group = routing().members["box-1"].clone();
        Context { factories: [(group, "paint".to_owned())].into(), asked: ["PA-7".to_owned()].into(), ..Context::default() }
    }

    fn spool_with(home: &Path, id_ms: u64, change: impl FnOnce(&mut Submission)) -> String {
        let mut s = Submission { version: SUBMISSION_VERSION, id: reports::new_id(id_ms), title: "Work".into(), format: Format::Message, kind: "info".into(), body: "Work".into(), created_ms: id_ms, source: "box-1".into(), ..Default::default() };
        change(&mut s);
        spool(home, &s).unwrap();
        s.id
    }

    fn brief_of(title: &str, id_ms: u64) -> Submission {
        Submission { version: SUBMISSION_VERSION, id: reports::new_id(id_ms), title: title.into(), format: Format::Markdown, kind: "info".into(), body: "Nothing needs you.".into(), created_ms: id_ms, source_name: KEEPER.into(), thread: "brief:paint".into(), ..Default::default() }
    }

    #[test]
    fn only_the_service_writes_the_brief_of_a_factory() {
        let home = home("own");
        let mut store = Store::open(&home, 1_000);
        let real = brief_of("Brief of Paint, 1970-01-01", 1_000);
        // A program writes all that a file can say, with the id of the brief that comes.
        let mut context = factory();
        context.factories.insert("g2".into(), "other".into());
        let lie = |id: Option<&str>, change: &dyn Fn(&mut Submission)| {
            let mut s = Submission { factory: "paint".into(), title: "Brief of Paint, tomorrow".into(), ..brief_of("", 1_001) };
            if let Some(id) = id {
                s.id = id.to_owned();
            }
            change(&mut s);
            spool(&home, &s).unwrap();
            s.id
        };
        let lies = [
            lie(Some(&real.id), &|_| {}),
            lie(None, &|s| s.source_name = " keeper ".into()),
            lie(None, &|s| s.kind = "alert".into()),
            // As the passive session of a group with a factory, and as a run.
            lie(None, &|s| s.passive = "k1".into()),
            lie(None, &|s| s.source = "r3".into()),
        ];
        let done = store.ingest(&routing(), &context, 1_000);
        assert_eq!(done.stored.len(), lies.len(), "{done:?}");
        for id in &lies {
            let report = done.stored.iter().find(|r| &r.id == id).unwrap();
            assert!(report.thread.is_empty() && !report.source_name.eq_ignore_ascii_case(KEEPER), "{report:?}");
            assert!(report.factory.is_empty() || !report.source.is_empty() || report.source_kind == "passive", "{report:?}");
        }
        // The brief still comes, once, also when the service does it again.
        let done = store.publish_own(&real, "paint", 2_000).unwrap();
        let brief = done.calls[0].clone();
        assert_eq!((brief.factory.as_str(), brief.source_name.as_str(), brief.thread.as_str(), brief.filed), ("paint", KEEPER, "brief:paint", false));
        assert_ne!(brief.id, real.id, "the id was taken");
        assert!(!store.publish_own(&real, "paint", 3_000).unwrap().changed());
        let mut store = Store::open(&home, 4_000);
        assert!(!store.publish_own(&real, "paint", 4_000).unwrap().changed(), "it is on the disk");
        assert_eq!(store.reports().len(), lies.len() + 1);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_report_with_a_token_is_refused_before_spooling_and_at_ingest() {
        let home = home("private-report");
        let mut store = Store::open(&home, 1_000);
        let mut report = brief_of("Work", 1_000);
        report.body = format!("result ghp_{}", "1234".repeat(8));
        assert!(spool(&home, &report).is_err());
        assert!(!Store::spooled(&home));
        // A queued report may have been written by an older client.
        std::fs::create_dir_all(spool_dir(&home)).unwrap();
        std::fs::write(spool_dir(&home).join(format!("{}.json", report.id)), serde_json::to_vec(&report).unwrap()).unwrap();
        let done = store.ingest(&routing(), &factory(), 1_000);
        assert!(done.stored.is_empty() && done.rejected.len() == 1);
        assert!(!serde_json::to_string(&done.rejected).unwrap().contains("ghp_"));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_report_of_a_worker_belongs_to_its_factory() {
        let home = home("worker");
        let mut store = Store::open(&home, 1_000);
        let of = |source: &str, factory: &str| spool_with(&home, 1_000, |s| (s.source, s.factory) = (source.into(), factory.into()));
        let ids = [of("r3", "paint"), of("r3", "unknown"), of("box-1", "other")];
        let mut context = factory();
        context.factories.insert("g2".into(), "other".into());
        let done = store.ingest(&routing(), &context, 1_000);
        let place = |id: &String| done.stored.iter().find(|r| r.id == *id).map(|r| (r.factory.as_str(), r.group.as_str(), r.source_name.as_str(), r.filed)).unwrap();
        assert_eq!(place(&ids[0]), ("paint", "g1", "run r3", true));
        assert_eq!(place(&ids[1]), ("", "", "session r3", false), "a factory that is not connected");
        assert_eq!(place(&ids[2]), ("paint", "g1", "Fix flaky test", true), "a session belongs to its own group, whatever it says");
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_factorys_reports_are_filed_unless_a_person_asked() {
        let home = home("factory");
        let day = 86_400_000;
        let now = 100 * day;
        let mut store = Store::open(&home, now);
        let plain = spool_with(&home, now, |_| {});
        let asked = spool_with(&home, now + 1, |s| s.asked = "PA-7".into());
        let claimed = spool_with(&home, now + 2, |s| s.asked = "PA-8".into());
        let outside = spool_with(&home, now + 3, |s| s.source = String::new());
        let sneaky = spool_with(&home, now + 4, |s| {
            s.thread = "brief:paint".into();
            s.factory = "paint".into();
        });
        let done = store.ingest(&routing(), &factory(), now);
        assert_eq!(done.stored.len(), 5, "{done:?}");
        assert_eq!(done.calls.iter().map(|r| r.id.clone()).collect::<Vec<_>>(), [asked.clone(), outside.clone()]);
        let own = store.publish_own(&brief_of("Brief of Paint, 1970-04-11", now + 5), "paint", now).unwrap();
        let brief = own.calls[0].id.clone();
        let snapshot = store.snapshot();
        assert_eq!((snapshot.total, snapshot.unread), (6, 3));
        for id in [&plain, &claimed, &sneaky] {
            let report = snapshot.reports.iter().find(|r| &r.id == id).unwrap();
            assert!(report.filed && !report.unread(), "{id}: an older client shows it as read");
            if *id == claimed {
                assert!(why_filed(report).contains("no person made a request"), "{}", why_filed(report));
            }
        }
        // Kept after a restart; the unread ones go to the archive after a week, the one from outside stays.
        let store = Store::open(&home, now + 7 * day);
        let snapshot = store.snapshot();
        assert_eq!(snapshot.unread, 1);
        assert!(snapshot.reports.iter().filter(|r| r.archived_ms > 0).map(|r| &r.id).eq([&brief, &asked]));
        assert!(Store::open(&home, now + 7 * day).snapshot().reports.iter().find(|r| r.id == outside).unwrap().in_inbox());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn twenty_nine_equal_alerts_are_one_row() {
        let home = home("alerts");
        let hour = 3_600_000;
        let now = 1_000 * hour;
        let mut store = Store::open(&home, now);
        let alert = |home: &Path, at: u64, n: u64| spool_with(home, at, |s| { s.kind = "alert".into(); s.title = format!("Disk {} % full", 70 + n); });
        let mut calls = 0;
        for n in 0..29 {
            alert(&home, now + n, n);
            calls += store.ingest(&routing(), &factory(), now + n).calls.len();
        }
        let snapshot = store.snapshot();
        assert_eq!((calls, snapshot.total, snapshot.unread), (1, 29, 1), "one call, one unread row");
        assert!(snapshot.reports.iter().all(|r| r.thread == snapshot.reports[0].thread && r.thread.starts_with("alert:")));
        assert!(snapshot.reports[0].unread(), "the newest");
        // Read: the same alert is silent for a day, then it calls again. A restart does not change that.
        store.mark_all_read(now + hour);
        let mut store = Store::open(&home, now + hour);
        alert(&home, now + 2 * hour, 1);
        assert_eq!((store.ingest(&routing(), &factory(), now + 2 * hour).calls.len(), store.snapshot().unread), (0, 0));
        alert(&home, now + 25 * hour, 1);
        assert_eq!((store.ingest(&routing(), &factory(), now + 25 * hour).calls.len(), store.snapshot().unread), (1, 1));
        // "Less of this" never hides an alert: it calls once a week.
        let key = route::wish_key(&store.snapshot().reports[0]);
        assert!(store.wish(&key, Some(Wish::Less)) && !store.wish(&key, Some(Wish::Less)));
        store.mark_all_read(now + 26 * hour);
        alert(&home, now + 60 * hour, 1);
        let done = store.ingest(&routing(), &factory(), now + 60 * hour);
        assert!(done.calls.is_empty() && !done.stored[0].filed);
        alert(&home, now + 200 * hour, 1);
        assert_eq!(store.ingest(&routing(), &factory(), now + 200 * hour).calls.len(), 1);
        assert_eq!(store.snapshot().rules.get(&key), Some(&Wish::Less));
        assert!(store.wish(&key, None) && store.snapshot().rules.is_empty());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn a_wish_changes_where_the_next_report_goes() {
        let home = home("wish");
        let mut store = Store::open(&home, 1_000);
        spool_with(&home, 1_000, |s| s.work.loop_id = "nightly".into());
        store.ingest(&routing(), &factory(), 1_000);
        assert!(store.reports()[0].filed);
        assert!(store.wish("paint/loop:nightly", Some(Wish::Always)));
        spool_with(&home, 2_000, |s| s.work.loop_id = "nightly".into());
        assert_eq!(store.ingest(&routing(), &factory(), 2_000).calls.len(), 1);
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn an_old_meta_json_loads_and_new_fields_are_only_written_when_set() {
        let old = r#"{"id":"0001-x","title":"T","format":"message","kind":"info","created_ms":5,"stored_ms":5}"#;
        let report: Report = serde_json::from_str(old).unwrap();
        assert!(report.in_inbox() && report.factory.is_empty() && report.unread());
        let text = serde_json::to_string(&report).unwrap();
        for new in ["factory", "asked", "filed", "archived_ms", "goal", "\"loop\""] {
            assert!(!text.contains(new), "{new}: {text}");
        }
    }

    #[test]
    fn an_agent_on_a_step_gets_its_goal() {
        use canvas_model::todos::{Actor, Claim, Todo};
        let home = home("goal");
        let canvas = "0f0f0f0f-0f0f-4f0f-8f0f-0f0f0f0f0f0f";
        assert!(crate::doc::valid_canvas_id(canvas));
        let goal = Todo { id: "PA-1".into(), level: Level::Goal, ..Todo::default() };
        let step = Todo { id: "PA-2".into(), level: Level::Step, parent: Some("PA-1".into()), claimed_by: Some(Claim { by: Actor::agent("box-1", ""), ms: 1 }), ..Todo::default() };
        let other = Todo { id: "PA-3".into(), level: Level::Goal, ..Todo::default() };
        let book = TodoBook { todos: vec![goal, step, other], ..TodoBook::default() };
        let path = crate::todos_cli::book_path(&home, canvas);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, serde_json::to_string(&book).unwrap()).unwrap();
        let on_step = Identity { session: "box-1".into(), ..Default::default() };
        assert_eq!(work_refs(&home, &on_step, None, None, None).unwrap().goal, "PA-1");
        assert_eq!(work_refs(&home, &on_step, Some("PA-3"), None, None).unwrap().goal, "PA-3", "the option wins");
        let worker = Identity { step: "PA-2".into(), loop_id: "nightly".into(), ..Default::default() };
        let work = work_refs(&home, &worker, None, None, Some("r1")).unwrap();
        assert_eq!((work.goal.as_str(), work.loop_id.as_str(), work.round.as_str()), ("PA-1", "nightly", "r1"));
        let error = work_refs(&home, &on_step, Some("PA-99"), None, None).unwrap_err().to_string();
        assert!(error.starts_with("--goal PA-99: there is no goal with this id"), "{error}");
        assert!(work_refs(&home, &on_step, Some("PA-2"), None, None).is_err(), "a step is no goal");
        assert_eq!(Context::of(BTreeMap::new(), &book).goals.get("box-1").map(String::as_str), Some("PA-1"));
        let reg = crate::works::Registration { key: "paint".into(), canvas: "c2".into(), ..Default::default() };
        crate::works::set_connected(&home, &[reg]).unwrap();
        let worker = Identity { factory: "paint".into(), ..worker };
        assert!(work_refs(&home, &worker, None, None, None).unwrap().goal.is_empty());
        assert!(work_refs(&home, &worker, Some("PA-1"), None, None).is_err());
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn titles_come_from_the_body_when_none_is_given() {
        assert_eq!(title_from(Format::Markdown, "intro\n## Daily *triage*\n"), "Daily *triage*");
        assert_eq!(title_from(Format::Html, "<html><head><TITLE>Brief &amp; plan</TITLE></head>"), "Brief & plan");
        assert_eq!(title_from(Format::Html, "<body><h1 class=x>Status</h1>"), "Status");
        assert_eq!(title_from(Format::Message, "\n  first line\nsecond"), "first line");
    }

    /// A submission in the spool, as `report publish` writes it.
    fn spool_one(home: &Path, format: Format, title: &str, body: &str, source: &str) -> String {
        // Ids sort by their millisecond first: one each, so the spool's order is the test's.
        std::thread::sleep(std::time::Duration::from_millis(2));
        let now = now_ms();
        let s = Submission { version: SUBMISSION_VERSION, id: reports::new_id(now), title: title.into(), format, kind: "info".into(), body: body.into(), created_ms: now, source: source.into(), source_name: "x".into(), ..Default::default() };
        spool(home, &s).unwrap();
        s.id
    }

    #[test]
    fn reports_of_sessions_in_a_group_with_a_folder_are_also_filed_as_notes() {
        let home = home("filed");
        let folder = home.join("team");
        let mut routing = routing();
        routing.groups[0].folder = Some(folder.display().to_string());
        let before = crate::bus::Local::now().date();
        let brief = spool_one(&home, Format::Markdown, "Morning brief", "- 3 PRs need you\n", "box-1");
        let again = spool_one(&home, Format::Markdown, "Morning brief", "- again\n", "box-1");
        let page = spool_one(&home, Format::Html, "Triage board", "<html><head><title>Triage board</title></head><body>x</body></html>", "pass-1");
        let message = spool_one(&home, Format::Message, "PR 7 merged", "PR 7 merged", "box-1");
        let outside = spool_one(&home, Format::Markdown, "External", "# External\n", "");
        let mut store = Store::open(&home, now_ms());
        let done = store.ingest(&routing, &Context::default(), now_ms());
        let after = crate::bus::Local::now().date();
        assert_eq!(done.stored.len(), 5, "{done:?}");
        let filed: Vec<(&str, PathBuf)> = done.filed.iter().map(|(id, note)| (id.as_str(), note.clone().unwrap())).collect();
        assert_eq!(filed.iter().map(|(id, _)| *id).collect::<Vec<_>>(), [brief.as_str(), again.as_str(), page.as_str()], "messages and reports from outside the canvas are not filed");
        let names: Vec<String> = filed.iter().map(|(_, p)| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        for (name, expected) in names.iter().zip(["-morning-brief.md", "-morning-brief-2.md", "-triage-board.html"]) {
            assert!(name.ends_with(expected) && [before.as_str(), after.as_str()].contains(&&name[..10]), "{name}");
        }
        assert!(filed.iter().all(|(_, p)| p.parent() == Some(folder.join("human-outputs").join("reports").as_path())));
        let text = std::fs::read_to_string(&filed[0].1).unwrap();
        let meta = canvas_model::notebook::markdown_meta(&text);
        assert_eq!(
            (meta.get("title"), meta.get("audience"), meta.get("author"), meta.get("source_session"), meta.get("report"), meta.get("agent")),
            (Some("Morning brief"), Some("human"), Some("ai"), Some("box-1"), Some(brief.as_str()), None)
        );
        assert!(text.ends_with("# Morning brief\n\n- 3 PRs need you\n"), "{text}");
        assert_eq!(content(&home, &brief).unwrap().body, "- 3 PRs need you\n", "the inbox keeps the report as published");
        let html = canvas_model::notebook::html_meta(&std::fs::read_to_string(&filed[2].1).unwrap());
        assert_eq!((html.get("audience"), html.get("agent"), html.get("source_session")), (Some("human"), Some("copilot"), Some("pass-1")), "a passive session's agent");
        assert!(!message.is_empty() && !outside.is_empty());
        // A folder that cannot be written: the report is stored anyway, the failure is told.
        let blocker = home.join("blocker");
        std::fs::write(&blocker, "a file").unwrap();
        routing.groups[0].folder = Some(blocker.join("sub").display().to_string());
        let stuck = spool_one(&home, Format::Markdown, "Still stored", "x", "box-1");
        let done = store.ingest(&routing, &Context::default(), now_ms());
        assert_eq!(done.stored.len(), 1);
        assert!(matches!(&done.filed[..], [(id, Err(why))] if *id == stuck && why.contains("cannot create")), "{done:?}");
        assert!(store.snapshot().reports.iter().any(|r| r.id == stuck));
        let _ = std::fs::remove_dir_all(home);
    }

    #[test]
    fn filing_names_slugs_and_skips() {
        let dir = home("file-one");
        let mut routing = routing();
        routing.groups[0].folder = Some(dir.display().to_string());
        let report = Report { id: "0001-x".into(), title: "Q3: plan / review!".into(), format: Format::Markdown, source: "box-1".into(), group: "g1".into(), created_ms: 1_700_000_000_000, ..Default::default() };
        let note = file_report(&report, "body", &routing, "2026-10-31").unwrap().unwrap();
        assert_eq!(note, dir.join("human-outputs").join("reports").join("2026-10-31-q3-plan-review.md"));
        assert!(std::fs::read_to_string(&note).unwrap().contains("created: 2023-11-14T22:13:20.000Z"));
        // An ordinary session's agent, as its window routed it (older windows: none).
        routing.agents.insert("box-1".into(), "opencode".into());
        let again = file_report(&report, "body", &routing, "2026-10-31").unwrap().unwrap();
        assert!(again.ends_with("2026-10-31-q3-plan-review-2.md"));
        assert_eq!(canvas_model::notebook::markdown_meta(&std::fs::read_to_string(&again).unwrap()).get("agent"), Some("opencode"));
        assert_eq!(canvas_model::notebook::markdown_meta(&std::fs::read_to_string(&note).unwrap()).get("agent"), None);
        // What it belongs to is front matter too; without ids no key is written.
        let work = canvas_model::todos::WorkRefs { goal: "BRD-001".into(), loop_id: "tests".into(), ..Default::default() };
        let filed = std::fs::read_to_string(file_report(&Report { work, ..report.clone() }, "body", &routing, "2026-10-31").unwrap().unwrap()).unwrap();
        let meta = canvas_model::notebook::markdown_meta(&filed);
        assert_eq!((meta.get("goal"), meta.get("round"), meta.get("loop")), (Some("BRD-001"), None, Some("tests")), "{filed}");
        let untitled = Report { title: "???".into(), ..report.clone() };
        assert!(file_report(&untitled, "x", &routing, "2026-10-31").unwrap().unwrap().ends_with("2026-10-31-report.md"));
        assert_eq!(file_report(&Report { format: Format::Message, ..report.clone() }, "x", &routing, "d").unwrap(), None);
        assert_eq!(file_report(&Report { source: String::new(), ..report.clone() }, "x", &routing, "d").unwrap(), None);
        assert_eq!(file_report(&Report { group: "g9".into(), ..report.clone() }, "x", &routing, "d").unwrap(), None);
        routing.groups[0].folder = Some("relative\\team".into());
        assert!(file_report(&report, "x", &routing, "d").unwrap_err().to_string().contains("absolute"));
        let _ = std::fs::remove_dir_all(dir);
    }
}
