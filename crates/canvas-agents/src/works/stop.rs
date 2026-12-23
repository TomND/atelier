//! The emergency stop. It needs no service, opens no pipe and reads no state:
//! a damaged state cannot stop it. First the stop file, which every runner and
//! every engine respects until a person ends the stop; then every run of every
//! factory; then the approved program of each factory.
//!
//! It says "all stopped" only when it knows that. For all others it names the
//! run, the reason and each process that lives, so that a person can act.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use canvas_model::works::keeper::spec::Program;
use canvas_model::works::keeper::state::Outcome;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::spawn::{self, Standing};

/// How long runs may take to end.
const LIMIT: Duration = Duration::from_secs(10);
const PROGRAM_LIMIT: Duration = Duration::from_secs(30);

/// What an emergency stop did.
#[derive(Debug, Default, PartialEq)]
pub struct StopReport {
    /// Runs that worked.
    pub stopped: u32,
    /// Runs whose runner had ended before; what it left is ended.
    pub gone: u32,
    /// Runs that had not begun, and never will.
    pub never: u32,
    /// What is not stopped, or what nobody can say: one text for each.
    pub failed: Vec<String>,
    /// Why the stop file is not there: new work can start.
    pub no_file: Option<String>,
    /// The approved programs that did not do their work.
    pub programs: Vec<String>,
}

impl StopReport {
    fn count(&mut self, runs: BTreeMap<PathBuf, Result<Standing, String>>) {
        for (dir, end) in runs {
            match end {
                Ok(Standing::Works) => self.stopped += 1,
                Ok(Standing::Ended) => self.gone += 1,
                Ok(Standing::Waits) => self.never += 1,
                Ok(Standing::Over) => {}
                Err(why) => self.failed.push(open(&dir, &why)),
            }
        }
    }

    /// Nothing runs, and nothing starts.
    pub fn all(&self) -> bool {
        self.failed.is_empty() && self.no_file.is_none()
    }
}

impl std::fmt::Display for StopReport {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        if self.all() {
            writeln!(f, "All runs are stopped, and nothing starts until a person ends the emergency stop.")?;
        } else {
            writeln!(f, "NOT EVERYTHING IS STOPPED.")?;
        }
        if let Some(why) = &self.no_file {
            writeln!(f, "- The stop file could not be written ({why}): new work can start. Stop the Atelier service too: atelier service stop")?;
        }
        self.failed.iter().try_for_each(|text| writeln!(f, "- {text}"))?;
        self.programs.iter().try_for_each(|text| writeln!(f, "- The emergency program: {text}"))?;
        write!(f, "Stopped: {}. Had ended before: {}. Will not start: {}.", self.stopped, self.gone, self.never)
    }
}

/// The stop file of the data home, or of the factory `key`.
pub fn file(home: &Path, key: Option<&str>) -> PathBuf {
    key.map_or_else(|| super::root(home), |key| super::dir(home, key)).join(super::STOP)
}

/// Writes the stop file; one that is there stays.
pub fn set(home: &Path, key: Option<&str>) -> io::Result<()> {
    let path = file(home, key);
    if path.is_file() {
        return Ok(());
    }
    super::make_dir(path.parent().unwrap_or(home))?;
    canvas_sys::fs::write_private(&path, format!("emergency stop at {} (Unix ms)\n", super::now_ms()).as_bytes())
}

/// Where the engine keeps a person's "stop now" beside its state: the folder
/// of the factory, or, when that disk does not work, the group's folder.
pub(super) fn now_files(dir: &Path, folder: &Path) -> [PathBuf; 2] {
    [dir.join("stopped-now"), folder.join(".canvas").join("factory.stopped")]
}

/// Keeps the stop in one of [`now_files`], or deletes both.
pub(super) fn keep_now(dir: &Path, folder: &Path, on: bool) -> Result<(), String> {
    let files = now_files(dir, folder);
    if !on {
        for path in &files {
            match std::fs::remove_file(path) {
                Err(e) if !matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return Err(format!("The stop in {} cannot be deleted, and a restart stops the factory again: {e}", path.display())),
                _ => {}
            }
        }
        return Ok(());
    }
    let mut why = Vec::new();
    for path in &files {
        match canvas_sys::fs::write_private(path, format!("stopped at {} (Unix ms); resume the factory in a window\n", super::now_ms()).as_bytes()) {
            Ok(()) => return Ok(()),
            Err(e) => why.push(format!("{}: {e}", path.display())),
        }
    }
    Err(why.join("; "))
}

