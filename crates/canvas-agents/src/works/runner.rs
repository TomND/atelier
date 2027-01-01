//! `atelier works-run <run folder>`: the small process above one worker.
//!
//! It gets the run (`spawn::claim`), starts the program of `run.json`, keeps
//! its output, writes signs of life, ends it at its limit or when a stop file
//! is there, ends everything that the program left, and writes the result.
//! It needs no service, so a service that died or was updated finds the
//! worker or its result again.

use std::collections::VecDeque;
use std::io::{self, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use canvas_model::works::keeper::spec::{Priority, Program};
use canvas_model::works::keeper::state::{Beat, Outcome};
use canvas_sys::process;
use canvas_sys::spawn::CommandExt;

use super::secrets::{self, NoSecret, Redactor};
use super::calls::Calls;
use super::written::Written;
use super::spawn::{self, BeatFile, Claim, Hold, NO_CHECK, RunResult, RunSpec, TreeFile};
use super::tree::{Proc, Tree};

/// The result always has this room on the disk.
const ROOM: usize = 16 << 10;
const LOG_MAX: u64 = 8 << 20;
const TAIL_LINES: usize = 40;
/// More of one line is not kept in the tail.
const TAIL_LINE: usize = 400;

const POLL: Duration = Duration::from_millis(50);
const LOOK: Duration = Duration::from_secs(1);
/// So many looks in a row must miss the claim: a program that restores files
/// can take it away for a moment.
const MISSED: u32 = 4;
const TREE: Duration = Duration::from_secs(2);
const BEAT: Duration = Duration::from_secs(10);
/// More than this between two looks is sleep of the computer, not work.
const STEP_MAX: Duration = Duration::from_secs(5);
/// How long the rest of the tree may take to end, and the output after it.
const END: Duration = Duration::from_millis(1_000);
const DRAIN: Duration = Duration::from_millis(500);

/// The files that stop a run, all work of its factory, and all work of its
/// data home.
pub fn stop_files(dir: &Path) -> Vec<PathBuf> {
    // <home>/works/<key>/runs/<id>
    dir.ancestors().take(4).enumerate().filter(|(n, _)| *n != 1).map(|(_, folder)| folder).map(|folder| folder.join(super::STOP)).collect()
}

fn stopped(dir: &Path) -> bool {
    stop_files(dir).iter().any(|file| super::is_there(file))
}

/// Runs the worker of `dir` to its end; the exit code of the runner.
/// `contained`: what started this process ends it with itself.
pub fn run(dir: &Path, contained: bool) -> i32 {
    let Ok(dir) = std::path::absolute(dir) else { return 2 };
    let Ok(spec) = spawn::spec_of(&dir) else { return 2 };
    // A run that acts outside looks once more if it still may. Void is the proof
    // that it did not start.
    if (spec.item.is_some() || spec.last.is_some() || !spec.spends.is_empty()) && super::last::permitted(&dir, &spec).is_err() {
        return i32::from(spawn::claim(&dir, &Claim { v: spawn::VERSION, void: true, at_ms: super::now_ms(), ..Claim::default() }).is_err());
    }
    // First the room for the result: without it the run stays free, and the
    // Keeper gives the step to nobody until there is room.
    let Ok(room) = Room::take(&dir) else { return 3 };
    super::fault::at("room-saved");
    // The death of this process must end the worker. Not by a job when some
    // programs may live on: `tree.json` tells the next service what to end.
    if !cfg!(windows) || spec.never_stop.is_empty() {
        let _ = process::contain_descendants();
    }
    let mut tree = Tree::of_this_process(&dir, &spec.never_stop);
    let pid = std::process::id();
    let Some(identity) = process::identity(pid) else { return 4 };
    let own = Claim { v: spawn::VERSION, void: false, late: false, pid, identity, contained, at_ms: super::now_ms() };
    match spawn::claim(&dir, &own) {
        Ok(true) => super::fault::at("claim-saved"),
        Ok(false) => return 0,
        Err(_) => return 3,
    }
    let output = Arc::new(Output::default());
    let done = match spawn::record(&dir, &own) {
        Ok(true) => {
            super::fault::at("record-saved");
            work(&Run { dir: &dir, spec: &spec, own: &own }, &mut tree, &output)
        }
        Ok(false) => return 0,
        // Without the record a deleted claim could start a second worker.
        Err(_) => Done::early(Outcome::Interrupted),
    };
    // Another one has the run now, so the result is its own. The record stays:
    // this run had a runner.
    if matches!(spawn::holds(&dir, &own), Ok(Hold::Other)) {
        return 0;
    }
    let program = Path::new(&spec.program).file_name().unwrap_or_default().to_string_lossy().into_owned();
    room.fill(&dir, RunResult { v: spawn::VERSION, outcome: done.outcome, exit: done.exit, at_ms: super::now_ms(), tail: output.tail(), flags: Some(done.flags), clean: done.clean, role: spec.role, program, plain_loop: spec.plain_loop });
    spawn::forget(&dir);
    0
}

/// The run of this process.
struct Run<'a> {
    dir: &'a Path,
    spec: &'a RunSpec,
    own: &'a Claim,
}

