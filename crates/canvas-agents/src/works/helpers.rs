//! Helpers of a run: processes that work for it outside its process tree (a
//! server that the worker started through another program). A worker names
//! them (`atelier factory helper <pid>`); the runner counts their processor
//! time as progress and ends them with the run.
//!
//! `helpers.json` in the run folder has one JSON object on each line, so two
//! commands at the same time lose nothing, and half a line is no helper.

use std::io::Write;
use std::path::Path;

use canvas_sys::process;

use super::spawn;
use super::tree::Proc;

const FILE: &str = "helpers.json";

/// Names `pid` as a helper of the run in `dir`. Only a process of that run
/// may do it, and only for a process of this user that started during the run.
pub fn add(dir: &Path, pid: u32) -> Result<(), String> {
    let runner = spawn::live_runner(dir).ok_or("This run is not running.")?;
    if !of_run(dir, &runner, std::process::id()) {
        return Err("Only a process of the run can name its helper.".into());
    }
    let helper = Proc::now(pid, "").ok_or_else(|| format!("There is no process {pid}."))?;
    allowed(&runner, &helper)?;
    let line = serde_json::to_string(&helper).map_err(|e| e.to_string())? + "\n";
    std::fs::File::options().create(true).append(true).open(dir.join(FILE)).and_then(|mut file| file.write_all(line.as_bytes())).map_err(|e| format!("The helper cannot be written: {e}"))
}

/// The helpers that run now: (pid, identity).
pub fn live(dir: &Path) -> Vec<(u32, String)> {
    procs(dir).into_iter().map(|p| (p.pid, p.identity)).collect()
}

/// [`live`] for the runner and for the end of a run. Each line is judged
/// again: any program of this user can write the file.
pub(super) fn procs(dir: &Path) -> Vec<Proc> {
    let Some(runner) = spawn::runner_of(dir) else { return Vec::new() };
    let text = std::fs::read_to_string(dir.join(FILE)).unwrap_or_default();
    let mut found: Vec<Proc> = text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect();
    found.retain(|p: &Proc| p.runs() && allowed(&runner, p).is_ok());
    found.dedup();
    found
}

/// A process that is older than the run belongs to somebody else.
fn allowed(runner: &spawn::Runner, helper: &Proc) -> Result<(), String> {
    let pid = helper.pid;
    if pid == runner.proc.pid || pid == std::process::id() {
        return Err(format!("Process {pid} is the run itself."));
    }
    match (process::process_user_id(pid), process::current_user_id()) {
        (Ok(theirs), Ok(mine)) if theirs == mine => {}
        _ => return Err(format!("Process {pid} belongs to another user.")),
    }
    match process::process_start_ms(pid) {
        // The start of a process is only exact to a second on Linux after the clock was set.
        Some(started) if started + 1_000 >= runner.at_ms => Ok(()),
        Some(_) => Err(format!("Process {pid} started before this run.")),
        None => Err(format!("There is no process {pid}.")),
    }
}

/// Whether `pid` is a process of the run: the runner is above it, or the
/// runner has seen it or one above it.
fn of_run(dir: &Path, runner: &spawn::Runner, pid: u32) -> bool {
    #[cfg(unix)]
    if process::session_of(pid) == Some(runner.proc.pid) {
        return true;
    }
    let parents: std::collections::HashMap<u32, u32> = process::process_pairs().into_iter().collect();
    let seen = spawn::tree_of(dir);
    let mut at = pid;
    for _ in 0..64 {
        if at == runner.proc.pid || seen.iter().any(|p| p.pid == at && p.runs()) {
            return true;
        }
        // A parent is older than its child; a younger one only has its number.
        match parents.get(&at) {
            Some(&parent) if parent != 0 && parent != at && process::process_start_ms(parent).zip(process::process_start_ms(at)).is_some_and(|(p, c)| p <= c) => at = parent,
            _ => return false,
        }
    }
    false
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
        let dir = temp.join(name);
        std::fs::create_dir(&dir).unwrap();
        assert!(spawn::claim(&dir, &Claim { v: 1, pid, identity: process::identity(pid).unwrap(), at_ms, ..Claim::default() }).unwrap());
        dir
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
    }

    #[test]
    fn a_helper_with_another_start_time_is_refused() {
        let (temp, helper) = (Temp::new("helper-time"), Sleeper::new());
        let (pid, now) = (helper.0.id(), crate::works::now_ms());
        let later = run_of(&temp, "later", std::process::id(), now + 60_000);
        assert!(add(&later, pid).unwrap_err().contains("started before"));
        let own = run_of(&temp, "own", std::process::id(), now);
        // The number is right, and the process is another one.
        std::fs::write(own.join(FILE), format!("{{\"pid\":{pid},\"identity\":\"1\"}}\n")).unwrap();
        assert!(live(&own).is_empty());
    }
}