/// Before one factory's emergency ends: each other factory gets a stop file
/// of its own in the place of the one for all.
pub(super) fn keep_for_others(home: &Path, key: &str) -> Result<(), String> {
    if !super::is_there(&file(home, None)) {
        return Ok(());
    }
    let cannot = |e: io::Error| format!("the emergency stop stays, because it cannot be kept for the other factories: {e}");
    let mut keys: Vec<String> = super::connected(home).map_err(cannot)?.into_iter().map(|reg| reg.key).collect();
    keys.extend(folders(home, None).map_err(cannot)?.iter().filter_map(|dir| Some(dir.file_name()?.to_str()?.to_owned())));
    keys.sort();
    keys.dedup();
    keys.iter().filter(|other| *other != key).try_for_each(|other| set(home, Some(other)).map_err(cannot))
}

/// Ends the runs of a factory that has no engine now; no stop file for the
/// runners, and no approved program.
pub(super) fn end_runs(home: &Path, key: &str) -> StopReport {
    let (mut runs, mut report) = (BTreeMap::new(), StopReport::default());
    let mut unread = pass(home, Some(key), &mut runs);
    let end = Instant::now() + LIMIT / 2;
    while (runs.values().any(Result::is_err) || !unread.is_empty()) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(100));
        unread = pass(home, Some(key), &mut runs);
    }
    report.failed = unread;
    report.count(runs);
    report
}

/// The service is stopped on purpose, also when none answers: nothing starts
/// it again. Gives a line for each run that still lives.
pub fn service_stopped(instance: &canvas_common::paths::Instance) -> io::Result<Vec<String>> {
    let old = canvas_common::stopped::read(instance).filter(|old| old.pid != 0);
    let stopped = canvas_common::stopped::Stopped { stopped_ms: super::now_ms(), by: "atelier service stop".into(), ..old.unwrap_or_default() };
    canvas_common::stopped::write(instance, &stopped)?;
    let mut lines = Vec::new();
    for dir in folders(&instance.home, None)? {
        let name = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
        match spawn::all(&dir) {
            Ok(runs) => lines.extend(runs.iter().chain(&super::keepalive::folders(&dir).unwrap_or_default()).filter_map(|run| {
                let living = spawn::living(run);
                let standing = spawn::standing(run);
                let text = match standing {
                    Ok(Standing::Works) => "works".to_owned(),
                    Err(e) => format!("cannot be read ({e})"),
                    Ok(_) if !living.is_empty() => "has ended, but not all of its processes".to_owned(),
                    Ok(_) => return None,
                };
                let list = living.iter().map(|p| format!("{} ({})", p.pid, p.name)).collect::<Vec<_>>().join(", ");
                Some(format!("The run {} of {name} {text}: {}", run.file_name().unwrap_or_default().to_string_lossy(), if list.is_empty() { "no process of it is known" } else { &list }))
            })),
            Err(e) => lines.push(format!("The runs of {name} cannot be listed: {e}")),
        }
    }
    Ok(lines)
}

/// Stops all factories of a data home, or one.
pub fn emergency(home: &Path, factory: Option<&str>) -> StopReport {
    let mut report = StopReport { no_file: set(home, factory).err().map(|e| e.to_string()), ..StopReport::default() };
    let mut runs: BTreeMap<PathBuf, Result<Standing, String>> = BTreeMap::new();
    let mut unread = pass(home, factory, &mut runs);
    let helped = folders(home, factory).unwrap_or_default();
    helped.iter().for_each(|dir| drop(super::keepalive::stop_all(dir)));
    std::thread::scope(|scope| {
        let folders = helped.clone();
        let programs: Vec<_> = folders.into_iter().map(|dir| scope.spawn(move || run_program(&dir))).collect();
        let end = Instant::now() + LIMIT;
        // A runner that got its claim before the stop file was there can
        // appear until now.
        let mut quiet = 0;
        while quiet < 2 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(300));
            let before = runs.len();
            let open = |runs: &BTreeMap<PathBuf, Result<Standing, String>>| runs.values().any(Result::is_err);
            unread = pass(home, factory, &mut runs);
            quiet = if runs.len() == before && !open(&runs) && unread.is_empty() { quiet + 1 } else { 0 };
        }
        report.programs = programs.into_iter().filter_map(|program| program.join().unwrap_or_else(|_| Some(Err("it could not be run".into())))?.err()).collect();
    });
    report.failed = unread;
    report.failed.extend(helped.iter().filter_map(|dir| super::keepalive::end_all(dir, LIMIT / 2).err()));
    report.count(runs);
    report
}

