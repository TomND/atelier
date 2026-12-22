//! Connected boards with the real service and a stand-in `gh` that serves
//! issues from a folder: a person connects, uses and closes; the source hears
//! it once. No network, no real `gh`.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use canvas_common::paths::Instance;
use canvas_common::protocol::{CAP_WORKS, ClientMsg, ServiceMsg};
use canvas_core::conn::{self, ClientSession, Conn, ConnOptions, ConnTarget};
use canvas_model::bus::Snapshot;
use canvas_model::works::Msg;
use canvas_model::works::sources::{SourceOp, SourceSummary};
use serde_json::{Value, json};

const CANVAS: &str = "c0ffee00-1111-2222-3333-444444444444";

struct Sandbox {
    root: PathBuf,
    instance: Instance,
}

/// The service's side of a test, with what it said last.
struct Window {
    conn: Conn,
    snapshot: Snapshot,
    answers: Vec<(String, bool, String)>,
}

impl Sandbox {
    fn new() -> Self {
        static COUNT: AtomicU32 = AtomicU32::new(0);
        let root = std::env::temp_dir().join(format!("cc-sources-e2e-{}", uuid::Uuid::new_v4()));
        for dir in [root.join("home"), root.join("copilot").join("session-state"), root.join("bin"), root.join("prs").join("issues")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::copy(env!("CARGO_BIN_EXE_atelier"), root.join("bin").join(canvas_sys::host::exe_name("gh"))).unwrap();
        let name = format!("sources{}x{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed));
        let instance = Instance::new(Some(name), Some(root.join("home")), Some(root.join("copilot").join("session-state"))).unwrap();
        Sandbox { root, instance }
    }

    fn fixture(&self) -> PathBuf {
        self.root.join("prs").join("issues").join("example-paint.json")
    }

    fn write(&self, writes: bool, issues: &[Value]) {
        std::fs::write(self.fixture(), json!({ "writes": writes, "issues": issues, "comments": [] }).to_string()).unwrap();
    }

    fn read(&self) -> Value {
        // The stand-in replaces the file: it may be away for a moment.
        for _ in 0..50 {
            if let Some(value) = std::fs::read(self.fixture()).ok().and_then(|b| serde_json::from_slice(&b).ok()) {
                return value;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("no fixture");
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.root.join("prs").join("calls.log")).unwrap_or_default().lines().map(str::to_owned).collect()
    }

    fn start(&self, poll_secs: &str) -> Window {
        let text = |path: PathBuf| path.display().to_string();
        let (home, gh, prs) = (text(self.root.join("copilot")), text(self.root.join("bin").join(canvas_sys::host::exe_name("gh"))), text(self.root.join("prs")));
        let env = [("COPILOT_HOME", home.as_str()), ("ATELIER_FAKE_COPILOT", "1"), ("ATELIER_SELFTEST", "1"), ("ATELIER_GH", gh.as_str()), ("ATELIER_FAKE_PRS", prs.as_str()), ("ATELIER_SOURCE_POLL_SECS", poll_secs)];
        conn::spawn_service_exe(Path::new(env!("CARGO_BIN_EXE_atelier")), &self.instance, &env).unwrap();
        let deadline = Instant::now() + Duration::from_secs(30);
        // As a real window: only one that reads the factory's messages gets answers.
        let options = ConnOptions { caps: CAP_WORKS, ..Default::default() };
        let conn = loop {
            match conn::open(&ConnTarget::Local(self.instance.clone()), &options, &ClientSession::new()) {
                Ok(conn) => break conn,
                Err(error) => {
                    assert!(Instant::now() < deadline, "cannot connect: {error:#}");
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        };
        let mut window = Window { conn, snapshot: Snapshot::default(), answers: Vec::new() };
        let routing = json!({ "canvas": CANVAS, "groups": [{ "id": "g1", "name": "Paint", "folder": null }], "members": {}, "names": {}, "no_messages": [], "passive": [] });
        window.conn.tx.send(ClientMsg::Routing { json: routing.to_string() }).unwrap();
        window.todo(json!({ "op": "add_board", "name": "Work", "prefix": "WRK", "groups": ["g1"] }));
        window.until("the board", |s| s.todos.as_ref().is_some_and(|b| b.boards.len() == 1));
        window
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Ok(conn) = conn::try_connect(&self.instance) {
            let _ = conn.tx.send(ClientMsg::Shutdown);
            let deadline = Instant::now() + Duration::from_secs(15);
            while conn::service_answers(&self.instance) && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        for _ in 0..20 {
            if std::fs::remove_dir_all(&self.root).is_ok() || !self.root.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

impl Window {
    fn take(&mut self, wait: Duration) {
        match self.conn.rx.recv_timeout(wait) {
            Ok(ServiceMsg::Bus { json }) => self.snapshot = serde_json::from_str(&json).unwrap(),
            Ok(ServiceMsg::Works { json }) => {
                if let Ok(Msg::Answer { request, ok, message }) = serde_json::from_str(&json) {
                    self.answers.push((request, ok, message));
                }
            }
            Ok(ServiceMsg::Error { message, .. }) => panic!("the service refused: {message}"),
            _ => {}
        }
    }

    fn until(&mut self, what: &str, done: impl Fn(&Snapshot) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(40);
        while !done(&self.snapshot) {
            assert!(Instant::now() < deadline, "{what} did not come: {:?}", self.snapshot.sources);
            self.take(Duration::from_millis(200));
        }
    }

    fn todo(&self, op: Value) {
        self.conn.tx.send(ClientMsg::Bus { json: json!({ "action": "todos", "op": op }).to_string() }).unwrap();
    }

    /// A person's click; the service's words.
    fn op(&mut self, op: SourceOp) -> String {
        let request = uuid::Uuid::new_v4().to_string();
        self.conn.tx.send(ClientMsg::Bus { json: json!({ "action": "sources", "request": request, "op": op }).to_string() }).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some((_, ok, message)) = self.answers.iter().find(|(r, _, _)| *r == request) {
                assert!(ok, "{message}");
                return message.clone();
            }
            assert!(Instant::now() < deadline, "no answer");
            self.take(Duration::from_millis(200));
        }
    }

    fn connect(&mut self) -> String {
        self.op(SourceOp::Connect { kind: "github".into(), name: "Paint".into(), target: "example/paint".into(), board: "work".into() });
        self.until("the source", |s| line(s).is_some_and(|l| l.last_ms.is_some()));
        line(&self.snapshot).unwrap().id.clone()
    }
}

fn line(snapshot: &Snapshot) -> Option<&SourceSummary> {
    snapshot.sources.as_ref()?.first()
}

fn issue(number: u64, title: &str) -> Value {
    json!({
        "number": number, "title": title, "body": "The door is still grey.", "user": { "login": "ana" }, "state": "open", "state_reason": null, "labels": [], "comments": 0,
        "updated_at": "2026-12-01T10:00:00Z", "html_url": format!("https://github.com/example/paint/issues/{number}"),
    })
}

#[test]
fn a_board_is_connected_used_closed_and_told() {
    let sandbox = Sandbox::new();
    let mut pull = issue(3, "A pull request");
    pull["pull_request"] = json!({ "url": "https://api.github.com/repos/example/paint/pulls/3" });
    sandbox.write(true, &[issue(1, "Paint the door"), issue(2, "Paint the wall"), pull]);
    let mut window = sandbox.start("1");
    let source = window.connect();
    assert_eq!(line(&window.snapshot).unwrap().items, 2, "the pull request is none");
    window.op(SourceOp::Use { source: source.clone(), key: "1".into() });
    window.op(SourceOp::Use { source: source.clone(), key: "1".into() });
    window.until("the request", |s| s.todos.as_ref().is_some_and(|b| !b.todos.is_empty()) && line(s).is_some_and(|l| l.linked == 1));
    let book = window.snapshot.todos.clone().unwrap();
    assert_eq!((book.todos.len(), book.todos[0].title.as_str()), (1, "Paint the door"));
    assert_eq!(book.todos[0].requested_by.as_ref().unwrap().person, "ana");
    window.op(SourceOp::SetWriteBack { source, on: true });
    window.todo(json!({ "op": "done", "id": book.todos[0].id }));
    let deadline = Instant::now() + Duration::from_secs(40);
    while sandbox.read()["comments"].as_array().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "nothing was told: {:?}", sandbox.calls());
        window.take(Duration::from_millis(200));
    }
    // Some more passes: it is told once.
    let passes = |sandbox: &Sandbox| sandbox.calls().iter().filter(|c| c.contains("state=all")).count();
    let before = passes(&sandbox);
    while passes(&sandbox) < before + 3 {
        assert!(Instant::now() < deadline, "no further pass");
        window.take(Duration::from_millis(200));
    }
    let fixture = sandbox.read();
    assert_eq!((fixture["issues"][0]["state"].as_str(), fixture["issues"][0]["state_reason"].as_str()), (Some("closed"), Some("completed")));
    assert_eq!(fixture["comments"].as_array().unwrap().len(), 1);
    assert!(fixture["comments"][0][1]["body"].as_str().unwrap().starts_with("Done.\n\n<!-- atelier:"));
    let calls = sandbox.calls();
    assert_eq!((calls.iter().filter(|c| c.contains("PATCH")).count(), calls.iter().filter(|c| c.contains("POST")).count()), (1, 1), "{calls:?}");
    assert!(!calls.iter().any(|c| c.contains("REFUSED") || c.contains("grey") || c.contains("door")), "no text in an argument: {calls:?}");
}

#[test]
fn an_inbox_file_connects_nothing() {
    let sandbox = Sandbox::new();
    sandbox.write(true, &[issue(1, "Paint the door")]);
    let mut window = sandbox.start("1");
    let connect = json!({ "op": "connect", "kind": "github", "name": "Paint", "target": "example/paint", "board": "work" });
    let inbox = canvas_model::bus::inbox_dir(&sandbox.instance.home);
    std::fs::create_dir_all(&inbox).unwrap();
    for (name, event) in [
        ("a", json!({ "action": "sources", "op": connect })),
        ("b", json!({ "type": "sources", "data": { "action": "sources", "op": connect } })),
        ("c", json!({ "type": "canvas.sources", "data": connect })),
        ("d", json!({ "type": "canvas.intake", "data": connect })),
    ] {
        std::fs::write(inbox.join(format!("{name}.json")), event.to_string()).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(20);
    while std::fs::read_dir(&inbox).unwrap().count() > 0 {
        assert!(Instant::now() < deadline, "the inbox is not read");
        window.take(Duration::from_millis(200));
    }
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        window.take(Duration::from_millis(200));
    }
    assert_eq!(window.snapshot.sources, None);
    assert_eq!(window.snapshot.todos.as_ref().map(|b| b.todos.len()), Some(0));
    assert_eq!(sandbox.calls(), Vec::<String>::new());
}

#[test]
fn a_window_that_only_looks_causes_no_call() {
    let sandbox = Sandbox::new();
    sandbox.write(false, &[issue(1, "Paint the door"), issue(2, "Paint the wall")]);
    let mut window = sandbox.start("3600");
    let source = window.connect();
    let calls = sandbox.calls();
    let mut texts = 0;
    for id in 0..40u64 {
        let request: canvas_model::rpc::Request = if id % 2 == 0 {
            canvas_model::rpc::Request::SourceTickets { canvas: CANVAS.into(), source: source.clone() }
        } else {
            canvas_model::rpc::Request::SourceTicket { canvas: CANVAS.into(), source: source.clone(), key: "1".into() }
        };
        window.conn.tx.send(ClientMsg::Rpc { id: 7_000 + id, json: serde_json::to_string(&request).unwrap() }).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            assert!(Instant::now() < deadline, "no answer");
            if let Ok(ServiceMsg::RpcReply { id: got, json }) = window.conn.rx.recv_timeout(Duration::from_millis(200))
                && got == 7_000 + id
            {
                assert!(json.contains("Paint the door"), "{json}");
                texts += usize::from(json.contains("grey"));
                break;
            }
        }
    }
    assert_eq!(texts, 20, "the list has no texts, the ticket has");
    assert_eq!(sandbox.calls(), calls);
}
