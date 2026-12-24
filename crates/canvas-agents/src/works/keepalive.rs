//! Factory helpers, separate from the workers: programs that run as long as
//! the factory does (`helpers:`), also in a pause. Each has a run folder of its
//! own in `helpers/`, so it lives through a restart of the service, and the
//! next service finds it again.
//!
//! The host calls [`tick`] on the factory thread, with the lock of the engine,
//! after each decision, and [`stop_all`] for a stop, before a disconnect and
//! after a handover. The emergency stop calls it without a service. What is
//! wrong with a helper is a fact for the next decision (`Facts::helpers`).

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use canvas_model::works::keeper::spec::{EngineFile, HelperSpec, Program};
use canvas_model::works::keeper::state::{Engine, Facts, KeeperState, Stop};
use canvas_model::works::keeper::{HOUR, MIN, SECOND, trust};
use canvas_sys::process;
use serde::{Deserialize, Serialize};

use super::spawn::{self, Claim};
use super::tree::Proc;
use super::{Registration, args, store, world};

const VERSION: u32 = 1;
const FOLDERS: &str = "helpers";

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Record {
    approval: String,
    command: String,
    starts: Vec<u64>,
    retry: Option<u64>,
    held: bool,
    unknown: bool,
    stopping: bool,
    attempt: Option<u64>,
    last_log: Option<u64>,
    since: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Life { Gone, Pending, Live, Unknown }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action { Nothing, Start, Stop, Alert }

#[derive(Clone, Copy)]
struct Wanted<'a> {
    approval: &'a str,
    command: &'a str,
    limit: u32,
    manual: bool,
}