/// One text about a run that is not stopped.
fn open(dir: &Path, why: &str) -> String {
    let living = spawn::living(dir);
    let list = living.iter().map(|p| format!("{} ({})", p.pid, p.name)).collect::<Vec<_>>().join(", ");
    let part = |at: usize| dir.ancestors().nth(at).and_then(Path::file_name).unwrap_or_default().to_string_lossy();
    let rest = if list.is_empty() { "no process of it is known to run".to_owned() } else { format!("these processes run, end them yourself: {list}") };
    format!("Run {} of {}: {why}; {rest}. Its folder: {}", part(0), part(2), dir.display())
}

/// Tries each run that is not stopped yet, all at the same time: one that
/// hangs does not keep the others alive. Gives what cannot be listed.
fn pass(home: &Path, factory: Option<&str>, runs: &mut BTreeMap<PathBuf, Result<Standing, String>>) -> Vec<String> {
    let mut unread = Vec::new();
    let (mut found, mut works) = (Vec::new(), BTreeSet::new());
    match folders(home, factory) {
        Ok(folders) => {
            for dir in folders {
                // Those that work are not among those that only the look finds.
                works.extend(spawn::recorded(&dir).unwrap_or_default());
                let (all, fault) = spawn::listed(&dir);
                found.extend(all);
                unread.extend(fault.map(|e| format!("The runs in {} cannot be listed: {e}", dir.display())));
            }
        }
        Err(e) => unread.push(format!("The factories in {} cannot be listed: {e}", super::root(home).display())),
    }
    found.extend(runs.keys().cloned());
    found.sort();
    found.dedup();
    found.retain(|dir| !matches!(runs.get(dir), Some(Ok(_))));
    let (works, found): (Vec<PathBuf>, Vec<PathBuf>) = found.into_iter().partition(|dir| works.contains(dir));
    let over = |dir: &Path| matches!(spawn::standing(dir), Ok(Standing::Over)).then_some(Ok(Standing::Over));
    for (dir, end) in each(&works, &found, over, stop) {
        let worked = matches!(runs.get(&dir), Some(Err(_)));
        // One that was open before did work, also when it has ended by itself now.
        // Its runner can see the stop file before this looks at it, and end it.
        let ended = || works.contains(&dir) && spawn::result_of(&dir).is_some_and(|result| result.outcome == Outcome::Stopped);
        let end = end.map(|standing| if worked || standing == Standing::Over && ended() { Standing::Works } else { standing });
        runs.insert(dir, end);
    }
    unread
}

/// So many runs are looked at at the same time. There can be 10,000 that are
/// over, and no system gives a program so many threads.
const LOOKS: usize = 16;

/// `stop` of all that work, at once and without a look. Of the others what
/// `over` says, or else `stop`. Each `stop` has a thread of its own. A panic, or
/// no thread, leaves none out and stops no other.
fn each<T: Send>(works: &[PathBuf], dirs: &[PathBuf], over: impl Fn(&Path) -> Option<Result<T, String>> + Sync, stop: impl Fn(&Path) -> Result<T, String> + Sync) -> Vec<(PathBuf, Result<T, String>)> {
    let (next, ends) = (AtomicUsize::new(0), Mutex::new(Vec::new()));
    let done = |dir: &Path, end| ends.lock().unwrap_or_else(PoisonError::into_inner).push((dir.to_owned(), end));
    let end = |dir: &Path| done(dir, catch_unwind(AssertUnwindSafe(|| stop(dir))).unwrap_or_else(|_| Err("its stop failed".into())));
    std::thread::scope(|scope| {
        let (over, end, done, next) = (&over, &end, &done, &next);
        let mut late = Vec::new();
        for dir in works {
            if std::thread::Builder::new().spawn_scoped(scope, move || end(dir)).is_err() {
                late.push(dir);
            }
        }
        late.into_iter().for_each(|dir| end(dir));
        let look = move || {
            while let Some(dir) = dirs.get(next.fetch_add(1, Ordering::Relaxed)) {
                match catch_unwind(AssertUnwindSafe(|| over(dir))) {
                    Ok(Some(is)) => done(dir, is),
                    _ if std::thread::Builder::new().spawn_scoped(scope, move || end(dir)).is_ok() => {}
                    _ => end(dir),
                }
            }
        };
        for _ in 1..LOOKS.min(dirs.len()) {
            let _ = std::thread::Builder::new().spawn_scoped(scope, look);
        }
        look();
    });
    ends.into_inner().unwrap_or_else(PoisonError::into_inner)
}

