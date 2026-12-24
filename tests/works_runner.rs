//! Real runners with real workers (`src/fake_worker.rs`) in temporary homes:
//! what starts, what survives, and what ends with a run.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use canvas_agents::works::secrets;
use canvas_agents::works::spawn::{self, Claim, RunSpec};
use canvas_model::works::keeper::budget::Fault;
use canvas_model::works::keeper::spec::Program;
use canvas_model::works::keeper::state::{Outcome, RunFact};
use canvas_sys::process;
use serde_json::{Value, json};

const EXE: &str = env!("CARGO_BIN_EXE_atelier");

/// A process that a test saw: ended at the test's end, and only it.
#[derive(Clone, Debug)]
struct Seen {
    pid: u32,
    identity: String,
}

impl Seen {
    fn runs(&self) -> bool {
        process::is(self.pid, &self.identity)
    }
}

struct Sandbox {
    root: PathBuf,
    runs: PathBuf,
    claude: PathBuf,
    daemon: PathBuf,
    seen: std::cell::RefCell<Vec<Seen>>,
}

impl Sandbox {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("cc-works-run-{}", uuid::Uuid::new_v4()));
        let (bin, runs) = (root.join("bin"), root.join("home").join("works").join("paint-app-1").join("runs"));
        for dir in [&bin, &runs, &root.join("work")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let copy = |name: &str| {
            let path = bin.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
            if std::fs::hard_link(EXE, &path).is_err() {
                std::fs::copy(EXE, &path).unwrap();
            }
            path
        };
        Sandbox { claude: copy("claude"), daemon: copy("paintd"), root, runs, seen: Default::default() }
    }

    fn spec(&self, dir: &Path, worker: Value) -> RunSpec {
        RunSpec {
            id: dir.file_name().unwrap().to_string_lossy().into_owned(),
            program: self.claude.display().to_string(),
            args: ["-p", "Read prompt.md in the run folder."].map(str::to_owned).to_vec(),
            cwd: self.root.join("work").display().to_string(),
            env: vec![("ATELIER_FAKE_COPILOT".into(), "1".into()), ("ATELIER_FAKE_WORKER".into(), worker.to_string()), ("ATELIER_RUN_DIR".into(), dir.display().to_string())],
            limit_ms: 60_000,
            ..RunSpec::default()
        }
    }

    fn prepare_with(&self, worker: Value, change: impl FnOnce(&mut RunSpec)) -> PathBuf {
        let dir = self.runs.join(format!("r{}", std::fs::read_dir(&self.runs).unwrap().count() + 1));
        let mut spec = self.spec(&dir, worker);
        change(&mut spec);
        spawn::prepare(&dir, &spec, "Paint the fence blue.").unwrap();
        dir
    }

    fn prepare(&self, worker: Value) -> PathBuf {
        self.prepare_with(worker, |_| {})
    }

    fn start(&self, dir: &Path) {
        spawn::start(Path::new(EXE), dir).unwrap();
    }

    fn run(&self, worker: Value, change: impl FnOnce(&mut RunSpec)) -> (PathBuf, RunFact) {
        let dir = self.prepare_with(worker, change);
        self.start(&dir);
        let end = self.wait(&dir);
        (dir, end)
    }

    fn until<T>(&self, what: &str, mut found: impl FnMut() -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some(found) = found() {
                return found;
            }
            assert!(Instant::now() < end, "timed out: {what}");
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    /// The end of a run.
    fn wait(&self, dir: &Path) -> RunFact {
        self.until("the end of the run", || Some(spawn::look(dir)).filter(|fact| !matches!(fact, RunFact::Live(_) | RunFact::Unclaimed)))
    }

    fn claim(&self, dir: &Path) -> Claim {
        self.until("the claim", || serde_json::from_slice(&std::fs::read(dir.join("claim")).ok()?).ok())
    }

    fn file(&self, name: &str) -> String {
        self.root.join(name).display().to_string()
    }

    fn lines(&self, name: &str) -> Vec<String> {
        std::fs::read_to_string(self.root.join(name)).unwrap_or_default().lines().map(str::to_owned).collect()
    }

    /// The process that wrote its pid as the first line of `name`.
    fn process(&self, name: &str) -> Seen {
        let seen = self.until(name, || {
            let text = std::fs::read_to_string(self.root.join(name)).ok()?;
            let pid = text.split_once('\n')?.0.parse().ok()?;
            Some(Seen { pid, identity: process::identity(pid).unwrap_or_default() })
        });
        self.seen.borrow_mut().push(seen.clone());
        seen
    }

    fn gone(&self, process: &Seen) {
        self.until("the end of a process", || (!process.runs()).then_some(()));
    }

    fn log(&self, dir: &Path) -> String {
        std::fs::read_to_string(dir.join("out.log")).unwrap_or_default().replace('\r', "")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        for run in std::fs::read_dir(&self.runs).into_iter().flatten().flatten() {
            // A runner that is still on its way gets nothing more to do.
            spawn::void(&run.path());
            let _ = spawn::kill(&run.path());
        }
        for seen in self.seen.borrow().iter() {
            process::kill_if(seen.pid, &seen.identity);
        }
        for _ in 0..50 {
            if std::fs::remove_dir_all(&self.root).is_ok() || !self.root.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn good() -> impl Fn(&RunFact) -> bool {
    |fact| matches!(fact, RunFact::Result(Outcome::Good, ..))
}

#[test]
fn a_worker_runs_to_its_result() {
    let t = Sandbox::new();
    let (dir, end) = t.run(json!({"print": "Blue it is.", "report": {"result": "done", "line": "The fence is blue."}}), |_| {});
    let RunFact::Result(Outcome::Good, Some(report), flags) = end else { panic!("{end:?}") };
    assert_eq!((report.line.as_str(), flags.len()), ("The fence is blue.", 0));
    assert_eq!(t.log(&dir), "Blue it is.\n");
    let result = spawn::result_of(&dir).unwrap();
    assert_eq!((result.exit, result.tail.as_str()), (Some(0), "Blue it is."));
    assert_eq!(std::fs::read_to_string(dir.join("prompt.md")).unwrap(), "Paint the fence blue.");
    t.until("the end of the runner", || (!process::is(t.claim(&dir).pid, &t.claim(&dir).identity)).then_some(()));
    assert!(std::fs::read_dir(&dir).unwrap().flatten().all(|f| !f.file_name().to_string_lossy().ends_with(".tmp")));
}

#[test]
fn a_worker_survives_its_starter() {
    let t = Sandbox::new();
    let dir = t.prepare(json!({"append": t.file("starts.txt"), "sleep_ms": 1_500}));
    let status = std::process::Command::new(&t.claude).env("ATELIER_FAKE_COPILOT", "1").args(["works-start", EXE]).arg(&dir).status().unwrap();
    assert!(status.success());
    // The starter's job may take the runner with it before the claim. On a busy
    // machine a runner that lives can be late with it: no claim says nothing yet.
    let claimed = || std::fs::read(dir.join("claim")).ok().and_then(|c| serde_json::from_slice::<Claim>(&c).ok());
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while cfg!(windows) && claimed().is_none() && std::time::Instant::now() < until {
        std::thread::sleep(Duration::from_millis(50));
    }
    if cfg!(windows) && claimed().is_none_or(|c| c.contained) {
        // Its job had a second to end it.
        std::thread::sleep(Duration::from_millis(1_000));
        let (claim, fact) = (claimed(), spawn::void(&dir));
        eprintln!("this machine's outer job refuses breakaway");
        assert!(matches!(fact, RunFact::Dead | RunFact::Void), "{fact:?}, {claim:?}");
        return;
    }
    assert!(good()(&t.wait(&dir)));
    assert_eq!(t.lines("starts.txt").len(), 1);
}

/// As in the installed service: cargo's own job, which lets nothing go, is not
/// around the starter here, because the system's WMI service starts it.
#[cfg(windows)]
#[test]
fn a_worker_leaves_the_job_of_its_starter() {
    let t = Sandbox::new();
    let dir = t.prepare(json!({"append": t.file("starts.txt"), "sleep_ms": 1_500}));
    let line = format!("cmd.exe /d /s /c \"set ATELIER_FAKE_COPILOT=1&& \"{}\" works-start \"{EXE}\" \"{}\"\"", t.claude.display(), dir.display());
    let script = "$show = New-CimInstance -ClassName Win32_ProcessStartup -ClientOnly -Property @{ShowWindow = [uint16]0}; exit (Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{CommandLine = $env:STARTER_LINE; ProcessStartupInformation = $show}).ReturnValue";
    let status = std::process::Command::new("powershell").args(["-NoProfile", "-NonInteractive", "-Command", script]).env("STARTER_LINE", line).status().unwrap();
    assert!(status.success(), "{status}");
    assert!(!t.claim(&dir).contained, "the runner left the starter's job");
    assert!(good()(&t.wait(&dir)));
    assert_eq!(t.lines("starts.txt").len(), 1);
}

#[test]
fn a_crash_at_each_runner_write_leaves_at_most_one_claimant() {
    let t = Sandbox::new();
    for point in ["room-saved", "claim-saved", "record-saved"] {
        let dir = t.prepare(json!({"append": t.file(point)}));
        let run = || {
            let mut command = std::process::Command::new(EXE);
            command.arg("works-run").arg(&dir).env("ATELIER_FAKE_COPILOT", "1");
            command
        };
        assert!(!run().env(canvas_agents::works::fault::ENV, point).status().unwrap().success(), "{point}");
        assert!(t.lines(point).is_empty(), "{point}");
        assert_eq!(dir.join(spawn::CLAIM).exists(), point != "room-saved");
        assert_eq!(dir.ancestors().nth(2).unwrap().join("live").join(dir.file_name().unwrap()).with_extension("json").exists(), point == "record-saved");
        for _ in 0..2 { assert!(run().status().unwrap().success()); }
        assert_eq!(t.lines(point).len(), usize::from(point == "room-saved"), "{point}");
    }
}

#[test]
fn two_runners_for_one_folder_start_one_agent() {
    let t = Sandbox::new();
    let dir = t.prepare(json!({"append": t.file("starts.txt"), "sleep_ms": 200}));
    for _ in 0..4 {
        t.start(&dir);
    }
    assert!(good()(&t.wait(&dir)));
    // The runners that lost have ended without a start.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(t.lines("starts.txt").len(), 1);
}

#[test]
fn a_void_run_never_starts() {
    let t = Sandbox::new();
    let dir = t.prepare(json!({"append": t.file("starts.txt")}));
    assert_eq!(spawn::void(&dir), RunFact::Void);
    let status = std::process::Command::new(EXE).arg("works-run").arg(&dir).status().unwrap();
    assert!(status.success());
    assert_eq!((spawn::look(&dir), t.lines("starts.txt").len()), (RunFact::Void, 0));
}

#[test]
fn the_result_of_a_program_loop_says_so_and_a_command_that_makes_something_leaves_its_mark() {
    let t = Sandbox::new();
    let dir = t.prepare(json!({}));
    let mut spec: Value = serde_json::from_slice(&std::fs::read(dir.join("run.json")).unwrap()).unwrap();
    spec["plain_loop"] = true.into();
    std::fs::write(dir.join("run.json"), spec.to_string()).unwrap();
    assert!(std::process::Command::new(EXE).arg("works-run").arg(&dir).status().unwrap().success());
    assert!(spawn::result_of(&dir).unwrap().plain_loop);
    let home = t.file("home");
    let made = |words: &[&str]| {
        // Whether it can do it here does not matter: it could have.
        let _ = std::process::Command::new(EXE).args(words).args(["--home", &home]).env("ATELIER_RUN_DIR", &dir).output().unwrap();
        dir.join("made").is_file()
    };
    assert!(!made(&["todo", "list"]));
    assert!(made(&["ask", "Which blue?"]));
}

fn family(t: &Sandbox) -> Value {
    json!({"append": t.file("agent.txt"), "child": {"append": t.file("child.txt"), "sleep_ms": 40_000}, "sleep_ms": 40_000})
}

#[test]
#[cfg(windows)]
fn a_worker_exiting_with_the_windows_still_active_code_finishes_cleanup() {
    // The runner holds the child handle through cleanup. The exit code alone
    // cannot tell a finished process from a running one while that handle lives.
    let t = Sandbox::new();
    let (_, end) = t.run(json!({"sleep_ms": 500, "exit": 259}), |_| {});
    assert!(matches!(end, RunFact::Result(Outcome::Crashed(ref why), ..) if why.contains("259")), "{end:?}");
}

#[test]
fn a_kill_ends_the_whole_run_and_nothing_else() {
    let t = Sandbox::new();
    let (one, other) = (t.prepare(family(&t)), t.prepare(json!({"append": t.file("other.txt"), "sleep_ms": 40_000})));
    t.start(&one);
    t.start(&other);
    let (agent, child, neighbour) = (t.process("agent.txt"), t.process("child.txt"), t.process("other.txt"));
    let claim = t.claim(&one);
    assert!(matches!(spawn::look(&one), RunFact::Live(_)));
    spawn::kill(&one).unwrap();
    assert!(!agent.runs() && !child.runs() && !process::is(claim.pid, &claim.identity));
    // Its starter, this process, lives: no zombie counts as a live runner.
    assert_eq!(spawn::look(&one), RunFact::Dead);
    assert!(neighbour.runs() && matches!(spawn::look(&other), RunFact::Live(_)));
}

#[test]
fn a_killed_runner_takes_its_agent_and_grandchild_with_it() {
    let t = Sandbox::new();
    let dir = t.prepare(family(&t));
    t.start(&dir);
    let (agent, child) = (t.process("agent.txt"), t.process("child.txt"));
    let claim = t.claim(&dir);
    t.until("the tree on the disk", || std::fs::read_to_string(dir.join("child.json")).ok());
    assert!(process::kill_if(claim.pid, &claim.identity));
    // The system does it on Windows; elsewhere the next look at the run does.
    if !cfg!(windows) {
        t.until("the end of the runner", || (!process::is(claim.pid, &claim.identity)).then_some(()));
        assert_eq!(spawn::look(&dir), RunFact::Dead);
        assert!(!agent.runs() && !child.runs(), "a run is dead only when nothing of it runs");
    }
    t.gone(&agent);
    t.gone(&child);
    assert_eq!(t.wait(&dir), RunFact::Dead);
}

#[test]
fn a_grandchild_that_keeps_the_pipe_open_does_not_block_the_result() {
    let t = Sandbox::new();
    let dir = t.prepare(json!({"child": {"append": t.file("child.txt"), "sleep_ms": 40_000}, "sleep_ms": 1_000, "append": t.file("agent.txt")}));
    t.start(&dir);
    let (agent, child) = (t.process("agent.txt"), t.process("child.txt"));
    t.gone(&agent);
    let ended = Instant::now();
    assert!(good()(&t.wait(&dir)));
    assert!(ended.elapsed() < Duration::from_secs(2), "{:?}", ended.elapsed());
    assert!(!child.runs());
}

#[test]
fn more_output_than_the_limit_does_not_block() {
    let t = Sandbox::new();
    let (dir, end) = t.run(json!({"print_bytes": 9_000_000}), |_| {});
    assert!(good()(&end));
    assert_eq!(std::fs::metadata(dir.join("out.log")).unwrap().len(), 8 << 20);
}

#[test]
fn the_time_limit_ends_the_tree() {
    let t = Sandbox::new();
    let dir = t.prepare_with(family(&t), |spec| spec.limit_ms = 1_500);
    t.start(&dir);
    let child = t.process("child.txt");
    assert!(matches!(t.wait(&dir), RunFact::Result(Outcome::OverTime, None, _)));
    assert!(!child.runs());
}

#[test]
fn a_stop_file_ends_the_run_with_stopped() {
    let t = Sandbox::new();
    let dir = t.prepare(family(&t));
    t.start(&dir);
    let child = t.process("child.txt");
    std::fs::write(t.runs.parent().unwrap().join("STOP"), "").unwrap();
    assert!(matches!(t.wait(&dir), RunFact::Result(Outcome::Stopped, None, _)));
    assert!(!child.runs());
    // And a runner that comes after the stop starts nothing.
    let (_, end) = t.run(json!({"append": t.file("late.txt")}), |_| {});
    assert!(matches!(end, RunFact::Result(Outcome::Stopped, ..)));
    assert_eq!(t.lines("late.txt").len(), 0);
}

#[test]
fn programs_that_cannot_start_are_failed_with_their_name() {
    let t = Sandbox::new();
    for (program, word) in [(t.file("no-such-program"), "no-such-program"), (t.file("agent.cmd"), "batch"), ("claude".to_owned(), "full path")] {
        let (_, end) = t.run(json!({}), |spec| spec.program = program);
        assert!(matches!(&end, RunFact::Result(Outcome::Failed(why), ..) if why.contains(word)), "{end:?}");
    }
    let (_, end) = t.run(json!({"exit": 3}), |_| {});
    assert!(matches!(&end, RunFact::Result(Outcome::Crashed(why), ..) if why.contains('3')), "{end:?}");
}

#[test]
fn the_prompt_is_a_file_and_not_on_the_command_line() {
    let t = Sandbox::new();
    let (dir, _) = t.run(json!({"print_args": true}), |_| {});
    assert_eq!(t.log(&dir), "-p\nRead prompt.md in the run folder.\n");
    let (dir, _) = t.run(json!({"print_stdin": true}), |spec| spec.stdin = Some("prompt.md".into()));
    assert_eq!(t.log(&dir), "Paint the fence blue.");
    let (_, end) = t.run(json!({}), |spec| spec.stdin = Some("../r1/prompt.md".into()));
    assert!(matches!(end, RunFact::Result(Outcome::Failed(_), ..)));
}

#[test]
fn a_stop_at_the_end_of_the_worker_prevents_the_check_from_starting() {
    let t = Sandbox::new();
    // The worker itself leaves STOP as its last action, before a successful exit.
    let worker = json!({"append": t.runs.parent().unwrap().join("STOP"), "of": {"check-marker": {"append": t.file("check.txt")}}});
    let (_, end) = t.run(worker, |spec| {
        spec.check = Some(Program { program: [t.claude.to_str().unwrap(), "-p", "check-marker"].map(str::to_owned).to_vec(), limit_ms: 20_000 });
    });
    assert!(t.runs.parent().unwrap().join("STOP").is_file());
    assert!(matches!(end, RunFact::Result(Outcome::Good, _, ref flags) if flags == &["the check did not run"]) || matches!(end, RunFact::Result(Outcome::Stopped, ..)), "{end:?}");
    assert!(t.lines("check.txt").is_empty());
}

#[cfg(target_os = "linux")]
#[test]
fn a_worker_name_cut_inside_a_character_keeps_its_identity_and_process_row() {
    let t = Sandbox::new();
    // Linux keeps 15 bytes: 14 ASCII bytes and only the first byte of é.
    let name = "paint-helper-1é";
    let path = t.root.join(name);
    std::os::unix::fs::symlink("/bin/sleep", &path).unwrap();
    let mut child = std::process::Command::new(path).arg("40").spawn().unwrap();
    let identity = process::identity(child.id());
    let row = process::process_entries().into_iter().find(|(pid, _, _)| *pid == child.id());
    let _ = child.kill();
    child.wait().unwrap();
    assert!(identity.is_some());
    assert_eq!(row.unwrap().1, std::process::id());
}

#[test]
fn a_stop_kept_while_the_worker_finishes_prevents_the_check_program() {
    let t = Sandbox::new();
    // Both programs inherit the worker settings; only the check has this argument.
    let worker = json!({"append": t.file("worker"), "sleep_ms": 1500, "of": {"check": {"append": t.file("check")}}});
    let dir = t.prepare_with(worker, |spec| {
        spec.check = Some(Program { program: vec![t.claude.display().to_string(), "-p".into(), "check".into()], limit_ms: 20_000 });
    });
    t.start(&dir);
    t.process("worker");
    std::fs::write(t.runs.parent().unwrap().join("stopped-now"), "stop").unwrap();
    let end = t.wait(&dir);
    assert!(t.lines("check").is_empty(), "check started after the saved stop: {end:?}");
}

#[test]
fn the_check_program_reads_the_run_and_can_flag_it() {
    let t = Sandbox::new();
    let check = |words: &[&str]| Some(Program { program: [t.claude.to_str().unwrap(), "works-check", "{run}"].iter().chain(words).map(|w| (*w).to_owned()).collect(), limit_ms: 20_000 });
    for (words, flags) in [(&["No picture", "Too short"][..], vec!["No picture", "Too short"]), (&[], vec![]), (&["fail"], vec!["the check did not run"])] {
        let (_, end) = t.run(json!({}), |spec| spec.check = check(words));
        assert!(matches!(&end, RunFact::Result(Outcome::Good, _, found) if *found == flags), "{end:?}");
    }
}

#[test]
fn a_program_of_never_stop_lives_on() {
    let t = Sandbox::new();
    for (n, how) in ["good", "limit", "kill"].into_iter().enumerate() {
        let (daemon, plain, served) = (format!("daemon{n}.txt"), format!("plain{n}.txt"), format!("served{n}.txt"));
        let sleep = if how == "good" { 6_000 } else { 40_000 };
        // The worker starts a second one, that one starts the daemon, and the daemon has a child.
        let below = json!({"append": t.file(&plain), "sleep_ms": 40_000, "child_program": t.daemon, "child": {"append": t.file(&daemon), "sleep_ms": 40_000, "child_program": t.claude, "child": {"append": t.file(&served), "sleep_ms": 40_000}}});
        let dir = t.prepare_with(json!({"sleep_ms": sleep, "child": below}), |spec| {
            spec.never_stop = vec!["paintd".into()];
            if how == "limit" {
                spec.limit_ms = 6_000;
            }
        });
        t.start(&dir);
        let (daemon, plain, served) = (t.process(&daemon), t.process(&plain), t.process(&served));
        // The runner has seen all of them.
        std::thread::sleep(Duration::from_millis(2_300));
        if how == "kill" {
            spawn::kill(&dir).unwrap();
        }
        t.wait(&dir);
        t.gone(&plain);
        assert!(daemon.runs() && served.runs(), "{how}: with all that it started");
    }
}

#[test]
fn helpers_end_with_the_run() {
    let t = Sandbox::new();
    let dir = t.prepare(json!({"helper": {"append": t.file("helper.txt"), "sleep_ms": 40_000}, "sleep_ms": 1_500}));
    // Lines for this test itself, with a wrong identity and with the right one: it is older than the run.
    let me = std::process::id();
    let lines = [json!({"pid": me, "identity": "1"}), json!({"pid": me, "identity": process::identity(me)})].map(|l| format!("{l}\n")).concat();
    std::thread::sleep(Duration::from_millis(2_500));
    std::fs::write(dir.join("helpers.json"), lines + "{\"pid\":").unwrap();
    std::fs::File::options().append(true).open(dir.join("helpers.json")).and_then(|mut f| std::io::Write::write_all(&mut f, b"\n")).unwrap();
    t.start(&dir);
    let helper = t.process("helper.txt");
    assert!(good()(&t.wait(&dir)));
    assert!(!helper.runs());
}

#[test]
fn a_worker_that_computes_shows_it() {
    let t = Sandbox::new();
    let dir = t.prepare(json!({"spin_ms": 13_000}));
    t.start(&dir);
    // The first beat comes at the start, and has only the start of the program.
    t.until("processor time in the beat", || match spawn::look(&dir) {
        RunFact::Live(beat) if beat.cpu_ms > 100 => Some(()),
        RunFact::Live(_) | RunFact::Unclaimed => None,
        other => panic!("{other:?}"),
    });
}

#[test]
fn a_secret_is_never_written() {
    let t = Sandbox::new();
    let home = t.root.join("home");
    secrets::set(&home, "tracker", "s3cret-value").unwrap();
    let (dir, end) = t.run(json!({"print_env": ["TRACKER_KEY"], "exit": 3}), |spec| spec.secrets = vec![("TRACKER_KEY".into(), "tracker".into())]);
    assert!(matches!(end, RunFact::Result(Outcome::Crashed(_), ..)), "{end:?}");
    assert_eq!(t.log(&dir).trim(), "TRACKER_KEY=[secret tracker]");
    assert_eq!(spawn::result_of(&dir).unwrap().tail, "TRACKER_KEY=[secret tracker]");
    for file in std::fs::read_dir(&dir).unwrap().flatten().map(|file| file.path()).chain([home.join("works").join("secrets.json")]) {
        assert!(!String::from_utf8_lossy(&std::fs::read(&file).unwrap()).contains("s3cret-value"), "{}", file.display());
    }
}

#[test]
fn a_missing_secret_is_a_failure_with_its_name() {
    let t = Sandbox::new();
    let (_, end) = t.run(json!({"append": t.file("starts.txt")}), |spec| spec.secrets = vec![("TRACKER_KEY".into(), "tracker".into())]);
    assert!(matches!(&end, RunFact::Result(Outcome::Failed(why), ..) if why.contains("tracker")), "{end:?}");
    assert_eq!(t.lines("starts.txt").len(), 0);
}

#[test]
fn a_program_at_its_limit_is_a_fault_and_no_crash() {
    let t = Sandbox::new();
    let (_, end) = t.run(json!({"print": "You've hit your usage limit", "exit": 1}), |_| {});
    assert_eq!(end, RunFact::Result(Outcome::Fault(Fault::Limit { resets_ms: None }), None, vec![]));
}

/// Puts a folder in the place of a file: every read of it fails, and not
/// because nothing is there. Gives the old text for [`readable`].
fn unreadable(path: &Path) -> Vec<u8> {
    let text = std::fs::read(path).unwrap();
    std::fs::remove_file(path).unwrap();
    std::fs::create_dir(path).unwrap();
    text
}

fn readable(path: &Path, text: &[u8]) {
    std::fs::remove_dir(path).unwrap();
    std::fs::write(path, text).unwrap();
}

fn unknown(fact: &RunFact) -> bool {
    matches!(fact, RunFact::Unknown(why) if !why.is_empty())
}

#[test]
fn a_claim_that_cannot_be_read_is_a_live_run() {
    let t = Sandbox::new();
    let dir = t.prepare(family(&t));
    t.start(&dir);
    let agent = t.process("agent.txt");
    let text = unreadable(&dir.join("claim"));
    let (fact, kill) = (spawn::look(&dir), spawn::kill(&dir));
    assert!(unknown(&fact), "{fact:?}");
    assert!(kill.is_err(), "never Ok without a kill");
    std::thread::sleep(Duration::from_millis(5_500));
    assert!(agent.runs(), "the runner does not stop because of a bad read");
    readable(&dir.join("claim"), &text);
    // Damaged in one step: at no moment the claim is not there.
    let damaged = dir.join("damaged");
    std::fs::write(&damaged, "{").unwrap();
    std::fs::rename(&damaged, dir.join("claim")).unwrap();
    assert!(unknown(&spawn::look(&dir)));
    std::thread::sleep(Duration::from_millis(5_500));
    assert!(agent.runs(), "nor because of a damaged claim");
    // Away for a moment, as when a program restores the files.
    std::fs::remove_file(dir.join("claim")).unwrap();
    std::thread::sleep(Duration::from_millis(1_200));
    std::fs::write(dir.join("claim"), &text).unwrap();
    std::thread::sleep(Duration::from_millis(5_500));
    assert!(agent.runs(), "nor because the claim was away for a moment");
    assert!(matches!(spawn::look(&dir), RunFact::Live(_)));
    spawn::kill(&dir).unwrap();
    assert!(!agent.runs());
}

#[cfg(windows)]
#[test]
fn a_file_that_another_program_locks_is_a_live_run() {
    use std::os::windows::fs::OpenOptionsExt;
    let t = Sandbox::new();
    let dir = t.prepare(family(&t));
    t.start(&dir);
    let agent = t.process("agent.txt");
    for file in ["claim", "run.json"] {
        let lock = std::fs::File::options().read(true).share_mode(0).open(dir.join(file)).unwrap();
        let (fact, kill) = (spawn::look(&dir), spawn::kill(&dir));
        assert!(kill.is_err() && agent.runs(), "{file}");
        assert!(unknown(&fact) || file == "run.json" && matches!(fact, RunFact::Live(_)), "{file}: {fact:?}");
        drop(lock);
    }
    spawn::kill(&dir).unwrap();
    assert!(!agent.runs());
}

#[test]
fn a_result_that_cannot_be_read_is_no_dead_run() {
    let t = Sandbox::new();
    let (dir, end) = t.run(json!({}), |_| {});
    assert!(good()(&end));
    let text = unreadable(&dir.join("result.json"));
    assert!(unknown(&spawn::look(&dir)), "{:?}", spawn::look(&dir));
    readable(&dir.join("result.json"), &text);
    assert!(good()(&spawn::look(&dir)));
}

#[test]
fn a_claim_that_is_deleted_ends_its_worker_and_lets_no_second_one_start() {
    let t = Sandbox::new();
    let dir = t.prepare(family(&t));
    t.start(&dir);
    let (agent, child) = (t.process("agent.txt"), t.process("child.txt"));
    std::fs::remove_file(dir.join("claim")).unwrap();
    assert!(!matches!(spawn::look(&dir), RunFact::Unclaimed | RunFact::Void | RunFact::Dead), "it still works");
    t.start(&dir);
    t.gone(&agent);
    t.gone(&child);
    assert!(matches!(t.wait(&dir), RunFact::Result(Outcome::Interrupted, ..) | RunFact::Dead));
    // A runner that comes only now does not start it again either.
    let status = std::process::Command::new(EXE).arg("works-run").arg(&dir).status().unwrap();
    assert!(status.success());
    std::thread::sleep(Duration::from_millis(1_000));
    assert_eq!(t.lines("agent.txt").len(), 1);
}

#[test]
fn an_emptied_folder_ends_its_worker() {
    let t = Sandbox::new();
    let dir = t.prepare(family(&t));
    t.start(&dir);
    let agent = t.process("agent.txt");
    t.until("the files to go", || {
        std::fs::read_dir(&dir).unwrap().flatten().for_each(|file| drop(std::fs::remove_file(file.path())));
        (!dir.join("claim").exists()).then_some(())
    });
    t.gone(&agent);
    assert!(matches!(t.wait(&dir), RunFact::Result(Outcome::Interrupted, ..) | RunFact::Dead));
}

#[test]
fn a_live_runner_can_stop_its_family_with_a_broken_child_record() {
    stop_with_broken_record("child.json");
}

#[test]
fn a_live_runner_can_stop_its_family_with_a_broken_tree() {
    stop_with_broken_record("tree.json");
}

#[test]
fn a_live_runner_can_stop_its_family_with_a_broken_beat() {
    stop_with_broken_record("beat.json");
}

fn stop_with_broken_record(name: &str) {
    let t = Sandbox::new();
    let dir = t.prepare(family(&t));
    t.start(&dir);
    let (agent, child) = (t.process("agent.txt"), t.process("child.txt"));
    let record = dir.join(name);
    t.until(name, || record.is_file().then_some(()));
    std::fs::write(record, "{").unwrap();
    spawn::kill(&dir).unwrap();
    assert!(!agent.runs() && !child.runs());
}

/// Only the runner still knows what must live on, so it ends the run itself.
#[test]
fn a_run_with_a_damaged_order_is_ended_by_its_runner() {
    let t = Sandbox::new();
    let worker = json!({"append": t.file("agent.txt"), "sleep_ms": 40_000, "child_program": t.daemon, "child": {"append": t.file("daemon.txt"), "sleep_ms": 40_000}});
    let dir = t.prepare_with(worker, |spec| spec.never_stop = vec!["paintd".into()]);
    t.start(&dir);
    let (agent, daemon) = (t.process("agent.txt"), t.process("daemon.txt"));
    std::thread::sleep(Duration::from_millis(2_300));
    std::fs::write(dir.join("run.json"), "{\"program\":").unwrap();
    assert!(matches!(spawn::look(&dir), RunFact::Live(_)));
    spawn::kill(&dir).unwrap();
    assert!(!agent.runs() && daemon.runs());
}

/// Nobody is left who knows it: a person gets the numbers, and the run ends
/// when they are gone.
#[test]
fn a_dead_run_with_a_damaged_order_names_what_is_left() {
    let t = Sandbox::new();
    // A list of programs that live on: then no job ends the rest on Windows.
    let dir = t.prepare_with(family(&t), |spec| spec.never_stop = vec!["nothing".into()]);
    t.start(&dir);
    let family = [t.process("agent.txt"), t.process("child.txt")];
    // The runner writes down whom it saw; a slow computer needs longer for that.
    let seen = || std::fs::read(dir.join("tree.json")).ok().and_then(|text| serde_json::from_slice::<Value>(&text).ok());
    t.until("the family in the list", || seen().filter(|tree| family.iter().all(|one| tree["processes"].as_array().is_some_and(|all| all.iter().any(|p| p["pid"] == one.pid)))));
    let claim = t.claim(&dir);
    std::fs::write(dir.join("run.json"), "").unwrap();
    assert!(process::kill_if(claim.pid, &claim.identity));
    t.until("the end of the runner", || (!process::is(claim.pid, &claim.identity)).then_some(()));
    std::thread::sleep(Duration::from_millis(300));
    for one in family.iter().filter(|one| one.runs()) {
        assert!(matches!(spawn::look(&dir), RunFact::Unknown(why) if why.contains(&one.pid.to_string()) && why.contains("End these yourself")), "{:?}", spawn::look(&dir));
        assert!(one.runs(), "nothing was ended");
        process::kill_if(one.pid, &one.identity);
        t.gone(one);
    }
    t.until("the end of the run", || (spawn::look(&dir) == RunFact::Dead).then_some(()));
}

#[test]
fn an_emergency_stop_works_with_no_service() {
    let t = Sandbox::new();
    let home = t.root.join("home");
    let (one, two, dead, foreign, waits) = (t.prepare(json!({"append": t.file("one.txt"), "sleep_ms": 40_000})), t.prepare(json!({"append": t.file("two.txt"), "sleep_ms": 40_000})), t.prepare(json!({})), t.prepare(json!({})), t.prepare(json!({"append": t.file("late.txt")})));
    t.start(&one);
    t.start(&two);
    let agents = [t.process("one.txt"), t.process("two.txt")];
    let me = std::process::id();
    for dir in [&dead, &foreign] {
        // The number of this test, which is another process.
        std::fs::write(dir.join("claim"), json!({"v": 1, "pid": me, "identity": "1", "at_ms": 1}).to_string()).unwrap();
    }
    // As a person runs it, with a data home that has nothing else.
    let out = std::process::Command::new(EXE).args(["--home", home.to_str().unwrap(), "factory", "stop", "--emergency"]).env("ATELIER_SESSION", "s1").output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success() && said.starts_with("All runs are stopped"), "{said}{}", String::from_utf8_lossy(&out.stderr));
    assert!(said.contains("Stopped: 2. Had ended before: 2. Will not start: 1."), "{said}");
    assert!(agents.iter().all(|agent| !agent.runs()));
    // The stop holds: a run that is prepared later does not start its agent.
    t.start(&waits);
    let later = t.prepare(json!({"append": t.file("late.txt")}));
    t.start(&later);
    assert_eq!(t.wait(&later), RunFact::Result(Outcome::Stopped, None, vec![]));
    assert!(t.lines("late.txt").is_empty());
}

/// `count` finished runs, 30 older ones that work, and one that cannot be read.
fn stop_among(count: u64) {
    let t = Sandbox::new();
    let home = t.root.join("home");
    let works: Vec<PathBuf> = (0..30).map(|n| t.prepare(json!({"append": t.file(&format!("agent{n}.txt")), "sleep_ms": 120_000}))).collect();
    for n in 100..100 + count {
        let dir = t.runs.join(format!("r{n}"));
        spawn::prepare(&dir, &t.spec(&dir, json!({})), "").unwrap();
        std::fs::write(dir.join("claim"), json!({"v": 1, "pid": 4_000_000, "identity": "gone", "at_ms": 1}).to_string()).unwrap();
        std::fs::write(dir.join("result.json"), json!({"v": 1, "outcome": "good", "exit": 0}).to_string()).unwrap();
    }
    let broken = t.runs.join("r100").join("claim");
    unreadable(&broken);
    works.iter().for_each(|dir| t.start(dir));
    let agents: Vec<Seen> = (0..30).map(|n| t.process(&format!("agent{n}.txt"))).collect();
    let begin = Instant::now();
    let stop = std::thread::spawn(move || (canvas_agents::works::stop::emergency(&home, None), begin.elapsed()));
    let last = t.until("the end of all 30", || agents.iter().all(|agent| !agent.runs()).then(|| begin.elapsed()));
    let (report, all) = stop.join().unwrap();
    println!("30 runs that work are stopped after {} ms among {count} others; the report came after {} ms", last.as_millis(), all.as_millis());
    // The end of the test looks at each folder that is left.
    for n in 100..100 + count {
        let _ = std::fs::remove_dir_all(t.runs.join(format!("r{n}")));
    }
    assert_eq!(report.stopped, 30, "{report}");
    assert!(report.failed.len() == 1 && report.failed[0].contains("Run r100 of paint-app-1"), "{report}");
}

#[test]
fn an_emergency_stop_ends_what_works_beside_a_folder_that_cannot_be_read() {
    stop_among(100);
}

/// `cargo test --release --test works_runner -- --ignored --nocapture ten_thousand`
#[test]
#[ignore = "measures the time, and makes 40,000 files"]
fn an_emergency_stop_among_ten_thousand_finished_runs() {
    stop_among(10_000);
}

/// Only where this user can start a process that it cannot end (`sudo`
/// without a password, as on GitHub).
#[cfg(target_os = "linux")]
#[test]
fn a_run_with_a_process_that_does_not_end_is_not_dead() {
    let t = Sandbox::new();
    let sudo = |args: &[&str]| std::process::Command::new("sudo").arg("-n").args(args).stdin(std::process::Stdio::null()).spawn();
    if !sudo(&["true"]).and_then(|mut child| child.wait()).is_ok_and(|status| status.success()) {
        eprintln!("no sudo without a password here");
        return;
    }
    let dir = t.prepare(family(&t));
    t.start(&dir);
    let _agent = t.process("agent.txt");
    let claim = t.claim(&dir);
    t.until("the tree on the disk", || std::fs::read_to_string(dir.join("child.json")).ok());
    assert!(process::kill_if(claim.pid, &claim.identity));
    t.until("the end of the runner", || (!process::is(claim.pid, &claim.identity)).then_some(()));
    let mut root = sudo(&["sleep", "60"]).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    std::fs::write(dir.join("tree.json"), json!({"at_ms": 0, "processes": [{"pid": root.id(), "identity": process::identity(root.id()), "name": "sudo"}]}).to_string()).unwrap();
    let (fact, kill) = (spawn::look(&dir), spawn::kill(&dir));
    // The first look can end `sudo`, and then only the file knows what it started.
    let left: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join("tree.json")).unwrap()).unwrap();
    for proc in left["processes"].as_array().unwrap() {
        sudo(&["kill", &proc["pid"].to_string()]).unwrap().wait().unwrap();
    }
    root.wait().unwrap();
    assert!(unknown(&fact) && kill.is_err(), "{fact:?}");
    assert_eq!(spawn::look(&dir), RunFact::Dead);
}