/// What came of the work.
struct Done {
    outcome: Outcome,
    exit: Option<i32>,
    flags: Vec<String>,
    clean: bool,
}

impl Done {
    /// The agent did not start.
    fn early(outcome: Outcome) -> Done {
        Done { outcome, exit: None, flags: Vec::new(), clean: true }
    }
}

/// A file as large as the result, so that a disk that is full later does not
/// lose the result.
struct Room {
    file: PathBuf,
}

impl Room {
    fn take(dir: &Path) -> io::Result<Room> {
        let room = Room { file: spawn::temp_name(&dir.join(spawn::RESULT)) };
        let mut file = canvas_sys::fs::create_private(&room.file)?;
        file.write_all(&[b' '; ROOM])?;
        file.sync_all()?;
        Ok(room)
    }

    /// Writes the result in the room and gives it its name; tries until it is
    /// done, or its folder is gone.
    fn fill(self, dir: &Path, result: RunResult) {
        let text = fitted(result);
        for n in 0.. {
            if self.put(dir, &text).is_ok() || !dir.exists() {
                return;
            }
            std::thread::sleep(if n < 10 { Duration::from_millis(100) } else { Duration::from_secs(5) });
        }
    }

    fn put(&self, dir: &Path, text: &[u8]) -> io::Result<()> {
        let mut file = std::fs::File::options().create(true).truncate(false).write(true).open(&self.file)?;
        file.rewind()?;
        file.write_all(text)?;
        file.set_len(text.len() as u64)?;
        file.sync_all()?;
        drop(file);
        let path = dir.join(spawn::RESULT);
        std::fs::rename(&self.file, &path)?;
        super::store::sync_dir(&path);
        Ok(())
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.file);
    }
}

/// The result as text that fits in the room: flags over a half of it go, but
/// never all of them, then the tail gets shorter from its start.
fn fitted(mut result: RunResult) -> Vec<u8> {
    if let Outcome::Failed(why) | Outcome::Crashed(why) = &mut result.outcome {
        *why = short(why);
    }
    result.program = short(&result.program);
    if let Some(flags) = &mut result.flags {
        flags.iter_mut().for_each(|flag| *flag = short(flag));
        while flags.len() > 1 && serde_json::to_vec(flags).is_ok_and(|text| text.len() > ROOM / 2) {
            flags.truncate(flags.len() / 2);
        }
    }
    loop {
        let text = serde_json::to_vec(&result).unwrap_or_default();
        if text.len() <= ROOM || result.tail.is_empty() {
            return text;
        }
        let from = result.tail.char_indices().map(|(at, _)| at).find(|at| *at >= (text.len() - ROOM).div_ceil(6).max(1)).unwrap_or(result.tail.len());
        result.tail.drain(..from);
    }
}

fn short(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).take(300).collect()
}

/// What the worker printed.
#[derive(Default)]
struct Output {
    bytes: AtomicU64,
    last: Mutex<Tail>,
}

#[derive(Default)]
struct Tail {
    lines: VecDeque<String>,
    open: Vec<u8>,
    repeat: super::repeat::Repeat,
    repeats: u32,
}

impl Tail {
    fn feed(&mut self, bytes: &[u8]) {
        self.repeats = self.repeat.feed(bytes);
        for part in bytes.split_inclusive(|b| *b == b'\n') {
            let room = TAIL_LINE.saturating_sub(self.open.len());
            self.open.extend(part.iter().take(room));
            if part.ends_with(b"\n") {
                self.close();
            }
        }
    }

