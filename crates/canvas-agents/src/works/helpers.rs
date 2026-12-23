//! Helpers of a run: processes that work for it outside its process tree (a
//! server that the worker started through another program). A worker names
//! them (`atelier factory helper <pid>`); the runner counts their processor
//! time as progress and ends them with the run.
//!
//! `helpers.json` in the run folder has one JSON object on each line, so two
//! commands at the same time lose nothing, and half a line is no helper.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use canvas_sys::process;
use serde::{Deserialize, Serialize};

use super::args::ENV_RUN_DIR;
use super::spawn;
use super::tree::{Proc, Whose, whose_now};

const FILE: &str = "helpers.json";

/// One line of the file.
#[derive(Serialize, Deserialize)]
struct Line {
    #[serde(flatten)]
    proc: Proc,
    /// What showed that it belongs to the run when it was named. A line
    /// without it names nothing.
    #[serde(default)]
    proof: String,
}

/// Names `pid` as a helper of the run in `dir`. Only a process of that run
/// may do it, and only for a process of this user that started during the run
/// and belongs to it ([`proof`]).
pub fn add(dir: &Path, pid: u32) -> Result<(), String> {
    let unread = |e: io::Error| format!("The run cannot be read: {e}");
    let runner = spawn::live_runner(dir).map_err(unread)?.ok_or("This run is not running.")?;
    if !of_run(dir, &runner, std::process::id()).map_err(unread)? {
        return Err("Only a process of the run can name its helper.".into());
    }
    let proc = Proc::now(pid, "").ok_or_else(|| format!("There is no process {pid}."))?;
    allowed(dir, &runner, &proc)?;
    let proof = proof(dir, &runner, pid).map_err(unread)?.ok_or_else(|| format!("Process {pid} does not belong to this run: no process of the run started it."))?;
    let line = serde_json::to_string(&Line { proc, proof: proof.into() }).map_err(|e| e.to_string())? + "\n";
    std::fs::File::options().create(true).append(true).open(dir.join(FILE)).and_then(|mut file| file.write_all(line.as_bytes())).map_err(|e| format!("The helper cannot be written: {e}"))
}

/// The helpers that run now: (pid, identity).
pub fn live(dir: &Path) -> Vec<(u32, String)> {
    procs(dir).unwrap_or_default().into_iter().map(|p| (p.pid, p.identity)).collect()
}

// Cleanup must keep even an uncertain helper. It needs no right to stop one.
pub(super) fn all_gone(dir: &Path) -> io::Result<bool> {
    let text = match std::fs::read_to_string(dir.join(FILE)) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(e),
    };
    Ok(text.lines().all(|line| serde_json::from_str::<Line>(line).is_ok_and(|line| line.proc.gone())))
}

/// [`live`] for the runner and for the end of a run. Each line is judged
/// again, because any program of this user can write the file. An error is
/// not "no helper".
pub(super) fn procs(dir: &Path) -> io::Result<Vec<Proc>> {
    let Some(runner) = spawn::runner_of(dir)? else { return Ok(Vec::new()) };
    let bytes = match std::fs::read(dir.join(FILE)) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut found: Vec<Proc> = Vec::new();
    for line in String::from_utf8_lossy(&bytes).lines().filter_map(|line| serde_json::from_str::<Line>(line).ok()).filter(|line| !line.proof.is_empty()) {
        let proc = Proc { kept: false, name: String::new(), ..line.proc };
        if proc.runs() && !found.contains(&proc) && allowed(dir, &runner, &proc).is_ok() {
            found.push(proc);
        }
    }
    Ok(found)
}

/// The run's folder in the environment that it started with, or a process of
/// the run that started it and lives.
fn proof(dir: &Path, runner: &spawn::Runner, pid: u32) -> io::Result<Option<&'static str>> {
    if process::started_with(pid, ENV_RUN_DIR).is_some_and(|run| Path::new(&run) == dir) {
        return Ok(Some("environment"));
    }
    Ok(of_run(dir, runner, pid)?.then_some("parent"))
}