// The Keeper's active clock already caps each tick and excludes time away.
fn decide(mut rec: Record, life: Life, active_ms: u64, wanted: Option<Wanted<'_>>, stop: Stop) -> (Record, Action) {
    let wanted = wanted.filter(|_| !matches!(stop, Stop::Now | Stop::Emergency));
    let changed = wanted.is_none_or(|w| w.command != rec.command);
    if life == Life::Unknown {
        let first = !rec.unknown;
        rec.unknown = true;
        rec.stopping |= changed;
        return (rec, if first { Action::Alert } else { Action::Nothing });
    }
    rec.unknown = false;
    if life != Life::Gone && (rec.stopping || changed) {
        rec.stopping = true;
        return (rec, Action::Stop);
    }
    let ended = life == Life::Gone && rec.attempt.is_some();
    if ended {
        rec.last_log = rec.attempt.take();
    }
    rec.stopping = false;
    let Some(w) = wanted else { return (rec, Action::Nothing) };
    let reset = rec.approval != w.approval || changed || w.manual;
    if reset {
        rec.approval = w.approval.into();
        rec.command = w.command.into();
        rec.starts.clear();
        rec.retry = None;
        rec.held = false;
    }
    if rec.held || life == Life::Pending {
        return (rec, Action::Nothing);
    }
    if life == Life::Live {
        if active_ms.saturating_sub(rec.since) >= HOUR {
            rec.starts.clear();
        }
        return (rec, Action::Nothing);
    }
    rec.starts.retain(|at| active_ms.saturating_sub(*at) < HOUR);
    if rec.starts.len() >= w.limit as usize {
        rec.held = true;
        return (rec, Action::Alert);
    }
    if ended && !reset {
        let delay = match rec.starts.len() { 0 | 1 => 10 * SECOND, 2 => MIN, _ => 10 * MIN };
        rec.retry = Some(active_ms.saturating_add(delay));
        return (rec, Action::Nothing);
    }
    if rec.retry.is_some_and(|at| active_ms < at || at == u64::MAX) {
        return (rec, Action::Nothing);
    }
    rec.retry = None;
    rec.since = active_ms;
    rec.starts.push(active_ms);
    (rec, Action::Start)
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Book {
    version: u32,
    #[serde(default)]
    next: u64,
    #[serde(default)]
    records: BTreeMap<String, Record>,
}

fn folder(dir: &Path, n: u64) -> PathBuf {
    dir.join(FOLDERS).join(format!("h{n}"))
}

/// The launcher may have been delayed after preparation. Only the current
/// attempt for this helper and this approved command may enter the program.
pub(super) fn permitted(factory: &Path, path: &Path, spec: &spawn::RunSpec) -> Result<(), String> {
    let book: Book = store::exact(&factory.join("helpers.json"), VERSION).ok_or("no current helper record")?;
    let (id, rec) = book.records.iter().find(|(_, rec)| rec.attempt.is_some_and(|n| folder(factory, n) == path)).ok_or("the helper attempt ended")?;
    let approval = world::trust(factory).0.get()?.filter(|a| a.fingerprint == rec.approval).ok_or("the helper approval changed")?;
    let group = Path::new(&spec.cwd);
    let (live, hashes, _) = world::to_approve(group)?;
    let now = trust::effective(&live, Some(&approval), &hashes);
    let helper = now.file.more.helpers.iter().find(|h| &h.id == id && approval.file.more.helpers.contains(h)).ok_or("the helper changed")?;
    let words = args::small_program(group, path, &helper.program)?;
    if rec.stopping || rec.held || rec.unknown || words.first() != Some(&spec.program) || words[1..] != spec.args || spec.never_stop != now.file.more.never_stop {
        return Err("the helper is no longer ready".into());
    }
    Ok(())
}

fn check_folder(path: &Path) -> io::Result<()> {
    let meta = path.symlink_metadata()?;
    if meta.is_dir() && super::retention::plain(&meta) { Ok(()) } else { Err(io::Error::other("unknown helper folder")) }
}

// Never signal a pid from a file. Only the runner in this folder can stop
// its child. A late runner must lose the claim before we replace it.
fn observe(dir: &Path, expire: bool) -> io::Result<Life> {
    check_folder(dir)?;
    let claim = spawn::read::<Claim>(&dir.join(spawn::CLAIM))?;
    let live = spawn::read::<Claim>(&spawn::record_path(dir))?;
    let Some(claim) = claim else {
        if live.is_some() || dir.join(spawn::CHILD).try_exists()? {
            return Ok(Life::Unknown);
        }
        if expire && spawn::claim(dir, &Claim { v: spawn::VERSION, void: true, ..Claim::default() })? {
            return Ok(Life::Gone);
        }
        return Ok(Life::Pending);
    };
    if claim.v != spawn::VERSION || live.as_ref().is_some_and(|other| other != &claim) {
        return Ok(Life::Unknown);
    }
    if claim.void && claim.pid == 0 && live.is_none() && !dir.join(spawn::CHILD).try_exists()? {
        return Ok(Life::Gone);
    }
    if claim.void || claim.pid <= 1 || claim.identity.is_empty() {
        return Ok(Life::Unknown);
    }
    match process::life(claim.pid, &claim.identity) {
        process::Life::Unknown => return Ok(Life::Unknown),
        process::Life::Runs if live.is_some() => return Ok(Life::Live),
        process::Life::Runs => {
            // The runner removes its live record just before exiting.
            let ending = dir.join(spawn::RESULT).try_exists()?;
            return Ok(if expire && !ending { Life::Unknown } else { Life::Pending });
        }
        process::Life::Gone => {}
    }
    // A result comes after the entire tree ended. Without one, require
    // evidence that nothing survived a runner crash.
    let child = spawn::read::<Proc>(&dir.join(spawn::CHILD))?;
    if child.as_ref().is_some_and(|p| !p.gone()) || spawn::tree_of(dir)?.iter().any(|p| !p.kept && !p.gone()) || !super::helpers::all_gone(dir)? {
        return Ok(Life::Unknown);
    }
    if child.is_none() && spawn::read::<spawn::RunResult>(&dir.join(spawn::RESULT))?.is_none() {
        return Ok(Life::Unknown);
    }
    Ok(Life::Gone)
}

fn request_stop(dir: &Path) -> io::Result<()> {
    check_folder(dir)?;
    let stop = dir.join(super::STOP);
    if stop.try_exists()? { Ok(()) } else { canvas_sys::fs::write_private(&stop, b"stop\n") }
}

/// [`stop_all`] for at most `limit`; says what still lives.
pub(super) fn end_all(dir: &Path, limit: Duration) -> Result<(), String> {
    let end = Instant::now() + limit;
    loop {
        let why = match stop_all(dir) {
            Ok(true) => return Ok(()),
            Ok(false) => "it does not end".to_owned(),
            Err(e) => e.to_string(),
        };
        if Instant::now() >= end {
            return Err(format!("A helper program can still run: {why}. Its folder: {}", dir.join(FOLDERS).display()));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// The folders of all helpers, also of those that ended.
pub(super) fn folders(dir: &Path) -> io::Result<Vec<PathBuf>> {
    spawn::entries(&dir.join(FOLDERS))
}

/// Also works without the engine or a readable book. True when all ended.
pub(super) fn stop_all(dir: &Path) -> io::Result<bool> {
    let mut done = true;
    let mut error = None;
    let root = dir.join(FOLDERS);
    if root.try_exists()? {
        check_folder(&root)?;
    }
    for path in spawn::entries(&root)? {
        let end = || -> io::Result<bool> {
            let name = path.file_name().and_then(|name| name.to_str()).unwrap_or_default();
            if name.strip_prefix('h').and_then(|n| n.parse::<u64>().ok()).is_none() {
                return Err(io::Error::other("unknown helper name"));
            }
            let seen = observe(&path, true);
            if matches!(seen, Ok(Life::Gone)) {
                return Ok(true);
            }
            request_stop(&path)?;
            seen.map(|_| false)
        };
        match end() {
            Ok(over) => done &= over,
            Err(e) => error = Some(e),
        }
    }
    for record in live_records(dir)? {
        if !dir.join(FOLDERS).join(record.file_stem().unwrap_or_default()).is_dir() {
            return Err(io::Error::other("A live helper has no folder."));
        }
    }
    error.map_or(Ok(done), Err)
}

fn live_records(dir: &Path) -> io::Result<Vec<PathBuf>> {
    Ok(spawn::entries(&dir.join(spawn::LIVE))?.into_iter().filter(|p| p.extension().is_some_and(|e| e == "helper")).collect())
}

#[derive(Default)]
pub(super) struct Report {
    /// By helper, as long as it is so.
    pub wrong: BTreeMap<String, String>,
    pub errors: Vec<String>,
}

struct Factory<'a> {
    home: &'a Path,
    reg: &'a Registration,
    dir: PathBuf,
}

impl Factory<'_> {
    fn prepare(&self, path: &Path, helper: &HelperSpec, file: &EngineFile, fingerprint: &str) -> Result<(), String> {
        let folder = Path::new(&self.reg.folder);
        // Recheck the script after the intent was saved, as for a worker.
        let approval = world::trust(&self.dir).0.get()?.filter(|a| a.fingerprint == fingerprint).ok_or("The approval changed.")?;
        let (live, hashes, _) = world::to_approve(folder)?;
        let now = trust::effective(&live, Some(&approval), &hashes);
        if !now.file.more.helpers.contains(helper) || now.file.more.never_stop != file.more.never_stop {
            return Err("The helper changed before it could start.".into());
        }
        let program = Program { program: helper.program.clone(), limit_ms: 0 };
        let mut spec = args::build(&args::RunCtx {
            home: self.home, key: &self.reg.key, dir: path, folder, file, role: Default::default(),
            agent: None, program: Some(&program), settings: &Default::default(), stage: None,
            loop_id: None, item: None, round: None, resume: None, read_only: false,
        })?;
        spec.limit_ms = 0;
        spawn::prepare(path, &spec, "").map_err(|e| e.to_string())
    }
}

/// One writer, under the factory lock. Never take an older intent: the
/// missing one could own a live process.
pub(super) fn tick(home: &Path, reg: &Registration, exe: &Path, state: &KeeperState, facts: &Facts, manual: bool) -> Result<Report, String> {
    step(home, reg, state, facts, manual, |path| spawn::start(exe, path))
}

fn step(home: &Path, reg: &Registration, state: &KeeperState, facts: &Facts, manual: bool, mut start: impl FnMut(&Path) -> io::Result<()>) -> Result<Report, String> {
    let factory = Factory { home, reg, dir: super::dir(home, &reg.key) };
    let dir = &factory.dir;
    let path = dir.join("helpers.json");
    if facts.file.more.helpers.is_empty() && !super::is_there(&path) && !super::is_there(&dir.join(FOLDERS)) {
        return Ok(Report::default());
    }
    if super::is_there(&dir.join(FOLDERS)) {
        check_folder(&dir.join(FOLDERS)).map_err(|e| e.to_string())?;
    }
    let mut book = match store::load::<Book>(&path, VERSION) {
        store::Loaded::Good(book) => book,
        store::Loaded::Previous(_, why) | store::Loaded::Refused(why) => return Err(why),
        store::Loaded::None => {
            if !spawn::entries(&dir.join(FOLDERS)).map_err(|e| e.to_string())?.is_empty() || !live_records(dir).map_err(|e| e.to_string())?.is_empty() {
                return Err("The helper records are missing. Check the helper processes.".into());
            }
            Book { version: VERSION, next: 0, records: BTreeMap::new() }
        }
    };
    let mut report = Report::default();
    let stop = if state.emergency || super::is_there(&dir.join(super::STOP)) || super::is_there(&super::root(home).join(super::STOP)) {
        Stop::Emergency
    } else if matches!(state.engine, Engine::Stopped { .. } | Engine::HandedOver { .. }) || super::stop::now_files(dir, Path::new(&reg.folder)).iter().any(|p| super::is_there(p)) {
        Stop::Now
    } else {
        facts.stop
    };
    let approval = if facts.approved && !matches!(stop, Stop::Emergency | Stop::Now) {
        world::trust(dir).0.get().unwrap_or_else(|why| {
            report.errors.push(why);
            None
        })
    } else { None };
    let mut wanted = BTreeMap::new();
    if let Some(a) = &approval {
        for helper in &facts.file.more.helpers {
            let what = format!("helper {}", helper.id);
            if let Some(part) = a.parts.iter().find(|p| p.what == what)
                && a.file.more.helpers.contains(helper) {
                wanted.insert(helper.id.clone(), (helper, trust::fingerprint(std::slice::from_ref(part))));
            }
        }
    }
    let mut ids: Vec<_> = book.records.keys().cloned().collect();
    ids.extend(wanted.keys().filter(|id| !book.records.contains_key(*id)).cloned());
    let mut starts = Vec::new();
    let mut finished = Vec::new();
    let mut dirty = false;
    for id in ids {
        let previous = book.records.remove(&id).unwrap_or_default();
        let old = previous.attempt.map(|n| folder(dir, n));
        let want = wanted.get(&id).zip(approval.as_ref()).map(|((helper, command), a)| Wanted {
            approval: &a.fingerprint, command, limit: helper.restart, manual,
        });
        let life = old.as_ref().map_or(Life::Gone, |p| {
            let expire = want.is_none_or(|w| w.command != previous.command) || previous.stopping || state.active_ms.saturating_sub(previous.since) >= 10 * SECOND;
            observe(p, expire).unwrap_or(Life::Unknown)
        });
        let (mut rec, action) = decide(previous.clone(), life, state.active_ms, want, stop);
        if let Some(p) = &old {
            if life == Life::Gone {
                finished.push((p.clone(), previous.last_log));
            } else if rec.stopping && let Err(e) = request_stop(p) {
                report.errors.push(format!("Helper {id} could not be stopped: {e}"));
            }
        }
        if rec.unknown || rec.held {
            let text = if rec.unknown { format!("Helper {id} may still be running. Check its claim and processes.") }
                else { format!("Helper {id} reached its start limit in one hour. Pause and resume the factory to start it again.") };
            report.wrong.insert(id.clone(), text);
        }
        if action == Action::Start {
            book.next = book.next.checked_add(1).ok_or("No helper numbers left.")?;
            rec.attempt = Some(book.next);
            starts.push((id.clone(), folder(dir, book.next)));
        }
        dirty |= rec != previous;
        book.records.insert(id, rec);
    }
    // A restored older book must not start a copy of a missing entry.
    if !starts.is_empty() {
        for record in live_records(dir).map_err(|e| e.to_string())? {
            let known = book.records.values().filter_map(|rec| rec.attempt).any(|n| spawn::record_path(&folder(dir, n)) == record);
            if !known && !finished.iter().any(|(path, _)| spawn::record_path(path) == record) {
                return Err("A live helper is missing from the records. Check its processes.".into());
            }
        }
    }
    // An empty folder can be made void after a crash before spawn.
    if !starts.is_empty() && !super::is_there(&path) {
        store::save(&path, &Book { version: VERSION, next: 0, records: BTreeMap::new() }).map_err(|e| e.to_string())?;
    }
    for (_, path) in &starts {
        super::make_dir(path).map_err(|e| e.to_string())?;
        check_folder(path).map_err(|e| e.to_string())?;
        if !spawn::entries(path).map_err(|e| e.to_string())?.is_empty() || super::is_there(&spawn::record_path(path)) {
            return Err("This helper folder has already been used. Check its processes.".into());
        }
    }
    if dirty {
        store::save(&path, &book).map_err(|e| e.to_string())?;
    }
    for (path, last) in finished {
        spawn::forget(&path);
        // Keep the last log until its successor ends. Leave the claim so a
        // delayed runner can never reuse this folder.
        if let Some(n) = last && check_folder(&folder(dir, n)).is_ok() {
            let _ = std::fs::remove_file(folder(dir, n).join(spawn::LOG));
        }
    }
    for (id, path) in starts {
        let rec = &book.records[&id];
        let prepared = factory.prepare(&path, wanted[&id].0, &facts.file, &rec.approval);
        if let Err(why) = prepared.and_then(|()| start(&path).map_err(|e| e.to_string())) {
            report.errors.push(format!("Helper {id} could not start: {why}"));
            let _ = spawn::claim(&path, &Claim { v: spawn::VERSION, void: true, ..Claim::default() });
        }
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::{dir, runner, testing::Temp};
    use canvas_model::works::keeper::{Clock, decide::decide as keeper_decide};
    use canvas_sys::spawn::{CommandExt, DETACHED, NO_WINDOW};
    use std::process::{Child, Command, Stdio};

    const WANT: Wanted<'static> = Wanted { approval: "first", command: "tool", limit: 3, manual: false };

    fn advance(rec: &mut Record, life: Life, now: u64, want: Wanted<'_>) -> Action {
        let (next, action) = decide(std::mem::take(rec), life, now, Some(want), Stop::No);
        *rec = next;
        if action == Action::Start {
            rec.attempt = Some(1);
        }
        action
    }

    #[test]
    fn it_starts_again_after_its_end_with_a_back_off() {
        let want = Wanted { limit: 5, ..WANT };
        let (mut rec, mut at) = (Record::default(), 0);
        assert_eq!(advance(&mut rec, Life::Gone, at, want), Action::Start);
        for delay in [10 * SECOND, MIN, 10 * MIN] {
            at += 123;
            assert_eq!(advance(&mut rec, Life::Gone, at, want), Action::Nothing);
            at += delay;
            assert_eq!(advance(&mut rec, Life::Gone, at - 1, want), Action::Nothing);
            assert_eq!(advance(&mut rec, Life::Gone, at, want), Action::Start);
        }
        assert_eq!(advance(&mut rec, Life::Live, at + HOUR, want), Action::Nothing);
        assert!(rec.starts.is_empty());
        assert_eq!(advance(&mut rec, Life::Gone, at + HOUR, want), Action::Nothing);
        assert_eq!(advance(&mut rec, Life::Gone, at + HOUR + 10 * SECOND, want), Action::Start);
    }

    #[test]
    fn after_three_starts_in_an_hour_it_is_an_alert() {
        let mut rec = Record::default();
        for at in [0, 10 * SECOND, 70 * SECOND] {
            assert_eq!(advance(&mut rec, Life::Gone, at, WANT), Action::Start);
            assert_eq!(advance(&mut rec, Life::Live, at, WANT), Action::Nothing);
            let action = advance(&mut rec, Life::Gone, at, WANT);
            assert_eq!(action, if at == 70 * SECOND { Action::Alert } else { Action::Nothing });
        }
        let mut rec: Record = serde_json::from_slice(&serde_json::to_vec(&rec).unwrap()).unwrap();
        for at in [71 * SECOND, HOUR, 12 * HOUR] {
            assert_eq!(advance(&mut rec, Life::Gone, at, WANT), Action::Nothing);
            assert!(rec.held);
        }
        for want in [Wanted { manual: true, ..WANT }, Wanted { approval: "next", ..WANT }] {
            let mut again = rec.clone();
            assert_eq!(advance(&mut again, Life::Gone, 12 * HOUR, want), Action::Start);
            assert_eq!(again.starts, [12 * HOUR]);
        }
    }

    #[test]
    fn a_clock_that_jumps_starts_nothing_twice() {
        let (mut state, mut rec) = (KeeperState::default(), Record::default());
        assert_eq!(advance(&mut rec, Life::Gone, 0, WANT), Action::Start);
        assert_eq!(advance(&mut rec, Life::Gone, 0, WANT), Action::Nothing);
        for (wall_ms, mono_ms) in [(20 * HOUR, 20 * HOUR), (0, 0), (HOUR, 1), (0, 1)] {
            state = keeper_decide(&state, &Facts::default(), &Clock { wall_ms, mono_ms, offset_min: 0 }).0;
            assert_eq!(advance(&mut rec, Life::Gone, state.active_ms, WANT), Action::Nothing);
        }
        assert_eq!(advance(&mut rec, Life::Gone, 10 * SECOND, WANT), Action::Start);
        for at in [0, HOUR, 50 * HOUR] {
            assert_eq!(advance(&mut rec, Life::Pending, at, WANT), Action::Nothing);
            assert_eq!(advance(&mut rec, Life::Live, at, WANT), Action::Nothing);
        }
    }

    #[test]
    fn a_changed_command_stops_the_old_one_first() {
        let mut rec = Record::default();
        assert_eq!(advance(&mut rec, Life::Gone, 0, WANT), Action::Start);
        assert_eq!(decide(rec.clone(), Life::Live, 1, None, Stop::No).1, Action::Stop);
        let other = Wanted { command: "other", approval: "next", ..WANT };
        for life in [Life::Pending, Life::Live, Life::Live] {
            assert_eq!(advance(&mut rec, life, 1, other), Action::Stop);
            assert_eq!(rec.command, WANT.command);
        }
        assert_eq!(advance(&mut rec, Life::Gone, 2, other), Action::Start);
        assert_eq!(rec.command, other.command);
    }

    fn setup() -> (Temp, Registration, Facts) {
        let home = Temp::new("keepalive");
        let reg = Registration { key: "work".into(), folder: home.join("work").display().to_string(), ..Registration::default() };
        let path = Path::new(&reg.folder).join(".canvas");
        std::fs::create_dir_all(&path).unwrap();
        let command = serde_json::json!([std::env::current_exe().unwrap(), "works::small::tests::a_program_that_hangs", "--ignored", "--exact"]);
        std::fs::write(path.join(world::FILE), format!("name: work\nhelpers: [{{ id: watch, program: {command} }}]\n")).unwrap();
        let (file, hashes, _) = world::to_approve(Path::new(&reg.folder)).unwrap();
        let dir = dir(&home, &reg.key);
        std::fs::create_dir_all(&dir).unwrap();
        world::trust(&dir).0.change(None, |a| *a = Some(trust::Approval::default().renew(&file, &hashes, "you", 1))).unwrap();
        (home, reg, Facts { approved: true, file, ..Facts::default() })
    }

    fn claim(path: &Path, pid: u32) -> Claim {
        let own = Claim { v: spawn::VERSION, pid, identity: process::identity(pid).unwrap(), ..Claim::default() };
        assert!(spawn::claim(path, &own).unwrap() && spawn::record(path, &own).unwrap());
        own
    }

    #[test]
    fn a_delayed_helper_requires_its_own_saved_attempt_and_current_approval() {
        let (home, reg, facts) = setup();
        let factory = dir(&home, &reg.key);
        let mut pending = None;
        step(&home, &reg, &KeeperState::default(), &facts, false, |path| {
            pending = Some((path.to_owned(), spawn::spec_of(path)?));
            Ok(())
        }).unwrap();
        let (path, spec) = pending.unwrap();
        let may = || crate::works::last::permitted(&path, &spec).is_ok();
        assert!(may());
        let file = factory.join("helpers.json");
        let saved = std::fs::read(&file).unwrap();
        std::fs::copy(store::previous(&file), &file).unwrap();
        let lost = may();
        std::fs::write(file, saved).unwrap();
        world::trust(&factory).0.change(None, |a| *a = None).unwrap();
        assert_eq!((lost, may()), (false, false), "lost helper intent or revoked approval");
    }

    #[test]
    fn it_is_no_run_and_uses_no_place() {
        let (home, reg, facts) = setup();
        let state = KeeperState::default();
        let factory = dir(&home, &reg.key);
        let report = step(&home, &reg, &state, &facts, false, |path| {
            let spec = spawn::spec_of(path)?;
            assert_eq!(spec.cwd, reg.folder);
            assert!(spec.limit_ms == 0 && spec.item.is_none() && spec.stage.is_empty() && spec.check.is_none());
            claim(path, std::process::id());
            Ok(())
        }).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert!(spawn::may_live(&factory) && spawn::all(&factory).unwrap().is_empty());
        assert!(!factory.join("runs").exists());
        assert!(state.runs.is_empty() && state.budgets.is_empty() && state.resources.is_empty());
    }

    #[test]
    fn an_unreadable_claim_keeps_the_place_of_the_process_and_is_said() {
        let (home, reg, facts) = setup();
        let state = KeeperState::default();
        step(&home, &reg, &state, &facts, false, |path| std::fs::write(path.join(spawn::CLAIM), "{")).unwrap();
        for _ in 0..3 {
            let report = step(&home, &reg, &state, &facts, true, |_| panic!("started twice")).unwrap();
            assert!(report.wrong["watch"].contains("claim"));
        }
    }

    #[test]
    fn the_alert_survives_a_service_restart_and_a_person_can_try_again() {
        let (home, reg, facts) = setup();
        let mut starts = 0;
        for active_ms in [0, 0, 10 * SECOND, 10 * SECOND, 70 * SECOND, 70 * SECOND, HOUR, 2 * HOUR] {
            let state = KeeperState { active_ms, ..KeeperState::default() };
            let report = step(&home, &reg, &state, &facts, false, |_| {
                starts += 1;
                Err(io::Error::other("could not start"))
            }).unwrap();
            if active_ms >= HOUR {
                assert!(report.wrong["watch"].contains("start limit"));
            }
        }
        assert_eq!(starts, 3);
        let state = KeeperState { active_ms: 2 * HOUR, ..KeeperState::default() };
        let report = step(&home, &reg, &state, &facts, true, |_| {
            starts += 1;
            Ok(())
        }).unwrap();
        assert!(report.wrong.is_empty() && starts == 4);
    }

    #[test]
    fn a_late_runner_loses_the_expired_claim() {
        let temp = Temp::new("late");
        let path = folder(&temp, 1);
        std::fs::create_dir_all(&path).unwrap();
        assert_eq!(observe(&path, false).unwrap(), Life::Pending);
        assert_eq!(observe(&path, true).unwrap(), Life::Gone);
        assert!(!spawn::claim(&path, &Claim::default()).unwrap());
    }

    #[test]
    #[ignore = "the runner in a separate test process"]
    fn helper_runner() {
        if let Some(path) = canvas_common::env::var_os("TEST_HELPER_DIR") {
            assert_eq!(runner::run(Path::new(&path), false), 0);
        }
    }

    struct TestProcess(Child);

    impl Drop for TestProcess {
        fn drop(&mut self) {
            let _ = (self.0.kill(), self.0.wait());
        }
    }

    fn until(mut done: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < end, "the test process did not respond");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn running(home: &Path, reg: &Registration, facts: &Facts) -> (TestProcess, Proc) {
        let mut runner = None;
        let report = step(home, reg, &KeeperState::default(), facts, false, |path| {
            let child = Command::new(std::env::current_exe()?).args(["works::keepalive::tests::helper_runner", "--ignored", "--exact"])
                .env("TEST_HELPER_DIR", path).spawn_flags(DETACHED | NO_WINDOW).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()?;
            runner = Some(TestProcess(child));
            Ok(())
        }).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        let path = folder(&dir(home, &reg.key), 1).join(spawn::CHILD);
        until(|| path.is_file());
        let child: Proc = spawn::read(&path).unwrap().unwrap();
        assert!(child.runs());
        (runner.unwrap(), child)
    }

    #[test]
    fn one_copy_also_after_a_restart_of_the_service() {
        let (home, reg, facts) = setup();
        let (mut runner, child) = running(&home, &reg, &facts);
        let factory = dir(&home, &reg.key);
        let state = KeeperState { active_ms: MIN, ..KeeperState::default() };
        let report = step(&home, &reg, &state, &facts, false, |_| panic!("started twice")).unwrap();
        assert!(report.wrong.is_empty() && child.runs());
        assert_eq!(spawn::entries(&factory.join(FOLDERS)).unwrap().len(), 1);
        assert_eq!(observe(&folder(&factory, 1), true).unwrap(), Life::Live);
        stop_all(&factory).unwrap();
        until(|| runner.0.try_wait().unwrap().is_some());
        assert!(child.gone() && stop_all(&factory).unwrap());
    }

    #[test]
    fn stop_now_and_the_emergency_stop_end_it_and_a_pause_does_not() {
        for stop in [Stop::Now, Stop::Emergency] {
            let (home, reg, mut facts) = setup();
            let (mut runner, child) = running(&home, &reg, &facts);
            facts.stop = Stop::Pause;
            let state = KeeperState::default();
            step(&home, &reg, &state, &facts, false, |_| panic!("started twice")).unwrap();
            let path = folder(&dir(&home, &reg.key), 1);
            assert!(child.runs() && !path.join(crate::works::STOP).exists());
            if stop == Stop::Now {
                facts.stop = stop;
                step(&home, &reg, &state, &facts, false, |_| panic!("started while stopped")).unwrap();
            } else {
                crate::works::stop::set(&home, None).unwrap();
            }
            until(|| runner.0.try_wait().unwrap().is_some());
            assert!(child.gone());
            assert_eq!(observe(&path, true).unwrap(), Life::Gone);
        }
    }

    #[test]
    fn a_process_that_is_not_ours_is_not_stopped() {
        let (home, reg, facts) = setup();
        let mut other = TestProcess(Command::new(std::env::current_exe().unwrap()).args(["works::small::tests::a_program_that_hangs", "--ignored", "--exact"])
            .no_window().stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap());
        let state = KeeperState::default();
        step(&home, &reg, &state, &facts, false, |path| {
            claim(path, other.0.id());
            Ok(())
        }).unwrap();
        let factory = dir(&home, &reg.key);
        assert!(!stop_all(&factory).unwrap());
        assert!(other.0.try_wait().unwrap().is_none());
        let path = folder(&factory, 1);
        let wrong = Claim { v: spawn::VERSION, pid: other.0.id(), identity: "wrong".into(), ..Claim::default() };
        spawn::swap(&path.join(spawn::CLAIM), &wrong).unwrap();
        assert_eq!(observe(&path, true).unwrap(), Life::Unknown);
        assert!(!stop_all(&factory).unwrap());
        assert!(other.0.try_wait().unwrap().is_none());
    }
}