    fn close(&mut self) {
        let line: String = String::from_utf8_lossy(&std::mem::take(&mut self.open)).chars().filter(|c| !c.is_control()).collect();
        if !line.trim().is_empty() {
            self.lines.push_back(line);
        }
        while self.lines.len() > TAIL_LINES {
            self.lines.pop_front();
        }
    }
}

impl Output {
    fn tail(&self) -> String {
        let mut last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        last.close();
        last.lines.iter().map(String::as_str).collect::<Vec<_>>().join("\n")
    }

    /// How often it printed the same, and the line.
    fn same(&self) -> (u32, String) {
        let last = self.last.lock().unwrap_or_else(|e| e.into_inner());
        (last.repeats, last.repeat.line().to_owned())
    }

    /// Reads `from` to its end on a thread of its own, also when nothing more
    /// is kept: a full pipe would stop the worker. The receiver hears the end.
    fn keep(self: &Arc<Self>, mut from: impl Read + Send + 'static, mut redactor: Redactor, mut log: Option<std::fs::File>) -> Receiver<()> {
        let (done, ended) = channel();
        let output = self.clone();
        let _ = std::thread::Builder::new().name("works-output".into()).spawn(move || {
            let mut buffer = vec![0u8; 1 << 16];
            let mut written = 0u64;
            let mut show = |bytes: &[u8]| {
                output.last.lock().unwrap_or_else(|e| e.into_inner()).feed(bytes);
                let room = LOG_MAX.saturating_sub(written).min(bytes.len() as u64) as usize;
                if let Some(file) = &mut log
                    && room > 0
                {
                    match file.write_all(&bytes[..room]) {
                        Ok(()) => written += room as u64,
                        // A full disk ends the log, not the work.
                        Err(_) => log = None,
                    }
                }
            };
            loop {
                match from.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(n) => {
                        output.bytes.fetch_add(n as u64, SeqCst);
                        show(&redactor.feed(&buffer[..n]));
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
            show(&redactor.finish());
            let _ = done.send(());
        });
        ended
    }
}

/// How a program ended.
enum Ending {
    Exit(ExitStatus),
    Stopped,
    /// The claim of this runner is gone for good, or another one's is in its place.
    Unclaimed,
    OverTime,
    Lost(String),
}

/// How often the claim was not there.
#[derive(Default)]
struct Missed(u32);

impl Missed {
    /// Whether the run is lost. While `live/<id>.json` names this runner, no
    /// second one starts the worker, so there is time for another look.
    fn lost(&mut self, dir: &Path, own: &Claim) -> bool {
        let found = match spawn::read::<Claim>(&dir.join(spawn::CLAIM)) {
            Ok(Some(claim)) if claim == *own => None,
            // A claim that cannot be read now is still there.
            Err(_) => None,
            Ok(found) => Some(found),
        };
        let Some(found) = found else {
            self.0 = 0;
            return false;
        };
        self.0 += 1;
        let another = found.is_some_and(|claim| !claim.void && process::is(claim.pid, &claim.identity));
        let guarded = !matches!(spawn::read::<Claim>(&spawn::record_path(dir)), Ok(record) if record.as_ref() != Some(own));
        another || !guarded || self.0 >= MISSED
    }
}

/// Waits for `child`, with signs of life, until it ends, a stop file is
/// there, the claim is lost, or `limit_ms` (0: none) is over. Sleep does not
/// count.
fn wait(run: &Run, child: &mut Child, limit_ms: u64, tree: &mut Tree, signs: &mut Signs, output: &Output) -> Ending {
    let mut active = Duration::ZERO;
    let mut last = Instant::now();
    let mut look = last;
    let mut missed = Missed::default();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ending::Exit(status),
            Ok(None) => {}
            Err(e) => return Ending::Lost(e.to_string()),
        }
        let now = Instant::now();
        active += now.duration_since(last).min(STEP_MAX);
        last = now;
        if limit_ms > 0 && active.as_millis() as u64 >= limit_ms {
            return Ending::OverTime;
        }
        if now >= look {
            look = now + LOOK;
            if stopped(run.dir) {
                return Ending::Stopped;
            }
            if missed.lost(run.dir, run.own) {
                return Ending::Unclaimed;
            }
        }
        signs.write(run.dir, tree, output);
        std::thread::sleep(POLL);
    }
}

