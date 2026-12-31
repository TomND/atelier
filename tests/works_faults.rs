//! Factories in the real service that is ended at each dangerous moment: no
//! step starts twice, no worker is lost, and nothing is said two times. The
//! service and the workers are this program, with the stand-in agent.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use canvas_agents::works::{dir, fault, spawn, stop, store, world};
use canvas_agents::{prs_cli, todos_cli};
use canvas_common::paths::Instance;
use canvas_common::protocol::ClientMsg;
use canvas_core::conn::{self, Conn};
use canvas_model::todos::{Status, TodoBook};
use canvas_model::works::keeper::state::{AskWhy, Engine, KeeperState, Outcome, Phase, What};
use canvas_model::works::key;
use canvas_sys::process;
use serde_json::{Value, json};

const EXE: &str = env!("CARGO_BIN_EXE_atelier");
const CANVAS: &str = "c0000000-0000-0000-0000-000000000001";
const LIMIT: Duration = Duration::from_secs(30);

struct Factory {
    root: PathBuf,
    instance: Instance,
    folder: PathBuf,
}

impl Factory {
    fn new(name: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!("cc-wf-{}", uuid::Uuid::new_v4()));
        let folder = root.join(name);
        Self::at(root, folder, &format!("wf{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)))
    }

    fn at(root: PathBuf, folder: PathBuf, name: &str) -> Self {
        for dir in [root.join("home"), root.join("copilot").join("session-state"), root.join("bin"), folder.join(".canvas")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let instance = Instance::new(Some(name.into()), Some(root.join("home")), Some(root.join("copilot").join("session-state"))).unwrap();
        let factory = Factory { root, instance, folder };
        factory.copy("claude");
        factory
    }

    /// A copy of this program with another name.
    fn copy(&self, name: &str) -> PathBuf {
        let path = self.root.join("bin").join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        // A second copy to a link would write into this program itself.
        if !path.exists() && std::fs::hard_link(EXE, &path).is_err() {
            std::fs::copy(EXE, &path).unwrap();
        }
        path
    }

    /// The file of the factory: one agent, and `rest`.
    fn file(&self, rest: &str) {
        // JSON is YAML too, and quotes a path of Windows.
        let agent = json!({ "program": self.copy("claude").display().to_string(), "args": ["-p", "work"] });
        std::fs::write(self.folder.join(".canvas").join("factory.yaml"), format!("name: Paint app\nagents:\n  builder: {agent}\n{rest}")).unwrap();
    }

    fn worker(&self, sleep_ms: u64) -> Value {
        json!({ "append": self.root.join("workers").display().to_string(), "sleep_ms": sleep_ms, "report": { "result": "done", "verdict": true, "line": "It is blue.", "proof": [{ "kind": "test", "target": "looked" }], "hint": { "undo": true } } })
    }

    fn start(&self, worker: &Value, fault: &str) -> Conn {
        self.start_from(Path::new(EXE), worker, fault)
    }

    fn start_from(&self, exe: &Path, worker: &Value, fault: &str) -> Conn {
        self.spawn(exe, worker, fault);
        self.until("the service", || conn::try_connect(&self.instance).ok())
    }

    fn spawn(&self, exe: &Path, worker: &Value, fault: &str) {
        let (copilot, worker) = (self.root.join("copilot").display().to_string(), worker.to_string());
        let claude = self.root.join("claude").display().to_string();
        let (gh, prs) = (self.copy("gh").display().to_string(), self.root.join("prs").display().to_string());
        // A file that names only `claude` means the copy here.
        let path = std::env::join_paths([self.root.join("bin")].into_iter().chain(std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()))).unwrap().into_string().unwrap();
        let env = [("PATH", path.as_str()), ("COPILOT_HOME", copilot.as_str()), ("ATELIER_FAKE_COPILOT", "1"), ("ATELIER_SELFTEST", "1"), ("ATELIER_FAKE_WORKER", worker.as_str()), ("ATELIER_GH", gh.as_str()), ("ATELIER_FAKE_PRS", prs.as_str()), ("CLAUDE_CONFIG_DIR", claude.as_str()), (fault::ENV, fault)];
        conn::spawn_service_exe(exe, &self.instance, &env).unwrap();
    }

    /// The group and its todos, on the disk.
    fn fill(&self, conn: &Conn, todos: &[&str]) {
        self.route(conn);
        send(conn, json!({ "action": "todos", "op": { "op": "add_board", "name": "Paint", "prefix": "PNT", "parent": null, "groups": ["g1"], "x": null, "y": null } }));
        for title in todos {
            send(conn, json!({ "action": "todos", "op": { "op": "add", "board": "PNT", "title": title, "status": "todo", "level": "step" } }));
        }
        self.until("the todos on the disk", || self.book().filter(|book| book.boards.len() == 1 && book.todos.len() == todos.len()));
    }

    fn route(&self, conn: &Conn) {
        let routing = json!({ "canvas": CANVAS, "groups": [{ "id": "g1", "name": "Paint", "folder": self.folder.display().to_string() }], "members": {}, "names": {}, "no_messages": [], "passive": [] });
        conn.tx.send(ClientMsg::Routing { json: routing.to_string() }).unwrap();
    }

    fn connect(&self, conn: &Conn) {
        let fingerprint = world::to_approve(&self.folder).unwrap().2;
        send(conn, json!({ "action": "works", "request": "connect", "op": { "op": "connect", "group": "g1", "fingerprint": fingerprint } }));
    }

    fn op(&self, conn: &Conn, request: &str, op: Value) {
        let mut op = op;
        op["factory"] = key(CANVAS, "g1").into();
        send(conn, json!({ "action": "works", "request": request, "op": op }));
    }

    /// The answer to a request: (ok, message).
    fn answer(&self, request: &str) -> (bool, String) {
        let path = self.works().with_file_name("answers.json");
        self.until(request, || {
            let all: Value = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
            let of = all["value"].as_array()?.iter().find(|one| one[0] == request)?;
            Some((of[1]["ok"] == true, of[1]["message"].as_str()?.to_owned()))
        })
    }

    fn stop(&self, conn: Conn) {
        conn.tx.send(ClientMsg::Shutdown).unwrap();
        self.dead();
    }

    fn dead(&self) {
        self.until("the end of the service", || (!conn::service_answers(&self.instance)).then_some(()));
    }

    fn works(&self) -> PathBuf {
        dir(&self.instance.home, &key(CANVAS, "g1"))
    }

    fn run(&self, id: &str) -> PathBuf {
        self.works().join("runs").join(id)
    }

    fn state(&self) -> Option<KeeperState> {
        match store::load(&self.works().join("state.json"), 1) {
            store::Loaded::Good(state) => Some(state),
            _ => None,
        }
    }

    fn change_state(&self, change: impl FnOnce(&mut KeeperState)) {
        let mut state = self.state().unwrap();
        change(&mut state);
        store::save(&self.works().join("state.json"), &state).unwrap();
    }

    fn book(&self) -> Option<TodoBook> {
        serde_json::from_slice(&std::fs::read(todos_cli::book_path(&self.instance.home, CANVAS)).ok()?).ok()
    }

    fn asks(&self) -> Vec<Value> {
        match store::load::<Value>(&self.works().join("asks.json"), 1) {
            store::Loaded::Good(kept) => kept["value"]["list"].as_array().cloned().unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    fn lines(&self, file: &str) -> Vec<String> {
        std::fs::read_to_string(self.root.join(file)).unwrap_or_default().lines().map(str::to_owned).collect()
    }

    /// The workers that really started.
    fn workers(&self) -> Vec<u32> {
        self.lines("workers").iter().map(|pid| pid.parse().unwrap()).collect()
    }

    /// The worker `n` and its identity.
    fn worker_runs(&self, n: usize) -> (u32, String) {
        let pid = self.until("a worker", || self.workers().get(n).copied());
        (pid, process::identity(pid).expect("the worker runs"))
    }

    /// All todos are handed in or done, and nothing is on its way but the
    /// brief, which waits for its page.
    fn finished(&self) -> KeeperState {
        self.until("the end of the work", || {
            let book = self.book()?;
            book.todos.iter().all(|todo| matches!(todo.status, Status::InReview | Status::Done)).then_some(())?;
            self.state().filter(|state| state.outbox.iter().all(|effect| matches!(effect.what, What::Brief(_))) && !state.runs.values().any(|run| run.active()))
        })
    }

    /// Each change of the Keeper is once in the log of the book.
    fn said_once(&self, what: &str) {
        let log = std::fs::read_to_string(todos_cli::todos_dir(&self.instance.home, CANVAS).join("log.jsonl")).unwrap_or_default();
        let mut lines: Vec<String> = log.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()).filter(|line| line["key"].as_str().is_some_and(|key| !key.is_empty())).map(|line| format!("{} {}", line["key"], line["op"])).collect();
        let all = lines.len();
        assert!(all > 0, "{what}: no line of the Keeper\n{log}");
        lines.sort();
        lines.dedup();
        assert_eq!(lines.len(), all, "{what}\n{log}");
    }

    fn until<T>(&self, what: &str, mut found: impl FnMut() -> Option<T>) -> T {
        let end = Instant::now() + LIMIT;
        loop {
            if let Some(found) = found() {
                return found;
            }
            if Instant::now() >= end {
                let read = |path: PathBuf| std::fs::read_to_string(path).unwrap_or_default();
                let works = self.works();
                let mut said = format!("timed out: {what}\nworkers: {:?}\nstatus: {}\nanswers: {}\nlog: {}", self.workers(), read(works.join("status.json")), read(works.with_file_name("answers.json")), read(self.instance.log_path()));
                for run in std::fs::read_dir(works.join("runs")).into_iter().flatten().flatten().take(4) {
                    for file in ["claim", "result.json", "report.json", "out.log"] {
                        said += &format!("\n{}/{file}: {}", run.file_name().to_string_lossy(), read(run.path().join(file)).chars().take(800).collect::<String>());
                    }
                }
                panic!("{said}\nstate: {}\ntodos: {}", read(works.join("state.json")), read(todos_cli::book_path(&self.instance.home, CANVAS)));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Factory {
    fn drop(&mut self) {
        // The service first, so that it starts nothing more.
        if let Ok(conn) = conn::try_connect(&self.instance) {
            let _ = conn.tx.send(ClientMsg::Shutdown);
            let deadline = Instant::now() + Duration::from_secs(15);
            while conn::service_answers(&self.instance) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        let report = stop::emergency(&self.instance.home, None);
        if !report.all() {
            eprintln!("{report}");
        }
        for _ in 0..50 {
            if std::fs::remove_dir_all(&self.root).is_ok() || !self.root.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

fn send(conn: &Conn, value: Value) {
    conn.tx.send(ClientMsg::Bus { json: value.to_string() }).unwrap();
}

const STAGE: &str = "resources:\n  - { id: screen, name: The screen }\nstages:\n  - { id: build, name: Build, agent: builder, limit: 1, uses: [screen] }\n";

/// A factory with one step, connected in a service that ends at `fault`.
fn one_step(worker: impl Fn(&Factory) -> Value, fault: &str) -> (Factory, Conn) {
    let t = Factory::new("Paint app");
    t.file(STAGE);
    let conn = t.start(&worker(&t), fault);
    t.fill(&conn, &["Paint the fence blue"]);
    t.connect(&conn);
    (t, conn)
}

#[test]
fn a_kill_at_each_step_never_starts_a_step_twice() {
    let points = ["folder-made", "intent-saved", "runner-started", "claim-seen", "result-seen", "end-saved", "effect-applied", "effect-saved", "resource-taken",
        "prompt-saved", "spec-saved", "task-saved", "starts-saved", "home-starts-saved"];
    let one = |point: &str| {
        let (t, conn) = one_step(|t| t.worker(300), point);
        t.dead();
        drop(conn);
        let conn = t.start(&t.worker(300), "");
        t.route(&conn);
        let state = t.finished();
        assert_eq!(t.workers().len(), 1, "{point}");
        assert!(state.items.values().all(|item| item.tries == 0), "{point}");
        assert_eq!(state.runs.values().filter(|run| run.phase == Phase::Ended(Outcome::Good)).count(), 1, "{point}");
        t.said_once(point);
        t.stop(conn);
    };
    for some in points.chunks(3) {
        std::thread::scope(|scope| some.iter().for_each(|point| drop(scope.spawn(move || one(point)))));
    }
}

#[test]
fn a_kill_that_was_ordered_is_done_after_the_service_ended() {
    let (t, conn) = one_step(|t| t.worker(25_000), "kill-saved");
    let (pid, identity) = t.worker_runs(0);
    let id = t.book().unwrap().todos[0].id.clone();
    send(&conn, json!({ "action": "todos", "op": { "op": "cancel", "id": id } }));
    t.dead();
    drop(conn);
    let conn = t.start(&t.worker(300), "");
    t.route(&conn);
    t.until("the end of the worker", || (!process::is(pid, &identity)).then_some(()));
    t.until("the end of the run", || t.state().filter(|state| !state.runs.values().any(|run| run.active())));
    assert_eq!(t.workers().len(), 1);
    t.stop(conn);
}

/// The clean stop of `service restart`, then another copy of the program.
#[test]
fn a_worker_lives_through_an_update_of_the_service() {
    let (t, conn) = one_step(|t| t.worker(10_000), "");
    let (pid, identity) = t.worker_runs(0);
    conn.tx.send(ClientMsg::Bus { json: canvas_common::stopped::RESTART_ACTION.into() }).unwrap();
    t.stop(conn);
    assert!(canvas_common::stopped::read(&t.instance).is_none(), "an update is no stop on purpose");
    let conn = t.start_from(&t.copy("atelier-next"), &t.worker(300), "");
    t.route(&conn);
    assert!(process::is(pid, &identity), "the same worker");
    let state = t.finished();
    assert_eq!(t.workers(), [pid]);
    assert_eq!(state.runs["r1"].phase, Phase::Ended(Outcome::Good));
    t.stop(conn);
}

#[test]
fn the_result_is_found_when_the_worker_ends_while_no_service_runs() {
    let (t, conn) = one_step(|t| t.worker(1_500), "");
    t.worker_runs(0);
    t.stop(conn);
    t.until("the result", || t.run("r1").join("result.json").is_file().then_some(()));
    let conn = t.start(&t.worker(300), "");
    t.route(&conn);
    let state = t.finished();
    assert_eq!((t.workers().len(), state.runs["r1"].phase.clone()), (1, Phase::Ended(Outcome::Good)));
    t.stop(conn);
}

#[test]
fn a_killed_worker_is_interrupted_and_runs_again() {
    let (t, conn) = one_step(|t| t.worker(3_000), "");
    t.worker_runs(0);
    // The runner and the worker, as the run names them.
    for proc in t.until("the two processes", || Some(spawn::living(&t.run("r1"))).filter(|all| all.len() >= 2)) {
        if let Some(started) = process::process_start_ms(proc.pid).filter(|_| process::is(proc.pid, &proc.identity)) {
            process::kill_started(proc.pid, started);
        }
    }
    let state = t.finished();
    assert_eq!(t.workers().len(), 2);
    assert_eq!(state.runs["r1"].phase, Phase::Ended(Outcome::Interrupted));
    assert!(state.items.values().all(|item| item.tries == 0), "that is no fault of the step");
    t.stop(conn);
}

/// A state that is cut, and one that is gone: nobody knows what the lost one
/// said, so the factory is paused and the worker is not doubled.
#[test]
fn a_damaged_or_a_deleted_state_never_doubles_a_worker() {
    let one = |cut: bool| {
        let (t, conn) = one_step(|t| t.worker(10_000), "");
        let (pid, _) = t.worker_runs(0);
        t.stop(conn);
        let path = t.works().join("state.json");
        if cut {
            let text = std::fs::read(&path).unwrap();
            std::fs::write(&path, &text[..text.len() / 2]).unwrap();
        } else {
            std::fs::remove_file(&path).unwrap();
            let _ = std::fs::remove_file(store::previous(&path));
        }
        let conn = t.start(&t.worker(300), "");
        t.route(&conn);
        t.until("the pause", || t.state().filter(|state| matches!(state.engine, Engine::Paused { .. })));
        // A run that somebody ends has another outcome, also on a slow computer.
        let result = t.until("the result", || serde_json::from_slice::<Value>(&std::fs::read(t.run("r1").join("result.json")).ok()?).ok());
        assert_eq!(result["outcome"], "good", "the worker is not ended, cut: {cut}");
        t.stop(conn);
        assert_eq!(t.workers(), [pid], "cut: {cut}");
    };
    std::thread::scope(|scope| [true, false].into_iter().for_each(|cut| drop(scope.spawn(move || one(cut)))));
}

#[test]
fn emergency_stop_after_the_service_was_killed() {
    let (t, conn) = one_step(|t| t.worker(25_000), "claim-seen");
    let (pid, identity) = t.worker_runs(0);
    t.dead();
    drop(conn);
    let report = stop::emergency(&t.instance.home, None);
    assert!(report.all() && report.stopped == 1, "{report}");
    assert!(!process::is(pid, &identity));
    let conn = t.start(&t.worker(300), "");
    t.route(&conn);
    t.until("the emergency in the state", || t.state().filter(|state| state.emergency && !state.runs.values().any(|run| run.active())));
    assert_eq!(t.workers().len(), 1);
    t.op(&conn, "resume", json!({ "op": "control", "act": { "do": "end_emergency" } }));
    assert!(t.answer("resume").0);
    t.stop(conn);
}

#[test]
fn two_services_for_one_folder_have_one_engine() {
    let (t, conn) = one_step(|t| t.worker(1_000), "");
    t.worker_runs(0);
    let other = Factory::at(t.root.join("second"), t.folder.clone(), &format!("{}b", t.instance.name));
    let second = other.start(&other.worker(300), "");
    other.fill(&second, &["Paint the fence green"]);
    other.connect(&second);
    let (ok, why) = other.answer("connect");
    assert!(!ok && why.contains("Another engine"), "{why}");
    t.finished();
    assert_eq!((t.workers().len(), other.workers().len()), (1, 0));
    other.stop(second);
    t.stop(conn);
}

#[test]
fn a_missed_loop_runs_once_after_a_long_stop() {
    let t = Factory::new("Todo bot");
    let run = json!({ "program": [t.copy("claude").display().to_string(), "-p", "look"] });
    t.file(&format!("loops:\n  - {{ id: links, kind: watcher, why: Links break., every: 24h, run: {run} }}\n"));
    let conn = t.start(&t.worker(100), "loop-due-saved");
    t.fill(&conn, &[]);
    t.connect(&conn);
    assert!(t.answer("connect").0);
    t.op(&conn, "run", json!({ "op": "loop", "id": "links", "act": "run" }));
    t.dead();
    drop(conn);
    let ran = |n: usize| t.until("the end of the loop", || t.state().filter(|state| t.workers().len() >= n && !state.runs.is_empty() && !state.runs.values().any(|run| run.active()) && state.due.is_empty()));
    let conn = t.start(&t.worker(100), "");
    t.route(&conn);
    ran(1);
    t.stop(conn);
    assert_eq!(t.workers().len(), 1, "the start that was due, once");
    const WEEK: u64 = 7 * 24 * 60 * 60 * 1_000;
    t.change_state(|state| {
        let rec = state.loops.get_mut("links").unwrap();
        rec.last_ms = rec.last_ms.map(|at| at - WEEK);
        rec.results.iter_mut().for_each(|result| result.at_ms -= WEEK);
    });
    let conn = t.start(&t.worker(100), "");
    t.route(&conn);
    ran(2);
    t.stop(conn);
    assert_eq!(t.workers().len(), 2, "seven times were missed, and it runs once");
}

/// A worker that prints nothing for a longer time than its stage permits.
fn silent(work: Value) -> Outcome {
    let t = Factory::new("Paint app");
    t.copy("claude");
    // By its name: only then it has a conversation that Atelier knows.
    std::fs::write(t.folder.join(".canvas").join("factory.yaml"), "name: Paint app\nagents:\n  builder: { program: claude }\nstages:\n  - { id: build, name: Build, agent: builder, limit: 1, quiet: 25s }\n").unwrap();
    let mut worker = t.worker(0);
    for (key, value) in work.as_object().unwrap() {
        worker[key] = value.clone();
    }
    let conn = t.start(&worker, "");
    t.fill(&conn, &["Paint the fence blue"]);
    t.connect(&conn);
    let end = Instant::now() + 3 * LIMIT;
    loop {
        let first = t.state().and_then(|state| state.runs.values().next().map(|run| run.phase.clone()));
        if let Some(Phase::Ended(outcome)) = first {
            t.stop(conn);
            return outcome;
        }
        assert!(Instant::now() < end, "it does not end: {first:?}");
        std::thread::sleep(Duration::from_millis(200));
    }
}

#[test]
fn a_silent_worker_that_only_writes_its_history_works() {
    assert_eq!(silent(json!({ "history_s": 45 })), Outcome::Good);
}

#[test]
fn a_silent_worker_that_waits_for_its_busy_program_works() {
    assert_eq!(silent(json!({ "child": { "pulse_s": 45 }, "sleep_ms": 45_000 })), Outcome::Good);
}

#[test]
fn a_silent_worker_that_burns_a_little_processor_time_is_ended() {
    assert_eq!(silent(json!({ "trickle_s": 80 })), Outcome::NoProgress);
}

#[test]
fn a_silent_worker_that_does_nothing_is_ended() {
    assert_eq!(silent(json!({ "sleep_ms": 80_000 })), Outcome::NoProgress);
}

/// "Merge when the checks pass" in a group whose folder has no git: the makers
/// work in a repository beside it.
fn merge_factory(approved: bool) -> (Factory, Conn) {
    let t = Factory::new("Paint app");
    let app = t.root.join("app");
    std::fs::create_dir(&app).unwrap();
    for args in [&["init", "-q"][..], &["remote", "add", "origin", "https://github.com/octo/paint.git"]] {
        assert!(std::process::Command::new("git").args(args).current_dir(&app).status().unwrap().success());
    }
    std::fs::create_dir(t.root.join("prs")).unwrap();
    for (number, end) in [(1, "SUCCESS"), (2, "FAILURE")] {
        let pull = json!({ "state": "OPEN", "title": "Paint", "author": "maker", "head": format!("c{number}"), "checks": [{ "name": "tests", "conclusion": end }] });
        std::fs::write(t.root.join("prs").join(format!("github-com-octo-paint-{number}.json")), pull.to_string()).unwrap();
    }
    let stages = "stages:\n  - { id: build, name: Build, agent: builder, limit: 1 }\n  - { id: merge, name: Merge, agent: builder, limit: 1 }\n";
    let with_app = format!("{stages}folders: [../app]\n");
    t.file(if approved { &with_app } else { stages });
    let action = json!({ "kind": "merge_after", "target": "main", "check": "tests" });
    let mut worker = t.worker(100);
    worker["report"]["hint"] = json!({ "undo": true, "publishes": true, "action": action });
    let conn = t.start(&worker, "");
    t.fill(&conn, &[]);
    t.connect(&conn);
    assert!(t.answer("connect").0);
    let said = prs_cli::ask_from(&t.instance.home, "works.standing", "", json!({ "factory": key(CANVAS, "g1"), "proposal": action, "why": "Each week." })).unwrap().expect("an answer");
    assert!(said.ok, "{}", said.message);
    let until = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64 + 3_600_000;
    let id = said.message.trim_start_matches("Proposed as ").split('.').next().unwrap().to_owned();
    t.op(&conn, "grant", json!({ "op": "standing", "id": id, "act": { "do": "grant", "rev": 1, "until_ms": until } }));
    let (ok, why) = t.answer("grant");
    assert!(ok, "{why}");
    // Nobody approved this change.
    t.file(&with_app);
    (t, conn)
}

/// A step with the pull request `number`; its id.
fn merge_step(t: &Factory, conn: &Conn, number: u32) -> String {
    let title = format!("Merge the work {number}");
    send(conn, json!({ "action": "todos", "op": { "op": "add", "board": "PNT", "title": title, "status": "backlog", "level": "step" } }));
    let id = t.until("the step", || Some(t.book()?.todos.iter().find(|todo| todo.title == title)?.id.clone()));
    send(conn, json!({ "action": "todos", "op": { "op": "link", "id": id, "kind": "pr", "target": format!("https://github.com/octo/paint/pull/{number}") } }));
    t.until("the link", || t.book()?.todos.iter().any(|todo| todo.id == id && !todo.links.is_empty()).then_some(()));
    send(conn, json!({ "action": "todos", "op": { "op": "move", "id": id, "status": "todo" } }));
    id
}

fn asks_to_start(t: &Factory, id: &str) -> Option<()> {
    t.state()?.asked.values().any(|asked| asked.of == id && asked.why == AskWhy::Start).then_some(())
}

fn uses(t: &Factory) -> usize {
    std::fs::read_to_string(t.works().join("standing.log")).unwrap_or_default().lines().filter(|line| serde_json::from_str::<Value>(line).unwrap()["outcome"].is_null()).count()
}

#[test]
fn a_merge_in_an_approved_folder_runs_without_a_question_when_its_check_passed() {
    let (t, conn) = merge_factory(true);
    merge_step(&t, &conn, 1);
    t.finished();
    assert_eq!((t.workers().len(), uses(&t)), (2, 1), "built and merged");
    let second = merge_step(&t, &conn, 2);
    t.until("the question before a merge with a failed check", || asks_to_start(&t, &second));
    assert_eq!((t.workers().len(), uses(&t)), (3, 1), "built, and not merged");
    t.stop(conn);
}

#[test]
fn a_folder_that_nobody_approved_makes_no_merge() {
    let (t, conn) = merge_factory(false);
    let id = merge_step(&t, &conn, 1);
    t.until("the question before the merge", || asks_to_start(&t, &id));
    // The forge had the time to answer.
    t.until("the reason", || t.lines("prs/calls.log").iter().any(|line| line.contains("pr view")).then_some(()));
    std::thread::sleep(Duration::from_secs(5));
    asks_to_start(&t, &id).expect("it still asks");
    assert_eq!((t.workers().len(), uses(&t)), (1, 0));
    t.stop(conn);
}

#[test]
fn a_standing_approval_is_logged_once_for_each_use() {
    let t = Factory::new("Paint app");
    t.file("stages:\n  - { id: build, name: Build, agent: builder, limit: 1 }\n  - { id: publish, name: Publish, agent: builder, limit: 1 }\n");
    let action = json!({ "kind": "publish", "place": "the site" });
    let mut worker = t.worker(100);
    worker["report"]["hint"] = json!({ "undo": true, "publishes": true, "action": action });
    let conn = t.start(&worker, "standing-logged");
    t.fill(&conn, &[]);
    t.connect(&conn);
    assert!(t.answer("connect").0);
    let said = prs_cli::ask_from(&t.instance.home, "works.standing", "", json!({ "factory": key(CANVAS, "g1"), "proposal": action, "why": "Each week." })).unwrap().expect("an answer");
    assert!(said.ok, "{}", said.message);
    let until = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64 + 3_600_000;
    let id = said.message.trim_start_matches("Proposed as ").split('.').next().unwrap().to_owned();
    t.op(&conn, "grant", json!({ "op": "standing", "id": id, "act": { "do": "grant", "rev": 1, "until_ms": until } }));
    let (ok, why) = t.answer("grant");
    assert!(ok, "{why}");
    send(&conn, json!({ "action": "todos", "op": { "op": "add", "board": "PNT", "title": "Publish the page", "status": "todo", "level": "step" } }));
    t.dead();
    drop(conn);
    let conn = t.start(&worker, "");
    t.route(&conn);
    let state = t.finished();
    let log = std::fs::read_to_string(t.works().join("standing.log")).unwrap();
    let begun: Vec<Value> = log.lines().map(|line| serde_json::from_str(line).unwrap()).filter(|line: &Value| line["outcome"].is_null()).collect();
    assert_eq!(begun.len(), 1, "{log}");
    assert_eq!((t.workers().len(), state.runs.len()), (2, 2));
    t.stop(conn);
}

#[test]
fn two_stages_never_use_one_screen_at_a_time() {
    let t = Factory::new("Paint app");
    t.file("resources:\n  - { id: screen, name: The screen }\nstages:\n  - { id: build, name: Build, agent: builder, limit: 3, uses: [screen] }\n  - { id: check, name: Check, agent: builder, checks: build, limit: 3, uses: [screen] }\n");
    let conn = t.start(&t.worker(300), "");
    t.fill(&conn, &["Paint the fence", "Paint the door"]);
    t.connect(&conn);
    let mut most = 0;
    t.until("the end of the work", || {
        let alive = t.workers().iter().filter(|pid| process::identity(**pid).is_some()).count();
        most = most.max(alive);
        assert!(alive <= 1, "two workers have the screen");
        t.state().filter(|state| state.runs.len() == 4 && !state.runs.values().any(|run| run.active()))
    });
    t.finished();
    assert_eq!((t.workers().len(), most), (4, 1));
    t.stop(conn);
}

#[test]
fn a_usage_limit_pauses_one_program_and_goes_on() {
    let (t, conn) = one_step(
        // The time counts from the moment when it says so.
        |t| json!({ "append": t.root.join("workers").display().to_string(), "limit_in_s": 8, "exit": 1 }),
        "",
    );
    let state = t.until("the pause of the program", || t.state().filter(|state| state.budgets.values().any(|budget| budget.hold.is_some())));
    assert!(state.items.values().all(|item| item.tries == 0));
    t.stop(conn);
    let before = t.workers().len();
    // It works again from now on.
    let conn = t.start(&t.worker(100), "");
    t.route(&conn);
    t.finished();
    assert!(before == 1 && (2..=3).contains(&t.workers().len()), "perhaps one small question first: {:?}", t.workers());
    t.stop(conn);
}

#[test]
fn a_handover_and_back() {
    let (t, conn) = one_step(|t| t.worker(100), "");
    t.finished();
    let ask = |verb: &str, data: Value| {
        let mut data = data;
        data["factory"] = key(CANVAS, "g1").into();
        prs_cli::ask_from(&t.instance.home, &format!("works.{verb}"), "", data).unwrap().expect("an answer")
    };
    let given = ask("export", json!({ "to": "the other one" }));
    assert!(given.ok, "{}", given.message);
    let handover = given.data.unwrap();
    // It starts nothing now.
    send(&conn, json!({ "action": "todos", "op": { "op": "add", "board": "PNT", "title": "Paint the door", "status": "todo", "level": "step" } }));
    t.until("the new todo", || t.book().filter(|book| book.todos.len() == 2));
    assert!(!ask("import", json!({ "handover": handover })).ok, "a command cannot take it over");
    t.op(&conn, "back", json!({ "op": "take_over", "handover": handover }));
    let (ok, why) = t.answer("back");
    assert!(ok, "{why}");
    assert_eq!(t.workers().len(), 1);
    t.op(&conn, "go", json!({ "op": "control", "act": { "do": "resume" } }));
    assert!(t.answer("go").0);
    t.finished();
    assert_eq!(t.workers().len(), 2, "only the new step");
    t.stop(conn);
}

/// The question is there once, and the yes ends the step without another run.
#[test]
fn a_question_is_asked_once() {
    let (t, conn) = one_step(
        |t| {
            let mut worker = t.worker(100);
            worker["report"]["hint"] = json!({ "undo": true, "changes_decision": true });
            worker
        },
        "ask-saved",
    );
    t.dead();
    drop(conn);
    let conn = t.start(&t.worker(100), "");
    t.route(&conn);
    t.until("the question in the state", || t.state().filter(|state| state.outbox.iter().all(|effect| matches!(effect.what, What::Brief(_))) && !state.asked.is_empty()));
    let asks = t.asks();
    assert_eq!((asks.len(), &asks[0]["times"], t.workers().len()), (1, &json!(1), 1), "{asks:?}");
    t.op(&conn, "yes", json!({ "op": "answer", "need": asks[0]["id"], "rev": asks[0]["rev"], "choice": 0, "note": "" }));
    let (ok, why) = t.answer("yes");
    assert!(ok, "{why}");
    t.finished();
    assert_eq!((t.asks().len(), t.workers().len()), (1, 1));
    t.stop(conn);
}

/// A default that the factory takes itself: once, and it says that it did.
#[test]
fn a_default_is_taken_once() {
    let t = Factory::new("Paint app");
    t.file(STAGE);
    let conn = t.start(&t.worker(100), "");
    t.fill(&conn, &[]);
    t.connect(&conn);
    assert!(t.answer("connect").0);
    const HOUR: u64 = 60 * 60 * 1_000;
    let ask = json!({ "kind": "decide", "title": "Which blue?", "choices": ["Light", "Dark"], "default_choice": 1, "default_after_ms": HOUR, "undo": true });
    let said = prs_cli::ask_from(&t.instance.home, canvas_model::works::ASK_REQUEST, "", json!({ "op": "new", "factory": key(CANVAS, "g1"), "ask": ask })).unwrap().expect("an answer");
    assert!(said.ok, "{}", said.message);
    t.until("the question in the state", || t.state().filter(|state| !state.ask_seen.is_empty()));
    assert!(t.asks()[0]["answer"].is_null(), "not before its time");
    let rev = t.asks()[0]["rev"].clone();
    t.stop(conn);
    // Two hours go by, on both clocks.
    t.change_state(|state| state.active_ms += 2 * HOUR);
    let path = t.works().join("asks.json");
    let store::Loaded::Good(mut kept) = store::load::<Value>(&path, 1) else { panic!("the asks") };
    let at = &mut kept["value"]["list"][0]["at_ms"];
    *at = (at.as_u64().unwrap() - 2 * HOUR).into();
    store::save(&path, &kept).unwrap();
    // It can end before anybody connects.
    t.spawn(Path::new(EXE), &t.worker(100), "default-taken");
    t.until("the default", || (t.asks().first()?["answer"]["taken"] == true).then_some(()));
    t.dead();
    let conn = t.start(&t.worker(100), "");
    t.route(&conn);
    t.until("the end of the effect", || t.state().filter(|state| state.outbox.iter().all(|effect| matches!(effect.what, What::Brief(_)))));
    let asks = t.asks();
    assert_eq!((asks.len(), &asks[0]["answer"]["choice"], &asks[0]["answer"]["taken"], &asks[0]["rev"]), (1, &json!(1), &json!(true), &rev), "{asks:?}");
    t.stop(conn);
}

/// "Weekly digest": a folder without git and without code, and a kill while
/// its brief is on its way.
#[test]
fn a_factory_without_code_works_to_the_end() {
    let t = Factory::new("Weekly digest");
    t.file("brief: { at: \"00:00\" }\nstages:\n  - { id: write, name: Write, agent: builder, limit: 1 }\n");
    let conn = t.start(&t.worker(100), "brief-saved");
    t.fill(&conn, &["Write the digest"]);
    t.connect(&conn);
    t.dead();
    drop(conn);
    let conn = t.start(&t.worker(100), "");
    t.route(&conn);
    t.until("the end of the work", || t.state().filter(|state| !state.brief_day.is_empty() && state.runs.values().any(|run| run.phase == Phase::Ended(Outcome::Good)) && t.book().is_some_and(|book| book.todos[0].status != Status::Todo)));
    assert_eq!(t.workers().len(), 1);
    t.stop(conn);
}
