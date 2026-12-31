// engine.rs: on the second thread (`works-clean` in host::step), after Schedule::due:
// super::retention::clean(&dir, &keep, &named, &ever, now_ms, &pass)

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::UNIX_EPOCH;

use canvas_model::works::keeper::spec::KeepSpec;
use canvas_model::works::keeper::state::{KeeperState, Outcome, Phase, STATE_VERSION};
use canvas_model::works::keeper::{Clock, DAY, HOUR, MIN};

use super::{helpers, record, spawn, store, tree::Proc};

/// Beside `runs`: a folder moves here in one step before its files go. So
/// `runs` never has a half-deleted one, whatever stops the service, and nothing
/// that starts, claims or shows a run finds it.
const OVER: &str = "over";
/// So many folders go in one cleaning.
const LIMIT: usize = 50;
/// And so many quiet ones beside them: 100 loops of a minute make 500 in five
/// minutes, and their folders are small.
const QUIET_LIMIT: usize = 500;
/// A quiet run is over its time after this, or sooner when the file says so.
const QUIET: u64 = DAY;
/// The next cleaning, when more folders are over their time.
const SOON: u64 = 5 * MIN;
/// A longer jump forward is a wrong clock, and no sleep.
const SLEEP: u64 = 3 * DAY;
/// What counts whatever the file says (README, "What stays on the disk").
const LIMITS: Limits = Limits { most: 10_000, last: 20 };

#[derive(Clone, Copy)]
struct Limits {
    /// Never more folders of finished runs, against a runaway.
    most: usize,
    /// The newest finished runs always stay.
    last: usize,
}

/// What one cleaning leaves for the next one.
#[derive(Default)]
pub(super) struct Pass {
    busy: AtomicBool,
    more: AtomicBool,
    /// Finished runs that were walked through one time: 10,000 of them take
    /// seconds. Each one is looked at again before it is deleted.
    known: Mutex<BTreeMap<String, Known>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Known {
    at_ms: u64,
    end_ms: u64,
    bytes: u64,
    failed: bool,
    quiet: bool,
}

/// The pass works; the next one waits for its end, also after a panic.
pub(super) struct Works(Arc<Pass>);

impl Drop for Works {
    fn drop(&mut self) {
        self.0.busy.store(false, Ordering::Release);
    }
}

impl std::ops::Deref for Works {
    type Target = Pass;
    fn deref(&self) -> &Pass {
        &self.0
    }
}

// Require an hour of awake time without a wrong clock, also after a restart. A
// sleep does not begin the hour again: a computer that sleeps often would never
// clean.
#[derive(Default)]
pub(super) struct Schedule {
    last: Option<Clock>,
    since: u64,
    pass: Arc<Pass>,
}

impl Schedule {
    pub(super) fn due(&mut self, now: &Clock) -> bool {
        self.due_after(now, HOUR)
    }

    /// The same for the looks: their age is a time of the wall, too.
    pub(super) fn soon(&mut self, now: &Clock) -> bool {
        self.due_after(now, SOON)
    }

    fn due_after(&mut self, now: &Clock, every: u64) -> bool {
        let steady = self.last.replace(*now).is_some_and(|last| {
            let (wall, awake) = (now.wall_ms.checked_sub(last.wall_ms), now.mono_ms.checked_sub(last.mono_ms));
            matches!((wall, awake), (Some(wall), Some(awake)) if wall.saturating_add(MIN) > awake && wall.saturating_sub(awake) <= SLEEP)
        });
        if !steady {
            self.since = now.mono_ms;
            self.pass.more.store(false, Ordering::Release);
        }
        let wait = if self.pass.more.load(Ordering::Acquire) { SOON } else { every };
        if now.mono_ms.saturating_sub(self.since) < wait || self.pass.busy.load(Ordering::Acquire) {
            return false;
        }
        self.since = now.mono_ms;
        true
    }

    /// For the cleaning that begins now.
    pub(super) fn begin(&self) -> Works {
        self.pass.busy.store(true, Ordering::Release);
        Works(self.pass.clone())
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RunFolder {
    pub path: PathBuf,
    /// The newest time of its files.
    pub at_ms: u64,
    /// When the run ended, as its result says (0: unknown).
    pub end_ms: u64,
    pub bytes: u64,
    pub failed: bool,
    pub alive: bool,
    pub open_proof: bool,
    pub ended_in_both: bool,
    /// A loop with a program ended well and led to nothing
    /// ([`spawn::led_to_nothing`]).
    pub quiet: bool,
}

impl RunFolder {
    /// The later one counts: a copy or a backup gives a file an older time.
    fn last_ms(&self) -> u64 {
        self.at_ms.max(self.end_ms)
    }
}

pub fn plan(folders: &[RunFolder], keep: &KeepSpec, now_ms: u64) -> Vec<PathBuf> {
    over(folders, keep, now_ms, LIMITS).into_iter().take(LIMIT).map(|f| f.path.clone()).collect()
}

/// Everything that may go, in its order. A quiet run is not one of those that
/// are counted: a thousand in a day would push out the others.
fn over<'a>(folders: &'a [RunFolder], keep: &KeepSpec, now_ms: u64, limits: Limits) -> Vec<&'a RunFolder> {
    if folders.iter().any(|f| f.at_ms > now_ms) {
        return Vec::new();
    }
    let mut bytes: u128 = folders.iter().map(|f| u128::from(f.bytes)).sum();
    // Those that something still names count, and stay.
    let mut numbers: Vec<u64> = folders.iter().filter(|f| f.ended_in_both && !f.quiet && (!f.alive || f.open_proof)).filter_map(|f| Some(run_id(&f.path)?.1)).collect();
    numbers.sort_unstable();
    let mut left = numbers.len();
    // By number: a wrong clock does not change which ones are the last.
    let last = numbers.split_off(left.saturating_sub(limits.last));
    // An end that is not yet by this clock: that folder stays, and only that one.
    let mut candidates: Vec<_> = folders.iter().filter(|f| f.ended_in_both && !f.alive && !f.open_proof && f.at_ms != 0 && f.end_ms <= now_ms && run_id(&f.path).is_some_and(|(_, number)| last.binary_search(&number).is_err())).collect();
    let expired = |f: &RunFolder| now_ms - f.last_ms() >= match f {
        f if f.failed => keep.failed_ms,
        f if f.quiet => keep.runs_ms.min(QUIET),
        _ => keep.runs_ms,
    };
    // Count expired folders first so they do not cost a newer run too.
    candidates.sort_by(|a, b| (!expired(a), !a.quiet, a.failed, a.last_ms(), &a.path).cmp(&(!expired(b), !b.quiet, b.failed, b.last_ms(), &b.path)));
    let mut go = Vec::new();
    for f in candidates {
        if !expired(f) && bytes <= (u128::from(keep.size_gb) << 30) && (f.quiet || left <= limits.most) {
            continue;
        }
        go.push(f);
        bytes -= u128::from(f.bytes);
        left -= usize::from(!f.quiet);
    }
    go
}

pub(super) fn plain(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // A junction need not be a symbolic link.
        if meta.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    !meta.is_symlink() && (meta.is_file() || meta.is_dir())
}

fn directory(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| plain(&m) && m.is_dir())
}

