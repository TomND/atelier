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
use super::spawn::{self, BeatFile, CheckFile, Claim, RunResult, RunSpec, TreeFile};
use super::tree::{Proc, Tree};

/// The result always has this room on the disk.
const ROOM: usize = 4096;
const LOG_MAX: u64 = 8 << 20;
const TAIL_LINES: usize = 40;
/// More of one line is not kept in the tail.
const TAIL_LINE: usize = 400;

const POLL: Duration = Duration::from_millis(50);
const LOOK: Duration = Duration::from_secs(1);
const TREE: Duration = Duration::from_secs(2);
const BEAT: Duration = Duration::from_secs(10);
/// More than this between two looks is sleep of the computer, not work.
const STEP_MAX: Duration = Duration::from_secs(5);
/// How long the rest of the tree may take to end, and the output after it.
const END: Duration = Duration::from_millis(1_000);
const DRAIN: Duration = Duration::from_millis(500);

/// The files that stop all work of a data home, and of one factory: beside
/// and above the folder of its runs.
pub fn stop_files(dir: &Path) -> Vec<PathBuf> {
    // <home>/works/<key>/runs/<id>
    dir.ancestors().skip(2).take(2).map(|folder| folder.join("STOP")).collect()
}

fn stopped(dir: &Path) -> bool {
    stop_files(dir).iter().any(|file| file.exists())
}