/// Ends all that belongs to the run. It has no result before nothing is left:
/// until then the run is alive.
fn end(run: &Run, tree: &mut Tree, signs: &mut Signs, output: &Output) {
    loop {
        let helpers = super::helpers::procs(run.dir);
        let left = tree.end(helpers.as_deref().unwrap_or_default(), END);
        if left.is_empty() && helpers.is_ok() {
            return;
        }
        signs.write(run.dir, tree, output);
        std::thread::sleep(POLL);
    }
}

/// The signs of life on the disk: `beat.json` and `tree.json`.
#[derive(Default)]
struct Signs {
    grow: Option<Instant>,
    beat: Option<Instant>,
    helpers: Helpers,
    known: Vec<Proc>,
    calls: Option<Calls>,
    written: Option<Written>,
}

impl Signs {
    /// Writes what is due.
    fn write(&mut self, dir: &Path, tree: &mut Tree, output: &Output) {
        let now = Instant::now();
        let due = self.beat.is_none_or(|beat| now.duration_since(beat) >= BEAT);
        if !due && self.grow.is_some_and(|grow| now < grow) {
            return;
        }
        self.grow = Some(now + TREE);
        let processes = tree.look();
        let (at_ms, clock) = (super::now_ms(), process::clock().unwrap_or_default());
        // A new process is on the disk soon, so that a dead runner leaves nothing unknown.
        if (due || processes != self.known) && spawn::swap(&dir.join(spawn::TREE), &TreeFile { at_ms, clock: clock.clone(), processes: processes.clone() }).is_ok() {
            self.known = processes;
        }
        if due {
            self.beat = Some(now);
            let mut same = output.same();
            if let Some((times, line)) = self.calls.as_mut().map(Calls::look)
                && times > same.0
            {
                same = (times, line.to_owned());
            }
            let beat = Beat { bytes: output.bytes.load(SeqCst) + self.written.as_mut().map_or(0, Written::grown), cpu_ms: tree.cpu_ms(), helpers: self.helpers.cpu_ms(dir), repeats: same.0, same: same.1 };
            let _ = spawn::swap(&dir.join(spawn::BEAT), &BeatFile { at_ms, clock, beat });
        }
    }
}

/// The processor time of helpers; it never falls when one ends.
#[derive(Default)]
struct Helpers {
    seen: std::collections::BTreeMap<(u32, String), u64>,
}

impl Helpers {
    fn cpu_ms(&mut self, dir: &Path) -> u64 {
        for (pid, identity) in super::helpers::live(dir) {
            let cpu = process::process_usage(Some(pid)).cpu_ms;
            let seen = self.seen.entry((pid, identity)).or_default();
            *seen = cpu.max(*seen);
        }
        self.seen.values().sum()
    }
}

/// A program is an absolute path and no batch script: `cmd.exe` would read
/// its arguments as commands.
fn program(path: &str) -> Result<&Path, String> {
    let program = Path::new(path);
    if !program.is_absolute() {
        return Err(format!("{path} is not a full path of a program."));
    }
    if crate::agents::is_batch(program) {
        return Err(format!("{path} is a batch script, which cannot be started safely."));
    }
    Ok(program)
}

/// `spec`'s environment on `command`.
fn environment(command: &mut Command, spec: &RunSpec) {
    for (name, value) in &spec.env {
        match name.strip_prefix('-') {
            Some(name) => command.env_remove(name),
            None => command.env(name, value),
        };
    }
}

/// Makes the folder for temporary files that a variable names in the folder of
/// the run: many programs fail without it. Another folder is not ours to make.
fn temp_folders(dir: &Path, spec: &RunSpec) -> Result<(), String> {
    let inside = |value: &String| Path::new(value).strip_prefix(dir).is_ok_and(|rest| rest.components().all(|part| matches!(part, std::path::Component::Normal(_))));
    for (name, value) in spec.env.iter().filter(|(name, value)| super::args::is_temp(name) && inside(value)) {
        std::fs::create_dir_all(value).map_err(|e| format!("The folder of {name} cannot be made: {value}: {e}"))?;
    }
    Ok(())
}