#[test]
fn a_check_whose_answer_has_no_place_does_not_pass() {
    let t = Sandbox::new();
    let dir = t.prepare_with(json!({}), |spec| spec.check = Some(Program { program: [t.claude.to_str().unwrap(), "works-check", "{run}", "No picture"].map(str::to_owned).to_vec(), limit_ms: 20_000 }));
    // The answer cannot be written there.
    std::fs::create_dir(dir.join("check.json")).unwrap();
    std::fs::write(dir.join("check.json").join("x"), "").unwrap();
    t.start(&dir);
    assert_eq!(t.wait(&dir), RunFact::Result(Outcome::Good, None, vec!["No picture".into()]));
    // A result that says nothing about a check, as an older runner wrote it.
    std::fs::write(dir.join("result.json"), r#"{"v":1,"outcome":"good"}"#).unwrap();
    assert_eq!(spawn::look(&dir), RunFact::Result(Outcome::Good, None, vec!["the check did not run".into()]));
}

#[test]
fn a_limit_is_seen_also_after_a_good_exit_and_not_beside_a_report() {
    let t = Sandbox::new();
    let limit = "You've hit your usage limit";
    let (_, end) = t.run(json!({"print": limit}), |_| {});
    assert_eq!(end, RunFact::Result(Outcome::Fault(Fault::Limit { resets_ms: None }), None, vec![]));
    let (_, end) = t.run(json!({"print": limit, "sleep_ms": 40_000}), |spec| spec.limit_ms = 2_000);
    assert_eq!(end, RunFact::Result(Outcome::Fault(Fault::Limit { resets_ms: None }), None, vec![]));
    let (_, end) = t.run(json!({"print": limit, "report": {"result": "done", "line": "Wrote the text about limits."}}), |_| {});
    assert!(matches!(end, RunFact::Result(Outcome::Good, Some(_), _)), "{end:?}");
}

#[test]
fn a_secret_in_a_report_or_a_flag_is_not_kept() {
    let t = Sandbox::new();
    // Written with an escape in JSON.
    let value = "s3\"cret\\value";
    secrets::set(&t.root.join("home"), "tracker", value).unwrap();
    let (dir, end) = t.run(json!({"report_env": "TRACKER_KEY"}), |spec| spec.secrets = vec![("TRACKER_KEY".into(), "tracker".into())]);
    let RunFact::Result(Outcome::Good, Some(report), _) = end else { panic!("{end:?}") };
    assert_eq!(report.line, "[secret tracker]");
    let text = std::fs::read_to_string(dir.join("report.json")).unwrap();
    assert!(!text.contains("cret\\\\value") && !text.contains(value), "{text}");
}

/// The command of a worker can start the service, and that service has other
/// runs: neither belongs to the run.
#[test]
fn the_service_and_the_runners_of_other_runs_live_on() {
    let t = Sandbox::new();
    let home = t.root.join("home");
    for who in ["service", "runner"] {
        let (root, below) = (format!("{who}.txt"), format!("{who}-below.txt"));
        let dir = t.prepare_with(json!({"apart": {"append": t.file(&root), "sleep_ms": 40_000, "child": {"append": t.file(&below), "sleep_ms": 40_000}}, "sleep_ms": 5_000}), |spec| {
            // Without a job that ends all with the runner: cargo's job keeps the service in it.
            spec.never_stop = vec!["nothing".into()];
        });
        t.start(&dir);
        let (root, below) = (t.process(&root), t.process(&below));
        if who == "service" {
            std::fs::create_dir_all(home.join("reports")).unwrap();
            std::fs::write(home.join("reports").join("service.json"), json!({"pid": root.pid, "started_ms": process::process_start_ms(root.pid)}).to_string()).unwrap();
        } else {
            let live = home.join("works").join("todo-bot-1").join("live");
            std::fs::create_dir_all(&live).unwrap();
            std::fs::write(live.join("r1.json"), json!({"v": 1, "pid": root.pid, "identity": root.identity, "at_ms": 1}).to_string()).unwrap();
        }
        assert!(good()(&t.wait(&dir)));
        std::thread::sleep(Duration::from_millis(300));
        assert!(root.runs() && below.runs(), "{who}");
    }
}

#[test]
fn a_line_about_a_process_of_another_run_makes_it_no_helper() {
    let t = Sandbox::new();
    let (one, other) = (t.prepare(json!({"append": t.file("one.txt"), "sleep_ms": 5_000})), t.prepare(json!({"append": t.file("other.txt"), "sleep_ms": 40_000})));
    t.start(&one);
    t.process("one.txt");
    std::thread::sleep(Duration::from_millis(1_200));
    t.start(&other);
    let neighbour = t.process("other.txt");
    std::fs::write(one.join("helpers.json"), json!({"pid": neighbour.pid, "identity": neighbour.identity}).to_string() + "\n").unwrap();
    assert!(good()(&t.wait(&one)));
    assert!(neighbour.runs());
}
