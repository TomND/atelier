//! The factories in the real service, with the stand-in agent: a worker lives
//! through the end and the next start of the service, and is never started a
//! second time. The factory names the stand-in by its full path, so no real
//! agent program can start.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use canvas_agents::works::{dir, world};
use canvas_common::paths::Instance;
use canvas_common::protocol::ClientMsg;
use canvas_core::conn::{self, Conn};
use canvas_model::works::key;
use serde_json::{Value, json};

const EXE: &str = env!("CARGO_BIN_EXE_atelier");
const CANVAS: &str = "c0000000-0000-0000-0000-000000000001";

struct Sandbox {
    root: PathBuf,
    instance: Instance,
}

impl Sandbox {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("cc-works-svc-{}", uuid::Uuid::new_v4()));
        for dir in [root.join("home"), root.join("copilot").join("session-state"), root.join("bin"), root.join("Paint app").join(".canvas")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let instance = Instance::new(Some(format!("works{}", std::process::id())), Some(root.join("home")), Some(root.join("copilot").join("session-state"))).unwrap();
        Sandbox { root, instance }
    }

    fn start(&self, worker: &Value) -> Conn {
        let (copilot, worker) = (self.root.join("copilot").display().to_string(), worker.to_string());
        let env = [("COPILOT_HOME", copilot.as_str()), ("ATELIER_FAKE_COPILOT", "1"), ("ATELIER_SELFTEST", "1"), ("ATELIER_FAKE_WORKER", worker.as_str())];
        conn::spawn_service_exe(Path::new(EXE), &self.instance, &env).unwrap();
        self.until("the service", || conn::try_connect(&self.instance).ok())
    }

    fn stop(&self, conn: &Conn) {
        conn.tx.send(ClientMsg::Shutdown).unwrap();
        self.until("the end of the service", || (!conn::service_answers(&self.instance)).then_some(()));
    }

    fn until<T>(&self, what: &str, mut found: impl FnMut() -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(found) = found() {
                return found;
            }
            if Instant::now() >= end {
                let read = |path: PathBuf| std::fs::read_to_string(path).unwrap_or_default();
                let works = dir(&self.instance.home, &key(CANVAS, "g1"));
                let mut said = format!("timed out: {what}\nstatus: {}\nanswers: {}\nlog: {}", read(works.join("status.json")), read(works.with_file_name("answers.json")), read(self.instance.log_path()));
                // The first run says why there are more.
                for file in ["run.json", "claim", "child.json", "tree.json", "result.json", "report.json", "out.log", "before.json"] {
                    said += &format!("\nr1/{file}: {}", read(works.join("runs").join("r1").join(file)).chars().take(1_500).collect::<String>());
                }
                panic!("{said}\nstate: {}", read(works.join("state.json")));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn workers(&self) -> Vec<u32> {
        std::fs::read_to_string(self.root.join("workers")).unwrap_or_default().lines().map(|pid| pid.parse().unwrap()).collect()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Ok(conn) = conn::try_connect(&self.instance) {
            let _ = conn.tx.send(ClientMsg::Shutdown);
            // The message is lost when the connection closes too early.
            let deadline = Instant::now() + Duration::from_secs(15);
            while conn::service_answers(&self.instance) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        // The worker ends by itself.
        for _ in 0..100 {
            if std::fs::remove_dir_all(&self.root).is_ok() || !self.root.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

fn send(conn: &Conn, value: Value) {
    conn.tx.send(ClientMsg::Bus { json: value.to_string() }).unwrap();
}

#[test]
fn a_worker_lives_through_a_restart_of_the_service_and_starts_once() {
    let sandbox = Sandbox::new();
    let claude = sandbox.root.join("bin").join(format!("claude{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(EXE, &claude).unwrap();
    let folder = sandbox.root.join("Paint app");
    // JSON is YAML too, and quotes a path of Windows.
    let agent = json!({ "program": claude.display().to_string(), "args": ["-p", "work"] });
    std::fs::write(folder.join(".canvas").join("factory.yaml"), format!("name: Paint app\nagents:\n  builder: {agent}\nstages:\n  - {{ id: build, name: Build, agent: builder, limit: 1 }}\n")).unwrap();
    let worker = json!({ "append": sandbox.root.join("workers").display().to_string(), "sleep_ms": 12_000, "report": { "result": "done", "line": "It is blue.", "proof": [{ "kind": "test", "target": "looked" }], "hint": { "undo": true } } });

    let conn = sandbox.start(&worker);
    let routing = json!({ "canvas": CANVAS, "groups": [{ "id": "g1", "name": "Paint", "folder": folder.display().to_string() }], "members": {}, "names": {}, "no_messages": [], "passive": [] });
    conn.tx.send(ClientMsg::Routing { json: routing.to_string() }).unwrap();
    send(&conn, json!({ "action": "todos", "op": { "op": "add_board", "name": "Paint", "prefix": "PNT", "parent": null, "groups": ["g1"], "x": null, "y": null } }));
    send(&conn, json!({ "action": "todos", "op": { "op": "add", "board": "PNT", "title": "Paint the fence blue", "status": "todo", "level": "step" } }));
    let fingerprint = world::to_approve(&folder).unwrap().2;
    send(&conn, json!({ "action": "works", "request": "one", "op": { "op": "connect", "group": "g1", "fingerprint": fingerprint } }));

    let pid = sandbox.until("the worker", || sandbox.workers().first().copied());
    let identity = canvas_sys::process::identity(pid).expect("the worker runs");
    let log = std::fs::read_to_string(sandbox.instance.log_path()).unwrap();
    assert!(log.contains("factories: connect") && log.contains(&format!("process {}", std::process::id())), "{log}");
    sandbox.stop(&conn);
    drop(conn);
    assert_eq!(canvas_sys::process::identity(pid), Some(identity), "the worker lives on");

    let conn = sandbox.start(&worker);
    let works = dir(&sandbox.instance.home, &key(CANVAS, "g1"));
    let state = || serde_json::from_slice::<Value>(&std::fs::read(works.join("state.json")).ok()?).ok();
    sandbox.until("the end of the run in the state", || state()?["runs"]["r1"]["phase"]["ended"].as_str().filter(|end| *end == "good").map(drop));
    // Some ticks more: nothing starts it again.
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(sandbox.workers(), [pid]);
    assert_eq!(state().unwrap()["runs"].as_object().unwrap().len(), 1);
    // What the Keeper changed in the book is in its log.
    let log = canvas_agents::todos_cli::todos_dir(&sandbox.instance.home, CANVAS).join("log.jsonl");
    sandbox.until("the Keeper's line", || std::fs::read_to_string(&log).ok()?.contains("\"key\":\"submit:PNT-001").then_some(()));
    sandbox.stop(&conn);
}