/// Runs the worker of `dir` to its end; the exit code of the runner.
/// `contained`: what started this process ends it with itself.
pub fn run(dir: &Path, contained: bool) -> i32 {
    let Ok(dir) = std::path::absolute(dir) else { return 2 };
    let Ok(spec) = spawn::spec_of(&dir) else { return 2 };
    // First the room for the result: without it the run stays free, and the
    // Keeper gives the step to nobody until there is room.
    let Ok(room) = Room::take(&dir) else { return 3 };
    // The death of this process must end the worker. Not by a job when some
    // programs may live on: `tree.json` tells the next service what to end.
    if !cfg!(windows) || spec.never_stop.is_empty() {
        let _ = process::contain_descendants();
    }
    let mut tree = Tree::of_this_process();
    let pid = std::process::id();
    let Some(identity) = process::identity(pid) else { return 4 };
    match spawn::claim(&dir, &Claim { v: spawn::VERSION, void: false, pid, identity, contained, at_ms: super::now_ms() }) {
        Ok(true) => {}
        Ok(false) => return 0,
        Err(_) => return 3,
    }
    let output = Arc::new(Output::default());
    let (outcome, exit) = work(&dir, &spec, &mut tree, &output);
    room.fill(&dir, RunResult { v: spawn::VERSION, outcome, exit, at_ms: super::now_ms(), tail: output.tail() });
    0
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

/// The result as text that fits in the room: the tail gets shorter from its start.
fn fitted(mut result: RunResult) -> Vec<u8> {
    if let Outcome::Failed(why) | Outcome::Crashed(why) = &mut result.outcome {
        *why = why.chars().filter(|c| !c.is_control()).take(300).collect();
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
}

impl Tail {
    fn feed(&mut self, bytes: &[u8]) {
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
    OverTime,
    Lost(String),
}

/// Waits for `child`, with signs of life, until it ends, a stop file is
/// there, or `limit_ms` (0: none) is over. Sleep does not count.
fn wait(dir: &Path, child: &mut Child, limit_ms: u64, tree: &mut Tree, output: &Output) -> Ending {
    let mut active = Duration::ZERO;
    let mut last = Instant::now();
    let (mut look, mut grow) = (last, last);
    let mut beat: Option<Instant> = None;
    let mut helpers = Helpers::default();
    let mut known = Vec::new();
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
            if stopped(dir) {
                return Ending::Stopped;
            }
        }
        let due = beat.is_none_or(|beat| now.duration_since(beat) >= BEAT);
        if due || now >= grow {
            grow = now + TREE;
            let processes = tree.look();
            let at_ms = super::now_ms();
            // A new process is on the disk soon, so that a dead runner leaves nothing unknown.
            if (due || processes != known) && spawn::swap(&dir.join(spawn::TREE), &TreeFile { at_ms, processes: processes.clone() }).is_ok() {
                known = processes;
            }
            if due {
                beat = Some(now);
                let signs = Beat { bytes: output.bytes.load(SeqCst), cpu_ms: tree.cpu_ms(), helpers: helpers.cpu_ms(dir) };
                let _ = spawn::swap(&dir.join(spawn::BEAT), &BeatFile { at_ms, beat: signs });
            }
        }
        std::thread::sleep(POLL);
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

fn work(dir: &Path, spec: &RunSpec, tree: &mut Tree, output: &Arc<Output>) -> (Outcome, Option<i32>) {
    if stopped(dir) {
        return (Outcome::Stopped, None);
    }
    let secrets = match open_secrets(dir, spec) {
        Ok(secrets) => secrets,
        // The Keeper asks before the start; the store was locked since.
        Err(NoSecret::Locked(_)) => return (Outcome::Interrupted, None),
        Err(why) => return (Outcome::Failed(why.to_string()), None),
    };
    let (mut child, ended) = match agent(dir, spec, &secrets, output) {
        Ok(started) => started,
        Err(why) => return (Outcome::Failed(why), None),
    };
    tree.follow(&child);
    if let Some(proc) = Proc::now(child.id(), "") {
        let _ = spawn::swap(&dir.join(spawn::CHILD), &proc);
    }
    if spec.priority == Priority::Low {
        process::set_priority(child.id(), process::Class::Background);
    }
    let ending = wait(dir, &mut child, spec.limit_ms, tree, output);
    if !matches!(ending, Ending::Exit(_)) {
        let _ = child.kill();
    }
    tree.end(&spec.never_stop, &super::helpers::procs(dir), END);
    // One that lives on may keep the pipe open for ever.
    let _ = ended.recv_timeout(DRAIN);
    let _ = child.try_wait();
    match ending {
        Ending::Exit(status) => {
            let outcome = outcome(status);
            if outcome == Outcome::Good
                && let Some(check) = &spec.check
            {
                let flags = check_run(dir, spec, check, tree);
                let _ = spawn::swap(&dir.join(spawn::CHECK), &CheckFile { flags });
            }
            (outcome, status.code())
        }
        Ending::Stopped => (Outcome::Stopped, None),
        Ending::OverTime => (Outcome::OverTime, None),
        Ending::Lost(why) => (Outcome::Crashed(why), None),
    }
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
fn agent(dir: &Path, spec: &RunSpec, secrets: &[Secret], output: &Arc<Output>) -> Result<(Child, Receiver<()>), String> {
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
    let child = canvas_sys::spawn::spawn_tied(command).map_err(|e| failed(&spec.program, e))?;
    let log = canvas_sys::fs::create_private(&dir.join(spawn::LOG)).ok();
    let names: Vec<(String, String)> = secrets.iter().map(|secret| (secret.name.clone(), secret.value.clone())).collect();
    Ok((child, output.keep(reader, Redactor::new(&names), log)))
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

const NO_CHECK: &str = "the check did not run";

/// Runs the check program over a finished run: one flag on each line that it
/// prints. Its own failure is a flag too.
fn check_run(dir: &Path, spec: &RunSpec, check: &Program, tree: &mut Tree) -> Vec<String> {
    let started = || -> Result<(Child, Receiver<()>, Arc<Output>), String> {
        let (name, args) = check.program.split_first().ok_or("no program")?;
        let run = dir.to_string_lossy();
        let mut command = Command::new(program(name)?);
        command.args(args.iter().map(|arg| arg.replace("{run}", &run))).current_dir(dir).no_window().stdin(Stdio::null()).stderr(Stdio::null());
        environment(&mut command, spec);
        let (reader, writer) = io::pipe().map_err(|e| e.to_string())?;
        command.stdout(writer);
        command.die_with_parent();
        let child = canvas_sys::spawn::spawn_tied(command).map_err(|e| e.to_string())?;
        let output = Arc::new(Output::default());
        let ended = output.keep(reader, Redactor::default(), None);
        Ok((child, ended, output))
    };
    let Ok((mut child, ended, output)) = started() else { return vec![NO_CHECK.into()] };
    tree.follow(&child);
    let limit_ms = if check.limit_ms == 0 { 60_000 } else { check.limit_ms };
    let ending = wait(dir, &mut child, limit_ms, tree, &output);
    let _ = child.kill();
    tree.end(&spec.never_stop, &[], END);
    let _ = ended.recv_timeout(DRAIN);
    let _ = child.try_wait();
    match ending {
        Ending::Exit(status) if status.success() => output.tail().lines().map(|line| line.trim().to_owned()).collect(),
        _ => vec![NO_CHECK.into()],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::testing::Temp;

    fn result(tail: String) -> RunResult {
        RunResult { v: 1, outcome: Outcome::Crashed("x".repeat(5_000)), exit: Some(1), at_ms: 5, tail }
    }

    #[test]
    fn a_result_always_fits_in_its_room() {
        for tail in [String::new(), "a".repeat(20_000), "\"\\é→".repeat(5_000)] {
            let text = fitted(result(tail.clone()));
            assert!(text.len() <= ROOM, "{}", text.len());
            let back: RunResult = serde_json::from_slice(&text).unwrap();
            assert!(tail.ends_with(&back.tail) && (tail.is_empty() || back.tail.len() > 1_000), "{}", back.tail.len());
        }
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
    fn the_stop_files_are_of_the_home_and_of_the_factory() {
        let works = Path::new("home").join("works");
        let dir = works.join("paint-app-1").join("runs").join("r1");
        assert_eq!(stop_files(&dir), [works.join("paint-app-1").join("STOP"), works.join("STOP")]);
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
