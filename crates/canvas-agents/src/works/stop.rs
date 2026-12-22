//! The emergency stop. It needs no service, opens no pipe and reads no state:
//! a damaged state cannot stop it. First the stop file, which every runner and
//! every engine respects until a person ends the stop; then every run of every
//! factory; then the approved program of each factory.
//!
//! It says "all stopped" only when it knows that. For all others it names the
//! run, the reason and each process that lives, so that a person can act.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use canvas_model::works::keeper::spec::Program;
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

/// Stops all factories of a data home, or one.
pub fn emergency(home: &Path, factory: Option<&str>) -> StopReport {
    let mut report = StopReport { no_file: set(home, factory).err().map(|e| e.to_string()), ..StopReport::default() };
    let mut runs: BTreeMap<PathBuf, Result<Standing, String>> = BTreeMap::new();
    let mut unread = pass(home, factory, &mut runs);
    std::thread::scope(|scope| {
        let folders = folders(home, factory).unwrap_or_default();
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
    for (dir, end) in runs {
        match end {
            Ok(Standing::Works) => report.stopped += 1,
            Ok(Standing::Ended) => report.gone += 1,
            Ok(Standing::Waits) => report.never += 1,
            Ok(Standing::Over) => {}
            Err(why) => report.failed.push(open(&dir, &why)),
        }
    }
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
    let mut found = Vec::new();
    match folders(home, factory) {
        Ok(folders) => {
            for dir in folders {
                match spawn::all(&dir) {
                    Ok(all) => found.extend(all),
                    Err(e) => unread.push(format!("The runs in {} cannot be listed: {e}", dir.display())),
                }
            }
        }
        Err(e) => unread.push(format!("The factories in {} cannot be listed: {e}", super::root(home).display())),
    }
    found.extend(runs.keys().cloned());
    found.sort();
    found.dedup();
    found.retain(|dir| !matches!(runs.get(dir), Some(Ok(_))));
    let ends: Vec<_> = std::thread::scope(|scope| {
        let ends: Vec<_> = found.into_iter().map(|dir| scope.spawn(move || (stop(&dir), dir))).collect();
        ends.into_iter().filter_map(|end| end.join().ok()).collect()
    });
    for (end, dir) in ends {
        let worked = matches!(runs.get(&dir), Some(Err(_)));
        // One that was open before did work, also when it has ended by itself now.
        runs.insert(dir, end.map(|standing| if worked { Standing::Works } else { standing }));
    }
    unread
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