fn stop(dir: &Path) -> Result<Standing, String> {
    let standing = spawn::standing(dir).map_err(|e| e.to_string())?;
    if standing != Standing::Over {
        spawn::kill(dir).map_err(|e| e.to_string())?;
    }
    Ok(standing)
}

/// The folders of the factories, also of those that are not connected any more.
fn folders(home: &Path, factory: Option<&str>) -> io::Result<Vec<PathBuf>> {
    match factory {
        Some(key) => Ok(vec![super::dir(home, key)]),
        None => Ok(spawn::entries(&super::root(home))?.into_iter().filter(|path| path.is_dir()).collect()),
    }
}

/// `emergency.json`: the approved program, as it was at the approval.
#[derive(Serialize, Deserialize)]
struct Kept {
    /// The full path of the program, then its arguments.
    program: Vec<String>,
    cwd: PathBuf,
    limit_ms: u64,
    /// SHA-256 of the program and of each file among its arguments.
    files: BTreeMap<PathBuf, String>,
}

fn kept_path(dir: &Path) -> PathBuf {
    dir.join("emergency.json")
}

/// Keeps the approved program for a time without a service (`None`: there is
/// none any more). `cwd`: the group's folder.
pub fn keep_program(home: &Path, key: &str, cwd: &Path, program: Option<&Program>) -> io::Result<()> {
    let path = kept_path(&super::dir(home, key));
    let Some(program) = program else {
        return match std::fs::remove_file(&path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        };
    };
    let mut files = BTreeMap::new();
    for word in &program.program {
        let file = cwd.join(word);
        if file.is_file() {
            files.insert(file.clone(), hash(&file)?);
        }
    }
    if program.program.first().is_none_or(|name| !Path::new(name).is_absolute() || !files.contains_key(Path::new(name))) {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "the emergency program is not the full path of a file"));
    }
    let kept = Kept { program: program.program.clone(), cwd: cwd.to_owned(), limit_ms: program.limit_ms, files };
    canvas_sys::fs::write_private(&path, &serde_json::to_vec_pretty(&kept)?)
}

fn hash(path: &Path) -> io::Result<String> {
    Ok(Sha256::digest(std::fs::read(path)?).iter().map(|b| format!("{b:02x}")).collect())
}