fn work(run: &Run, tree: &mut Tree, output: &Arc<Output>) -> Done {
    let (dir, spec) = (run.dir, run.spec);
    if stopped(dir) {
        return Done::early(Outcome::Stopped);
    }
    if let Err(why) = temp_folders(dir, spec) {
        return Done::early(Outcome::Failed(why));
    }
    let secrets = match open_secrets(dir, spec) {
        Ok(secrets) => secrets,
        // The Keeper asks before the start; the store was locked since.
        Err(NoSecret::Locked(_)) => return Done::early(Outcome::Interrupted),
        Err(why) => return Done::early(Outcome::Failed(why.to_string())),
    };
    let names: Vec<(String, String)> = secrets.iter().map(|secret| (secret.name.clone(), secret.value.clone())).collect();
    let redactor = Redactor::new(&names);
    let calls = Calls::new(spec, redactor.clone());
    let written = Written::new(spec);
    if stopped(dir) {
        return Done::early(Outcome::Stopped);
    }
    let (mut child, ended) = match agent(run, &secrets, &redactor, output) {
        Ok(started) => started,
        Err(why) => return Done::early(Outcome::Failed(redactor.text(&why))),
    };
    tree.follow(&child);
    if let Some(proc) = Proc::now(child.id(), "") {
        let _ = spawn::swap(&dir.join(spawn::CHILD), &proc);
    }
    if spec.priority == Priority::Low {
        process::set_priority(child.id(), process::Class::Background);
    }
    let mut signs = Signs { calls: Some(calls), written: Some(written), ..Signs::default() };
    let ending = wait(run, &mut child, spec.limit_ms, tree, &mut signs, output);
    if !matches!(ending, Ending::Exit(_)) {
        let _ = child.kill();
    }
    end(run, tree, &mut signs, output);
    // One that lives on may keep the pipe open for ever.
    let _ = ended.recv_timeout(DRAIN);
    let _ = child.try_wait();
    // Nothing writes the report any more; the check may copy it.
    let clean = || redactor.clean(&dir.join(spawn::REPORT), spawn::REPORT_MAX).is_ok();
    let mut done = Done { outcome: Outcome::Stopped, exit: None, flags: Vec::new(), clean: clean() };
    match ending {
        Ending::Exit(status) => {
            (done.outcome, done.exit) = (outcome(status), status.code());
            if done.outcome == Outcome::Good
                && let Some(check) = &spec.check
            {
                match check_run(run, check, tree, &mut signs, &redactor) {
                    Some(flags) => done.flags = flags,
                    None => done.outcome = Outcome::Interrupted,
                }
                done.clean = clean();
            }
        }
        Ending::Stopped => {}
        Ending::Unclaimed => done.outcome = Outcome::Interrupted,
        Ending::OverTime => done.outcome = Outcome::OverTime,
        Ending::Lost(why) => done.outcome = Outcome::Crashed(why),
    }
    done
}

/// A secret of the run: its variable, its name, its value.
struct Secret {
    variable: String,
    name: String,
    value: String,
}

fn open_secrets(dir: &Path, spec: &RunSpec) -> Result<Vec<Secret>, NoSecret> {
    if spec.secrets.is_empty() {
        return Ok(Vec::new());
    }
    // <home>/works/<key>/runs/<id>
    let home = dir.ancestors().nth(4).ok_or_else(|| NoSecret::Locked("the run is in no data home".into()))?;
    spec.secrets.iter().map(|(variable, name)| Ok(Secret { variable: variable.clone(), name: name.clone(), value: secrets::get(home, name)? })).collect()
}

/// Starts the program of the run; its output goes to `out.log`.
fn agent(run: &Run, secrets: &[Secret], redactor: &Redactor, output: &Arc<Output>) -> Result<(Child, Receiver<()>), String> {
    let (dir, spec) = (run.dir, run.spec);
    let failed = |what: &str, e: io::Error| format!("{what}: {e}");
    let mut command = Command::new(program(&spec.program)?);
    command.args(&spec.args).current_dir(&spec.cwd).no_window();
    environment(&mut command, spec);
    command.envs(secrets.iter().map(|secret| (&secret.variable, &secret.value)));
    match &spec.stdin {
        None => command.stdin(Stdio::null()),
        Some(name) if Path::new(name).file_name().is_some_and(|only| only == name.as_str()) => command.stdin(std::fs::File::open(dir.join(name)).map_err(|e| failed(name, e))?),
        Some(name) => return Err(format!("{name} is not a file of the run folder.")),
    };
    let (reader, writer) = io::pipe().map_err(|e| failed("The output cannot be read", e))?;
    command.stdout(writer.try_clone().map_err(|e| failed("The output cannot be read", e))?).stderr(writer);
    command.die_with_parent();
    // Not tied to this thread but to this process; the command, with its ends
    // of the pipe, is gone after the start.
    super::last::launch(dir, spec, run.own)?;
    let child = canvas_sys::spawn::spawn_tied(command).map_err(|e| failed(&spec.program, e))?;
    let create = if spec.chat.is_empty() { canvas_sys::fs::create_private } else { canvas_sys::fs::create_private_stream };
    let log = create(&dir.join(spawn::LOG)).ok();
    Ok((child, output.keep(reader, redactor.clone(), log)))
}

