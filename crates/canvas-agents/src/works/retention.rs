// engine.rs: on the second thread (`works-clean` in host::step), after Schedule::due:
// super::retention::clean(&dir, &keep, &named, now_ms)

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use canvas_model::works::keeper::spec::KeepSpec;
use canvas_model::works::keeper::state::{KeeperState, Outcome, Phase, STATE_VERSION};
use canvas_model::works::keeper::{Clock, HOUR, MIN};

use super::{helpers, record, spawn, store, tree::Proc};

const LIMIT: usize = 50;

// Require an hour of steady time, also after a restart or a clock change.
#[derive(Default)]
pub(super) struct Schedule {
    last: Option<Clock>,
    since: u64,
}

impl Schedule {
    pub(super) fn due(&mut self, now: &Clock) -> bool {
        let steady = self.last.replace(*now).is_some_and(|last| {
            now.wall_ms >= last.wall_ms && now.mono_ms >= last.mono_ms
                && (now.wall_ms - last.wall_ms).abs_diff(now.mono_ms - last.mono_ms) < MIN
        });
        if !steady {
            self.since = now.mono_ms;
        }
        if now.mono_ms.saturating_sub(self.since) < HOUR {
            return false;
        }
        self.since = now.mono_ms;
        true
    }
}

#[derive(Clone, Debug, Default)]
pub struct RunFolder {
    pub path: PathBuf,
    pub at_ms: u64,
    pub bytes: u64,
    pub failed: bool,
    pub alive: bool,
    pub open_proof: bool,
    pub ended_in_both: bool,
}