// Deny renames of the parent while removing a child.
#[cfg(windows)]
fn pin(path: &Path) -> Option<fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, FILE_SHARE_WRITE};
    let file = fs::OpenOptions::new().access_mode(0).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).open(path).ok()?;
    let meta = file.metadata().ok()?;
    (plain(&meta) && meta.is_dir()).then_some(file)
}

#[cfg(unix)]
fn pin(path: &Path) -> Option<fs::File> {
    if !directory(path) {
        return None;
    }
    fs::File::open(path).ok()
}

pub(super) fn copies(factory: &Path) -> Option<[KeeperState; 2]> {
    if !directory(factory) || !directory(&factory.join("runs")) {
        return None;
    }
    let read = |name: &str| {
        let path = factory.join(name);
        let meta = fs::symlink_metadata(&path).ok()?;
        if !plain(&meta) || !meta.is_file() {
            return None;
        }
        store::exact(&path, STATE_VERSION)
    };
    Some([read("state.json")?, read("state.json.prev")?])
}

// Only ended runs leave the list. A standing approval can reserve a number
// before its run enters the list, so that number still needs its folder.
pub(super) fn ended(states: &[KeeperState; 2], id: &str, number: u64) -> bool {
    if states.iter().any(|state| number >= state.next_run) {
        return false;
    }
    for state in states {
        if let Some(run) = state.runs.get(id) {
            if run.active() {
                return false;
            }
        } else if state.items.values().any(|item| item.logged.as_ref().is_some_and(|(_, run, _)| run == id)) {
            return false;
        }
    }
    match (states[0].runs.get(id), states[1].runs.get(id)) {
        (Some(a), Some(b)) => a.phase == b.phase && a.started_ms == b.started_ms && a.item == b.item && a.loop_id == b.loop_id,
        _ => true,
    }
}

fn failed(states: &[KeeperState; 2], id: &str, path: &Path) -> bool {
    let mut forgotten = false;
    for state in states {
        match state.runs.get(id) {
            Some(run) if !matches!(run.phase, Phase::Ended(Outcome::Good)) => return true,
            Some(_) => {}
            None => forgotten = true,
        }
    }
    // A missing or incomplete result cannot justify the shorter lifetime.
    forgotten && !spawn::result_of(path).is_some_and(|result| {
        result.v == spawn::VERSION && result.outcome == Outcome::Good && result.exit == Some(0)
            && result.flags.is_some_and(|flags| flags.is_empty())
    })
}

fn run_id(path: &Path) -> Option<(&str, u64)> {
    let id = path.file_name()?.to_str()?;
    let number = id.strip_prefix('r')?;
    if number.starts_with('0') || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((id, number.parse().ok()?))
}

/// The folder of a run where its programs put temporary files, when the factory
/// file says so (`{run}/tmp`).
const TMP: &str = "tmp";

// An unreadable entry or a link protects the whole folder. In [`TMP`] programs make
// links as they like: such a link goes with the folder, and nobody follows it.
fn measure(dir: &Path) -> Option<(u64, u64)> {
    let tmp = dir.join(TMP);
    let mut pending = vec![dir.to_owned()];
    let (mut bytes, mut last) = (0_u64, UNIX_EPOCH);
    while let Some(path) = pending.pop() {
        let meta = fs::symlink_metadata(&path).ok()?;
        if !plain(&meta) {
            if path.strip_prefix(&tmp).is_ok_and(|rest| rest != Path::new("")) {
                continue;
            }
            return None;
        }
        last = last.max(meta.modified().ok()?);
        if meta.is_dir() {
            for entry in fs::read_dir(&path).ok()? {
                pending.push(entry.ok()?.path());
            }
        } else {
            bytes = bytes.checked_add(meta.len())?;
        }
    }
    Some((bytes, last.duration_since(UNIX_EPOCH).ok()?.as_millis().try_into().ok()?))
}

// `spawn::look` can stop processes. Cleanup may only observe them.
fn quiet(dir: &Path, factory: &Path) -> io::Result<bool> {
    let Some((id, _)) = run_id(dir) else { return Ok(false) };
    let live = factory.join(spawn::LIVE);
    let missing = |path: &Path| fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound);
    if !missing(&live) && (!directory(&live) || !missing(&live.join(format!("{id}.json")))) {
        return Ok(false);
    }
    if spawn::read::<Proc>(&dir.join(spawn::CHILD))?.is_some_and(|p| !p.gone())
        || spawn::tree_of(dir)?.iter().any(|p| !p.kept && !p.gone()) || !helpers::all_gone(dir)? {
        return Ok(false);
    }
    // A missing claim could still be taken by a late runner.
    let Some(claim) = spawn::read::<spawn::Claim>(&dir.join(spawn::CLAIM))? else { return Ok(false) };
    Ok(claim.v == spawn::VERSION && (claim.void || canvas_sys::process::life(claim.pid, &claim.identity) == canvas_sys::process::Life::Gone))
}

pub fn folders(factory: &Path, named: &BTreeSet<String>) -> io::Result<Vec<RunFolder>> {
    known_folders(factory, named, &mut BTreeMap::new())
}

/// `known`: runs that ended, and did not have to be walked through again.
fn known_folders(factory: &Path, named: &BTreeSet<String>, known: &mut BTreeMap<String, Known>) -> io::Result<Vec<RunFolder>> {
    let Some(states) = copies(factory) else { return Ok(Vec::new()) };
    let mut found = Vec::new();
    let mut still = BTreeMap::new();
    for entry in fs::read_dir(factory.join("runs"))? {
        let entry = entry?;
        let path = entry.path();
        let Some((id, number)) = run_id(&path) else { continue };
        if !entry.metadata().is_ok_and(|meta| plain(&meta) && meta.is_dir()) {
            continue;
        }
        if let Some(old) = known.get(id).filter(|_| ended(&states, id, number)) {
            let open_proof = named.contains(id);
            still.insert(id.to_owned(), *old);
            found.push(RunFolder { at_ms: old.at_ms, end_ms: old.end_ms, bytes: old.bytes, failed: open_proof || old.failed, alive: open_proof, open_proof, ended_in_both: true, quiet: old.quiet && !open_proof, path });
            continue;
        }
        let Some(one) = look(factory, &states, named, &path) else { continue };
        if one.ended_in_both && !one.alive {
            still.insert(id.to_owned(), Known { at_ms: one.at_ms, end_ms: one.end_ms, bytes: one.bytes, failed: one.failed, quiet: one.quiet });
        }
        found.push(one);
    }
    *known = still;
    Ok(found)
}

fn look(factory: &Path, states: &[KeeperState; 2], named: &BTreeSet<String>, path: &Path) -> Option<RunFolder> {
    let (id, number) = run_id(path)?;
    let (bytes, at_ms) = measure(path)?;
    let end_ms = spawn::result_of(path).map_or(0, |result| result.at_ms);
    let ended_in_both = ended(states, id, number);
    let open_proof = named.contains(id);
    let alive = !ended_in_both || open_proof || !quiet(path, factory).unwrap_or(false);
    let failed = alive || failed(states, id, path);
    let quiet = !failed && spawn::led_to_nothing(path);
    Some(RunFolder { path: path.to_owned(), at_ms, end_ms, bytes, failed, alive, open_proof, ended_in_both, quiet })
}