fn outcome(status: ExitStatus) -> Outcome {
    if status.success() {
        return Outcome::Good;
    }
    if from_outside(status) {
        return Outcome::Interrupted;
    }
    match status.code() {
        Some(code) => Outcome::Crashed(format!("The program ended with code {code}.")),
        None => Outcome::Crashed(format!("The program was ended: {status}.")),
    }
}

/// The computer goes down or the user signs out: not the step's fault.
fn from_outside(status: ExitStatus) -> bool {
    #[cfg(windows)]
    {
        // DBG_TERMINATE_PROCESS, STATUS_CONTROL_C_EXIT, STATUS_DLL_INIT_FAILED_LOGOFF.
        status.code().is_some_and(|code| [0x4001_0004, 0xC000_013A, 0xC000_026B].contains(&(code as u32)))
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        // SIGHUP, SIGINT, SIGTERM.
        status.signal().is_some_and(|signal| [1, 2, 15].contains(&signal))
    }
}

/// Runs the check program over a finished run: one flag on each line that it
/// prints. Its own failure is a flag too. `None`: the claim was lost.
fn check_run(run: &Run, check: &Program, tree: &mut Tree, signs: &mut Signs, redactor: &Redactor) -> Option<Vec<String>> {
    let dir = run.dir;
    let started = || -> Result<(Child, Receiver<()>, Arc<Output>), String> {
        let (name, args) = check.program.split_first().ok_or("no program")?;
        let folder = dir.to_string_lossy();
        let mut command = Command::new(program(name)?);
        command.args(args.iter().map(|arg| arg.replace("{run}", &folder))).current_dir(dir).no_window().stdin(Stdio::null()).stderr(Stdio::null());
        environment(&mut command, run.spec);
        let (reader, writer) = io::pipe().map_err(|e| e.to_string())?;
        command.stdout(writer);
        command.die_with_parent();
        // A stop can arrive while the worker exits or its output drains.
        super::last::launch(dir, run.spec, run.own)?;
        let child = canvas_sys::spawn::spawn_tied(command).map_err(|e| e.to_string())?;
        let output = Arc::new(Output::default());
        let ended = output.keep(reader, redactor.clone(), None);
        Ok((child, ended, output))
    };
    let Ok((mut child, ended, output)) = started() else { return Some(vec![NO_CHECK.into()]) };
    tree.follow(&child);
    let limit_ms = if check.limit_ms == 0 { 60_000 } else { check.limit_ms };
    let ending = wait(run, &mut child, limit_ms, tree, signs, &output);
    let _ = child.kill();
    end(run, tree, signs, &output);
    let _ = ended.recv_timeout(DRAIN);
    let _ = child.try_wait();
    match ending {
        Ending::Exit(status) if status.success() => Some(output.tail().lines().map(|line| line.trim().to_owned()).collect()),
        Ending::Unclaimed => None,
        _ => Some(vec![NO_CHECK.into()]),
    }
}

#[cfg(test)]
mod tests {
    use canvas_model::works::keeper::state::Role;

    use super::*;
    use crate::works::testing::Temp;

    fn result(tail: String) -> RunResult {
        RunResult { v: 1, outcome: Outcome::Crashed("x".repeat(5_000)), exit: Some(1), at_ms: 5, tail, flags: Some(vec!["\"→".repeat(2_000); 40]), clean: true, role: Role::default(), program: "claude".into(), plain_loop: false }
    }

    #[test]
    fn a_result_always_fits_in_its_room() {
        for tail in [String::new(), "a".repeat(20_000), "\"\\é→".repeat(5_000)] {
            let text = fitted(result(tail.clone()));
            assert!(text.len() <= ROOM, "{}", text.len());
            let back: RunResult = serde_json::from_slice(&text).unwrap();
            assert!(back.flags.is_some_and(|flags| !flags.is_empty()), "flags never go away");
            assert!(tail.ends_with(&back.tail) && (tail.is_empty() || back.tail.len() > 1_000), "{}", back.tail.len());
        }
    }

