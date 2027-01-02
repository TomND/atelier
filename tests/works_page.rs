//! The factory page with the real service and the stand-in agent, from the
//! approval to "Good": everything goes through the window's connection, and
//! what a person sees is what the page says. No real agent program can start:
//! the factory names the stand-in by its full path.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use canvas_common::paths::Instance;
use canvas_common::protocol::{CAP_WORKS, ClientMsg, LaunchKind, ServiceMsg};
use canvas_core::conn::{self, ClientSession, Conn, ConnOptions, ConnTarget};
use canvas_core::remote::RemoteBackend;
use canvas_model::rpc::Backend;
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
        let env = [("COPILOT_HOME", copilot.as_str()), ("ATELIER_FAKE_COPILOT", "1"), ("ATELIER_SELFTEST", "1"), ("ATELIER_FAKE_WORKER", worker.as_str()), ("ATELIER_LISTEN", "127.0.0.1:0")];
        conn::spawn_service_exe(Path::new(EXE), &self.instance, &env).unwrap();
        self.window()
    }

    /// One more window of the service that runs.
    fn window(&self) -> Window {
        self.window_at(&ConnTarget::Local(self.instance.clone()))
    }

    fn window_at(&self, target: &ConnTarget) -> Window {
        let end = Instant::now() + Duration::from_secs(60);
        let options = ConnOptions { caps: CAP_WORKS, ..ConnOptions::default() };
        loop {
            match conn::open(target, &options, &ClientSession::new()) {
                Ok(conn) => return Window { conn, page: WorksPage::default(), answers: Vec::new() },
                Err(e) => assert!(Instant::now() < end, "no service: {e:#}"),
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// What a window tells of its canvas: one group with a folder.
fn routing(canvas: &str, group: &str, name: &str, folder: &Path) -> String {
    json!({ "canvas": canvas, "groups": [{ "id": group, "name": name, "folder": folder.display().to_string() }], "members": {}, "names": {}, "no_messages": [], "passive": [] }).to_string()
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
        self.ask(json!({ "action": "works", "op": op }))
    }

    /// An operation that the service must take.
    fn does(&mut self, op: Value) -> String {
        let (ok, message) = self.op(op.clone());
        assert!(ok, "{op}: {message}");
        message
    }

    /// A change of a todo from the page of `canvas`, and its answer.
    fn todo(&mut self, canvas: &str, op: Value) -> (bool, String) {
        self.ask(json!({ "action": "todos", "canvas": canvas, "op": op }))
    }

    fn ask(&mut self, mut op: Value) -> (bool, String) {
        let request = format!("click-{}", uuid::Uuid::new_v4().simple());
        op["request"] = request.as_str().into();
        self.send(op.clone());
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
fn factory_agent_reserves_the_simulator_in_the_same_turn_without_a_request() {
    use canvas_common::protocol::{AgentLaunch, Input, Key};
    let sandbox = Sandbox::new();
    let folder = sandbox.root.join("Paint app");
    let program = sandbox.root.join("bin").join(format!("copilot{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(EXE, &program).unwrap();
    let run = json!({"program":[program,"-p","preview"]});
    let file = format!("name: Guide\nagents:\n  writer: {{program: copilot}}\nresources:\n  - {{id: rig, name: Simulator}}\nloops:\n  - {{id: preview, kind: watcher, why: Test the guide., every: 24h, uses: [rig], run: {run}}}\n");
    std::fs::write(folder.join(".canvas/factory.yaml"), file).unwrap();
    let home = sandbox.root.join("copilot");
    let env = [("ATELIER_COPILOT", program.to_str().unwrap()), ("COPILOT_HOME", home.to_str().unwrap()), ("ATELIER_FAKE_COPILOT", "1"), ("ATELIER_SELFTEST", "1"), ("ATELIER_FAKE_WORKER", r#"{"sleep_ms":60000}"#), ("ATELIER_FAKE_LEAD", sandbox.instance.home.to_str().unwrap())];
    conn::spawn_service_exe(Path::new(EXE), &sandbox.instance, &env).unwrap();
    let mut window = sandbox.window();
    window.conn.tx.send(ClientMsg::Routing { json: routing(CANVAS, "g1", "Guide", &folder) }).unwrap();
    let fingerprint = window.until("offer", |p| p.unconnected.first().map(|u| u.fingerprint.clone()));
    window.does(json!({"op":"connect","group":"g1","fingerprint":fingerprint}));
    let id = window.factory("terminal lead", |p| p.chat.terminal.then(|| p.chat.session.clone()));
    window.does(json!({"op":"loop","factory":key(CANVAS,"g1"),"id":"preview","act":"run"}));
    window.factory("the simulator in use", |p| (p.runs_total > 0).then_some(()));
    let launch = AgentLaunch { agent: "copilot".into(), ..Default::default() };
    let start = Instant::now();
    window.conn.tx.send(ClientMsg::Launch { id: id.clone(), kind: LaunchKind::Agent(Box::new(launch)), cwd: folder.display().to_string(), cols: 110, rows: 30 }).unwrap();
    let wait = |needle: &str| {
        let until = Instant::now() + Duration::from_secs(30);
        let mut screen = canvas_core::app::TermView::default();
        while Instant::now() < until {
            match window.conn.rx.recv_timeout(Duration::from_millis(100)) {
                Ok(ServiceMsg::Terminals(list)) if needle == "Fake Copilot" && list.iter().any(|t| t.id == id && t.alive) => {
                    window.conn.tx.send(ClientMsg::Subscribe { ids: vec![id.clone()] }).unwrap();
                }
                Ok(ServiceMsg::Frame8(f)) if f.id == id => {
                    screen.apply8(f);
                    if screen.lines.iter().flatten().map(|r| r.text.as_str()).collect::<String>().contains(needle) { return; }
                }
                Ok(ServiceMsg::Error { message, .. }) => panic!("{message}"),
                _ => {}
            }
        }
        panic!("No terminal frame for {needle}: {:?}\n{}", screen.lines.iter().flatten().map(|r| &r.text).collect::<Vec<_>>(), std::fs::read_to_string(sandbox.instance.log_path()).unwrap_or_default());
    };
    wait("Fake Copilot");
    let cold = start.elapsed();
    let sent = Instant::now();
    window.conn.tx.send(ClientMsg::Input { id: id.clone(), input: Input::Paste("Pause all simulator work until I say".into()) }).unwrap();
    wait("Pause all simulator");
    eprintln!("Launch to screen: {cold:?}; Send to terminal echo: {:?}", sent.elapsed());
    std::thread::sleep(Duration::from_millis(canvas_common::protocol::SUBMIT_AFTER_PASTE_MS).saturating_sub(sent.elapsed()));
    window.conn.tx.send(ClientMsg::Input { id: id.clone(), input: Input::Key { key: Key::Enter, mods: 0 } }).unwrap();
    wait("Claimed rig until release");
    window.factory("the worker exited and the reservation remains", |p| (p.runs_total == 0 && p.resources.iter().any(|r| r.id == "rig" && r.yours_until_ms == u64::MAX) && p.requests.is_empty() && p.chat.activity.iter().any(|a| a.session == id && a.ok && a.action.contains("rig"))).then_some(()));
}

#[test]
fn factory_lead_terminal_runs_the_interactive_stand_in_with_live_context() {
    use canvas_common::protocol::{AgentLaunch, Input, Key};
    let sandbox = Sandbox::new();
    let folder = sandbox.root.join("Paint app");
    let program = sandbox.root.join("bin").join(format!("copilot{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(EXE, &program).unwrap();
    let config = folder.join(".canvas/factory.yaml");
    std::fs::write(&config, "name: Digest\nagents:\n  writer: {program: copilot}\nrules: [guide.md]\n").unwrap();
    std::fs::write(folder.join("guide.md"), "Check the headings.").unwrap();
    let home = sandbox.root.join("copilot");
    let env = [("ATELIER_COPILOT", program.to_str().unwrap()), ("COPILOT_HOME", home.to_str().unwrap()), ("ATELIER_FAKE_COPILOT", "1"), ("ATELIER_FAKE_HISTORY", "1"), ("ATELIER_SELFTEST", "1")];
    conn::spawn_service_exe(Path::new(EXE), &sandbox.instance, &env).unwrap();
    let mut window = sandbox.window();
    window.conn.tx.send(ClientMsg::Routing { json: routing(CANVAS, "g1", "Digest", &folder) }).unwrap();
    let fingerprint = window.until("offer", |p| p.unconnected.first().map(|u| u.fingerprint.clone()));
    window.does(json!({"op":"connect","group":"g1","fingerprint":fingerprint}));
    let id = window.factory("terminal lead", |p| p.chat.terminal.then(|| p.chat.session.clone()));
    let launch = AgentLaunch { agent: "copilot".into(), prompt: Some("Review the draft".into()), ..Default::default() };
    window.conn.tx.send(ClientMsg::Launch { id: id.clone(), kind: LaunchKind::Agent(Box::new(launch)), cwd: folder.display().to_string(), cols: 100, rows: 30 }).unwrap();
    let context = folder.join(".canvas/lead/CONTEXT.md");
    let events = home.join("session-state").join(&id).join("events.jsonl");
    let wait = |what: &str, check: &dyn Fn() -> bool| {
        let end = Instant::now() + Duration::from_secs(30);
        while !check() {
            assert!(Instant::now() < end, "{what}: {}", std::fs::read_to_string(sandbox.instance.log_path()).unwrap_or_default());
            std::thread::sleep(Duration::from_millis(100));
        }
    };
    wait("interactive fake session", &|| events.exists() && std::fs::read_to_string(&context).is_ok_and(|s| s.contains("Check the headings.")));
    let initial = std::fs::read_to_string(&events).unwrap();
    let factory = key(CANVAS, "g1");
    window.does(json!({"op":"feedback","factory":factory,"post":{"kind":"start","item":{"kind":"report","id":"report-1","title":"Digest"},"note":{"reaction":"comment","text":"Compare the weekly totals"}}}));
    let thread = window.factory("feedback on the owner page", |p| p.feedback.first().cloned());
    let full = window.does(json!({"op":"feedback_read", "factory":factory, "id":thread.id, "rev":thread.rev}));
    assert_eq!(serde_json::from_str::<canvas_model::works::feedback::Thread>(&full).unwrap(), thread);
    wait("lead notified without copying the owner's comment to the project", &|| std::fs::read_to_string(&context).is_ok_and(|s| s.contains(&thread.id) && !s.contains("Compare the weekly totals")));
    let reply = canvas_agents::prs_cli::ask_from(&sandbox.instance.home, "works.decide", &id,
        json!({"factory":factory,"decision":{"op":"feedback_answer","id":thread.id,"rev":thread.rev,"acted":true,"text":"Added the comparison. report:report-2"}})).unwrap().unwrap();
    assert!(reply.ok, "{}", reply.message);
    window.factory("lead answered the exact thread", |p| p.feedback.iter().find(|t| t.id == thread.id && t.notes.len() == 2 && t.notes[1].lead && t.notes[1].note.text == "Added the comparison. report:report-2" && t.proof == "report:report-2").map(|_| ()));
    assert!(!window.op(json!({"op":"feedback_read", "factory":factory, "id":thread.id, "rev":thread.rev})).0);
    std::fs::write(folder.join("guide.md"), "Check the introduction.").unwrap();
    wait("refresh without input", &|| std::fs::read_to_string(&context).is_ok_and(|s| s.contains("Check the introduction.")));
    assert_eq!(std::fs::read_to_string(&events).unwrap(), initial);
    let answer = canvas_agents::prs_cli::ask_from(&sandbox.instance.home, "works.request", &id,
        json!({"factory":key(CANVAS,"g1"),"text":"Keep the heading short."})).unwrap().unwrap();
    assert!(answer.ok, "{}", answer.message);
    wait("terminal actions attributed", &|| std::fs::read_to_string(sandbox.instance.log_path()).is_ok_and(|s| s.contains("done by the factory lead for the owner")));
    for input in [Input::Paste("Second message".into()), Input::Key { key: Key::Enter, mods: 0 }] {
        window.conn.tx.send(ClientMsg::Input { id: id.clone(), input }).unwrap();
        std::thread::sleep(Duration::from_millis(canvas_common::protocol::SUBMIT_AFTER_PASTE_MS));
    }
    wait("real terminal took Enter", &|| std::fs::read_to_string(&events).is_ok_and(|s| s.len() > initial.len()));
    assert!(folder.join(".canvas/lead/MEMORY.md").is_file());
    std::fs::write(folder.join(".canvas/lead/MEMORY.md"), "Keep this decision.").unwrap();
    window.conn.tx.send(ClientMsg::Input { id: id.clone(), input: Input::Raw(vec![3]) }).unwrap();
    wait("provider released its history", &|| !std::fs::read_dir(events.parent().unwrap()).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with("inuse.")));
    // The provider drops its file before the host reaps its PTY. A Launch
    // while the host still sees a live terminal only reattaches to that PTY.
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        assert!(Instant::now() < deadline, "no terminal exit from the host");
        match window.conn.rx.recv_timeout(Duration::from_millis(100)) {
            Ok(ServiceMsg::Terminals(list)) if list.iter().any(|t| t.id == id && !t.alive) => break,
            Ok(ServiceMsg::Error { message, .. }) => panic!("{message}"),
            _ => {}
        }
    }
    window.conn.tx.send(ClientMsg::Shutdown).unwrap();
    wait("service stopped", &|| !conn::service_answers(&sandbox.instance));
    drop(window);
    conn::spawn_service_exe(Path::new(EXE), &sandbox.instance, &env).unwrap();
    let mut window = sandbox.window();
    window.conn.tx.send(ClientMsg::Routing { json: routing(CANVAS, "g1", "Digest", &folder) }).unwrap();
    window.factory("lead after restart", |p| (p.chat.terminal && p.chat.session == id).then_some(()));
    window.factory("resolved thread survived restart", |p| p.feedback.iter().find(|t| t.id == thread.id && t.state == canvas_model::works::feedback::State::Acted).map(|_| ()));
    let resume = AgentLaunch { agent: "copilot".into(), resume: true, ..Default::default() };
    window.conn.tx.send(ClientMsg::Launch { id: id.clone(), kind: LaunchKind::Agent(Box::new(resume)), cwd: folder.display().to_string(), cols: 80, rows: 22 }).unwrap();
    wait("same terminal history on resume", &|| std::fs::read_to_string(&events).is_ok_and(|s| s.matches("session.start").count() == 2));
    assert!(std::fs::read_to_string(&context).unwrap().contains("Keep this decision."));
    assert_eq!(std::fs::read_to_string(events).unwrap().matches("user.message").count(), 1);
    assert!(std::fs::read_to_string(sandbox.instance.log_path()).unwrap().contains(&format!("terminal {id}: copilot resume")));
}

#[test]
fn factory_chat_streams_and_resumes_without_creating_board_work() {
    let sandbox = Sandbox::new();
    let program = sandbox.root.join("bin").join(format!("claude{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(EXE, &program).unwrap();
    let folder = sandbox.root.join("Paint app");
    let agent = json!({"program":program,"args":["-p","overview"]});
    let yaml = format!("name: Weekly digest\nagents:\n  writer: {agent}\nchat: writer\nrules: [guide.md]\n");
    std::fs::write(folder.join("guide.md"), "Review before sharing.").unwrap();
    std::fs::create_dir_all(folder.join(".canvas/lead")).unwrap();
    let memory = folder.join(".canvas/lead/MEMORY.md");
    std::fs::write(&memory, "Use the short edition.").unwrap();
    std::fs::write(folder.join(".canvas/lead/layout.md"), "Two columns.").unwrap();
    std::fs::write(folder.join(".canvas/factory.yaml"), yaml).unwrap();
    let starts = sandbox.root.join("starts");
    let release = sandbox.root.join("finish-turn");
    let worker = json!({"of":{"overview":{"append":starts,"print":"First paragraph", "wait_for":release, "reports":[{"result":"done","line":"Draft ready"},{"result":"done","line":"Reviewed"}]}}});
    let mut window = sandbox.start(&worker);
    let route = || ClientMsg::Routing { json: routing(CANVAS, "g1", "Digest", &folder) };
    window.conn.tx.send(route()).unwrap();
    let fingerprint = window.until("the offer", |page| page.unconnected.first().map(|u| u.fingerprint.clone()));
    window.does(json!({"op":"connect","group":"g1","fingerprint":fingerprint}));
    let factory = key(CANVAS, "g1");
    let turn = |text: &str| json!({"op":"tell","factory":factory,"kind":"chat","text":text});
    window.factory("chat available", |p| (p.chat.agent == "writer").then_some(()));
    assert!(!starts.exists(), "reading starts nothing");
    let send = json!({"action":"works","request":"one-turn","op":turn("What is ready?"),"lead_context":"Queue · step PA-032"});
    window.send(send.clone());
    window.send(send);
    window.factory("live partial reply", |p| (p.chat.partial.contains("First paragraph") && p.chat.turns.len() == 1).then_some(()));
    let (ok, why) = window.op(turn("Overlap"));
    assert!(!ok && why.contains("still answering"), "{why}");
    let config = folder.join(".canvas/factory.yaml");
    let old = std::fs::read_to_string(&config).unwrap();
    std::fs::write(&config, format!("{old}\n# new edition\n")).unwrap();
    std::fs::write(release, "finish").unwrap();
    window.factory("the first answer", |p| (p.chat.turns.first()?.answer == "Draft ready").then_some(()));
    window.factory("file change recorded with the turn", |p| p.chat.turns.first()?.actions.iter().any(|a| a.contains("factory.yaml")).then_some(()));
    window.conn.tx.send(ClientMsg::Shutdown).unwrap();
    let deadline = Instant::now() + Duration::from_secs(15);
    while conn::service_answers(&sandbox.instance) {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(100));
    }
    drop(window);
    let mut window = sandbox.start(&worker);
    window.conn.tx.send(route()).unwrap();
    window.factory("history after restart", |p| (p.chat.turns.first()?.answer == "Draft ready").then_some(()));
    std::fs::write(&memory, "Use the long edition.").unwrap();
    window.does(turn("Review that"));
    window.factory("second answer", |p| (p.chat.turns.get(1)?.answer == "Reviewed" && p.requests.is_empty() && p.queue.is_empty()).then_some(()));
    assert_eq!(std::fs::read_to_string(starts).unwrap().lines().count(), 2);
    let runs = canvas_agents::works::dir(&sandbox.instance.home, &factory).join("runs");
    let mut sessions = Vec::new();
    for run in std::fs::read_dir(runs).unwrap().flatten() {
        let dir = run.path();
        let Ok(text) = std::fs::read_to_string(dir.join("prompt.md")) else { continue };
        assert!(text.contains("Review before sharing.") && text.contains("What is ready?"));
        if !text.contains("Review that") { assert!(text.contains("The owner looks at: Queue · step PA-032")); }
        for required in ["factory lead", "chat: writer", "Two columns.", "\"brief\"", "\"health\"", "\"results\""] {
            assert!(text.contains(required), "missing {required} in {text}");
        }
        assert!(text.contains(if text.contains("Review that") { "Use the long edition." } else { "Use the short edition." }));
        if text.contains("Review that") { assert!(text.contains("Draft ready")); }
        let spec: Value = serde_json::from_slice(&std::fs::read(dir.join("run.json")).unwrap()).unwrap();
        sessions.push(spec["conversation"].as_str().unwrap().to_owned());
    }
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[0], sessions[1]);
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
            { "result": "done", "line": "One step.", "steps": [{ "title": "Paint the fence", "text": "Use the blue paint.", "parent": "PNT-001" }, { "title": "Paint the gate", "text": "The same paint.", "parent": "PNT-001" }] },
            { "result": "done", "line": "Nothing more.", "steps": [] },
        ],
    });
    // It says that its work is not easy to undo, so the person is asked.
    let build = json!({ "append": sandbox.root.join("builds").display().to_string(), "report": { "result": "done", "line": "The fence is blue.", "proof": [{ "kind": "file", "target": ".canvas/factory.yaml" }], "hint": { "undo": false } } });
    // JSON is YAML too, and quotes a path of Windows.
    let agent = |name: &str| json!({ "program": program.display().to_string(), "args": ["-p", name] });
    let file = format!("name: Paint app\nagents:\n  planner: {}\n  builder: {}\nplanner: {{ agent: planner, min_gap: 1s }}\nstages:\n  - {{ id: build, name: Build, agent: builder, limit: 1 }}\n", agent("plan"), agent("build"));
    std::fs::write(folder.join(".canvas").join("factory.yaml"), file).unwrap();

    let mut window = sandbox.start(&json!({ "of": { "plan": plan, "build": build } }));
    window.conn.tx.send(ClientMsg::Routing { json: routing(CANVAS, "g1", "Paint", &folder) }).unwrap();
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
    let question = |window: &mut Window, step: &str| window.factory("the question", |page| page.needs.iter().find(|need| need.kind == NeedKind::Decide && need.title.contains(step)).cloned());
    let ask = question(&mut window, "Paint the fence");
    assert!(ask.title.contains("Paint the fence") && ask.reason.contains("The fence is blue.") && ask.choices[0] == "Accept", "{ask:?}");
    let answer = |need: &str, rev: u64| json!({ "op": "answer", "factory": factory, "need": need, "rev": rev, "choice": 0 });
    assert!(!window.op(answer(&ask.id, ask.rev + 1)).0, "it is not the question that the person saw");
    let (ok, message) = window.op(answer(&ask.id, ask.rev));
    assert!(ok, "{message}");
    let ask = question(&mut window, "Paint the gate");
    let (ok, message) = window.op(answer(&ask.id, ask.rev));
    assert!(ok, "{message}");

    // The answers reached the engine: the steps are closed and the request is ready.
    let ready = window.factory("the result", |page| page.ready.iter().find(|one| one.id == "PNT-001").cloned());
    assert_eq!(ready.title, "Make the fence blue");
    window.factory("an empty list of questions", |page| page.needs.is_empty().then_some(()));
    window.send(json!({ "action": "todos", "op": { "op": "verdict", "id": ready.id, "verdict": "good" } }));
    window.factory("the end of the request", |page| (page.ready.is_empty() && page.requests.is_empty()).then_some(()));
    let starts = |name: &str| std::fs::read_to_string(sandbox.root.join(name)).unwrap_or_default().lines().count();
    assert_eq!(starts("builds"), 2, "one run for each step");
}

/// Who is at the other end decides: the window on this computer and a paired
/// device are the person, a connection that names no program may only do what
/// is safe, and what an agent started is an agent.
#[test]
fn only_a_known_person_gives_power() {
    let sandbox = Sandbox::new();
    let program = |name: &str| {
        let path = sandbox.root.join("bin").join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        std::fs::copy(EXE, &path).unwrap();
        path.display().to_string()
    };
    let (agent, other) = (program("claude"), program("paintd"));
    let folder = sandbox.root.join("Paint app");
    std::fs::write(folder.join(".canvas").join("factory.yaml"), yaml(Path::new(&agent), ["one", "two"])).unwrap();
    // Two programs in terminals of the service press "Resume" as a window does.
    let press = |name: &str, line: Value| {
        let (home, sessions) = (sandbox.root.join("home"), sandbox.root.join("copilot").join("session-state"));
        json!({ "press": { "instance": sandbox.instance.name, "home": home, "sessions": sessions, "line": line, "to": sandbox.root.join(name) } })
    };
    let factory = key(CANVAS, "g1");
    let op = |act: &str| json!({ "op": "control", "factory": factory, "act": { "do": act } });
    let line = |request: &str| json!({ "action": "works", "request": request, "op": op("resume") });
    let worker = json!({ "of": { "agent-presses": press("agent.json", line("by-agent")), "other-presses": press("other.json", line("by-other")) } });
    let mut window = sandbox.start(&worker);
    window.conn.tx.send(ClientMsg::Routing { json: routing(CANVAS, "g1", "Paint", &folder) }).unwrap();
    window.send(json!({ "action": "todos", "op": { "op": "add_board", "name": "Paint", "prefix": "PNT", "parent": null, "groups": ["g1"], "x": null, "y": null } }));
    let offer = window.until("the file on the page", |page| page.unconnected.iter().find(|one| one.group == "g1" && !one.fingerprint.is_empty()).cloned());

    // `--remote loopback`: the common token over TCP.
    let port = conn::listening_port(&sandbox.instance).expect("it listens");
    let mut loopback = sandbox.window_at(&ConnTarget::Loopback(sandbox.instance.clone()));
    let refused = |window: &mut Window, op: Value| {
        let (ok, message) = window.op(op.clone());
        assert!(!ok && message.contains("on the computer where Atelier runs") && message.contains("paired"), "{op}: {message}");
    };
    let connect = json!({ "op": "connect", "group": "g1", "fingerprint": offer.fingerprint });
    refused(&mut loopback, connect.clone());
    refused(&mut loopback, json!({ "op": "example", "group": "g1", "id": "todo-bot" }));
    // Its page says so before a press.
    loopback.until("the page of a window that cannot decide", |page| page.look_only.then_some(()));
    assert!(!window.page.look_only);
    window.does(connect);
    window.factory("the factory", |page| (page.source == PageSource::Engine && page.state == RunState::Idle).then_some(()));
    // Less work is always allowed, and only a known person goes on after it.
    // For todos of a factory it is a program: it proposes.
    loopback.does(op("pause"));
    refused(&mut loopback, op("resume"));
    window.does(op("resume"));
    let add = |title: &str| json!({ "op": "add", "board": "PNT", "title": title, "status": "backlog", "level": "step" });
    let (ok, why) = loopback.todo(CANVAS, json!({ "op": "add", "board": "PNT", "title": "Over TCP", "status": "backlog", "level": "request" }));
    assert!(ok, "{why}");
    // The answer comes before the book is on the disk.
    let end = Instant::now() + Duration::from_secs(20);
    let made = loop {
        let book: Value = std::fs::read(canvas_agents::todos_cli::book_path(&sandbox.instance.home, CANVAS)).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        if let Some(made) = book["todos"].as_array().into_iter().flatten().find(|todo| todo["title"] == "Over TCP") {
            break made.clone();
        }
        assert!(Instant::now() < end, "it is not in the book: {book}");
        std::thread::sleep(Duration::from_millis(100));
    };
    assert_eq!((made["status"].as_str(), made["created_by"]["kind"].as_str()), (Some("proposed"), Some("bot")), "{made}");
    let (ok, why) = loopback.todo(CANVAS, json!({ "op": "accept", "id": made["id"] }));
    assert!(!ok && why.contains("decide this in a window of Atelier"), "{why}");
    loopback.does(op("stop_now"));
    refused(&mut loopback, op("resume"));
    refused(&mut loopback, json!({ "op": "answer", "factory": factory, "need": "q1", "rev": 1, "choice": 0 }));
    let (ok, why) = loopback.todo(CANVAS, json!({ "op": "decide_many", "ids": [made["id"]], "accept": true }));
    assert!(!ok && why.contains("decide this in a window of Atelier"), "{why}");
    refused(&mut loopback, json!({ "op": "take_over", "factory": factory, "handover": {} }));

    // A device that the person paired has a secret of its own.
    let backend = RemoteBackend::new();
    let options = ConnOptions { rpc: Some(backend.clone()), ..ConnOptions::default() };
    let admin = conn::open(&ConnTarget::Local(sandbox.instance.clone()), &options, &ClientSession::new()).unwrap();
    let code = (&*backend as &dyn Backend).pair_code(Some("Test-phone".into())).unwrap().code;
    let code = canvas_common::pairing::normalize_code(&code).unwrap();
    drop(admin);
    let addr = format!("127.0.0.1:{port}");
    let (id, secret) = conn::pair(&addr, &code, "Test-phone").unwrap();
    let mut phone = sandbox.window_at(&ConnTarget::Tcp { addr, remote_id: Some(id), secret });
    phone.until("the page of the device", |page| (page.sent_ms > 0).then_some(()));
    assert!(!phone.page.look_only);
    // It is the person: it accepts, it judges, and its answers and releases are looked at.
    for op in [json!({ "op": "decide_many", "ids": [made["id"]], "accept": true }), json!({ "op": "verdict", "id": made["id"], "verdict": "good" })] {
        let (ok, why) = phone.todo(CANVAS, op.clone());
        assert!(ok, "{op}: {why}");
    }
    for op in [json!({ "op": "answer", "factory": factory, "need": "q1", "rev": 1, "choice": 0 }), json!({ "op": "queue", "factory": factory, "todo": made["id"], "act": { "do": "release" } })] {
        let (_, message) = phone.op(op.clone());
        assert!(!message.contains("paired") && !message.contains("only a person"), "{op}: {message}");
    }
    phone.does(op("resume"));
    let (ok, why) = phone.todo(CANVAS, add("From the phone"));
    assert!(ok, "{why}");
    let log = std::fs::read_to_string(sandbox.instance.log_path()).unwrap();
    assert!(log.contains("through the paired device \"Test-phone\""), "{log}");

    // The same press from two terminals: below an agent program, and below another one.
    for (id, program, name) in [("t-agent", &agent, "agent"), ("t-other", &other, "other")] {
        let kind = LaunchKind::Command { program: program.clone(), args: vec!["-p".into(), format!("{name}-presses")] };
        window.conn.tx.send(ClientMsg::Launch { id: id.into(), kind, cwd: folder.display().to_string(), cols: 100, rows: 30 }).unwrap();
        let file = sandbox.root.join(format!("{name}.json"));
        let end = Instant::now() + Duration::from_secs(40);
        while !file.exists() {
            assert!(Instant::now() < end, "{name} got no answer: {}", std::fs::read_to_string(sandbox.instance.log_path()).unwrap());
            window.take();
        }
        let said = std::fs::read_to_string(&file).unwrap();
        // Owner decision 2026-12-31: both terminals can act for the owner.
        let answer: Value = serde_json::from_str(&said).unwrap();
        assert_eq!(answer["ok"], true, "{name}: {said}");
    }
}

/// A factory with a planner and a builder, two controls in this order, and no
/// loop: it does nothing until the person asks for something.
fn yaml(program: &Path, controls: [&str; 2]) -> String {
    let agent = |name: &str| json!({ "program": program.display().to_string(), "args": ["-p", name] });
    let controls: String = controls.iter().map(|id| format!("  - {{ id: {id}, name: {id}, file: {id}.flag, does: create }}\n")).collect();
    format!("name: Paint app\nagents:\n  planner: {}\n  builder: {}\nplanner: {{ agent: planner, min_gap: 1s }}\ncontrols:\n{controls}stages:\n  - {{ id: build, name: Build, agent: builder, limit: 1 }}\n", agent("plan"), agent("build"))
}

#[test]
fn what_the_person_does_on_the_page_happens_as_it_was_shown() {
    let sandbox = Sandbox::new();
    let program = sandbox.root.join("bin").join(format!("claude{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(EXE, &program).unwrap();
    let folder = sandbox.root.join("Paint app");
    let file = folder.join(".canvas").join("factory.yaml");
    std::fs::write(&file, yaml(&program, ["one", "two"])).unwrap();
    // Only when the person's words came: a step from them, or an answer to them.
    let (words, question) = ("The blue is too dark", "Which blue did you take?");
    let plan = json!({
        "append": sandbox.root.join("plans").display().to_string(),
        "said": [
            [words, { "result": "done", "line": "Again.", "steps": [{ "title": format!("Heard: {words}"), "text": "Use a lighter paint.", "parent": "PNT-001" }] }],
            [question, { "result": "done", "line": "I say which.", "steps": [], "answers": [{ "question": "q1#1", "text": "The dark one." }] }],
        ],
        "reports": [
            { "result": "done", "line": "One step.", "steps": [{ "title": "Paint the fence", "text": "Use the blue paint.", "parent": "PNT-001" }, { "title": "Paint the gate", "text": "The same paint.", "parent": "PNT-001" }] },
            { "result": "done", "line": "Nothing more.", "steps": [] },
        ],
    });
    let build = json!({ "append": sandbox.root.join("builds").display().to_string(), "report": { "result": "done", "line": "The fence is blue.", "proof": [{ "kind": "file", "target": ".canvas/factory.yaml" }], "hint": { "undo": false } } });
    let mut window = sandbox.start(&json!({ "of": { "plan": plan, "build": build } }));
    window.conn.tx.send(ClientMsg::Routing { json: routing(CANVAS, "g1", "Paint", &folder) }).unwrap();
    window.send(json!({ "action": "todos", "op": { "op": "add_board", "name": "Paint", "prefix": "PNT", "parent": null, "groups": ["g1"], "x": null, "y": null } }));
    let offered = |window: &mut Window, what: &str| window.until(what, |page| page.unconnected.iter().find(|one| one.group == "g1" && !one.fingerprint.is_empty()).cloned());
    let offer = offered(&mut window, "the file on the page");
    window.does(json!({ "op": "connect", "group": "g1", "fingerprint": offer.fingerprint }));
    let factory = key(CANVAS, "g1");
    let state = |window: &mut Window, want: RunState| window.factory(&format!("{want:?}"), |page| (page.source == PageSource::Engine && page.state == want).then_some(()));
    state(&mut window, RunState::Idle);
    let control = |act: &str| json!({ "op": "control", "factory": factory, "act": { "do": act } });

    // Pause, stop and resume are on the page as soon as they are true.
    window.does(control("pause"));
    state(&mut window, RunState::Paused);
    window.does(control("stop_now"));
    state(&mut window, RunState::Stopped);
    window.does(control("resume"));
    state(&mut window, RunState::Idle);

    // The same file with only another order: it says so, and is approved again.
    std::fs::write(&file, yaml(&program, ["two", "one"])).unwrap();
    let changed = offered(&mut window, "the changed file");
    assert_eq!(changed.difference, ["Only the order changed. Now: control two, control one."]);
    assert!(!window.op(json!({ "op": "approve", "factory": factory, "fingerprint": offer.fingerprint })).0, "not the file that was seen before");
    window.does(json!({ "op": "approve", "factory": factory, "fingerprint": changed.fingerprint }));
    window.until("the approved file", |page| page.unconnected.is_empty().then_some(()));

    // The inbox is read and its requests are done (so a refusal above is one):
    // it pauses, and what it proposes has no effect before the person's yes.
    let inbox = canvas_model::bus::inbox_dir(&sandbox.instance.home);
    std::fs::create_dir_all(&inbox).unwrap();
    let put = |kind: &str, data: Value| {
        let event = json!({ "type": kind, "group": "g1", "canvas": CANVAS, "data": data });
        let temp = inbox.join("one.tmp");
        std::fs::write(&temp, event.to_string()).unwrap();
        std::fs::rename(temp, inbox.join(format!("{}.json", uuid::Uuid::new_v4().simple()))).unwrap();
    };
    put("works.pause", json!({ "factory": factory, "request": uuid::Uuid::new_v4().to_string() }));
    state(&mut window, RunState::Paused);
    window.does(control("resume"));
    state(&mut window, RunState::Idle);

    // A proposal has no effect before the person grants what they saw.
    put("works.standing", json!({ "factory": factory, "request": uuid::Uuid::new_v4().to_string(), "proposal": { "kind": "push", "remote": "origin", "branch": "main" }, "only": ["build"], "why": "It is routine." }));
    let need = window.factory("the proposal", |page| page.needs.iter().find(|need| need.kind == NeedKind::Standing).cloned());
    assert!(need.title.contains("origin") && need.title.contains("main") && need.reason.contains("routine"), "{need:?}");
    let id = need.id.strip_prefix("standing:").unwrap();
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis() as u64;
    let grant = |rev: u64| json!({ "op": "standing", "factory": factory, "id": id, "act": { "do": "grant", "rev": rev, "until_ms": now + 86_400_000 } });
    assert!(!window.op(grant(need.rev + 1)).0, "not the proposal that was seen");
    window.does(grant(need.rev));
    window.factory("the granted approval", |page| (page.needs.is_empty() && page.standing.iter().any(|one| one.id == id && one.granted)).then_some(()));

    // The connection ends in the middle: the next window has the whole page.
    window.does(json!({ "op": "tell", "factory": factory, "kind": "task", "text": "Make the fence blue" }));
    drop(window);
    let mut window = sandbox.window();
    let mut own: Value = serde_json::from_str(&routing(CANVAS, "g1", "Paint", &folder)).unwrap();
    own["groups"].as_array_mut().unwrap().push(json!({ "id": "g3", "name": "Ideas", "folder": sandbox.root.join("home").display().to_string() }));
    window.conn.tx.send(ClientMsg::Routing { json: own.to_string() }).unwrap();
    let ask = window.factory("the question", |page| page.needs.iter().find(|need| need.kind == NeedKind::Decide && need.title.contains("Paint the fence")).cloned());
    // A question back reaches an agent, and its answer the person; the ask stays.
    assert_eq!(ask.id, "q1");
    assert!(ask.proof.iter().any(|one| one.text.contains("factory.yaml") && !one.open.is_empty()), "{:?}", ask.proof);
    window.does(json!({ "op": "ask_back", "factory": factory, "need": ask.id, "text": question }));
    let ask = window.factory("the answer to the question", |page| page.needs.iter().find(|need| need.id == "q1" && need.talk.iter().any(|line| line.contains("The dark one."))).cloned());
    window.does(json!({ "op": "answer", "factory": factory, "need": ask.id, "rev": ask.rev, "choice": 0 }));
    let gate = window.factory("the other question", |page| page.needs.iter().find(|need| need.kind == NeedKind::Decide && need.title.contains("Paint the gate")).cloned());
    window.does(json!({ "op": "answer", "factory": factory, "need": gate.id, "rev": gate.rev, "choice": 0 }));
    let ready = window.factory("the result", |page| page.ready.iter().find(|one| one.id == "PNT-001").cloned());
    assert!(ready.said.contains("Paint the fence"), "{ready:?}");

    // Another window opens another canvas, with a second factory. The first
    // one goes on with its own.
    let other = "c0000000-0000-0000-0000-000000000003";
    let shed = sandbox.root.join("Shed");
    std::fs::create_dir_all(shed.join(".canvas")).unwrap();
    std::fs::write(shed.join(".canvas").join("factory.yaml"), yaml(&program, ["one", "two"]).replace("Paint app", "Todo bot")).unwrap();
    let mut second = sandbox.window();
    second.conn.tx.send(ClientMsg::Routing { json: routing(other, "g2", "Shed", &shed) }).unwrap();
    second.send(json!({ "action": "todos", "op": { "op": "add_board", "name": "Shed", "prefix": "SHD", "parent": null, "groups": ["g2"], "x": null, "y": null } }));
    let theirs = second.until("the file of the second one", |page| page.unconnected.iter().find(|one| one.group == "g2" && !one.fingerprint.is_empty()).cloned());
    second.does(json!({ "op": "connect", "group": "g2", "fingerprint": theirs.fingerprint }));
    second.until("the second factory", |page| page.factories.iter().find(|one| one.group == "g2" && one.name == "Todo bot" && one.source == PageSource::Engine).map(|_| ()));
    // Its other group has no factory: only the window's own canvas knows it.
    let plain = key(CANVAS, "g3");
    window.does(json!({ "op": "round_start", "factory": plain, "title": "Second look" }));
    let round = window.until("the round on the first canvas", |page| page.factories.iter().find(|one| one.group == "g3")?.rounds.iter().find(|round| round.title == "Second look").cloned());
    window.does(json!({ "op": "round_end", "factory": plain, "round": round.id }));

    // "Not right": only for what was seen, and the words reach an agent.
    let not_right = |rev: u64| json!({ "op": "verdict", "id": ready.id, "verdict": "not_right", "comment": words, "rev": rev });
    let (ok, why) = window.todo(CANVAS, not_right(ready.rev + 1));
    assert!(!ok && why.contains("changed after you saw it"), "{why}");
    let (ok, why) = window.todo(CANVAS, not_right(ready.rev));
    assert!(ok, "{why}");
    // One step came from the words: the person judges the request, not the step too.
    let again = window.factory("the step made from the words", |page| page.ready.iter().find(|one| one.id == "PNT-001" && one.said.contains("Heard:")).cloned());
    assert!(again.said.contains(words), "the words did not arrive: {}", again.said);
    assert!(window.page.factories.iter().all(|one| one.needs.is_empty()), "one judgement");
    let starts = |name: &str| std::fs::read_to_string(sandbox.root.join(name)).unwrap_or_default().lines().count();
    assert_eq!(starts("builds"), 3, "one run for each step");
    assert!(second.page.factories.iter().all(|one| one.group == "g2"), "each window has its own canvas");
}