pub fn plan(folders: &[RunFolder], keep: &KeepSpec, now_ms: u64) -> Vec<PathBuf> {
    if folders.iter().any(|f| f.at_ms > now_ms) {
        return Vec::new();
    }
    let mut bytes: u128 = folders.iter().map(|f| u128::from(f.bytes)).sum();
    let mut candidates: Vec<_> = folders.iter().filter(|f| f.ended_in_both && !f.alive && !f.open_proof && f.at_ms != 0).collect();
    let expired = |f: &RunFolder| now_ms - f.at_ms >= if f.failed { keep.failed_ms } else { keep.runs_ms };
    // Count expired folders first so they do not cost a newer run too.
    candidates.sort_by(|a, b| (!expired(a), a.failed, a.at_ms, &a.path).cmp(&(!expired(b), b.failed, b.at_ms, &b.path)));
    let mut paths = Vec::new();
    for f in candidates {
        if paths.len() == LIMIT || (!expired(f) && bytes <= (u128::from(keep.size_gb) << 30)) {
            break;
        }
        paths.push(f.path.clone());
        bytes -= u128::from(f.bytes);
    }
    paths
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

fn copies(factory: &Path) -> Option<[KeeperState; 2]> {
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
fn ended(states: &[KeeperState; 2], id: &str, number: u64) -> bool {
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

// An unreadable entry or a link anywhere protects the whole folder.
fn measure(dir: &Path) -> Option<(u64, u64)> {
    let mut pending = vec![dir.to_owned()];
    let (mut bytes, mut last) = (0_u64, UNIX_EPOCH);
    while let Some(path) = pending.pop() {
        let meta = fs::symlink_metadata(&path).ok()?;
        if !plain(&meta) {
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
    let Some(states) = copies(factory) else { return Ok(Vec::new()) };
    let mut found = Vec::new();
    for entry in fs::read_dir(factory.join("runs"))? {
        let path = entry?.path();
        let Some((id, number)) = run_id(&path) else { continue };
        if !directory(&path) {
            continue;
        }
        let Some((bytes, at_ms)) = measure(&path) else { continue };
        let ended_in_both = ended(&states, id, number);
        let open_proof = named.contains(id);
        let alive = !ended_in_both || open_proof || !quiet(&path, factory).unwrap_or(false);
        let failed = alive || failed(&states, id, &path);
        found.push(RunFolder { path, at_ms, bytes, failed, alive, open_proof, ended_in_both });
    }
    Ok(found)
}

fn delete(factory: &Path, planned: &[PathBuf], named: &BTreeSet<String>) -> io::Result<()> {
    let runs = factory.join("runs");
    let Some(_factory) = pin(factory) else { return Ok(()) };
    let Some(_runs) = pin(&runs) else { return Ok(()) };
    #[cfg(target_os = "linux")]
    let parent = {
        use std::os::fd::AsRawFd;
        // A rename of `runs` must not redirect a deletion to its replacement.
        PathBuf::from(format!("/proc/self/fd/{}", _runs.as_raw_fd()))
    };
    #[cfg(not(target_os = "linux"))]
    let parent = &runs;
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
            fs::remove_dir_all(dir)?;
        }
    }
    Ok(())
}

pub(super) fn clean(dir: &Path, keep: &KeepSpec, named: &BTreeSet<String>, now_ms: u64) -> io::Result<()> {
    let Some(_factory) = pin(dir) else { return Ok(()) };
    let Some(_runs) = pin(&dir.join("runs")) else { return Ok(()) };
    let folders = folders(dir, named)?;
    if folders.iter().any(|f| f.at_ms > now_ms) || copies(dir).is_none() {
        return Ok(());
    }
    record::clean(dir, now_ms, keep.records_ms)?;
    delete(dir, &plan(&folders, keep, now_ms), named)?;
    for folder in folders.iter().filter(|f| f.ended_in_both && !f.alive && !f.open_proof) {
        if directory(&folder.path) && measure(&folder.path).is_some() && quiet(&folder.path, dir).unwrap_or(false) {
            super::world::drop_look(&folder.path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::testing::Temp;
    use canvas_model::works::keeper::{DAY, state::RunRec};

    fn run(n: u64) -> RunFolder {
        RunFolder { path: format!("r{n}").into(), at_ms: n * DAY, ended_in_both: true, ..RunFolder::default() }
    }

    #[test]
    fn a_live_run_and_an_open_proof_are_never_deleted() {
        let list = [RunFolder { alive: true, bytes: 9 << 30, ..run(1) }, RunFolder { open_proof: true, ..run(2) }, RunFolder { ended_in_both: false, ..run(3) }, run(4)];
        assert_eq!(plan(&list, &KeepSpec::default(), 100 * DAY), [run(4).path]);
    }

    #[test]
    fn over_the_size_the_oldest_good_runs_go_first() {
        let list = [4, 1, 3, 2].map(|n| RunFolder { failed: n == 1, bytes: 2 << 30, ..run(n) });
        assert_eq!(plan(&list, &KeepSpec::default(), 6 * DAY), [run(2).path, run(3).path]);
        let keep = KeepSpec { size_gb: 10, ..KeepSpec::default() };
        assert_eq!(plan(&list, &keep, 50 * DAY), [run(2).path, run(3).path, run(4).path]);
        assert_eq!(plan(&list, &keep, 100 * DAY).len(), 4);
        assert_eq!(plan(&(1..=60).map(run).collect::<Vec<_>>(), &keep, 100 * DAY).len(), 50);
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
        assert!(plan(&[run(1), run(100)], &KeepSpec::default(), 99 * DAY).is_empty());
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
        assert!(plan(&list, &keep, due - 1).is_empty());
        clean(&temp, &keep, &named, due).unwrap();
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
        let planned = plan(&[recent, old], &keep, now);
        assert_eq!(planned, std::slice::from_ref(&path));
        delete(&temp, &planned, &named).unwrap();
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
            assert!(plan(&list, &keep, list[0].at_ms + keep.runs_ms).is_empty());
            assert_eq!(plan(&list, &keep, list[0].at_ms + keep.failed_ms), std::slice::from_ref(&path));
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
        let paths = plan(&list, &KeepSpec::default(), list[0].at_ms + 91 * DAY);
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
    }
}