    #[test]
    fn only_a_folder_for_temporary_files_in_the_run_is_made() {
        let temp = Temp::new("tmpdir");
        let dir = temp.join("runs").join("r1");
        let env = |name: &str, path: PathBuf| (name.to_owned(), path.display().to_string());
        let spec = RunSpec { env: vec![env("Temp", dir.join("tmp")), env("TMPDIR", temp.join("other")), env("TMP", dir.join("..").join("up")), env("OUT", dir.join("out"))], ..RunSpec::default() };
        std::fs::create_dir_all(&dir).unwrap();
        temp_folders(&dir, &spec).unwrap();
        temp_folders(&dir, &spec).unwrap();
        assert!(dir.join("tmp").is_dir());
        assert_eq!((std::fs::read_dir(&dir).unwrap().count(), std::fs::read_dir(&*temp).unwrap().count()), (1, 1));
        std::fs::write(dir.join("file"), "").unwrap();
        assert!(temp_folders(&dir, &RunSpec { env: vec![env("TMP", dir.join("file"))], ..RunSpec::default() }).unwrap_err().contains("TMP"));
    }

    #[test]
    fn the_result_takes_the_place_that_was_kept_for_it() {
        let temp = Temp::new("room");
        let room = Room::take(&temp).unwrap();
        assert_eq!(std::fs::metadata(&room.file).unwrap().len(), ROOM as u64);
        assert_eq!(spawn::result_of(&temp), None);
        room.fill(&temp, result("end".into()));
        assert_eq!(spawn::result_of(&temp).unwrap().tail, "end");
        drop(Room::take(&temp).unwrap());
        assert_eq!(std::fs::read_dir(&*temp).unwrap().count(), 1, "a runner that lost leaves nothing");
    }

    #[test]
    fn a_claim_is_lost_after_some_looks_and_at_once_when_another_one_could_start() {
        let temp = Temp::new("missed");
        let dir = temp.join("runs").join("r1");
        std::fs::create_dir_all(&dir).unwrap();
        let pid = std::process::id();
        let own = Claim { v: spawn::VERSION, pid, identity: process::identity(pid).unwrap(), at_ms: 1, ..Claim::default() };
        assert!(spawn::claim(&dir, &own).unwrap() && spawn::record(&dir, &own).unwrap());
        let claim = dir.join(spawn::CLAIM);
        let put = |of: &Claim| std::fs::write(&claim, serde_json::to_vec(of).unwrap()).unwrap();
        let mut missed = Missed::default();
        let mut looks = |n: u32| (0..n).filter(|_| missed.lost(&dir, &own)).count();
        assert_eq!(looks(9), 0);
        // Away for less than that, and back; then damaged: it is there.
        std::fs::remove_file(&claim).unwrap();
        assert_eq!(looks(MISSED - 1), 0);
        put(&own);
        assert_eq!(looks(1), 0);
        std::fs::write(&claim, "{").unwrap();
        assert_eq!(looks(9), 0);
        // The claim of a runner that is dead.
        put(&Claim { identity: "1".into(), ..own.clone() });
        assert_eq!(looks(MISSED), 1);
        put(&own);
        assert_eq!(looks(1), 0);
        std::fs::remove_file(&claim).unwrap();
        assert_eq!(looks(MISSED), 1);
        // Another one lives (a start later of this very process).
        put(&own);
        assert_eq!(looks(1), 0);
        put(&Claim { at_ms: 2, ..own.clone() });
        assert_eq!(looks(1), 1);
        // Without the record nothing holds a second runner back.
        put(&own);
        assert_eq!(looks(1), 0);
        std::fs::remove_file(&claim).unwrap();
        spawn::forget(&dir);
        assert_eq!(looks(1), 1);
    }

    #[test]
    fn the_tail_has_the_last_lines() {
        let mut tail = Tail::default();
        for n in 0..100 {
            tail.feed(format!("line {n}\r\n\n").as_bytes());
        }
        tail.feed(&[b'x'; 10_000]);
        tail.feed(b"y\nlast");
        let output = Output { bytes: AtomicU64::new(0), last: Mutex::new(tail) };
        let text = output.tail();
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!((lines.len(), lines[0], lines[39]), (40, "line 62", "last"));
        assert_eq!(lines[38].len(), TAIL_LINE);
    }

