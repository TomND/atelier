//! Runs from the Keeper's side: prepare the folder of a run, start its runner
//! as a process that outlives the service, find it again, end it.
//!
//! **Exactly once.** The runner and the Keeper both try to create the file
//! `claim` as a hard link to a finished file. The system lets one of them
//! win, so no wait and no lock is needed: a runner that lost starts nothing,
//! and a run that the Keeper made void can never start.

use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use canvas_model::works::keeper::budget;
use canvas_model::works::keeper::spec::{Priority, Program};
use canvas_model::works::keeper::state::{Beat, Outcome, Role, RunFact};
use canvas_model::works::keeper::talk::Report;
use canvas_model::works::keeper::Clock;
use canvas_sys::spawn::{BREAKAWAY, CommandExt, DETACHED, NO_WINDOW};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use super::tree::{Known, Proc, end_run};

/// The version of the files in a run folder. A new service reads the folders
/// of old runners.
pub const VERSION: u32 = 1;

pub const RUN: &str = "run.json";
pub const PROMPT: &str = "prompt.md";
pub const TASK: &str = "task.json";
pub const CLAIM: &str = "claim";
pub const CHILD: &str = "child.json";
pub const LOG: &str = "out.log";
pub const BEAT: &str = "beat.json";
pub const TREE: &str = "tree.json";
pub const REPORT: &str = "report.json";
pub const CHECK: &str = "check.json";
pub const RESULT: &str = "result.json";

/// How long the end of a run may take.
const END: Duration = Duration::from_secs(3);
/// The runner writes its beat every 10 s: it can have started something until
/// this long after the last one.
const AFTER_BEAT_MS: u64 = 15_000;

/// `run.json`: what the runner does. No secret is in it, only their names.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RunSpec {
    pub v: u32,
    pub id: String,
    /// An absolute path, never a batch script.
    pub program: String,
    pub args: Vec<String>,
    pub cwd: String,
    /// `-NAME` removes a variable.
    pub env: Vec<(String, String)>,
    /// (variable, name in the store).
    pub secrets: Vec<(String, String)>,
    /// A file of the run folder that the program reads as standard input.
    pub stdin: Option<String>,
    /// The conversation of the agent program (one that makes its own id: none).
    pub conversation: Option<String>,
    pub priority: Priority,
    /// Its program is an absolute path too; `{run}` is the run folder.
    pub check: Option<Program>,
    pub never_stop: Vec<String>,
    /// 0: none.
    pub limit_ms: u64,
    pub item: Option<String>,
    pub stage: String,
    pub role: Role,
}

/// `claim`: who has the run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Claim {
    pub v: u32,
    /// Nobody starts this run any more.
    pub void: bool,
    pub pid: u32,
    /// `canvas_sys::process::identity`.
    pub identity: String,
    /// The runner ends when what started it ends: the system refused to let it go.
    pub contained: bool,
    pub at_ms: u64,
}

/// `beat.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct BeatFile {
    pub at_ms: u64,
    pub beat: Beat,
}

/// `tree.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct TreeFile {
    pub at_ms: u64,
    pub processes: Vec<Proc>,
}

/// `check.json`: what the check program says about the run.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct CheckFile {
    pub flags: Vec<String>,
}

/// `result.json`: the end of a run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RunResult {
    #[serde(default)]
    pub v: u32,
    pub outcome: Outcome,
    /// The agent program's exit code.
    #[serde(default)]
    pub exit: Option<i32>,
    #[serde(default)]
    pub at_ms: u64,
    /// The last lines of the output (at most 40, and what fits).
    #[serde(default)]
    pub tail: String,
}

/// The runner that has a run.
#[derive(Clone, Debug)]
pub(super) struct Runner {
    pub proc: Proc,
    pub at_ms: u64,
}

/// A small file that readers see whole. Not flushed: after a power cut its
/// processes are gone too.
pub(super) fn swap<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let temp = temp_name(path);
    let done = std::fs::write(&temp, serde_json::to_vec(value)?).and_then(|()| std::fs::rename(&temp, path));
    if done.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    done
}

pub(super) fn temp_name(path: &Path) -> PathBuf {
    path.with_file_name(format!("{}.{}.tmp", path.file_name().unwrap_or_default().to_string_lossy(), uuid::Uuid::new_v4().simple()))
}

/// `Ok(None)`: no such file. An error of the disk is not "no file".
fn read<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// [`read`] for files that only help.
fn hint<T: DeserializeOwned + Default>(path: &Path) -> T {
    read(path).ok().flatten().unwrap_or_default()
}

