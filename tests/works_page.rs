//! The factory page with the real service and the stand-in agent, from the
//! approval to "Good": everything goes through the window's connection, and
//! what a person sees is what the page says. No real agent program can start:
//! the factory names the stand-in by its full path.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use canvas_common::paths::Instance;
use canvas_common::protocol::{CAP_WORKS, ClientMsg, ServiceMsg};
use canvas_core::conn::{self, ClientSession, Conn, ConnOptions, ConnTarget};
use canvas_model::works::{FactoryPage, Msg, NeedKind, PageSource, RunState, WorksPage, key};
use serde_json::{Value, json};

const EXE: &str = env!("CARGO_BIN_EXE_atelier");
const CANVAS: &str = "c0000000-0000-0000-0000-000000000002";

struct Sandbox {
    root: PathBuf,
    instance: Instance,
}

impl Sandbox {
    fn new() -> Self {
        let id = uuid::Uuid::new_v4();
        let root = std::env::temp_dir().join(format!("cc-works-page-{id}"));
        for dir in [root.join("home"), root.join("copilot").join("session-state"), root.join("bin"), root.join("Paint app").join(".canvas")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let instance = Instance::new(Some(format!("page{}", &id.simple().to_string()[..8])), Some(root.join("home")), Some(root.join("copilot").join("session-state"))).unwrap();
        Sandbox { root, instance }
    }

    /// The service, and a window that shows factory pages.
    fn start(&self, worker: &Value) -> Window {
        let (copilot, worker) = (self.root.join("copilot").display().to_string(), worker.to_string());
        let env = [("COPILOT_HOME", copilot.as_str()), ("ATELIER_FAKE_COPILOT", "1"), ("ATELIER_SELFTEST", "1"), ("ATELIER_FAKE_WORKER", worker.as_str())];
        conn::spawn_service_exe(Path::new(EXE), &self.instance, &env).unwrap();
        let end = Instant::now() + Duration::from_secs(60);
        let options = ConnOptions { caps: CAP_WORKS, ..ConnOptions::default() };
        loop {
            match conn::open(&ConnTarget::Local(self.instance.clone()), &options, &ClientSession::new()) {
                Ok(conn) => return Window { conn, page: WorksPage::default(), answers: Vec::new(), requests: 0 },
                Err(e) => assert!(Instant::now() < end, "no service: {e:#}"),
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Ok(conn) = conn::try_connect(&self.instance) {
            let _ = conn.tx.send(ClientMsg::Shutdown);
            // The connection stays until the service has read it.
            let end = Instant::now() + Duration::from_secs(15);
            while conn::service_answers(&self.instance) && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        for _ in 0..100 {
            if std::fs::remove_dir_all(&self.root).is_ok() || !self.root.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

struct Window {
    conn: Conn,
    page: WorksPage,
    answers: Vec<(String, bool, String)>,
    requests: u32,
}

impl Window {
    fn take(&mut self) {
        let Ok(message) = self.conn.rx.recv_timeout(Duration::from_millis(100)) else { return };
        if let ServiceMsg::Works { json } = message {
            match serde_json::from_str(&json).unwrap() {
                Msg::Page(page) => self.page = page,
                Msg::Answer { request, ok, message } => self.answers.push((request, ok, message)),
                Msg::Unknown => {}
            }
        }
    }

    fn until<T>(&mut self, what: &str, found: impl Fn(&WorksPage) -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            if let Some(found) = found(&self.page) {
                return found;
            }
            assert!(Instant::now() < end, "timed out: {what}\nanswers: {:?}\npage: {}", self.answers, serde_json::to_string_pretty(&self.page).unwrap());
            self.take();
        }
    }

    fn factory<T>(&mut self, what: &str, found: impl Fn(&FactoryPage) -> Option<T>) -> T {
        self.until(what, |page| found(page.factories.iter().find(|one| one.group == "g1")?))
    }

    fn send(&self, value: Value) {
        self.conn.tx.send(ClientMsg::Bus { json: value.to_string() }).unwrap();
    }

    /// One operation of the page, and its one answer.
    fn op(&mut self, op: Value) -> (bool, String) {
        self.requests += 1;
        let request = format!("click-{}", self.requests);
        self.send(json!({ "action": "works", "request": request, "op": op }));
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            if let Some((_, ok, message)) = self.answers.iter().find(|answer| answer.0 == request) {
                return (*ok, message.clone());
            }
            assert!(Instant::now() < end, "no answer to {op}");
            self.take();
        }
    }
}

#[test]
fn from_the_approval_on_the_page_to_good() {
    let sandbox = Sandbox::new();
    let program = sandbox.root.join("bin").join(format!("claude{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(EXE, &program).unwrap();
    let folder = sandbox.root.join("Paint app");
    // The first plan has one step, and the plan after it has no more.
    let plan = json!({
        "append": sandbox.root.join("plans").display().to_string(),
        "reports": [
            { "result": "done", "line": "One step.", "steps": [{ "title": "Paint the fence", "text": "Use the blue paint.", "parent": "PNT-001" }] },
            { "result": "done", "line": "Nothing more.", "steps": [] },
        ],
    });
    // It does not say that its work is easy to undo, so the person is asked.
    let build = json!({ "append": sandbox.root.join("builds").display().to_string(), "report": { "result": "done", "line": "The fence is blue." } });
    // JSON is YAML too, and quotes a path of Windows.
    let agent = |name: &str| json!({ "program": program.display().to_string(), "args": ["-p", name] });
    let file = format!("name: Paint app\nagents:\n  planner: {}\n  builder: {}\nplanner: {{ agent: planner, min_gap: 1s }}\nstages:\n  - {{ id: build, name: Build, agent: builder, limit: 1 }}\n", agent("plan"), agent("build"));
    std::fs::write(folder.join(".canvas").join("factory.yaml"), file).unwrap();

    let mut window = sandbox.start(&json!({ "of": { "plan": plan, "build": build } }));
    let routing = json!({ "canvas": CANVAS, "groups": [{ "id": "g1", "name": "Paint", "folder": folder.display().to_string() }], "members": {}, "names": {}, "no_messages": [], "passive": [] });
    window.conn.tx.send(ClientMsg::Routing { json: routing.to_string() }).unwrap();
    window.send(json!({ "action": "todos", "op": { "op": "add_board", "name": "Paint", "prefix": "PNT", "parent": null, "groups": ["g1"], "x": null, "y": null } }));

    // A round needs no factory.
    window.until("the group", |page| page.factories.first().map(|_| ()));
    let factory = key(CANVAS, "g1");
    let (ok, message) = window.op(json!({ "op": "round_start", "factory": factory, "title": "First look" }));
    assert!(ok, "{message}");
    let round = window.factory("the round", |page| page.rounds.iter().find(|round| round.title == "First look").cloned());
    let (ok, message) = window.op(json!({ "op": "round_end", "factory": factory, "round": round.id }));
    assert!(ok, "{message}");
    window.factory("the end of the round", |page| page.rounds.is_empty().then_some(()));

    // The group shows what its file asks for, and nothing runs before a yes.
    let offer = window.until("the file on the page", |page| page.unconnected.iter().find(|one| one.group == "g1" && !one.fingerprint.is_empty()).cloned());
    assert!(offer.parts.iter().any(|part| part.contains("builder") && part.contains("claude")), "{:?}", offer.parts);
    assert!(!window.op(json!({ "op": "connect", "group": "g1", "fingerprint": "another file" })).0, "only what the person saw");
    // A file in the inbox of the bus is nobody's yes.
    let inbox = canvas_model::bus::inbox_dir(&sandbox.instance.home);
    std::fs::create_dir_all(&inbox).unwrap();
    let forged = json!({ "action": "works", "request": "forged", "op": { "op": "connect", "group": "g1", "fingerprint": offer.fingerprint } });
    std::fs::write(inbox.join("forged.json"), forged.to_string()).unwrap();
    let end = Instant::now() + Duration::from_secs(20);
    while std::fs::read_dir(&inbox).unwrap().count() > 0 {
        assert!(Instant::now() < end, "the inbox is not read");
        window.take();
    }
    let end = Instant::now() + Duration::from_secs(2);
    while Instant::now() < end {
        window.take();
    }
    assert_eq!(window.factory("the plain group", |page| Some(page.source)), PageSource::Group);
    assert!(!sandbox.root.join("plans").exists());

    let (ok, message) = window.op(json!({ "op": "connect", "group": "g1", "fingerprint": offer.fingerprint }));
    assert!(ok, "{message}");
    window.factory("the factory", |page| (page.source == PageSource::Engine && page.state == RunState::Idle && page.name == "Paint app").then_some(()));
    assert!(window.page.unconnected.is_empty());

    let (ok, message) = window.op(json!({ "op": "tell", "factory": factory, "kind": "task", "text": "Make the fence blue" }));
    assert!(ok, "{message}");
    // Planned, built, and asked: the worker's own word is not enough.
    let ask = window.factory("the question", |page| page.needs.iter().find(|need| need.kind == NeedKind::Decide).cloned());
    assert!(ask.title.contains("Paint the fence") && ask.reason.contains("The fence is blue.") && ask.choices[0] == "Accept", "{ask:?}");
    let answer = |rev: u64| json!({ "op": "answer", "factory": factory, "need": ask.id, "rev": rev, "choice": 0 });
    assert!(!window.op(answer(ask.rev + 1)).0, "it is not the question that the person saw");
    let (ok, message) = window.op(answer(ask.rev));
    assert!(ok, "{message}");

    // The answer reached the engine: the step is closed and the request is ready.
    let ready = window.factory("the result", |page| page.ready.iter().find(|one| one.id == "PNT-001").cloned());
    assert_eq!(ready.title, "Make the fence blue");
    window.factory("an empty list of questions", |page| page.needs.is_empty().then_some(()));
    window.send(json!({ "action": "todos", "op": { "op": "verdict", "id": ready.id, "verdict": "good" } }));
    window.factory("the end of the request", |page| (page.ready.is_empty() && page.requests.is_empty()).then_some(()));
    let starts = |name: &str| std::fs::read_to_string(sandbox.root.join(name)).unwrap_or_default().lines().count();
    assert_eq!(starts("builds"), 1, "one step, one run");
}