/// How many went. One that cannot go does not hold up the others.
fn delete(factory: &Path, planned: &[PathBuf], named: &BTreeSet<String>) -> io::Result<usize> {
    let gone = set_aside(factory, planned, named);
    sweep(factory);
    gone
}

/// A pinned folder as a parent: a rename of it must not redirect what is done
/// in it to its replacement.
#[cfg(target_os = "linux")]
fn through(pinned: &fs::File, _path: &Path) -> PathBuf {
    use std::os::fd::AsRawFd;
    PathBuf::from(format!("/proc/self/fd/{}", pinned.as_raw_fd()))
}

#[cfg(not(target_os = "linux"))]
fn through(_pinned: &fs::File, path: &Path) -> PathBuf {
    path.to_owned()
}

/// Deletes what was moved to [`OVER`]. What cannot go now is tried again by the
/// next cleaning.
fn sweep(factory: &Path) {
    let over = factory.join(OVER);
    let Some(_factory) = pin(factory) else { return };
    let Some(pinned) = pin(&over) else { return };
    let parent = through(&pinned, &over);
    for entry in fs::read_dir(&parent).into_iter().flatten().flatten() {
        if run_id(Path::new(&entry.file_name())).is_some() && entry.metadata().is_ok_and(|meta| plain(&meta) && meta.is_dir()) {
            let _ = fs::remove_dir_all(parent.join(entry.file_name()));
        }
    }
}

/// Moves runs to [`OVER`], and says how many. On Windows a folder with an open
/// file does not move: it stays whole, and a later cleaning takes it.
fn set_aside(factory: &Path, planned: &[PathBuf], named: &BTreeSet<String>) -> io::Result<usize> {
    let (runs, over) = (factory.join("runs"), factory.join(OVER));
    let Some(_factory) = pin(factory) else { return Ok(0) };
    let Some(pinned) = pin(&runs) else { return Ok(0) };
    canvas_sys::fs::private_dir(&over)?;
    let Some(aside) = pin(&over) else { return Ok(0) };
    let (parent, aside) = (through(&pinned, &runs), through(&aside, &over));
    let (mut gone, mut fault) = (0, None);
    for path in planned.iter().take(LIMIT) {
        let Some((id, number)) = run_id(path) else { continue };
        // Use only a direct child built from the factory and a numeric run id.
        if runs.join(id) != *path || named.contains(id) {
            continue;
        }
        let dir = parent.join(id);
        if !directory(&dir) || measure(&dir).is_none() {
            continue;
        }
        let Some(states) = copies(factory) else { break };
        if ended(&states, id, number) && directory(&dir) && quiet(&dir, factory).unwrap_or(false) {
            match fs::rename(&dir, aside.join(id)) {
                Ok(()) => gone += 1,
                Err(e) => fault = Some(e),
            }
        }
    }
    fault.filter(|_| gone == 0).map_or(Ok(gone), Err)
}

/// `named`: runs that something still needs. `ever`: runs that a todo or a
/// question names, whatever became of it.
pub(super) fn clean(dir: &Path, keep: &KeepSpec, named: &BTreeSet<String>, ever: &BTreeSet<String>, now_ms: u64, pass: &Pass) -> io::Result<()> {
    clean_to(dir, keep, [named, ever], now_ms, pass, LIMITS)
}