/// Never the run itself, the service, another run, or what they started; and
/// a process that is older than the run belongs to somebody else.
fn allowed(dir: &Path, runner: &spawn::Runner, helper: &Proc) -> Result<(), String> {
    let pid = helper.pid;
    if pid == runner.proc.pid || pid == std::process::id() {
        return Err(format!("Process {pid} is the run itself."));
    }
    match (process::process_user_id(pid), process::current_user_id()) {
        (Ok(theirs), Ok(mine)) if theirs == mine => {}
        _ => return Err(format!("Process {pid} belongs to another user.")),
    }
    // Two starts, never a start and the time of a file: those are two clocks.
    match process::start_gap_ms(&runner.proc.identity, &helper.identity) {
        Some(gap) if gap >= 0 => {}
        Some(_) => return Err(format!("Process {pid} started before this run.")),
        None => return Err(format!("Nobody can say if process {pid} started before this run.")),
    }
    match whose_now(dir, pid, runner.proc.pid) {
        Ok(Whose::Kept) => Err(format!("Process {pid} belongs to the service or to another run.")),
        Ok(_) => Ok(()),
        Err(e) => Err(format!("Nobody can say whose process {pid} is: {e}")),
    }
}

/// The program of a process, for a line in a log.
pub fn name_of(pid: u32) -> String {
    #[cfg(windows)]
    let name = process::image_name(pid);
    #[cfg(unix)]
    let name = process::process_entries().into_iter().find(|(id, ..)| *id == pid).map(|(.., name)| name);
    name.unwrap_or_else(|| "nobody can say which".into())
}

/// A process and those above it, with their programs, the nearest first. A
/// parent is older than its child: a younger one only has its number.
pub fn above(pid: u32) -> Vec<(u32, String)> {
    let all: std::collections::HashMap<u32, (u32, String)> = process::process_entries().into_iter().map(|(id, parent, name)| (id, (parent, name))).collect();
    let (mut chain, mut at) = (Vec::new(), pid);
    while let Some((parent, name)) = all.get(&at)
        && chain.len() < 64
    {
        chain.push((at, name.clone()));
        if *parent == 0 || *parent == at || !process::process_start_ms(*parent).zip(process::process_start_ms(at)).is_some_and(|(p, c)| p <= c) {
            break;
        }
        at = *parent;
    }
    chain
}

/// The run of any factory of the data home that `pid` belongs to. It finds
/// the processes under the runner, and those that the runner has seen; a
/// program that hides from its runner is not found.
pub fn run_of(home: &Path, pid: u32) -> Option<String> {
    for factory in spawn::entries(&super::root(home)).ok()?.into_iter().filter(|path| path.is_dir()) {
        let mut all = spawn::all(&factory).unwrap_or_default();
        let live: BTreeSet<PathBuf> = spawn::entries(&factory.join(spawn::LIVE)).unwrap_or_default().into_iter().collect();
        if let Some(over) = OVER.lock().unwrap_or_else(PoisonError::into_inner).get_mut(&factory) {
            let mut still = BTreeSet::new();
            all.retain(|dir| match id_of(dir).and_then(|name| over.take(name)) {
                Some(name) if !live.contains(&spawn::record_path(dir)) => !still.insert(name),
                _ => true,
            });
            *over = still;
        }
        let mut over = Vec::new();
        let mut found = None;
        for dir in all {
            match spawn::live_runner(&dir) {
                Ok(Some(runner)) if of_run(&dir, &runner, pid).unwrap_or(false) => {
                    found = Some(dir.file_name()?.to_string_lossy().into_owned());
                    break;
                }
                Ok(None) if dir.join(spawn::RESULT).is_file() => over.extend(id_of(&dir).map(Box::from)),
                _ => {}
            }
        }
        OVER.lock().unwrap_or_else(PoisonError::into_inner).entry(factory).or_default().extend(over);
        if found.is_some() {
            return found;
        }
    }
    None
}

/// By factory, the names of the runs that have a result and no runner any more. Each
/// connection of a window or a program asks, and there can be 10,000 of them.
static OVER: Mutex<BTreeMap<PathBuf, BTreeSet<Box<str>>>> = Mutex::new(BTreeMap::new());

fn id_of(dir: &Path) -> Option<&str> {
    dir.file_name()?.to_str()
}