/// Runs the kept program of a factory (`None`: it has none).
fn run_program(dir: &Path) -> Option<Result<(), String>> {
    let path = kept_path(dir);
    let kept: Kept = match std::fs::read(&path) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(kept) => kept,
            Err(e) => return Some(Err(format!("{} is damaged, and it did not run: {e}", path.display()))),
        },
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => return None,
        Err(e) => return Some(Err(format!("{} cannot be read, and it did not run: {e}", path.display()))),
    };
    if let Some((file, _)) = kept.files.iter().find(|(file, was)| hash(file).ok().as_ref() != Some(was)) {
        return Some(Err(format!("{} is not as you approved it, and it did not run", file.display())));
    }
    let limit = Duration::from_millis(kept.limit_ms).clamp(Duration::from_secs(1), PROGRAM_LIMIT);
    Some(super::small::run(&kept.program, &kept.cwd, "", limit).map(drop))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::spawn::{Claim, RunSpec};
    use crate::works::testing::Temp;

    fn run(home: &Path, id: &str) -> PathBuf {
        let dir = super::super::dir(home, "paint-app-1").join("runs").join(id);
        spawn::prepare(&dir, &RunSpec { id: id.into(), ..RunSpec::default() }, "").unwrap();
        dir
    }

    #[test]
    fn the_stop_file_is_written_before_the_first_kill() {
        let temp = Temp::new("stop-first");
        let dir = run(&temp, "r1");
        let report = emergency(&temp, None);
        assert_eq!((report.never, report.all()), (1, true), "{report}");
        assert!(file(&temp, None).is_file());
        // A runner that starts now gets no claim.
        assert!(!spawn::claim(&dir, &Claim { v: 1, pid: 1, ..Claim::default() }).unwrap());
        assert!(report.to_string().starts_with("All runs are stopped"));
        assert_eq!(emergency(&temp, None).never, 0, "it is over");
    }

    #[test]
    fn a_stop_is_kept_on_the_disk_that_works() {
        let temp = Temp::new("stop-kept");
        let (dir, folder) = (temp.join("factory"), temp.join("Paint app"));
        std::fs::create_dir_all(folder.join(".canvas")).unwrap();
        // The folder of the factory is a file, so nothing can be in it.
        std::fs::write(&dir, "").unwrap();
        keep_now(&dir, &folder, true).unwrap();
        assert!(now_files(&dir, &folder)[1].is_file());
        keep_now(&dir, &folder, false).unwrap();
        assert!(!now_files(&dir, &folder)[1].exists());
        std::fs::remove_dir(folder.join(".canvas")).unwrap();
        assert!(keep_now(&dir, &folder, true).is_err());
    }

    #[test]
    fn the_end_of_one_emergency_is_not_the_end_for_the_others() {
        let temp = Temp::new("stop-others");
        for key in ["paint-app-1", "todo-bot-1"] {
            std::fs::create_dir_all(super::super::dir(&temp, key)).unwrap();
        }
        set(&temp, None).unwrap();
        keep_for_others(&temp, "paint-app-1").unwrap();
        assert!(file(&temp, Some("todo-bot-1")).is_file() && !file(&temp, Some("paint-app-1")).exists());
        // It cannot be kept: then the one for all stays.
        std::fs::remove_file(file(&temp, Some("todo-bot-1"))).unwrap();
        std::fs::create_dir(file(&temp, Some("todo-bot-1"))).unwrap();
        assert!(keep_for_others(&temp, "paint-app-1").is_err());
    }

    #[test]
    fn a_service_that_does_not_run_is_stopped_on_purpose_too() {
        let temp = Temp::new("stop-service");
        let instance = canvas_common::paths::Instance { name: "test".into(), home: temp.join("home"), sessions_dir: temp.join("sessions") };
        assert_eq!(service_stopped(&instance).unwrap(), Vec::<String>::new());
        assert!(canvas_common::stopped::read(&instance).unwrap().by.contains("service stop"));
        let (dir, me) = (run(&instance.home, "r1"), std::process::id());
        run(&instance.home, "r2");
        let claim = Claim { v: 1, pid: me, identity: canvas_sys::process::identity(me).unwrap(), ..Claim::default() };
        assert!(spawn::claim(&dir, &claim).unwrap());
        let lines = service_stopped(&instance).unwrap();
        assert!(lines.len() == 1 && lines[0].contains("The run r1 of paint-app-1 works") && lines[0].contains(&me.to_string()), "{lines:?}");
    }

    #[test]
    fn emergency_goes_on_when_the_stop_file_cannot_be_written() {
        let temp = Temp::new("stop-file");
        let dir = run(&temp, "r1");
        std::fs::create_dir(file(&temp, None)).unwrap();
        let report = emergency(&temp, None);
        assert!(!report.all() && report.to_string().contains("new work can start"), "{report}");
        assert_eq!(spawn::look(&dir), canvas_model::works::keeper::state::RunFact::Void);
    }

    #[test]
    fn it_never_says_all_when_it_does_not_know() {
        let temp = Temp::new("stop-unknown");
        let (dir, me) = (run(&temp, "r1"), std::process::id());
        // The claim says that this test is the runner: it must not be ended, so nothing of the run can be read.
        let claim = Claim { v: 1, pid: me, identity: canvas_sys::process::identity(me).unwrap(), ..Claim::default() };
        assert!(spawn::claim(&dir, &claim).unwrap());
        std::fs::create_dir(dir.join("tree.json")).unwrap();
        let report = emergency(&temp, None);
        let text = report.to_string();
        assert!(!report.all() && text.starts_with("NOT EVERYTHING IS STOPPED"), "{text}");
        assert!(text.contains("Run r1 of paint-app-1") && text.contains(&format!("{me} (")), "{text}");
        // A list that cannot be read.
        let runs = super::super::dir(&temp, "todo-bot-1").join("live");
        std::fs::create_dir_all(runs.parent().unwrap()).unwrap();
        std::fs::write(&runs, "").unwrap();
        if spawn::entries(&runs).is_err() {
            assert!(emergency(&temp, Some("todo-bot-1")).failed.len() == 1);
        }
    }

    #[test]
    fn many_runs_that_are_over_take_few_threads_and_one_that_hangs_holds_up_none() {
        let dirs: Vec<PathBuf> = (0..200).map(|n| n.to_string().into()).collect();
        let (now, most, looked) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0));
        let over = |dir: &Path| {
            most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(1));
            now.fetch_sub(1, Ordering::SeqCst);
            looked.fetch_add(1, Ordering::SeqCst);
            assert!(dir != Path::new("199"), "a look that panics");
            (dir.to_string_lossy().parse::<u32>().unwrap() >= 20).then_some(Ok(0))
        };
        // Twenty that wait for the look at all others: more than look.
        let stop = |dir: &Path| {
            let end = Instant::now() + Duration::from_secs(20);
            while looked.load(Ordering::SeqCst) < 200 {
                if Instant::now() > end {
                    return Err("it was held up".into());
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            assert!(dir != Path::new("7"), "a stop that panics");
            Ok(1)
        };
        let ends: BTreeMap<PathBuf, Result<i32, String>> = each(&[], &dirs, over, stop).into_iter().collect();
        assert_eq!(ends.len(), 200);
        assert!(most.load(Ordering::SeqCst) <= LOOKS && LOOKS <= 32);
        for (dir, end) in ends {
            match dir.to_string_lossy().parse::<u32>().unwrap() {
                7 => assert_eq!(end, Err("its stop failed".into())),
                199 | 0..20 => assert_eq!(end, Ok(1)),
                _ => assert_eq!(end, Ok(0)),
            }
        }
        assert!(each(&[], &[], over, stop).is_empty());
    }

    #[test]
    fn a_run_that_works_is_stopped_while_the_looks_at_the_others_hang() {
        let paths = |n: std::ops::Range<u32>| n.map(|n| n.to_string().into()).collect::<Vec<PathBuf>>();
        let (works, others) = (paths(0..30), paths(30..200));
        let stopped = AtomicUsize::new(0);
        // Each look waits for all of those that work.
        let over = |_: &Path| {
            let end = Instant::now() + Duration::from_secs(20);
            while stopped.load(Ordering::SeqCst) < 30 {
                assert!(Instant::now() < end, "it was held up");
                std::thread::sleep(Duration::from_millis(1));
            }
            Some(Ok(0))
        };
        let stop = |_: &Path| {
            stopped.fetch_add(1, Ordering::SeqCst);
            Ok(1)
        };
        let ends = each(&works, &others, over, stop);
        assert_eq!((ends.len(), ends.iter().filter(|(_, end)| *end == Ok(1)).count()), (200, 30));
    }

    #[test]
    fn a_run_whose_own_runner_was_faster_counts_as_stopped() {
        let temp = Temp::new("stop-by-itself");
        // Over before: it has no record, or another end.
        for (id, live, outcome) in [("r1", true, "stopped"), ("r2", false, "stopped"), ("r3", true, "good")] {
            let dir = run(&temp, id);
            // Its runner is gone: the number is that of another process.
            let claim = Claim { v: 1, pid: std::process::id(), identity: "gone".into(), ..Claim::default() };
            assert!(spawn::claim(&dir, &claim).unwrap() && spawn::record(&dir, &claim).unwrap());
            std::fs::write(dir.join(spawn::RESULT), format!(r#"{{"v":1,"outcome":"{outcome}"}}"#)).unwrap();
            if !live {
                std::fs::remove_file(spawn::record_path(&dir)).unwrap();
            }
        }
        let (mut runs, mut report) = (BTreeMap::new(), StopReport::default());
        assert!(pass(&temp, None, &mut runs).is_empty());
        report.count(runs);
        assert_eq!(report, StopReport { stopped: 1, ..StopReport::default() });
    }

    /// What of the list can be read is stopped, and the rest is said.
    #[cfg(unix)]
    #[test]
    fn a_list_that_cannot_be_read_whole_keeps_no_run_alive() {
        use std::os::unix::fs::PermissionsExt;
        let temp = Temp::new("stop-half-list");
        let dir = run(&temp, "r1");
        let live = super::super::dir(&temp, "paint-app-1").join("live");
        std::fs::create_dir_all(&live).unwrap();
        std::fs::set_permissions(&live, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read_dir(&live).is_ok() {
            println!("skipped: this user can read everything");
            return;
        }
        let mut runs = BTreeMap::new();
        let unread = pass(&temp, None, &mut runs);
        std::fs::set_permissions(&live, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(unread.len() == 1 && unread[0].contains("cannot be listed"), "{unread:?}");
        assert!(runs.contains_key(&dir), "it was tried");
    }

    /// `cargo test --release -p canvas-agents --lib -- --ignored --nocapture finished_runs_hold_up`
    #[test]
    #[ignore = "measures the time, and makes 40,000 files"]
    fn many_finished_runs_hold_up_no_stop() {
        let temp = Temp::new("stop-many");
        let report = format!(r#"{{"result":"nothing","line":"{}"}}"#, "x".repeat(100));
        let result = format!(r#"{{"v":1,"outcome":"good","exit":0,"flags":[],"clean":true,"role":"loop","at_ms":1,"tail":"{}"}}"#, "y".repeat(500));
        for n in 1..=10_000 {
            let dir = run(&temp, &format!("r{n}"));
            assert!(spawn::claim(&dir, &Claim { v: 1, pid: 4_000_000, identity: "gone".into(), ..Claim::default() }).unwrap());
            std::fs::write(dir.join(spawn::REPORT), &report).unwrap();
            std::fs::write(dir.join(spawn::RESULT), &result).unwrap();
        }
        let factory = super::super::dir(&temp, "paint-app-1");
        let time = |name: &str, what: &mut dyn FnMut()| {
            for _ in 0..2 {
                let begin = Instant::now();
                what();
                println!("the time of {name}: {} ms", begin.elapsed().as_millis());
            }
        };
        time("who is a window", &mut || assert_eq!(super::super::helpers::run_of(&temp, std::process::id()), None));
        time("the list", &mut || assert_eq!(spawn::all(&factory).unwrap().len(), 10_000));
        let mut facts = BTreeMap::new();
        time("the first look", &mut || facts = spawn::all(&factory).unwrap().into_iter().map(|dir| (dir.display().to_string(), spawn::look(&dir))).collect());
        time("a copy of the facts", &mut || assert_eq!(facts.clone().len(), 10_000));
        time("an emergency stop", &mut || assert!(emergency(&temp, None).all()));
    }

    #[test]
    fn one_factory_can_be_stopped_alone() {
        let temp = Temp::new("stop-one");
        run(&temp, "r1");
        let report = emergency(&temp, Some("todo-bot-1"));
        assert_eq!((report.never, report.all()), (0, true));
        assert!(file(&temp, Some("todo-bot-1")).is_file() && !file(&temp, None).exists());
    }

    #[cfg(unix)]
    #[test]
    fn the_approved_program_runs_and_a_changed_one_does_not() {
        use std::os::unix::fs::PermissionsExt;
        let temp = Temp::new("stop-program");
        let (home, folder) = (temp.join("home"), temp.join("Paint app"));
        for dir in [super::super::dir(&home, "paint-app-1"), folder.clone()] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let script = folder.join("off.sh");
        let write = |text: &str| {
            std::fs::write(&script, text).unwrap();
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        write("#!/bin/sh\necho \"$#\" >> ran.txt\n");
        let program = |path: &Path| Program { program: vec![path.display().to_string()], limit_ms: 5_000 };
        keep_program(&home, "paint-app-1", &folder, Some(&program(&script))).unwrap();
        assert!(keep_program(&home, "paint-app-1", &folder, Some(&program(Path::new("off.sh")))).is_err());
        assert_eq!(emergency(&home, None).programs, Vec::<String>::new());
        assert_eq!(std::fs::read_to_string(folder.join("ran.txt")).unwrap(), "0\n", "with no added argument");
        write("#!/bin/sh\necho other >> ran.txt\n");
        let run = run(&home, "r1");
        let report = emergency(&home, None);
        assert!(report.programs.len() == 1 && report.programs[0].contains("not as you approved it"), "{report}");
        assert_eq!((report.never, std::fs::read_to_string(folder.join("ran.txt")).unwrap()), (1, "0\n".into()), "the runs still end");
        drop(run);
        write("#!/bin/sh\nsleep 30\n");
        keep_program(&home, "paint-app-1", &folder, Some(&Program { limit_ms: 1_000, ..program(&script) })).unwrap();
        assert!(emergency(&home, None).programs[0].contains("did not end"));
        keep_program(&home, "paint-app-1", &folder, None).unwrap();
        assert_eq!(emergency(&home, None).programs, Vec::<String>::new());
    }
}