/// Makes the folder of a run: the prompt first, `run.json` last and whole.
/// A folder that somebody has claimed is refused.
pub fn prepare(dir: &Path, spec: &RunSpec, prompt: &str) -> io::Result<()> {
    super::make_dir(dir)?;
    if dir.join(CLAIM).try_exists()? {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("the run in {} has started before", dir.display())));
    }
    canvas_sys::fs::write_private(&dir.join(PROMPT), prompt.as_bytes())?;
    canvas_sys::fs::write_private(&dir.join(RUN), &serde_json::to_vec_pretty(&RunSpec { v: VERSION, ..spec.clone() })?)?;
    super::store::sync_dir(&dir.join(RUN));
    Ok(())
}

/// Writes the item of a run as data for programs.
pub fn write_task<T: Serialize>(dir: &Path, item: &T) -> io::Result<()> {
    canvas_sys::fs::write_private(&dir.join(TASK), &serde_json::to_vec_pretty(item)?)
}

/// What `prepare` wrote; refused when it is of a newer version.
pub(super) fn spec_of(dir: &Path) -> io::Result<RunSpec> {
    let spec: RunSpec = read(&dir.join(RUN))?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    if spec.v > VERSION { Err(io::Error::new(io::ErrorKind::InvalidData, "the run is of a newer version of Atelier")) } else { Ok(spec) }
}