/// Whether `pid` is a process of the run: the runner is above it, or the
/// runner has seen it or one above it.
fn of_run(dir: &Path, runner: &spawn::Runner, pid: u32) -> io::Result<bool> {
    #[cfg(unix)]
    if process::session_of(pid) == Some(runner.proc.pid) {
        return Ok(true);
    }
    let parents: std::collections::HashMap<u32, u32> = process::process_pairs().into_iter().collect();
    let seen = spawn::tree_of(dir)?;
    let mut at = pid;
    for _ in 0..64 {
        if at == runner.proc.pid || seen.iter().any(|p| p.pid == at && p.runs()) {
            return Ok(true);
        }
        // A parent is older than its child; a younger one only has its number.
        match parents.get(&at) {
            Some(&parent) if parent != 0 && parent != at && process::process_start_ms(parent).zip(process::process_start_ms(at)).is_some_and(|(p, c)| p <= c) => at = parent,
            _ => return Ok(false),
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::spawn::Claim;
    use crate::works::testing::Temp;
    use canvas_sys::spawn::CommandExt;
    use std::process::{Child, Command, Stdio};

    struct Sleeper(Child);

    impl Sleeper {
        fn new() -> Sleeper {
            let mut command = if cfg!(windows) { Command::new("ping") } else { Command::new("sleep") };
            command.args(if cfg!(windows) { &["-n", "60", "127.0.0.1"][..] } else { &["60"] });
            Sleeper(command.stdin(Stdio::null()).stdout(Stdio::null()).no_window().spawn().unwrap())
        }
    }

    impl Drop for Sleeper {
        fn drop(&mut self) {
            let _ = (self.0.kill(), self.0.wait());
        }
    }

    /// A run whose runner is the process `pid`.
    fn run_of(temp: &Temp, name: &str, pid: u32, at_ms: u64) -> std::path::PathBuf {
        let dir = temp.join("works").join("paint-app-1").join("runs").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(spawn::claim(&dir, &Claim { v: 1, pid, identity: process::identity(pid).unwrap(), at_ms, ..Claim::default() }).unwrap());
        dir
    }

    #[test]
    fn the_processes_above_one_are_found() {
        let child = Sleeper::new();
        let chain: Vec<u32> = above(child.0.id()).into_iter().map(|(pid, _)| pid).collect();
        assert_eq!(chain[..2], [child.0.id(), std::process::id()]);
        assert!(above(u32::MAX - 1).is_empty());
    }

    #[test]
    fn a_run_that_is_over_is_looked_at_one_time() {
        let (temp, runner) = (Temp::new("over"), Sleeper::new());
        let dir = run_of(&temp, "r1", runner.0.id(), 1);
        let me = std::process::id();
        let claim = |pid: u32| std::fs::write(dir.join(spawn::CLAIM), serde_json::to_vec(&Claim { v: 1, pid, identity: process::identity(pid).unwrap(), ..Claim::default() }).unwrap()).unwrap();
        claim(runner.0.id());
        // Its runner lives: it is looked at again, also with a result.
        std::fs::write(dir.join(spawn::RESULT), r#"{"v":1,"outcome":"good"}"#).unwrap();
        assert_eq!(super::run_of(&temp, me), None);
        claim(me);
        assert_eq!(super::run_of(&temp, me), Some("r1".into()));
        claim(runner.0.id());
        drop(runner);
        // Without a result nobody can say that it is over.
        std::fs::remove_file(dir.join(spawn::RESULT)).unwrap();
        assert_eq!(super::run_of(&temp, me), None);
        claim(me);
        assert_eq!(super::run_of(&temp, me), Some("r1".into()));
        std::fs::write(dir.join(spawn::CLAIM), r#"{"v":1,"pid":4000000,"identity":"gone"}"#).unwrap();
        std::fs::write(dir.join(spawn::RESULT), r#"{"v":1,"outcome":"good"}"#).unwrap();
        assert_eq!(super::run_of(&temp, me), None);
        claim(me);
        assert_eq!(super::run_of(&temp, me), None, "it was over");
        // A record beside the runs says that it has a runner.
        let record = spawn::record_path(&dir);
        std::fs::create_dir_all(record.parent().unwrap()).unwrap();
        std::fs::copy(dir.join(spawn::CLAIM), record).unwrap();
        assert_eq!(super::run_of(&temp, me), Some("r1".into()));
    }

    #[test]
    fn only_the_run_can_declare_its_helper() {
        let (temp, runner, helper) = (Temp::new("helper"), Sleeper::new(), Sleeper::new());
        let now = crate::works::now_ms();
        // This test is above the runner and not below it.
        let foreign = run_of(&temp, "foreign", runner.0.id(), now);
        assert!(add(&foreign, helper.0.id()).unwrap_err().contains("Only a process of the run"));
        let own = run_of(&temp, "own", std::process::id(), now);
        add(&own, helper.0.id()).unwrap();
        assert_eq!(live(&own), [(helper.0.id(), process::identity(helper.0.id()).unwrap())]);
        assert!(add(&temp.join("none"), helper.0.id()).is_err());
        // A window that a run opens is the run's.
        assert_eq!(super::run_of(&temp, helper.0.id()), Some("own".into()));
        std::fs::remove_dir_all(&own).unwrap();
        let _ = std::fs::remove_file(spawn::record_path(&own));
        assert_eq!(super::run_of(&temp, helper.0.id()), None);
        // Another process started the helper, and it has no word of the run.
        let of_runner = spawn::live_runner(&foreign).unwrap().unwrap();
        assert_eq!(proof(&foreign, &of_runner, helper.0.id()).unwrap(), None);
    }

    #[test]
    fn a_process_of_the_service_or_of_another_run_is_no_helper() {
        let (temp, helper) = (Temp::new("helper-other"), Sleeper::new());
        let pid = helper.0.id();
        let own = run_of(&temp, "own", std::process::id(), crate::works::now_ms());
        add(&own, pid).unwrap();
        // Then it turns out to be the service.
        std::fs::create_dir_all(temp.join("reports")).unwrap();
        std::fs::write(temp.join("reports").join("service.json"), format!("{{\"pid\":{pid},\"started_ms\":{}}}", process::process_start_ms(pid).unwrap())).unwrap();
        assert!(add(&own, pid).unwrap_err().contains("the service"));
        assert!(live(&own).is_empty());
    }

    #[test]
    fn a_process_from_before_the_run_is_refused_and_a_set_clock_changes_nothing() {
        let (temp, before) = (Temp::new("helper-before"), Sleeper::new());
        // More than a tick of any system.
        std::thread::sleep(std::time::Duration::from_millis(100));
        let runner = Sleeper::new();
        std::thread::sleep(std::time::Duration::from_millis(100));
        let after = Sleeper::new();
        let (now, hour) = (crate::works::now_ms(), 3_600_000);
        // The clock was set after the claim, back or forward.
        for (name, at_ms) in [("now", now), ("back", now + hour), ("forward", now - hour)] {
            let dir = run_of(&temp, name, runner.0.id(), at_ms);
            let of = spawn::live_runner(&dir).unwrap().unwrap();
            let ask = |child: &Sleeper| allowed(&dir, &of, &Proc::now(child.0.id(), "").unwrap());
            assert!(ask(&before).unwrap_err().contains("started before"), "{name}");
            assert_eq!(ask(&after), Ok(()), "{name}");
            // The same for a file that names both.
            let line = |child: &Sleeper| format!("{{\"pid\":{},\"identity\":\"{}\",\"proof\":\"parent\"}}\n", child.0.id(), process::identity(child.0.id()).unwrap());
            std::fs::write(dir.join(FILE), line(&before) + &line(&after)).unwrap();
            assert_eq!(live(&dir).into_iter().map(|(pid, _)| pid).collect::<Vec<_>>(), [after.0.id()], "{name}");
        }
    }

    #[test]
    fn a_helper_with_another_start_time_is_refused() {
        let (temp, helper) = (Temp::new("helper-time"), Sleeper::new());
        let (pid, now) = (helper.0.id(), crate::works::now_ms());
        let own = run_of(&temp, "own", std::process::id(), now);
        // The number is right, and the process is another one; and a line that proves nothing.
        std::fs::write(own.join(FILE), format!("{{\"pid\":{pid},\"identity\":\"1\",\"proof\":\"parent\"}}\n{{\"pid\":{pid},\"identity\":\"{}\"}}\n", process::identity(pid).unwrap())).unwrap();
        assert!(live(&own).is_empty());
    }
}