    #[test]
    fn the_worker_launch_itself_checks_the_claim_and_stop() {
        let temp = Temp::new("agent-gate");
        let dir = temp.join("runs").join("r1");
        let spec = RunSpec { id: "r1".into(), program: std::env::current_exe().unwrap().display().to_string(), args: vec!["--list".into()], cwd: temp.display().to_string(), ..Default::default() };
        spawn::prepare(&dir, &spec, "").unwrap();
        let pid = std::process::id();
        let own = Claim { v: spawn::VERSION, pid, identity: process::identity(pid).unwrap(), ..Claim::default() };
        let run = Run { dir: &dir, spec: &spec, own: &own };
        let refused = || match agent(&run, &[], &Redactor::new(&[]), &Arc::new(Output::default())) {
            Ok((mut child, _)) => { child.wait().unwrap(); false }
            Err(why) => why.contains("claim") || why.contains("stopped"),
        };
        assert!(refused(), "no claim");
        assert!(spawn::claim(&dir, &own).unwrap());
        assert!(refused(), "no record");
        assert!(spawn::record(&dir, &own).unwrap());
        super::super::last::launch(&dir, &spec, &own).unwrap();
        std::fs::write(dir.join(crate::works::STOP), "stop").unwrap();
        assert!(refused(), "stop between claim and worker");
    }

    #[test]
    fn a_stop_before_the_check_prevents_even_a_short_lived_child() {
        // Tree cleanup must never see children of other tests.
        if !std::env::args().any(|arg| arg == "--test-threads=1") {
            let status = Command::new(std::env::current_exe().unwrap())
                .args(["works::runner::tests::a_stop_before_the_check_prevents_even_a_short_lived_child", "--exact", "--test-threads=1"])
                .status().unwrap();
            assert!(status.success());
            return;
        }
        // A marker written by the check can miss a start followed by an immediate
        // kill. Observe the runner's own list, including children that exited.
        let temp = Temp::new("stop-check");
        let dir = temp.join("works").join("paint-app-1").join("runs").join("r1");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(crate::works::STOP), "").unwrap();
        let check = Program { program: vec![std::env::current_exe().unwrap().display().to_string(), "--list".into()], limit_ms: 5_000 };
        let pid = std::process::id();
        let own = Claim { v: spawn::VERSION, pid, identity: process::identity(pid).unwrap(), ..Claim::default() };
        assert!(spawn::claim(&dir, &own).unwrap() && spawn::record(&dir, &own).unwrap());
        let run = Run { dir: &dir, spec: &RunSpec { id: "r1".into(), ..Default::default() }, own: &own };
        let mut tree = Tree::of_this_process(&dir, &[]);
        let flags = check_run(&run, &check, &mut tree, &mut Signs::default(), &Redactor::new(&[]));
        assert!(!tree.followed_any_child());
        assert_eq!(flags, Some(vec![NO_CHECK.into()]));
    }

    #[test]
    fn the_stop_files_are_of_the_home_and_of_the_factory() {
        let works = Path::new("home").join("works");
        let dir = works.join("paint-app-1").join("runs").join("r1");
        assert_eq!(stop_files(&dir), [dir.join("STOP"), works.join("paint-app-1").join("STOP"), works.join("STOP")]);
    }

    #[test]
    fn a_run_whose_yes_does_not_stand_any_more_is_void_and_starts_nothing() {
        // The factory has no approval any more.
        let temp = Temp::new("runner-last");
        let dir = temp.join("runs").join("r1");
        let spec = RunSpec { id: "r1".into(), program: temp.join("nothing").display().to_string(), last: Some(crate::works::last::LastLook::default()), ..RunSpec::default() };
        spawn::prepare(&dir, &spec, "").unwrap();
        assert_eq!(run(&dir, false), 0);
        assert!(matches!(spawn::look(&dir), canvas_model::works::keeper::state::RunFact::Void), "{:?}", spawn::look(&dir));
        assert!(!spawn::record_path(&dir).exists() && spawn::result_of(&dir).is_none());
    }

    #[test]
    fn only_a_full_path_of_a_real_program_starts() {
        let here = std::env::current_exe().unwrap();
        assert!(program(here.to_str().unwrap()).is_ok());
        assert!(program("claude").unwrap_err().contains("full path"));
        for script in ["a.cmd", "a.BAT"] {
            assert!(program(here.with_file_name(script).to_str().unwrap()).unwrap_err().contains("batch"));
        }
    }
}