fn clean_to(dir: &Path, keep: &KeepSpec, [named, ever]: [&BTreeSet<String>; 2], now_ms: u64, pass: &Pass, limits: Limits) -> io::Result<()> {
    pass.more.store(false, Ordering::Release);
    let Some(_factory) = pin(dir) else { return Ok(()) };
    let Some(_runs) = pin(&dir.join("runs")) else { return Ok(()) };
    // The rest of a cleaning that was stopped.
    sweep(dir);
    let mut known = pass.known.lock().unwrap_or_else(PoisonError::into_inner);
    let led = |f: RunFolder| RunFolder { quiet: f.quiet && run_id(&f.path).is_some_and(|(id, _)| !ever.contains(id)), ..f };
    let folders: Vec<RunFolder> = known_folders(dir, named, &mut known)?.into_iter().map(led).collect();
    let Some(states) = copies(dir) else { return Ok(()) };
    if folders.iter().any(|f| f.at_ms > now_ms) {
        return Ok(());
    }
    record::clean(dir, now_ms, keep.records_ms)?;
    let go = over(&folders, keep, now_ms, limits);
    let (mut room, mut more) = ([LIMIT, QUIET_LIMIT], false);
    for f in &go {
        let room = &mut room[usize::from(f.quiet)];
        if *room == 0 {
            more = true;
            continue;
        }
        // What is remembered of it can be old.
        let id = f.path.file_name().unwrap_or_default().to_string_lossy();
        if look(dir, &states, named, &f.path).map(led).as_ref() != Some(*f) {
            known.remove(&*id);
            continue;
        }
        if delete(dir, std::slice::from_ref(&f.path), named).is_ok_and(|n| n == 1) {
            known.remove(&*id);
            *room -= 1;
        }
    }
    pass.more.store(more, Ordering::Release);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::testing::Temp;
    use canvas_model::works::keeper::state::RunRec;

    /// Without the runs that always stay.
    const ALL: Limits = Limits { last: 0, ..LIMITS };

    fn planned(folders: &[RunFolder], keep: &KeepSpec, now_ms: u64) -> Vec<PathBuf> {
        over(folders, keep, now_ms, ALL).into_iter().take(LIMIT).map(|f| f.path.clone()).collect()
    }

    fn clean_all(dir: &Path, keep: &KeepSpec, named: &BTreeSet<String>, now_ms: u64, pass: &Pass) -> io::Result<()> {
        clean_to(dir, keep, [named, &BTreeSet::new()], now_ms, pass, ALL)
    }

    fn run(n: u64) -> RunFolder {
        RunFolder { path: format!("r{n}").into(), at_ms: n * DAY, ended_in_both: true, ..RunFolder::default() }
    }

    #[test]
    fn a_live_run_and_an_open_proof_are_never_deleted() {
        let list = [RunFolder { alive: true, bytes: 9 << 30, ..run(1) }, RunFolder { open_proof: true, ..run(2) }, RunFolder { ended_in_both: false, ..run(3) }, run(4)];
        assert_eq!(planned(&list, &KeepSpec::default(), 100 * DAY), [run(4).path]);
    }

    #[test]
    fn over_the_size_the_oldest_good_runs_go_first() {
        let list = [4, 1, 3, 2].map(|n| RunFolder { failed: n == 1, bytes: 2 << 30, ..run(n) });
        assert_eq!(planned(&list, &KeepSpec::default(), 6 * DAY), [run(2).path, run(3).path]);
        let keep = KeepSpec { size_gb: 10, ..KeepSpec::default() };
        assert_eq!(planned(&list, &keep, 50 * DAY), [run(2).path, run(3).path, run(4).path]);
        assert_eq!(planned(&list, &keep, 100 * DAY).len(), 4);
        assert_eq!(planned(&(1..=60).map(run).collect::<Vec<_>>(), &keep, 100 * DAY).len(), 50);
    }

    #[test]
    fn a_clock_a_year_ahead_deletes_nothing_in_the_first_hour() {
        let mut schedule = Schedule::default();
        let mut now = Clock::default();
        assert!(!schedule.due(&now));
        now.wall_ms = 365 * DAY;
        now.mono_ms = HOUR;
        assert!(!schedule.due(&now));
        now.wall_ms += HOUR - 1;
        now.mono_ms += HOUR - 1;
        assert!(!schedule.due(&now));
        now.wall_ms += 1;
        now.mono_ms += 1;
        assert!(schedule.due(&now));
    }

    #[test]
    fn a_clock_that_jumps_back_deletes_nothing() {
        let mut schedule = Schedule::default();
        assert!(!schedule.due(&Clock { wall_ms: 2 * DAY, ..Clock::default() }));
        assert!(!schedule.due(&Clock { wall_ms: DAY, mono_ms: HOUR, offset_min: 0 }));
        assert!(planned(&[run(1), run(100)], &KeepSpec::default(), 99 * DAY).is_empty());
    }

    /// (wall, awake) that go by, and whether a cleaning is due then.
    fn steps(schedule: &mut Schedule, now: &mut Clock, all: &[(i64, u64, bool)]) {
        for (n, (wall, awake, due)) in all.iter().enumerate() {
            now.wall_ms = now.wall_ms.checked_add_signed(*wall).unwrap();
            now.mono_ms += awake;
            assert_eq!(schedule.due(now), *due, "step {n}");
        }
    }

    #[test]
    fn a_sleep_does_not_begin_the_hour_again() {
        let day = DAY as i64;
        let (half, min) = (30 * MIN, MIN as i64);
        let start = || (Schedule::default(), Clock { wall_ms: 100 * DAY, ..Clock::default() });
        let (mut schedule, mut now) = start();
        // Awake for 30 minutes between two nights, and never for an hour.
        steps(&mut schedule, &mut now, &[(0, 0, false), (30 * min, half, false), (day / 3, 0, false), (30 * min, half, true), (day / 3, 0, false), (30 * min, half, false), (3 * day, 0, false), (30 * min, half, true)]);
        // Longer than a sleep, a step back, and a clock that stands still.
        for jump in [3 * day + 1, -1, -day] {
            let (mut schedule, mut now) = start();
            steps(&mut schedule, &mut now, &[(0, 0, false), (30 * min, half, false), (jump, 0, false), (30 * min, half, false), (30 * min, half, true)]);
        }
        let (mut schedule, mut now) = start();
        steps(&mut schedule, &mut now, &[(0, 0, false), (30 * min, half, false), (0, half, false), (30 * min, half, false), (30 * min, half, true)]);
    }

    #[test]
    fn more_folders_over_their_time_follow_after_five_minutes() {
        let (temp, _) = many(120);
        let keep = KeepSpec::default();
        let mut schedule = Schedule::default();
        let mut now = Clock { wall_ms: real_ms() + 31 * DAY, ..Clock::default() };
        steps(&mut schedule, &mut now, &[(0, 0, false), (HOUR as i64, HOUR, true)]);
        let left = || fs::read_dir(temp.join("runs")).unwrap().count();
        for (n, wait) in [(70, SOON), (20, SOON), (0, HOUR)] {
            let pass = schedule.begin();
            assert!(!schedule.due(&Clock { wall_ms: now.wall_ms, mono_ms: now.mono_ms, offset_min: 0 }));
            clean_all(&temp, &keep, &BTreeSet::new(), now.wall_ms, &pass).unwrap();
            drop(pass);
            assert_eq!(left(), n);
            steps(&mut schedule, &mut now, &[(wait as i64 - 1, wait - 1, false), (1, 1, true)]);
        }
        // Not when the clock is wrong in between.
        schedule.pass.more.store(true, Ordering::Release);
        steps(&mut schedule, &mut now, &[(-1, 0, false), (SOON as i64, SOON, false), ((HOUR - SOON) as i64, HOUR - SOON, true)]);
    }

    #[test]
    fn the_next_cleaning_waits_for_the_end_of_this_one() {
        let mut schedule = Schedule::default();
        let mut now = Clock::default();
        steps(&mut schedule, &mut now, &[(0, 0, false), (HOUR as i64, HOUR, true)]);
        let pass = schedule.begin();
        steps(&mut schedule, &mut now, &[(HOUR as i64, HOUR, false)]);
        drop(pass);
        steps(&mut schedule, &mut now, &[(1, 1, true)]);
    }

    fn real_ms() -> u64 {
        std::time::SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis() as u64
    }

    /// So many good runs that both copies of the state cleaned out, and some
    /// files in each.
    fn many(count: u64) -> (Temp, PathBuf) {
        let temp = Temp::new("retention-many");
        let mut state = KeeperState { version: STATE_VERSION, next_run: count + 1, ..KeeperState::default() };
        for seq in 1..=2 {
            state.seq = seq;
            fs::create_dir_all(&*temp).unwrap();
            store::save(&temp.join("state.json"), &state).unwrap();
        }
        for n in 1..=count {
            let path = temp.join("runs").join(format!("r{n}"));
            fs::create_dir_all(&path).unwrap();
            fs::write(path.join(spawn::CLAIM), serde_json::to_vec(&spawn::Claim { v: spawn::VERSION, void: true, ..Default::default() }).unwrap()).unwrap();
            fs::write(path.join(spawn::RESULT), r#"{"v":1,"outcome":"good","exit":0,"flags":[],"clean":true,"at_ms":1}"#).unwrap();
        }
        let first = temp.join("runs").join("r1");
        (temp, first)
    }

    #[test]
    fn the_ceiling_takes_the_oldest_good_runs_first_and_never_a_named_one() {
        let keep = KeepSpec::default();
        let list = [RunFolder { failed: true, ..run(1) }, RunFolder { open_proof: true, alive: true, ..run(2) }, run(3), RunFolder { alive: true, ..run(4) }, RunFolder { ended_in_both: false, alive: true, ..run(5) }, run(6), run(7)];
        let go = |most| over(&list, &keep, 8 * DAY, Limits { most, last: 0 }).into_iter().map(|f| f.path.display().to_string()).collect::<Vec<_>>();
        // Five are finished: r2 counts, and stays.
        assert!(go(5).is_empty());
        assert_eq!(go(4), ["r3"]);
        assert_eq!(go(2), ["r3", "r6", "r7"]);
        assert_eq!(go(0), ["r3", "r6", "r7", "r1"]);
        let full: Vec<_> = (1..=LIMITS.most as u64 + 1).map(|n| RunFolder { at_ms: DAY + n, ..run(n) }).collect();
        assert_eq!(plan(&full, &keep, 2 * DAY), [run(1).path]);
        assert!(plan(&full[1..], &keep, 2 * DAY).is_empty());
    }

    #[test]
    fn the_last_twenty_finished_runs_always_stay() {
        let ids = |go: Vec<&RunFolder>| go.into_iter().map(|f| f.path.display().to_string()).collect::<Vec<_>>();
        // Over the time, the size and the ceiling. A run that works is none of them.
        let mut list: Vec<_> = (1..=23).map(|n| RunFolder { bytes: 9 << 30, ..run(n) }).collect();
        (list[21].alive, list[21].ended_in_both) = (true, false);
        assert_eq!(ids(over(&list, &KeepSpec::default(), 500 * DAY, Limits { most: 0, ..LIMITS })), ["r1", "r2"]);
        assert_eq!(plan(&list, &KeepSpec::default(), 500 * DAY).len(), 2);
        assert!(plan(&list[2..], &KeepSpec::default(), 500 * DAY).is_empty());
        let (temp, first) = many(21);
        clean(&temp, &KeepSpec::default(), &BTreeSet::new(), &BTreeSet::new(), real_ms() + 500 * DAY, &Pass::default()).unwrap();
        assert!(!first.exists());
        assert_eq!(fs::read_dir(temp.join("runs")).unwrap().count(), 20);
    }

    #[test]
    fn a_file_without_keep_has_the_documented_standard() {
        assert_eq!(KeepSpec::default(), KeepSpec { runs_ms: 30 * DAY, failed_ms: 90 * DAY, records_ms: 7 * DAY, size_gb: 5 });
        // 600 runs of a megabyte: more than the old limits, and all stay.
        let list: Vec<_> = (1..=600).map(|n| RunFolder { at_ms: DAY, bytes: 1 << 20, ..run(n) }).collect();
        assert!(plan(&list, &KeepSpec::default(), 30 * DAY).is_empty());
    }

    #[test]
    fn the_ceiling_deletes_no_folder_that_is_named_or_works() {
        let (temp, _) = many(6);
        let runs = temp.join("runs");
        let pid = std::process::id();
        let claim = spawn::Claim { v: spawn::VERSION, pid, identity: canvas_sys::process::identity(pid).unwrap(), ..Default::default() };
        fs::write(runs.join("r2").join(spawn::CLAIM), serde_json::to_vec(&claim).unwrap()).unwrap();
        let named = BTreeSet::from(["r1".to_owned(), "r5".to_owned()]);
        let pass = Pass::default();
        for _ in 0..2 {
            clean_to(&temp, &KeepSpec::default(), [&named, &BTreeSet::new()], real_ms() + DAY, &pass, Limits { most: 0, last: 0 }).unwrap();
            let mut left: Vec<_> = fs::read_dir(&runs).unwrap().map(|one| one.unwrap().file_name().into_string().unwrap()).collect();
            left.sort();
            assert_eq!(left, ["r1", "r2", "r5"]);
        }
        // Remembered as finished, and named after that: it stays too.
        let (temp, first) = many(1);
        let pass = Pass::default();
        clean_all(&temp, &KeepSpec::default(), &BTreeSet::new(), real_ms() + DAY, &pass).unwrap();
        assert_eq!(pass.known.lock().unwrap().len(), 1);
        clean_to(&temp, &KeepSpec::default(), [&named, &BTreeSet::new()], real_ms() + 100 * DAY, &pass, Limits { most: 0, last: 0 }).unwrap();
        assert!(first.exists());
        clean_to(&temp, &KeepSpec::default(), [&BTreeSet::new(), &BTreeSet::new()], real_ms() + DAY, &pass, Limits { most: 0, last: 0 }).unwrap();
        assert!(!first.exists());
    }

    #[test]
    fn a_finished_run_is_walked_through_one_time_and_looked_at_before_it_goes() {
        let (temp, first) = many(1);
        let (keep, named, pass) = (KeepSpec::default(), BTreeSet::new(), Pass::default());
        clean_all(&temp, &keep, &named, real_ms() + DAY, &pass).unwrap();
        let before = pass.known.lock().unwrap()["r1"];
        // It has more now, and a run that is remembered hears nothing of that.
        fs::write(first.join("late.txt"), "more").unwrap();
        clean_all(&temp, &keep, &named, real_ms() + DAY, &pass).unwrap();
        assert_eq!(pass.known.lock().unwrap()["r1"], before);
        // Before it goes it is looked at: this time it stays, and the next one knows.
        let due = real_ms() + 31 * DAY;
        clean_all(&temp, &keep, &named, due, &pass).unwrap();
        assert!(first.exists() && pass.known.lock().unwrap().is_empty());
        clean_all(&temp, &keep, &named, due, &pass).unwrap();
        assert!(!first.exists());
    }

    /// Nothing can delete the folder until the end of what this returns.
    /// `None`: this user can always do it (root).
    #[cfg(windows)]
    fn hold(dir: &Path) -> Option<fs::File> {
        use std::os::windows::fs::OpenOptionsExt;
        // Others may read it, and not delete it.
        Some(fs::OpenOptions::new().read(true).share_mode(1).open(dir.join(spawn::RESULT)).unwrap())
    }

    #[cfg(unix)]
    fn hold(dir: &Path) -> Option<impl Drop> {
        use std::os::unix::fs::PermissionsExt;
        struct Held(PathBuf);
        impl Drop for Held {
            fn drop(&mut self) {
                let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o700));
            }
        }
        fs::set_permissions(dir, fs::Permissions::from_mode(0o500)).unwrap();
        let held = Held(dir.to_owned());
        fs::write(dir.join("root"), "").is_err().then_some(held)
    }

    #[test]
    fn a_folder_that_cannot_be_deleted_does_not_hold_up_the_others() {
        let (named, due) = (BTreeSet::new(), real_ms() + 31 * DAY);
        // All in one call, and one by one as the cleaning does it.
        for cleaning in [false, true] {
            let (temp, first) = many(3);
            let Some(held) = hold(&first) else {
                println!("skipped: this user can delete everything");
                return;
            };
            if cleaning {
                clean_all(&temp, &KeepSpec::default(), &named, due, &Pass::default()).unwrap();
            } else {
                let paths = [1, 2, 3].map(|n| temp.join("runs").join(format!("r{n}")));
                assert_eq!(delete(&temp, &paths, &named).unwrap(), 2);
            }
            let left: Vec<_> = fs::read_dir(temp.join("runs")).unwrap().map(|one| one.unwrap().file_name()).collect();
            assert_eq!(left, ["r1"], "cleaning: {cleaning}");
            drop(held);
            // It is still whole, so it goes when nothing holds it any more.
            assert!(first.join(spawn::CLAIM).is_file() && first.join(spawn::RESULT).is_file(), "cleaning: {cleaning}");
            clean_all(&temp, &KeepSpec::default(), &named, due, &Pass::default()).unwrap();
            assert!(!first.exists() && fs::read_dir(temp.join(OVER)).unwrap().count() == 0, "cleaning: {cleaning}");
        }
    }

    #[test]
    fn a_cleaning_that_is_stopped_in_the_middle_leaves_nothing_in_the_runs() {
        let (temp, first) = many(2);
        let runs = temp.join("runs");
        let both = [first.clone(), runs.join("r2")];
        // The service stops after the move, and then with some files gone.
        assert_eq!(set_aside(&temp, &both, &BTreeSet::from(["r2".to_owned()])).unwrap(), 1, "a proof names r2: it does not move");
        assert!(both[1].join(spawn::RESULT).is_file());
        let rest = temp.join(OVER).join("r1");
        assert!(!first.exists() && rest.join(spawn::RESULT).is_file());
        fs::remove_file(rest.join(spawn::CLAIM)).unwrap();
        // Nobody finds it, and nobody can take it.
        assert!(folders(&temp, &BTreeSet::new()).unwrap().iter().all(|f| f.path == both[1]));
        assert!(spawn::entries(&runs).unwrap().iter().all(|path| *path == both[1]));
        assert!(spawn::claim(&first, &spawn::Claim { v: spawn::VERSION, ..Default::default() }).is_err() && !first.exists());
        // The next cleaning takes the rest, also when no run is over its time;
        // what is not a run stays.
        fs::create_dir(temp.join(OVER).join("mine")).unwrap();
        clean(&temp, &KeepSpec::default(), &BTreeSet::new(), &BTreeSet::new(), real_ms() + 1_000, &Pass::default()).unwrap();
        assert!(!rest.exists() && both[1].exists() && temp.join(OVER).join("mine").exists());
    }

    #[test]
    fn the_later_of_the_file_time_and_the_end_counts() {
        let keep = KeepSpec::default();
        let old = |end_ms| RunFolder { end_ms, ..run(1) };
        assert_eq!(planned(&[old(0)], &keep, 40 * DAY).len(), 1);
        assert!(planned(&[old(20 * DAY)], &keep, 40 * DAY).is_empty());
        assert_eq!(planned(&[old(20 * DAY)], &keep, 50 * DAY).len(), 1);
        // An end that is still to come holds only its own folder.
        assert_eq!(planned(&[old(60 * DAY), run(2)], &keep, 50 * DAY), [run(2).path]);
        let (temp, first) = many(1);
        fs::write(first.join(spawn::RESULT), r#"{"v":1,"outcome":"good","exit":0,"flags":[],"clean":true,"at_ms":77}"#).unwrap();
        assert_eq!(folders(&temp, &BTreeSet::new()).unwrap()[0].end_ms, 77);
    }

    #[test]
    fn a_quiet_run_goes_after_a_day_and_counts_for_nobody() {
        let ids = |go: Vec<&RunFolder>| go.into_iter().map(|f| f.path.display().to_string()).collect::<Vec<_>>();
        let quiet = |n| RunFolder { quiet: true, ..run(n) };
        let keep = KeepSpec::default();
        let hour = KeepSpec { runs_ms: HOUR, ..keep };
        assert!(ids(over(&[quiet(1), run(2)], &keep, 2 * DAY - 1, ALL)).is_empty());
        // The twenty that stay are others.
        assert_eq!(ids(over(&[quiet(1), run(2)], &keep, 2 * DAY, LIMITS)), ["r1"]);
        assert_eq!(ids(over(&[quiet(1)], &hour, DAY + HOUR, ALL)), ["r1"]);
        assert!(ids(over(&[quiet(1)], &hour, DAY + HOUR - 1, ALL)).is_empty());
        // One that is named or works stays.
        assert!(ids(over(&[RunFolder { alive: true, open_proof: true, ..quiet(1) }], &keep, 99 * DAY, ALL)).is_empty());
        // Many of them push out no other, and are no help against the ceiling.
        let list = [run(1), run(2), RunFolder { at_ms: 2 * DAY, ..quiet(3) }, RunFolder { at_ms: 2 * DAY, ..quiet(4) }];
        assert!(ids(over(&list, &keep, 2 * DAY + 1, Limits { most: 2, last: 0 })).is_empty());
        assert_eq!(ids(over(&list, &keep, 2 * DAY + 1, Limits { most: 1, last: 0 })), ["r1"]);
        let last: Vec<_> = (1..=20).map(run).chain((21..=60).map(|n| RunFolder { at_ms: 499 * DAY + n, ..quiet(n) })).collect();
        assert!(ids(over(&last, &keep, 499 * DAY + 100, LIMITS)).is_empty());
        // Over the size: quiet, good, failed.
        let list = [RunFolder { failed: true, ..run(1) }, run(2), RunFolder { at_ms: 3 * DAY, ..quiet(3) }].map(|f| RunFolder { bytes: 6 << 30, ..f });
        assert_eq!(ids(over(&list, &KeepSpec { size_gb: 1, ..keep }, 3 * DAY, ALL)), ["r3", "r2", "r1"]);
        assert_eq!(ids(over(&list, &KeepSpec { size_gb: 12, ..keep }, 3 * DAY, ALL)), ["r3"]);
    }

    /// `result.json` of a loop with a program that ended well.
    const PLAIN: &str = r#"{"v":1,"outcome":"good","exit":0,"flags":[],"clean":true,"role":"loop","plain_loop":true,"at_ms":1}"#;

    #[test]
    fn only_a_run_that_surely_led_to_nothing_is_quiet() {
        let (temp, first) = many(1);
        let quiet = |result: &str, report: Option<&str>| {
            fs::write(first.join(spawn::RESULT), result).unwrap();
            let _ = fs::remove_file(first.join(spawn::REPORT));
            if let Some(text) = report {
                fs::write(first.join(spawn::REPORT), text).unwrap();
            }
            folders(&temp, &BTreeSet::new()).unwrap()[0].quiet
        };
        for report in [None, Some(r#"{"result":"nothing","line":"All is dry"}"#), Some(r#"{"result":"found","number":3}"#), Some(r#"{"result":"done","checked":40,"steps":[]}"#), Some(r#"{"result":"deferred","until_ms":5}"#)] {
            assert!(quiet(PLAIN, report), "{report:?}");
        }
        for report in ["", "{", r#"{"result":"failed"}"#, r#"{"result":"blocked"}"#, r#"{"result":"partial"}"#, r#"{"result":"none"}"#, r#"{"result":"found","steps":[{"title":"Paint"}]}"#, r#"{"result":"nothing","proof":[{"kind":"test","target":"a"}]}"#, r#"{"result":"nothing","links":[["a","b"]]}"#, r#"{"result":"done","files":["a.md"]}"#, r#"{"result":"done","answers":[{"question":"q1","text":"Yes"}]}"#] {
            assert!(!quiet(PLAIN, Some(report)), "{report}");
        }
        assert!(!quiet(PLAIN, Some(&format!(r#"{{"result":"nothing","line":"{}"}}"#, "x".repeat(spawn::REPORT_MAX as usize)))));
        // An older version did not say what ran, an agent ran, or it ended badly.
        for (from, to) in [(r#","plain_loop":true"#, ""), ("true,\"at_ms\"", "false,\"at_ms\""), ("\"loop\"", "\"maker\""), ("\"exit\":0", "\"exit\":3"), ("\"flags\":[]", "\"flags\":[\"x\"]"), ("\"flags\":[],", ""), ("\"good\"", "{\"failed\":\"x\"}"), ("\"v\":1", "\"v\":2")] {
            let result = PLAIN.replace(from, to);
            assert!(result != PLAIN && !quiet(&result, None), "{result}");
            // Also alone: the state can still say that the run was good.
            assert!(!spawn::led_to_nothing(&first), "{result}");
        }
        assert!(quiet(PLAIN, None));
        assert!(!folders(&temp, &BTreeSet::from(["r1".to_owned()])).unwrap()[0].quiet);
        // It made something with a command; one that only reads is nothing.
        fs::write(first.join(spawn::RUN), "{}").unwrap();
        for words in [&["todo", "list"][..], &["ask", "show", "q1"], &["note", "path"], &["factory", "status"], &[]] {
            spawn::note_made(Some(&first), words);
            assert!(quiet(PLAIN, None), "{words:?}");
        }
        spawn::note_made(None, &["todo", "add", "Paint"]);
        spawn::note_made(Some(&temp), &["todo", "add", "Paint"]);
        assert_eq!(fs::read_dir(&*temp).unwrap().count(), 3, "no run, no mark");
        for words in [&["todo", "add", "Paint"][..], &["ask", "Blue?"], &["note", "new"], &["report", "publish"], &["send", "a"], &["factory", "request", "a"], &["later-command"]] {
            spawn::note_made(Some(&first), words);
            assert!(!quiet(PLAIN, None), "{words:?}");
            fs::remove_file(first.join("made")).unwrap();
        }
    }

    #[test]
    fn a_run_that_a_todo_or_a_question_ever_named_is_not_quiet() {
        let (temp, first) = many(2);
        let runs = temp.join("runs");
        for n in [1, 2] {
            fs::write(runs.join(format!("r{n}")).join(spawn::RESULT), PLAIN).unwrap();
        }
        let (keep, none, pass) = (KeepSpec::default(), BTreeSet::new(), Pass::default());
        let ever = BTreeSet::from(["r1".to_owned()]);
        // In the first look, and as a run that is remembered.
        for day in [0, 2, 29] {
            clean_to(&temp, &keep, [&none, &ever], real_ms() + day * DAY + 1_000, &pass, ALL).unwrap();
            assert_eq!((first.exists(), runs.join("r2").exists()), (true, day == 0), "day {day}");
        }
        clean_to(&temp, &keep, [&none, &ever], real_ms() + 31 * DAY, &pass, ALL).unwrap();
        assert!(!first.exists());
    }

    #[test]
    fn quiet_runs_go_in_larger_portions_and_take_no_place_of_the_others() {
        let (temp, _) = many(QUIET_LIMIT as u64 + 70);
        let runs = temp.join("runs");
        for n in 61..=QUIET_LIMIT + 70 {
            fs::write(runs.join(format!("r{n}")).join(spawn::RESULT), PLAIN).unwrap();
        }
        let pass = Pass::default();
        let mut left = Vec::new();
        for more in [true, false, false] {
            clean_all(&temp, &KeepSpec::default(), &BTreeSet::new(), real_ms() + 31 * DAY, &pass).unwrap();
            left.push(fs::read_dir(&runs).unwrap().count());
            assert_eq!(pass.more.load(Ordering::Acquire), more, "{left:?}");
        }
        assert_eq!(left, [20, 0, 0]);
        // 100 loops of a minute, and no longer pass than a minute on a slow disk.
        assert!(QUIET_LIMIT as u64 >= 100 * SOON / MIN && QUIET_LIMIT <= 1_000);
    }

    /// `cargo test --release -p canvas-agents --lib -- --ignored --nocapture ten_thousand`
    #[test]
    #[ignore = "measures the time, and makes 80,000 files"]
    fn ten_thousand_folders_are_a_short_pass() {
        let (temp, _) = many(10_000);
        for dir in fs::read_dir(temp.join("runs")).unwrap() {
            for name in ["run.json", "prompt.md", "out.log", "report.json", "beat.json", "tree.json"] {
                let text = if name == "tree.json" { "{}".to_owned() } else { "x".repeat(2_000) };
                fs::write(dir.as_ref().unwrap().path().join(name), text).unwrap();
            }
        }
        let (named, pass) = (BTreeSet::new(), Pass::default());
        for name in ["first", "second", "third"] {
            let begin = std::time::Instant::now();
            clean_all(&temp, &KeepSpec::default(), &named, real_ms() + DAY, &pass).unwrap();
            println!("the {name} pass over 10,000 folders: {} ms", begin.elapsed().as_millis());
            assert_eq!(pass.known.lock().unwrap().len(), 10_000);
        }
        for n in 1..=1_000 {
            let dir = temp.join("runs").join(format!("r{n}"));
            fs::write(dir.join(spawn::RESULT), PLAIN).unwrap();
            fs::write(dir.join(spawn::REPORT), r#"{"result":"nothing"}"#).unwrap();
        }
        let pass = Pass::default();
        clean_all(&temp, &KeepSpec::default(), &named, real_ms() + 1_000, &pass).unwrap();
        for name in ["first", "second"] {
            let begin = std::time::Instant::now();
            clean_all(&temp, &KeepSpec::default(), &named, real_ms() + 2 * DAY, &pass).unwrap();
            println!("the {name} pass that deletes {QUIET_LIMIT} quiet runs: {} ms, {} are left", begin.elapsed().as_millis(), fs::read_dir(temp.join("runs")).unwrap().count());
        }
    }

    fn folder() -> (Temp, PathBuf) {
        let temp = Temp::new("retention");
        let path = temp.join("runs").join("r1");
        fs::create_dir_all(&path).unwrap();
        assert!(spawn::claim(&path, &spawn::Claim { v: spawn::VERSION, void: true, ..Default::default() }).unwrap());
        (temp, path)
    }

    fn saved() -> (Temp, PathBuf) {
        let (temp, path) = folder();
        let mut state = KeeperState { version: STATE_VERSION, next_run: 2, ..KeeperState::default() };
        state.runs.insert("r1".into(), RunRec { phase: Phase::Ended(Outcome::Stopped), ..RunRec::default() });
        for seq in 1..=2 {
            state.seq = seq;
            store::save(&temp.join("state.json"), &state).unwrap();
        }
        (temp, path)
    }

    #[test]
    fn a_run_cleaned_out_of_both_copies_goes_after_runs() {
        let (temp, path) = forgotten(2);
        let named = BTreeSet::new();
        let keep = KeepSpec::default();
        let list = folders(&temp, &named).unwrap();
        let due = list[0].at_ms + keep.runs_ms;
        assert!(list[0].ended_in_both && !list[0].failed);
        assert!(planned(&list, &keep, due - 1).is_empty());
        clean_all(&temp, &keep, &named, due, &Pass::default()).unwrap();
        assert!(!path.exists());
    }

    fn forgotten(previous_next: u64) -> (Temp, PathBuf) {
        let (temp, path) = folder();
        let mut state = KeeperState { version: STATE_VERSION, seq: 3, next_run: previous_next, ..KeeperState::default() };
        store::save(&temp.join("state.json"), &state).unwrap();
        state.seq += 1;
        state.next_run = 3;
        store::save(&temp.join("state.json"), &state).unwrap();
        fs::write(path.join(spawn::RESULT), r#"{"v":1,"outcome":"good","exit":0,"flags":[],"clean":true,"at_ms":1}"#).unwrap();
        (temp, path)
    }

    #[test]
    fn the_number_must_be_below_next_run_in_the_older_copy() {
        for next in [0, 1] {
            let (temp, path) = forgotten(next);
            let named = BTreeSet::new();
            let list = folders(&temp, &named).unwrap();
            assert!(!list[0].ended_in_both);
            delete(&temp, std::slice::from_ref(&path), &named).unwrap();
            assert!(path.exists());
        }
    }

    #[test]
    fn the_size_limit_removes_an_old_cleaned_out_run_first() {
        let (temp, path) = forgotten(2);
        let named = BTreeSet::new();
        let mut old = folders(&temp, &named).unwrap().remove(0);
        old.bytes = 1 << 30;
        let now = old.at_ms + DAY;
        let recent = RunFolder { at_ms: now, bytes: 1 << 30, ..run(2) };
        let keep = KeepSpec { size_gb: 1, ..KeepSpec::default() };
        let paths = planned(&[recent, old], &keep, now);
        assert_eq!(paths, std::slice::from_ref(&path));
        delete(&temp, &paths, &named).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn an_unlisted_run_with_an_unreadable_result_counts_as_failed() {
        let (temp, path) = forgotten(2);
        let keep = KeepSpec::default();
        for result in ["cut", r#"{"v":1,"outcome":"good","exit":0}"#, r#"{"v":1,"outcome":"stopped"}"#] {
            fs::write(path.join(spawn::RESULT), result).unwrap();
            let list = folders(&temp, &BTreeSet::new()).unwrap();
            assert!(list[0].ended_in_both && list[0].failed);
            assert!(planned(&list, &keep, list[0].at_ms + keep.runs_ms).is_empty());
            assert_eq!(planned(&list, &keep, list[0].at_ms + keep.failed_ms), std::slice::from_ref(&path));
        }
    }

    #[test]
    fn a_listed_end_and_a_cleaned_out_end_can_agree() {
        let (temp, path) = forgotten(2);
        let mut states = copies(&temp).unwrap();
        states[1].runs.insert("r1".into(), RunRec { phase: Phase::Ended(Outcome::Good), ..Default::default() });
        assert!(ended(&states, "r1", 1) && !failed(&states, "r1", &path));
        states.swap(0, 1);
        assert!(ended(&states, "r1", 1));
        states[0].next_run = 1;
        assert!(!ended(&states, "r1", 1));
        states[0].next_run = 2;
        states[1].items.entry("step".into()).or_default().logged = Some(("grant".into(), "r1".into(), "log".into()));
        assert!(!ended(&states, "r1", 1));
        states[1].items.clear();
        states[1].runs.insert("r1".into(), RunRec::default());
        assert!(!ended(&states, "r1", 1));
        states[1].runs.get_mut("r1").unwrap().phase = Phase::Ended(Outcome::Stopped);
        assert!(!ended(&states, "r1", 1));
        states[0].runs.clear();
        assert!(ended(&states, "r1", 1) && failed(&states, "r1", &path));
    }

    #[test]
    fn a_folder_whose_end_is_missing_in_one_copy_stays() {
        for name in ["state.json", "state.json.prev"] {
            let (temp, path) = saved();
            let state = KeeperState { version: STATE_VERSION, ..KeeperState::default() };
            store::save(&temp.join(name), &state).unwrap();
            let list = folders(&temp, &BTreeSet::new()).unwrap();
            assert!(!list[0].ended_in_both);
            delete(&temp, std::slice::from_ref(&path), &BTreeSet::new()).unwrap();
            assert!(path.exists());
        }
    }

    #[test]
    fn both_copies_unreadable_deletes_nothing() {
        let (temp, path) = saved();
        for name in ["state.json", "state.json.prev"] {
            fs::write(temp.join(name), "cut").unwrap();
            assert!(folders(&temp, &BTreeSet::new()).unwrap().is_empty());
            delete(&temp, std::slice::from_ref(&path), &BTreeSet::new()).unwrap();
            assert!(path.exists());
        }
    }

    #[test]
    fn a_plan_cannot_delete_a_new_runner_or_another_folder() {
        let (temp, path) = saved();
        let other = temp.join("r1");
        fs::create_dir(&other).unwrap();
        let named = BTreeSet::new();
        let list = folders(&temp, &named).unwrap();
        let paths = planned(&list, &KeepSpec::default(), list[0].at_ms + 91 * DAY);
        assert_eq!(paths, std::slice::from_ref(&path));
        let pid = std::process::id();
        let claim = spawn::Claim { v: spawn::VERSION, pid, identity: canvas_sys::process::identity(pid).unwrap(), ..Default::default() };
        let old = fs::read(path.join(spawn::CLAIM)).unwrap();
        fs::write(path.join(spawn::CLAIM), serde_json::to_vec(&claim).unwrap()).unwrap();
        delete(&temp, &paths, &named).unwrap();
        assert!(path.exists());
        fs::write(path.join(spawn::CLAIM), old).unwrap();
        delete(&temp, &[other.clone(), path.clone()], &named).unwrap();
        assert!(!path.exists() && other.exists());
    }

    #[test]
    fn a_live_record_or_an_open_proof_stops_a_stale_plan() {
        let (temp, path) = saved();
        let planned = std::slice::from_ref(&path);
        delete(&temp, planned, &BTreeSet::from(["r1".to_owned()])).unwrap();
        assert!(path.exists());
        fs::create_dir(temp.join(spawn::LIVE)).unwrap();
        fs::write(spawn::record_path(&path), "cut").unwrap();
        delete(&temp, planned, &BTreeSet::new()).unwrap();
        assert!(path.exists());
    }

    #[test]
    fn a_link_in_a_run_folder_is_not_followed() {
        let (temp, path) = saved();
        let other = temp.join("outside");
        fs::create_dir(&other).unwrap();
        fs::write(other.join("proof"), "kept").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&other, path.join("link")).unwrap();
        #[cfg(windows)]
        if let Err(e) = std::os::windows::fs::symlink_dir(&other, path.join("link")) {
            assert_eq!(e.raw_os_error(), Some(1314));
            return;
        }
        assert!(folders(&temp, &BTreeSet::new()).unwrap().is_empty());
        delete(&temp, std::slice::from_ref(&path), &BTreeSet::new()).unwrap();
        assert!(path.exists() && other.join("proof").exists());
        // Its folder for temporary files as a link protects the run as well; a link in that folder goes with it.
        fs::rename(path.join("link"), path.join(TMP)).unwrap();
        delete(&temp, std::slice::from_ref(&path), &BTreeSet::new()).unwrap();
        assert!(path.exists());
        fs::rename(path.join(TMP), path.join("link")).unwrap();
        fs::create_dir(path.join(TMP)).unwrap();
        fs::rename(path.join("link"), path.join(TMP).join("link")).unwrap();
        assert_eq!(folders(&temp, &BTreeSet::new()).unwrap().len(), 1);
        delete(&temp, std::slice::from_ref(&path), &BTreeSet::new()).unwrap();
        assert!(!path.exists() && other.join("proof").exists());
    }
}
