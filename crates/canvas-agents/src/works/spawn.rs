//! Runs from the Keeper's side: prepare the folder of a run, start its runner
//! as a process that outlives the service, find it again, end it.
//!
//! **Exactly once.** The runner and the Keeper both try to create the file
//! `claim` as a hard link to a finished file. The system lets one of them
//! win, so no wait and no lock is needed: a runner that lost starts nothing,
//! and a run that the Keeper made void can never start.

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use canvas_model::works::keeper::budget;
use canvas_model::works::keeper::spec::{Priority, Program};
use canvas_model::works::keeper::state::{Beat, Outcome, Role, RunFact};
use canvas_model::works::keeper::talk::{Report, Word};
use canvas_model::works::keeper::Clock;
use canvas_sys::process;
use canvas_sys::spawn::{BREAKAWAY, CommandExt, DETACHED, NO_WINDOW};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

pub(super) use super::tree::entries;
use super::tree::{Known, Proc, end_run, named};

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
pub const RESULT: &str = "result.json";

/// Beside `runs`: `<run id>.json` for each run that has a runner. It is there
/// before the worker starts and goes after the result, so a run whose claim or
/// folder somebody deletes is still known, and no second worker starts.
pub const LIVE: &str = "live";

/// The run made something through Atelier: a todo, a question, a note, a message.
const MADE: &str = "made";

/// The flag of a run whose check did not say anything.
pub const NO_CHECK: &str = "the check did not run";

/// A larger report is none.
pub(super) const REPORT_MAX: u64 = 1 << 20;
/// How long a runner may take to end its run when it is asked.
const ASKED: Duration = Duration::from_secs(5);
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
    /// Output format for an overview chat turn; absent on ordinary workers.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub chat: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub lead_turn: String,
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub lead_files: std::collections::BTreeMap<String, String>,
    pub priority: Priority,
    /// Its program is an absolute path too; `{run}` is the run folder.
    pub check: Option<Program>,
    pub never_stop: Vec<String>,
    /// 0: none.
    pub limit_ms: u64,
    pub item: Option<String>,
    pub stage: String,
    pub role: Role,
    /// What `atelier factory commands` runs, each with an absolute path
    /// ([`super::commands`]).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub commands: Vec<Vec<String>>,
    /// Which yes it uses up ([`canvas_model::works::keeper::state::RunRec::spends`]).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub spends: String,
    /// What the runner looks at before it takes a run that acts outside.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<super::last::LastLook>,
    /// The program of a loop: no agent runs in it.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub plain_loop: bool,
}

/// `claim`: who has the run.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Claim {
    pub v: u32,
    /// Nobody starts this run any more.
    pub void: bool,
    /// The service wrote that, because it found nobody who has the run. Files
    /// can be lost, so this is no proof that nobody had it before.
    pub late: bool,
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
    /// The same moment on the clock of process starts (`process::clock`).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub clock: String,
    pub beat: Beat,
}

/// `tree.json`.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct TreeFile {
    pub at_ms: u64,
    /// As [`BeatFile::clock`].
    #[serde(skip_serializing_if = "String::is_empty")]
    pub clock: String,
    pub processes: Vec<Proc>,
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
    /// What the check program said; empty without a check. `None`: nobody
    /// knows, so the run has not passed.
    #[serde(default)]
    pub flags: Option<Vec<String>>,
    /// The run had no secrets, or their values are out of `report.json`.
    #[serde(default)]
    pub clean: bool,
    /// Of `run.json`, so that a finished run needs only this file.
    #[serde(default)]
    pub role: Role,
    #[serde(default)]
    pub program: String,
    /// [`RunSpec::plain_loop`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub plain_loop: bool,
}

/// The runner that has a run.
#[derive(Clone, Debug)]
pub(super) struct Runner {
    pub proc: Proc,
    pub at_ms: u64,
}

/// A small file that readers see whole, also after a power cut: a file that
/// cannot be understood holds the run.
pub(super) fn swap<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let temp = temp_name(path);
    let text = serde_json::to_vec(value)?;
    let written = || {
        let mut file = canvas_sys::fs::create_private(&temp)?;
        file.write_all(&text)?;
        file.sync_all()
    };
    let done = written().and_then(|()| std::fs::rename(&temp, path));
    if done.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    done
}