/// Tries to get the run. `Ok(true)` for exactly one caller, ever.
pub(super) fn claim(dir: &Path, claim: &Claim) -> io::Result<bool> {
    use std::io::Write;
    let path = dir.join(CLAIM);
    let temp = temp_name(&path);
    let linked = canvas_sys::fs::create_private(&temp).and_then(|mut file| {
        file.write_all(&serde_json::to_vec(claim)?)?;
        file.sync_all()?;
        drop(file);
        std::fs::hard_link(&temp, &path)
    });
    let _ = std::fs::remove_file(&temp);
    match linked {
        Ok(()) => {
            super::store::sync_dir(&path);
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

/// Whether `home` can have factories: its file system must know hard links.
pub fn check_home(home: &Path) -> Result<(), String> {
    let root = super::root(home);
    super::make_dir(&root).map_err(|e| format!("{}: {e}", root.display()))?;
    let (file, link) = (temp_name(&root.join("probe")), temp_name(&root.join("probe-link")));
    let done = std::fs::write(&file, b"").and_then(|()| std::fs::hard_link(&file, &link));
    let _ = (std::fs::remove_file(&file), std::fs::remove_file(&link));
    done.map_err(|e| format!("The file system of {} has no hard links, so a factory cannot run there: {e}", root.display()))
}

/// Starts the runner of a prepared run (`exe`: an `atelier`). It lives on
/// when this process ends or is replaced. A second start of the same folder
/// does no harm: only one runner gets the claim.
pub fn start(exe: &Path, dir: &Path) -> io::Result<()> {
    let command = |contained: bool| {
        let mut command = Command::new(exe);
        command.arg("works-run").arg(dir).args(contained.then_some("contained"));
        silent(&mut command).current_dir(dir);
        command
    };
    let mut own = command(false);
    // Linux with a user manager: out of the service's cgroup, which ends with it.
    if let Some(mut scoped) = canvas_sys::spawn::in_own_scope(&own)
        && let Ok(child) = silent(&mut scoped).spawn_flags(DETACHED).spawn()
    {
        reap(child, Some((command(true), dir.join(CLAIM))));
        return Ok(());
    }
    let child = match own.spawn_flags(DETACHED | NO_WINDOW | BREAKAWAY).spawn() {
        Ok(child) => child,
        // An outer job lets nothing go: it still works, but ends with the job.
        Err(_) => command(true).spawn_flags(DETACHED | NO_WINDOW).spawn()?,
    };
    reap(child, None);
    Ok(())
}

fn silent(command: &mut Command) -> &mut Command {
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null())
}

/// Unix: takes the end of the runner, which stays in the process table until
/// then. When a scope could not be made (no claim), the runner starts without.
fn reap(child: std::process::Child, instead: Option<(Command, PathBuf)>) {
    if cfg!(unix) {
        let mut child = child;
        let _ = std::thread::Builder::new().name("works-reaper".into()).spawn(move || {
            let ended = child.wait();
            if let Some((mut command, claim)) = instead
                && !ended.is_ok_and(|status| status.success())
                && !claim.exists()
                && let Ok(mut child) = command.spawn_flags(DETACHED).spawn()
            {
                let _ = child.wait();
            }
        });
    }
}

/// The runner of a run (`None`: no claim, or a void one).
pub(super) fn runner_of(dir: &Path) -> Option<Runner> {
    let claim: Claim = read(&dir.join(CLAIM)).ok().flatten()?;
    (!claim.void && claim.pid != 0).then(|| Runner { proc: Proc { pid: claim.pid, identity: claim.identity, name: String::new() }, at_ms: claim.at_ms })
}

pub(super) fn live_runner(dir: &Path) -> Option<Runner> {
    runner_of(dir).filter(|runner| runner.proc.runs())
}

/// The processes that the runner saw last.
pub(super) fn tree_of(dir: &Path) -> Vec<Proc> {
    hint::<TreeFile>(&dir.join(TREE)).processes
}

/// Where a run is. A run is `Dead` only when nothing of it runs any more:
/// what a dead runner left is ended here first.
pub fn look(dir: &Path) -> RunFact {
    if let Some(fact) = result(dir) {
        return fact;
    }
    let claim: Claim = match read(&dir.join(CLAIM)) {
        Ok(Some(claim)) => claim,
        Ok(None) => return RunFact::Unclaimed,
        // It cannot be read now: nobody may think that the run is over.
        Err(e) if e.kind() != io::ErrorKind::InvalidData && e.kind() != io::ErrorKind::UnexpectedEof => return RunFact::Live(beat(dir)),
        Err(_) => Claim::default(),
    };
    if claim.void {
        return RunFact::Void;
    }
    if live_runner(dir).is_some() {
        return RunFact::Live(beat(dir));
    }
    // It may have written the result and ended since the first look.
    if let Some(fact) = result(dir) {
        return fact;
    }
    end(dir);
    RunFact::Dead
}

fn beat(dir: &Path) -> Beat {
    hint::<BeatFile>(&dir.join(BEAT)).beat
}

fn result(dir: &Path) -> Option<RunFact> {
    let mut result = result_of(dir)?;
    if let Outcome::Crashed(_) = result.outcome
        && let Ok(spec) = spec_of(dir)
    {
        let clock = Clock { wall_ms: result.at_ms, mono_ms: 0, offset_min: canvas_sys::host::local_offset_minutes() };
        if let Some(fault) = budget::fault(&spec.program, result.exit, &result.tail, &clock) {
            result.outcome = Outcome::Fault(fault);
        }
    }
    Some(RunFact::Result(result.outcome, report(dir), hint::<CheckFile>(&dir.join(CHECK)).flags))
}

/// The end of a run as the runner wrote it, with the last lines of output.
pub fn result_of(dir: &Path) -> Option<RunResult> {
    read(&dir.join(RESULT)).ok().flatten()
}

/// The worker's report, when it is whole. It is read only after the result is
/// there: then nothing of the run can still write it.
fn report(dir: &Path) -> Option<Report> {
    let path = dir.join(REPORT);
    if std::fs::metadata(&path).ok()?.len() > 1 << 20 {
        return None;
    }
    let text = std::fs::read(&path).ok()?;
    canvas_model::works::keeper::talk::report(spec_of(dir).ok()?.role, Some(&String::from_utf8_lossy(&text))).ok()
}

/// Makes a run that nobody has claimed impossible. When a runner was faster,
/// this is [`look`].
pub fn void(dir: &Path) -> RunFact {
    match claim(dir, &Claim { v: VERSION, void: true, at_ms: super::now_ms(), ..Claim::default() }) {
        Ok(true) => RunFact::Void,
        Ok(false) => look(dir),
        // No folder: no runner can read what to do.
        Err(e) if e.kind() == io::ErrorKind::NotFound && !dir.exists() => RunFact::Void,
        Err(_) => RunFact::Unclaimed,
    }
}

/// Ends the runner and everything that it started, and nothing else. A run
/// that nobody has claimed has no process: [`void`] is for that one.
pub fn kill(dir: &Path) -> io::Result<()> {
    match end(dir) {
        left if left.is_empty() => Ok(()),
        left => Err(io::Error::other(format!("still running: {}", left.iter().map(|p| format!("{} ({})", p.pid, p.name)).collect::<Vec<_>>().join(", ")))),
    }
}

fn end(dir: &Path) -> Vec<Proc> {
    let Some(runner) = runner_of(dir) else { return Vec::new() };
    let never_stop = spec_of(dir).map(|spec| spec.never_stop).unwrap_or_default();
    let tree = hint::<TreeFile>(&dir.join(TREE));
    let last = runner.at_ms.max(tree.at_ms).max(hint::<BeatFile>(&dir.join(BEAT)).at_ms);
    let mut others = tree.processes;
    others.extend(super::helpers::procs(dir));
    // Linux tells a start only to about a second.
    let window = (runner.at_ms.saturating_sub(3_000), last + AFTER_BEAT_MS);
    let agent = read(&dir.join(CHILD)).ok().flatten();
    end_run(&Known { runner: runner.proc, agent, others, window, never_stop: &never_stop }, END)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::testing::Temp;

    fn mine(void: bool) -> Claim {
        let pid = std::process::id();
        Claim { v: VERSION, void, pid, identity: canvas_sys::process::identity(pid).unwrap(), contained: false, at_ms: crate::works::now_ms() }
    }

    fn race<T: Send>(a: impl FnOnce() -> T + Send, b: impl FnOnce() -> T + Send) -> (T, T) {
        let gate = std::sync::Barrier::new(2);
        std::thread::scope(|s| {
            let first = s.spawn(|| {
                gate.wait();
                a()
            });
            gate.wait();
            let second = b();
            (first.join().unwrap(), second)
        })
    }

    #[test]
    fn only_one_side_wins_a_claim() {
        let temp = Temp::new("claim");
        for n in 0..200 {
            let dir = temp.join(n.to_string());
            std::fs::create_dir(&dir).unwrap();
            let (a, b) = race(|| claim(&dir, &mine(false)).unwrap(), || claim(&dir, &mine(true)).unwrap());
            assert_eq!([a, b].iter().filter(|won| **won).count(), 1);
            let there: Claim = serde_json::from_slice(&std::fs::read(dir.join(CLAIM)).unwrap()).expect("never half-written");
            assert_eq!(there.void, b, "the winner's text");
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        }
    }

    #[test]
    fn a_run_goes_from_unclaimed_to_void_and_never_starts_again() {
        let temp = Temp::new("void");
        let dir = temp.join("r1");
        prepare(&dir, &RunSpec { id: "r1".into(), ..RunSpec::default() }, "The task").unwrap();
        prepare(&dir, &RunSpec { id: "r1".into(), ..RunSpec::default() }, "The task").expect("the service died before the intent was saved");
        assert_eq!(look(&dir), RunFact::Unclaimed);
        kill(&dir).unwrap();
        assert_eq!((void(&dir), void(&dir), look(&dir)), (RunFact::Void, RunFact::Void, RunFact::Void));
        assert!(!claim(&dir, &mine(false)).unwrap());
        assert!(prepare(&dir, &RunSpec::default(), "again").is_err());
        assert_eq!(void(&temp.join("gone")), RunFact::Void);
    }

    #[test]
    fn a_pid_of_another_process_is_dead_not_live() {
        let temp = Temp::new("pid");
        prepare(&temp, &RunSpec::default(), "").unwrap();
        // This test's own process has the number, and another identity.
        claim(&temp, &Claim { identity: "1".into(), ..mine(false) }).unwrap();
        let foreign = Proc { pid: std::process::id(), identity: "1".into(), name: String::new() };
        swap(&temp.join(CHILD), &foreign).unwrap();
        swap(&temp.join(TREE), &TreeFile { at_ms: 0, processes: vec![foreign] }).unwrap();
        assert_eq!(look(&temp), RunFact::Dead);
        kill(&temp).unwrap();
    }

    #[test]
    fn a_cut_result_is_no_result() {
        let temp = Temp::new("cut");
        prepare(&temp, &RunSpec::default(), "").unwrap();
        claim(&temp, &mine(false)).unwrap();
        let whole = serde_json::to_vec(&RunResult { v: 1, outcome: Outcome::Good, exit: Some(0), at_ms: 1, tail: "x".into() }).unwrap();
        for cut in [0, 1, whole.len() / 2, whole.len() - 1] {
            std::fs::write(temp.join(RESULT), &whole[..cut]).unwrap();
            assert_eq!(look(&temp), RunFact::Live(Beat::default()), "cut at {cut}");
        }
        std::fs::write(temp.join(RESULT), &whole).unwrap();
        std::fs::write(temp.join(REPORT), "{\"result\":\"do").unwrap();
        assert_eq!(look(&temp), RunFact::Result(Outcome::Good, None, vec![]), "a cut report is no report");
    }

    #[test]
    fn a_home_with_hard_links_can_have_factories() {
        let temp = Temp::new("home");
        check_home(&temp).unwrap();
        assert_eq!(std::fs::read_dir(super::super::root(&temp)).unwrap().count(), 0);
    }
}