pub(super) fn temp_name(path: &Path) -> PathBuf {
    path.with_file_name(format!("{}.{}.tmp", path.file_name().unwrap_or_default().to_string_lossy(), uuid::Uuid::new_v4().simple()))
}

/// `Ok(None)`: no such file. An error of the disk is not "no file".
pub(super) fn read<T: DeserializeOwned>(path: &Path) -> io::Result<Option<T>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// The record of a run in [`LIVE`].
pub(super) fn record_path(dir: &Path) -> PathBuf {
    // Keep the same stop files, but never list a helper as a run in `all`.
    let suffix = if dir.parent().and_then(Path::file_name).is_some_and(|name| name == "helpers") { "helper" } else { "json" };
    let name = format!("{}.{suffix}", dir.file_name().unwrap_or_default().to_string_lossy());
    // <home>/works/<key>/runs/<id>
    dir.parent().and_then(Path::parent).unwrap_or(dir).join(LIVE).join(name)
}

/// Whether a run of the factory in `dir` can live: it has a record, or nobody
/// can read whether it has one.
pub fn may_live(dir: &Path) -> bool {
    entries(&dir.join(LIVE)).map_or(true, |records| !records.is_empty())
}

/// Makes the folder of a run: the prompt first, `run.json` last and whole.
/// A folder that somebody has claimed is refused.
pub fn prepare(dir: &Path, spec: &RunSpec, prompt: &str) -> io::Result<()> {
    // Before the folder: one that was deleted during its run stays away.
    if dir.join(CLAIM).try_exists()? || record_path(dir).try_exists()? {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, format!("the run in {} has started before", dir.display())));
    }
    super::make_dir(dir)?;
    canvas_sys::fs::write_private(&dir.join(PROMPT), prompt.as_bytes())?;
    super::fault::at("prompt-saved");
    canvas_sys::fs::write_private(&dir.join(RUN), &serde_json::to_vec(&RunSpec { v: VERSION, ..spec.clone() })?)?;
    super::store::sync_dir(&dir.join(RUN));
    super::fault::at("spec-saved");
    Ok(())
}

/// Writes the item of a run as data for programs.
pub fn write_task<T: Serialize>(dir: &Path, item: &T) -> io::Result<()> {
    canvas_sys::fs::write_private(&dir.join(TASK), &serde_json::to_vec(item)?)?;
    super::fault::at("task-saved");
    Ok(())
}

/// What `prepare` wrote; refused when it is of a newer version.
pub(super) fn spec_of(dir: &Path) -> io::Result<RunSpec> {
    let spec: RunSpec = read(&dir.join(RUN))?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound))?;
    if spec.v > VERSION { Err(io::Error::new(io::ErrorKind::InvalidData, "the run is of a newer version of Atelier")) } else { Ok(spec) }
}

/// Tries to get the run. `Ok(true)` for exactly one caller, ever.
pub(super) fn claim(dir: &Path, claim: &Claim) -> io::Result<bool> {
    link_new(&dir.join(CLAIM), claim)
}

/// Creates `path`, whole, when it is not there yet.
pub(super) fn link_new(path: &Path, claim: &Claim) -> io::Result<bool> {
    let temp = temp_name(path);
    let linked = canvas_sys::fs::create_private(&temp).and_then(|mut file| {
        file.write_all(&serde_json::to_vec(claim)?)?;
        file.sync_all()?;
        drop(file);
        std::fs::hard_link(&temp, path)
    });
    let _ = std::fs::remove_file(&temp);
    match linked {
        Ok(()) => {
            super::store::sync_dir(path);
            Ok(true)
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

/// Writes the runner's record, after it got the claim. `Ok(false)`: the run
/// had a runner before, whose claim was deleted. Then this claim goes too.
pub(super) fn record(dir: &Path, own: &Claim) -> io::Result<bool> {
    let path = record_path(dir);
    super::make_dir(path.parent().unwrap_or(dir))?;
    let first = link_new(&path, own)?;
    if !first {
        // An error here must not look like "no record": the first one works.
        if matches!(holds(dir, own), Ok(Hold::Mine)) {
            let _ = std::fs::remove_file(dir.join(CLAIM));
        }
        return Ok(false);
    }
    // A runner before this one took its record away after it wrote the result.
    if dir.join(RESULT).try_exists().unwrap_or(true) {
        let _ = std::fs::remove_file(dir.join(CLAIM));
        forget(dir);
        return Ok(false);
    }
    Ok(true)
}

/// Takes the record away: nothing of the run runs any more, and its result is written.
pub(super) fn forget(dir: &Path) {
    let _ = std::fs::remove_file(record_path(dir));
}

/// Whose the claim is for the runner that wrote `own`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Hold {
    Mine,
    /// The file or its folder was deleted.
    Gone,
    /// Another one is in its place.
    Other,
}

pub(super) fn holds(dir: &Path, own: &Claim) -> io::Result<Hold> {
    Ok(match read::<Claim>(&dir.join(CLAIM))? {
        None => Hold::Gone,
        Some(claim) if claim == *own => Hold::Mine,
        Some(_) => Hold::Other,
    })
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

/// Who has a run. Each look reads it one time.
enum Who {
    /// Nobody yet.
    Nobody,
    /// Nobody, and never.
    Void,
    /// This runner, also when its claim was deleted.
    Runner(Runner),
}

fn who(dir: &Path) -> io::Result<Who> {
    let reads = |what: &str, e: io::Error| io::Error::new(e.kind(), format!("{what} cannot be read: {e}"));
    let claim: Option<Claim> = read(&dir.join(CLAIM)).map_err(|e| reads("its claim", e))?;
    let record: Option<Claim> = read(&record_path(dir)).map_err(|e| reads("its record", e))?;
    let runner = |claim: Claim| Who::Runner(Runner { proc: Proc { pid: claim.pid, identity: claim.identity, ..Proc::default() }, at_ms: claim.at_ms });
    match (record, claim) {
        // The record first: somebody can put a claim where one was deleted.
        (Some(record), _) => Ok(runner(record)),
        (None, Some(claim)) if claim.void => Ok(Who::Void),
        (None, Some(claim)) if claim.pid == 0 || claim.identity.is_empty() => Err(io::Error::new(io::ErrorKind::InvalidData, "its claim names no runner")),
        (None, Some(claim)) => Ok(runner(claim)),
        (None, None) if dir.try_exists()? => Ok(Who::Nobody),
        // Its folder is gone, and the one above it can be read.
        (None, None) if dir.parent().is_some_and(|runs| runs.is_dir()) => Ok(Who::Void),
        (None, None) => Err(io::Error::new(io::ErrorKind::NotFound, "the folder of the runs is not there")),
    }
}

/// The runner of a run (`None`: nobody has claimed it, or it is void).
pub(super) fn runner_of(dir: &Path) -> io::Result<Option<Runner>> {
    Ok(match who(dir)? {
        Who::Runner(runner) => Some(runner),
        Who::Nobody | Who::Void => None,
    })
}

pub(super) fn live_runner(dir: &Path) -> io::Result<Option<Runner>> {
    Ok(runner_of(dir)?.filter(|runner| runner.proc.runs()))
}

/// The processes that the runner saw last.
pub(super) fn tree_of(dir: &Path) -> io::Result<Vec<Proc>> {
    Ok(read::<TreeFile>(&dir.join(TREE))?.unwrap_or_default().processes)
}

/// Where a run is. A run is `Dead` only when nothing of it runs any more:
/// what a dead runner left is ended here first. What cannot be read, and what
/// does not end, is `Unknown`: that counts as alive.
pub fn look(dir: &Path) -> RunFact {
    seen(dir).unwrap_or_else(|e| RunFact::Unknown(e.to_string()))
}

fn seen(dir: &Path) -> io::Result<RunFact> {
    if let Some(fact) = result(dir)? {
        return Ok(fact);
    }
    let runner = match who(dir)? {
        Who::Runner(runner) => runner,
        // It can have ended since the first look, and taken its record away.
        Who::Nobody => return Ok(result(dir)?.unwrap_or(RunFact::Unclaimed)),
        Who::Void => return Ok(RunFact::Void),
    };
    match process::life(runner.proc.pid, &runner.proc.identity) {
        process::Life::Runs => {
            let beat: Option<BeatFile> = read(&dir.join(BEAT)).map_err(|e| io::Error::new(e.kind(), format!("its signs of life cannot be read: {e}")))?;
            return Ok(RunFact::Live(beat.unwrap_or_default().beat));
        }
        process::Life::Unknown => return Err(io::Error::other(format!("the system does not say whether its runner ({}) runs", runner.proc.pid))),
        process::Life::Gone => {}
    }
    // It may have written the result and ended since the first look.
    if let Some(fact) = result(dir)? {
        return Ok(fact);
    }
    match end(dir, runner)? {
        left if left.is_empty() => Ok(RunFact::Dead),
        left => Err(still(&left)),
    }
}

fn still(left: &[Proc]) -> io::Error {
    io::Error::other(format!("it does not end: {}", named(left).iter().map(|p| format!("{} ({})", p.pid, p.name)).collect::<Vec<_>>().join(", ")))
}

/// A result that is cut or damaged is none (the runner writes it in one
/// piece, so somebody else did that): then its processes say what is true.
fn result(dir: &Path) -> io::Result<Option<RunFact>> {
    let Some(mut result) = finished(dir)? else { return Ok(None) };
    let report = if result.clean { report(dir, result.role)? } else { None };
    if report.is_none() && matches!(result.outcome, Outcome::Good | Outcome::Crashed(_) | Outcome::OverTime) {
        let clock = Clock { wall_ms: result.at_ms, mono_ms: 0, offset_min: canvas_sys::host::local_offset_minutes() };
        if let Some(fault) = budget::fault(&result.program, &result.tail, &clock) {
            result.outcome = Outcome::Fault(fault);
        }
    }
    Ok(Some(RunFact::Result(result.outcome, report, result.flags.unwrap_or_else(|| vec![NO_CHECK.into()]))))
}

fn finished(dir: &Path) -> io::Result<Option<RunResult>> {
    match read(&dir.join(RESULT)) {
        Err(e) if matches!(e.kind(), io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof) => Ok(None),
        Err(e) => Err(io::Error::new(e.kind(), format!("its result cannot be read: {e}"))),
        read => read,
    }
}

/// The end of a run as the runner wrote it, with the last lines of output.
pub fn result_of(dir: &Path) -> Option<RunResult> {
    finished(dir).ok().flatten()
}

/// The worker's report, when it is whole. It is read only after the result is
/// there: then nothing of the run can still write it.
fn report(dir: &Path, role: Role) -> io::Result<Option<Report>> {
    let path = dir.join(REPORT);
    let reads = |e: io::Error| io::Error::new(e.kind(), format!("its report cannot be read: {e}"));
    let text = match std::fs::metadata(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(reads(e)),
        Ok(meta) if !meta.is_file() || meta.len() > REPORT_MAX => return Ok(None),
        Ok(_) => std::fs::read(&path).map_err(reads)?,
    };
    Ok(canvas_model::works::keeper::talk::report(role, Some(&String::from_utf8_lossy(&text))).ok())
}

/// Before a command of Atelier: notes in the folder of the run that it comes
/// from (`dir`) that it can make something. Only commands that are known to read
/// do not count.
pub fn note_made(dir: Option<&Path>, words: &[&str]) {
    let reads = matches!(words, [] | ["events"] | ["effect", "list"] | ["service", "status"] | ["report" | "pr", "list"] | ["source"] | ["source", "list"] | ["ask", "list" | "show", ..] | ["note", "list" | "path"] | ["todo", "prime" | "boards" | "list" | "show" | "ready" | "export", ..] | ["factory", "check" | "preview" | "list" | "status" | "metrics" | "replay" | "helper" | "commands", ..]);
    let reads = reads || matches!(words, ["factory", "overview" | "priorities" | "asks" | "now" | "outputs" | "transcript", ..]);
    if let Some(dir) = dir.filter(|dir| !reads && dir.join(RUN).is_file()) {
        let _ = canvas_sys::fs::create_private(&dir.join(MADE));
    }
}

/// Whether this ended run is one of the many of a loop with a program that
/// ended well and led to nothing. What the files do not say for sure is `false`.
pub(super) fn led_to_nothing(dir: &Path) -> bool {
    let gone = |name: &str| std::fs::symlink_metadata(dir.join(name)).is_err_and(|e| e.kind() == io::ErrorKind::NotFound);
    let good = result_of(dir).is_some_and(|r| r.v == VERSION && r.plain_loop && r.role == Role::Loop && r.outcome == Outcome::Good && r.exit == Some(0) && r.flags.is_some_and(|flags| flags.is_empty()));
    good && gone(MADE) && (gone(REPORT) || report(dir, Role::Loop).ok().flatten().is_some_and(|r| {
        matches!(r.result, Word::Nothing | Word::Found | Word::Done | Word::Deferred) && r.steps.is_empty() && r.proof.is_empty() && r.links.is_empty() && r.propose.is_none() && r.files().is_empty() && r.answers().is_empty()
    }))
}

/// Makes a run that nobody has claimed impossible. When a runner was faster,
/// this is [`look`].
pub fn void(dir: &Path) -> RunFact {
    // A claim that was deleted leaves a run that nobody may take over.
    match who(dir) {
        Ok(Who::Nobody) => {}
        _ => return look(dir),
    }
    match claim(dir, &Claim { v: VERSION, void: true, late: true, at_ms: super::now_ms(), ..Claim::default() }) {
        Ok(_) => look(dir),
        // Its folder went in this moment.
        Err(e) if e.kind() == io::ErrorKind::NotFound => look(dir),
        Err(e) => RunFact::Unknown(format!("it cannot be made void: {e}")),
    }
}

/// Whether the runner of a void run said before its start that it must not start.
pub fn never_began(dir: &Path) -> bool {
    matches!(read::<Claim>(&dir.join(CLAIM)), Ok(Some(claim)) if claim.void && !claim.late)
}

/// Ends the runner and everything that it started, and nothing else. A run
/// that nobody has claimed becomes void. `Ok` only when nothing of it runs.
pub fn kill(dir: &Path) -> io::Result<()> {
    let runner = match who(dir)? {
        Who::Runner(runner) => runner,
        Who::Void => return Ok(()),
        Who::Nobody => match void(dir) {
            RunFact::Void | RunFact::Result(..) | RunFact::Dead => return Ok(()),
            RunFact::Unknown(why) => return Err(io::Error::other(why)),
            // A runner was faster.
            RunFact::Live(_) | RunFact::Unclaimed | RunFact::Waits(_) => match who(dir)? {
                Who::Runner(runner) => runner,
                Who::Nobody | Who::Void => return Err(io::Error::other("nobody can say who has this run")),
            },
        },
    };
    match end(dir, runner)? {
        left if left.is_empty() => Ok(()),
        left => Err(still(&left)),
    }
}

/// Ends what is left of a run. Refused when a file that says what belongs to
/// it, or what must live on, cannot be read.
fn end(dir: &Path, runner: Runner) -> io::Result<Vec<Proc>> {
    let refused = |what: &str, e: io::Error| {
        let path = dir.join(what);
        io::Error::new(e.kind(), format!("nothing was ended, because {what} cannot be read ({e}). If this stays: make sure that no program of this run is left, then delete {}", path.display()))
    };
    // Without its folder there is nothing to read, and its runner ends itself.
    let (never_stop, damaged) = match spec_of(dir) {
        Ok(spec) => (spec.never_stop, false),
        Err(e) if e.kind() == io::ErrorKind::NotFound && runner.proc.gone() && !dir.exists() => (Vec::new(), false),
        // It does not get better by itself. The runner read it at its start.
        Err(e) if matches!(e.kind(), io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof | io::ErrorKind::NotFound) => {
            ask_to_stop(dir, &runner);
            (Vec::new(), true)
        }
        Err(e) => return Err(refused(RUN, e)),
    };
    let records = || -> io::Result<(TreeFile, BeatFile, Option<Proc>)> {
        let tree = read(&dir.join(TREE)).map_err(|e| refused(TREE, e))?.unwrap_or_default();
        let beat = read(&dir.join(BEAT)).map_err(|e| refused(BEAT, e))?.unwrap_or_default();
        let agent = read(&dir.join(CHILD)).map_err(|e| refused(CHILD, e))?;
        Ok((tree, beat, agent))
    };
    let (tree, beat, agent) = match records() {
        Ok(records) => records,
        Err(e) => {
            // The runner still knows its own tree. It writes a result only after cleanup.
            ask_to_stop(dir, &runner);
            return if runner.proc.gone() && finished(dir)?.is_some() { Ok(Vec::new()) } else { Err(e) };
        }
    };
    let mut others = tree.processes;
    others.extend(super::helpers::procs(dir).map_err(|e| refused("helpers.json", e))?);
    let outside = super::tree::outside(dir).map_err(|e| io::Error::new(e.kind(), format!("nothing was ended, because the list of the service and the other runs cannot be read: {e}")))?;
    let worked_ms = worked_ms(&runner, [(tree.at_ms, &tree.clock), (beat.at_ms, &beat.clock)]);
    // Each process is on the disk before the one above it ends: the next look
    // would not find it any more. A full disk does not stop the end.
    let save = |processes: Vec<Proc>| {
        if dir.exists() {
            let _ = swap(&dir.join(TREE), &TreeFile { at_ms: tree.at_ms, clock: tree.clock.clone(), processes });
        }
    };
    let left = end_run(&Known { runner: runner.proc, agent, others, worked_ms, never_stop: &never_stop, outside, only_look: damaged }, END, save);
    if damaged && !left.is_empty() {
        let list = named(&left).iter().map(|p| format!("{} ({})", p.pid, p.name)).collect::<Vec<_>>().join(", ");
        return Err(io::Error::new(io::ErrorKind::InvalidData, format!("run.json is damaged, so nobody knows which programs must live on, and none was ended. End these yourself, then the run ends: {list}")));
    }
    Ok(left)
}

/// So long after its own start the runner can have started something, by its
/// last signs of life: (wall time, clock of process starts).
fn worked_ms(runner: &Runner, signs: [(u64, &String); 2]) -> u64 {
    let last = signs.into_iter().map(|(at_ms, clock)| match process::start_gap_ms(&runner.proc.identity, clock) {
        Some(gap) => gap.max(0) as u64,
        // A runner of an older version wrote only the wall time: here two wall times are compared.
        None => at_ms.saturating_sub(runner.at_ms),
    });
    last.max().unwrap_or(0) + AFTER_BEAT_MS
}

/// Lets a runner end its own run, because only it knows how.
fn ask_to_stop(dir: &Path, runner: &Runner) {
    if !runner.proc.runs() || std::fs::write(dir.join(super::STOP), "").is_err() {
        return;
    }
    let end = Instant::now() + ASKED;
    while runner.proc.runs() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// How a run stands, for a stop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// Nobody has claimed it.
    Waits,
    Works,
    /// Its runner is gone and wrote no result.
    Ended,
    /// It has a result, or it is void.
    Over,
}

pub fn standing(dir: &Path) -> io::Result<Standing> {
    let runner = match who(dir)? {
        Who::Nobody => return Ok(Standing::Waits),
        Who::Void => return Ok(Standing::Over),
        Who::Runner(runner) => runner,
    };
    Ok(match (runner.proc.gone(), result(dir)?) {
        (false, _) => Standing::Works,
        (true, Some(_)) => Standing::Over,
        (true, None) => Standing::Ended,
    })
}

/// The runs in the folder of a factory, also those of which only the record is left.
pub fn all(factory: &Path) -> io::Result<Vec<PathBuf>> {
    match listed(factory) {
        (runs, None) => Ok(runs),
        (_, Some(e)) => Err(e),
    }
}

/// [`all`] as far as it can be read, and what cannot be read of it: a stop ends
/// what it finds.
pub(super) fn listed(factory: &Path) -> (Vec<PathBuf>, Option<io::Error>) {
    let runs = factory.join("runs");
    let (mut found, mut fault) = (Vec::new(), None);
    match std::fs::read_dir(&runs) {
        Ok(all) => {
            for entry in all {
                match entry {
                    // The list says what it is: there can be 10,000 of them.
                    Ok(entry) if entry.file_type().map_or(true, |kind| kind.is_dir() || !kind.is_file() && entry.path().is_dir()) => found.push(entry.path()),
                    Ok(_) => {}
                    Err(e) => fault = Some(e),
                }
            }
        }
        Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => {}
        Err(e) => fault = Some(e),
    }
    found.extend(recorded(factory).unwrap_or_else(|e| {
        fault = Some(e);
        Vec::new()
    }));
    found.sort();
    found.dedup();
    (found, fault)
}

/// The runs that have a record: each one that works, and some that ended just now.
pub(super) fn recorded(factory: &Path) -> io::Result<Vec<PathBuf>> {
    let runs = factory.join("runs");
    Ok(entries(&factory.join(LIVE))?.iter().filter(|path| path.extension().is_some_and(|e| e == "json")).filter_map(|path| Some(runs.join(path.file_stem()?))).collect())
}

/// The processes of a run that are known to run, from each file that can be
/// read: for a text to a person, not for a kill.
pub fn living(dir: &Path) -> Vec<Proc> {
    let mut found: Vec<Proc> = runner_of(dir).ok().flatten().map(|runner| runner.proc).into_iter().collect();
    found.extend(read::<Proc>(&dir.join(CHILD)).ok().flatten());
    found.extend(tree_of(dir).unwrap_or_default().into_iter().filter(|p| !p.kept));
    found.extend(super::helpers::procs(dir).unwrap_or_default());
    found.retain(Proc::runs);
    found.sort_by_key(|p| p.pid);
    found.dedup_by_key(|p| p.pid);
    named(&found)
}

/// When something was last known of a run.
pub fn at_ms(dir: &Path) -> Option<u64> {
    let of = |path: &Path| std::fs::metadata(path).and_then(|m| m.modified()).ok()?.duration_since(std::time::UNIX_EPOCH).ok().map(|d| d.as_millis() as u64);
    [dir.join(RESULT), dir.join(BEAT), dir.join(CLAIM), dir.join(RUN), record_path(dir), dir.to_owned()].iter().filter_map(|path| of(path)).max()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::testing::Temp;

    /// A folder for a run, where a run has its folder.
    fn run_in(temp: &Temp) -> PathBuf {
        temp.join("works").join("paint-app-1").join("runs").join("r1")
    }

    fn mine(void: bool) -> Claim {
        let pid = std::process::id();
        Claim { v: VERSION, void, late: false, pid, identity: canvas_sys::process::identity(pid).unwrap(), contained: false, at_ms: crate::works::now_ms() }
    }

    #[test]
    fn how_long_a_runner_worked_does_not_depend_on_the_wall_clock() {
        let (claim, hour) = (mine(false), 3_600_000);
        let clock = process::clock().unwrap();
        let ran = process::start_gap_ms(&claim.identity, &clock).unwrap() as u64;
        let runner = Runner { proc: Proc { pid: claim.pid, identity: claim.identity, ..Proc::default() }, at_ms: claim.at_ms };
        // The clock was set by an hour between the claim and the last beat.
        for at_ms in [claim.at_ms, claim.at_ms + hour, claim.at_ms - hour] {
            assert_eq!(worked_ms(&runner, [(at_ms, &clock), (at_ms, &clock)]), ran + AFTER_BEAT_MS);
        }
        // Files of an older version, and a run without a beat.
        let none = String::new();
        assert_eq!(worked_ms(&runner, [(claim.at_ms + 10_000, &none), (claim.at_ms + 5_000, &none)]), 10_000 + AFTER_BEAT_MS);
        assert_eq!(worked_ms(&runner, [(0, &none), (0, &none)]), AFTER_BEAT_MS);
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
        let dir = run_in(&temp);
        prepare(&dir, &RunSpec { id: "r1".into(), ..RunSpec::default() }, "The task").unwrap();
        prepare(&dir, &RunSpec { id: "r1".into(), ..RunSpec::default() }, "The task").expect("the service died before the intent was saved");
        assert_eq!(look(&dir), RunFact::Unclaimed);
        kill(&dir).unwrap();
        assert_eq!((void(&dir), void(&dir), look(&dir)), (RunFact::Void, RunFact::Void, RunFact::Void));
        assert!(!never_began(&dir), "the service wrote it, and files can be lost");
        assert!(!claim(&dir, &mine(false)).unwrap());
        assert!(prepare(&dir, &RunSpec::default(), "again").is_err());
        assert_eq!(void(&dir.with_file_name("gone")), RunFact::Void);
        assert!(matches!(look(&temp.join("no").join("such").join("folder")), RunFact::Unknown(_)), "a disk that is away is not an empty one");
    }

    #[test]
    fn a_run_whose_claim_or_folder_is_deleted_had_a_runner() {
        let temp = Temp::new("record");
        let dir = run_in(&temp);
        let spec = RunSpec { id: "r1".into(), ..RunSpec::default() };
        prepare(&dir, &spec, "").unwrap();
        let own = mine(false);
        assert!(claim(&dir, &own).unwrap() && record(&dir, &own).unwrap());
        assert_eq!(holds(&dir, &own).unwrap(), Hold::Mine);
        std::fs::remove_file(dir.join(CLAIM)).unwrap();
        assert_eq!((look(&dir), void(&dir)), (RunFact::Live(Beat::default()), RunFact::Live(Beat::default())));
        assert!(prepare(&dir, &spec, "").is_err(), "it is not prepared again");
        // A second runner gets the claim, sees the record and gives up.
        let second = Claim { at_ms: 1, ..own.clone() };
        assert!(claim(&dir, &second).unwrap() && !record(&dir, &second).unwrap());
        assert_eq!(holds(&dir, &own).unwrap(), Hold::Gone);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(look(&dir), RunFact::Live(Beat::default()));
        assert!(prepare(&dir, &spec, "").is_err());
        forget(&dir);
        assert_eq!(look(&dir), RunFact::Void);
    }

    #[test]
    fn a_pid_of_another_process_is_dead_not_live() {
        let temp = Temp::new("pid");
        let dir = run_in(&temp);
        prepare(&dir, &RunSpec::default(), "").unwrap();
        // This test's own process has the number, and another identity.
        claim(&dir, &Claim { identity: "1".into(), ..mine(false) }).unwrap();
        let foreign = Proc { pid: std::process::id(), identity: "1".into(), ..Proc::default() };
        swap(&dir.join(CHILD), &foreign).unwrap();
        swap(&dir.join(TREE), &TreeFile { processes: vec![foreign], ..TreeFile::default() }).unwrap();
        assert_eq!(look(&dir), RunFact::Dead);
        kill(&dir).unwrap();
        // Each file that says what belongs to the run is needed for that.
        for file in [RUN, TREE, CHILD, BEAT, "helpers.json"] {
            let text = std::fs::read(dir.join(file)).ok();
            let _ = std::fs::remove_file(dir.join(file));
            std::fs::create_dir(dir.join(file)).unwrap();
            assert!(matches!(look(&dir), RunFact::Unknown(why) if why.contains("nothing was ended")), "{file}");
            assert!(kill(&dir).is_err(), "{file}");
            std::fs::remove_dir(dir.join(file)).unwrap();
            if let Some(text) = text {
                std::fs::write(dir.join(file), text).unwrap();
            }
        }
        assert_eq!(look(&dir), RunFact::Dead);
    }

    #[test]
    fn a_run_with_a_result_gets_no_second_runner() {
        let temp = Temp::new("late-runner");
        let dir = run_in(&temp);
        prepare(&dir, &RunSpec::default(), "").unwrap();
        let own = mine(false);
        assert!(claim(&dir, &own).unwrap() && record(&dir, &own).unwrap());
        // The claim was deleted; the runner wrote its result and ended.
        std::fs::write(dir.join(RESULT), "{}").unwrap();
        std::fs::remove_file(dir.join(CLAIM)).unwrap();
        forget(&dir);
        let late = Claim { at_ms: 7, ..mine(false) };
        assert!(claim(&dir, &late).unwrap() && !record(&dir, &late).unwrap());
        assert!(!dir.join(CLAIM).exists() && !record_path(&dir).exists());
    }

    #[test]
    fn a_damaged_order_holds_a_run_only_while_something_lives() {
        let temp = Temp::new("damaged");
        let dir = run_in(&temp);
        prepare(&dir, &RunSpec::default(), "").unwrap();
        claim(&dir, &Claim { identity: "1".into(), ..mine(false) }).unwrap();
        for text in [Some("{\"program\":"), Some(""), None] {
            match text {
                Some(text) => std::fs::write(dir.join(RUN), text).unwrap(),
                None => std::fs::remove_file(dir.join(RUN)).unwrap(),
            }
            assert_eq!(look(&dir), RunFact::Dead, "{text:?}: its runner is gone and it left nothing");
        }
    }

    #[test]
    fn a_cut_result_is_no_result() {
        let temp = Temp::new("cut");
        let dir = run_in(&temp);
        prepare(&dir, &RunSpec::default(), "").unwrap();
        claim(&dir, &mine(false)).unwrap();
        let whole = serde_json::to_vec(&RunResult { v: 1, outcome: Outcome::Good, exit: Some(0), at_ms: 1, tail: "x".into(), flags: Some(vec![]), clean: true, role: Role::default(), program: "claude".into(), plain_loop: false }).unwrap();
        for cut in [0, 1, whole.len() / 2, whole.len() - 1] {
            std::fs::write(dir.join(RESULT), &whole[..cut]).unwrap();
            assert_eq!(look(&dir), RunFact::Live(Beat::default()), "cut at {cut}");
        }
        std::fs::write(dir.join(RESULT), &whole).unwrap();
        std::fs::write(dir.join(REPORT), "{\"result\":\"do").unwrap();
        assert_eq!(look(&dir), RunFact::Result(Outcome::Good, None, vec![]), "a cut report is no report");
    }

    #[test]
    fn a_home_with_hard_links_can_have_factories() {
        let temp = Temp::new("home");
        check_home(&temp).unwrap();
        assert_eq!(std::fs::read_dir(super::super::root(&temp)).unwrap().count(), 0);
    }
}
