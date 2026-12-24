//! The example factories in a real service with a home of its own. The agent
//! program is the stand-in that plays its part (`src/fake_part.rs`), so the
//! files of `examples/factories` are used as they are, and nothing is sent.

#![allow(dead_code)] // Each test program uses a part of it.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use canvas_common::clock::{self, Line};
use canvas_common::paths::Instance;
use canvas_common::protocol::{CAP_REPORTS, CAP_WORKS, ClientMsg, ServiceMsg};
use canvas_core::conn::{self, ClientSession, Conn, ConnOptions, ConnTarget};
use canvas_model::reports::Snapshot;
use canvas_model::works::{FactoryPage, Msg, NeedKind, NeedView, PageSource, WorksPage, key};
use serde_json::{Value, json};

pub const EXE: &str = env!("CARGO_BIN_EXE_atelier");
pub const CANVAS: &str = "c0000000-0000-0000-0000-000000000002";

pub fn example(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples").join("factories").join(name)
}

pub const MIN: u64 = 60_000;
pub const HOUR: u64 = 60 * MIN;
pub const DAY: u64 = 24 * HOUR;
/// So fast that a minute is two seconds, and so slow that a process starts in
/// the 30 seconds that the Keeper gives it.
pub const RATE: u64 = 30;

/// The clock of the sandbox. Only the test sets it.
pub struct Time {
    file: PathBuf,
    line: Line,
}

impl Time {
    /// It begins at six in the morning, local time.
    pub fn new(file: PathBuf) -> Time {
        let (real, offset) = (clock::real_ms(), canvas_sys::host::local_offset_minutes() as i64 * MIN as i64);
        let local = real as i64 + offset;
        let six = local - local.rem_euclid(DAY as i64) + DAY as i64 + 6 * HOUR as i64 - offset;
        let time = Time { file, line: Line { real, wall: six as u64, awake: 1_000, rate: RATE } };
        time.line.write(&time.file).unwrap();
        time
    }

    pub fn now(&self) -> u64 {
        self.line.at(clock::real_ms()).wall
    }

    /// The computer slept for `ms`.
    pub fn sleep(&mut self, ms: u64) {
        self.line = self.line.at(clock::real_ms());
        self.line.wall += ms;
        let end = Instant::now() + Duration::from_secs(5);
        // On Windows a reader can hold the file for a moment.
        while let Err(e) = self.line.write(&self.file) {
            assert!(Instant::now() < end, "the clock: {e}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    pub fn sleep_until(&mut self, wall: u64) {
        self.sleep(wall.saturating_sub(self.now()));
    }
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let to = to.join(entry.file_name());
        if entry.path().is_dir() { copy(&entry.path(), &to) } else { std::fs::copy(entry.path(), to).map(drop).unwrap() }
    }
}

/// One start of a worker, as the worker itself wrote it.
#[derive(Clone, Debug, serde::Deserialize)]
pub struct Start {
    pub factory: String,
    pub run: String,
    pub role: String,
    pub stage: String,
    pub spends: Option<String>,
    pub item: String,
    /// Of its todo: the same when a step was made two times.
    #[serde(default)]
    pub title: String,
    #[serde(rename = "loop")]
    pub of_loop: String,
    pub pid: u32,
    /// Asked only for what its first report did not say.
    #[serde(default)]
    pub words: bool,
}

pub struct Room {
    pub root: PathBuf,
    pub instance: Instance,
    names: Vec<String>,
    /// Folders of groups that are not in `root`, or have another name.
    places: BTreeMap<String, PathBuf>,
    /// More variables for each start of the service.
    pub env: Vec<(String, String)>,
    /// The agent program is the installed one, with its account.
    real: bool,
}

impl Room {
    /// Groups whose folders in `root` the test makes itself. With `real` a
    /// worker is the installed Claude Code, and every run costs money. No other
    /// agent program, no forge and no scheduler can be found from there, and
    /// the folder stays: what the program said is in it.
    pub fn own(root: PathBuf, names: &[&str], real: bool) -> Self {
        for dir in [root.join("home"), root.join("copilot").join("session-state"), root.join("bin"), root.join("log")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::copy(EXE, root.join("bin").join(format!("claude{}", std::env::consts::EXE_SUFFIX))).unwrap();
        for name in names {
            std::fs::create_dir_all(root.join(name).join(".canvas")).unwrap();
        }
        let instance = Instance::new(Some(format!("real{}", &uuid::Uuid::new_v4().simple().to_string()[..8])), Some(root.join("home")), Some(root.join("copilot").join("session-state"))).unwrap();
        Room { root, instance, names: names.iter().map(|name| (*name).to_owned()).collect(), places: BTreeMap::new(), env: Vec::new(), real }
    }

    /// A folder for each of these examples, with a copy of it. The group has
    /// the name of the example as its id.
    pub fn new(names: &[&str]) -> Self {
        let id = uuid::Uuid::new_v4();
        let root = std::env::temp_dir().join(format!("cc-examples-{id}"));
        for dir in [root.join("home"), root.join("copilot").join("session-state"), root.join("bin"), root.join("log")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::copy(EXE, root.join("bin").join(format!("claude{}", std::env::consts::EXE_SUFFIX))).unwrap();
        for name in names {
            copy(&example(name), &root.join(name));
        }
        let instance = Instance::new(Some(format!("ex{}", &id.simple().to_string()[..8])), Some(root.join("home")), Some(root.join("copilot").join("session-state"))).unwrap();
        Room { root, instance, names: names.iter().map(|name| (*name).to_owned()).collect(), places: BTreeMap::new(), env: Vec::new(), real: false }
    }

    /// One more folder, before the service starts, with a copy of an example.
    pub fn add(&mut self, name: &str, like: &str) {
        copy(&example(like), &self.root.join(name));
        self.names.push(name.to_owned());
    }

    /// One more group with a folder that the test made itself.
    pub fn add_at(&mut self, name: &str, folder: PathBuf) {
        self.names.push(name.to_owned());
        self.places.insert(name.to_owned(), folder);
    }

    pub fn key(&self, name: &str) -> String {
        key(CANVAS, name)
    }

    pub fn folder(&self, name: &str) -> PathBuf {
        self.places.get(name).cloned().unwrap_or_else(|| self.root.join(name))
    }

    pub fn clock(&self) -> PathBuf {
        self.root.join("clock")
    }

    /// The clock of this room, for the test that moves it.
    pub fn time(&self) -> Time {
        Time::new(self.clock())
    }

    pub fn start(&self, more: &[(&str, &str)]) -> Window {
        let text = |path: PathBuf| path.display().to_string();
        let (copilot, claude) = (text(self.root.join("copilot")), text(self.root.join("bin").join(format!("claude{}", std::env::consts::EXE_SUFFIX))));
        if self.real {
            let none = text(self.root.join("bin").join("none"));
            let mut env = vec![("COPILOT_HOME", copilot.as_str()), ("ATELIER_SELFTEST", "1"), ("ATELIER_SCHEDULER", "none"), ("ATELIER_COPILOT", &none), ("ATELIER_OPENCODE", &none), ("ATELIER_GH", &none), ("ATELIER_AZ", &none)];
            env.extend(more);
            conn::spawn_service_exe(Path::new(EXE), &self.instance, &env).unwrap();
            return self.window();
        }
        let worker = json!({ "play": text(self.root.join("log")) }).to_string();
        let mut env = vec![("COPILOT_HOME", copilot.as_str()), ("ATELIER_CLAUDE", claude.as_str()), ("ATELIER_FAKE_COPILOT", "1"), ("ATELIER_SELFTEST", "1"), ("ATELIER_FAKE_WORKER", worker.as_str())];
        let clock = text(self.clock());
        env.push((clock::ENV, clock.as_str()));
        env.extend(self.env.iter().map(|(name, value)| (name.as_str(), value.as_str())));
        env.extend(more);
        conn::spawn_service_exe(Path::new(EXE), &self.instance, &env).unwrap();
        self.window()
    }

    /// A window with the groups on its canvas.
    pub fn window(&self) -> Window {
        let end = Instant::now() + Duration::from_secs(60);
        let options = ConnOptions { caps: CAP_WORKS | CAP_REPORTS, ..ConnOptions::default() };
        let conn = loop {
            match conn::open(&ConnTarget::Local(self.instance.clone()), &options, &ClientSession::new()) {
                Ok(conn) => break conn,
                Err(e) => assert!(Instant::now() < end, "no service: {e:#}"),
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        let groups: Vec<Value> = self.names.iter().map(|name| json!({ "id": name, "name": name, "folder": self.folder(name).display().to_string() })).collect();
        let routing = json!({ "canvas": CANVAS, "groups": groups, "members": {}, "names": {}, "no_messages": [], "passive": [] });
        conn.tx.send(ClientMsg::Routing { json: routing.to_string() }).unwrap();
        Window { conn, page: WorksPage::default(), reports: Snapshot::default(), answers: Vec::new(), id: uuid::Uuid::new_v4(), requests: 0, pages: 0, largest: 0 }
    }

    pub fn starts(&self) -> Vec<Start> {
        std::fs::read_to_string(self.root.join("log").join("starts.jsonl")).unwrap_or_default().lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    /// The runs of a stage of an example.
    pub fn runs(&self, name: &str, stage: &str) -> usize {
        let key = self.key(name);
        self.starts().iter().filter(|start| start.factory == key && start.stage == stage).count()
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        if self.real {
            // Also after a failure nothing goes on that costs money.
            let _ = std::process::Command::new(EXE).args(["factory", "stop", "--emergency", "--home"]).arg(&self.instance.home).output();
        }
        if let Ok(conn) = conn::try_connect(&self.instance) {
            let _ = conn.tx.send(ClientMsg::Shutdown);
            // The connection stays until the service has read it.
            let end = Instant::now() + Duration::from_secs(15);
            while conn::service_answers(&self.instance) && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        // Somebody looks at the files after a failure.
        if self.real || std::thread::panicking() && std::env::var_os("KEEP_ROOM").is_some() {
            return;
        }
        for _ in 0..100 {
            if std::fs::remove_dir_all(&self.root).is_ok() || !self.root.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

pub struct Window {
    pub conn: Conn,
    pub page: WorksPage,
    pub reports: Snapshot,
    answers: Vec<(String, bool, String)>,
    id: uuid::Uuid,
    requests: u32,
    /// Messages with a page so far, and the largest one in bytes.
    pub pages: usize,
    pub largest: usize,
}

impl Window {
    /// Reads one message; false: there was none for a short time.
    pub fn take(&mut self) -> bool {
        let Ok(message) = self.conn.rx.recv_timeout(Duration::from_millis(100)) else { return false };
        match message {
            ServiceMsg::Works { json } => match serde_json::from_str(&json).unwrap() {
                Msg::Page(page) => {
                    self.page = page;
                    self.pages += 1;
                    self.largest = self.largest.max(json.len());
                }
                Msg::Answer { request, ok, message } => self.answers.push((request, ok, message)),
                Msg::Unknown => {}
            },
            ServiceMsg::Reports { json } => self.reports = serde_json::from_str(&json).unwrap(),
            _ => {}
        }
        true
    }

    pub fn until<T>(&mut self, what: &str, found: impl Fn(&Window) -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(90);
        loop {
            if let Some(found) = found(self) {
                return found;
            }
            assert!(Instant::now() < end, "timed out: {what}\nanswers: {:?}\npage: {}", self.answers, serde_json::to_string_pretty(&self.page).unwrap());
            self.take();
        }
    }

    pub fn factory<T>(&mut self, name: &str, what: &str, found: impl Fn(&FactoryPage) -> Option<T>) -> T {
        self.until(&format!("{name}: {what}"), |window| found(window.page.factories.iter().find(|one| one.group == name)?))
    }

    pub fn send(&self, value: Value) {
        self.conn.tx.send(ClientMsg::Bus { json: value.to_string() }).unwrap();
    }

    pub fn todo(&self, op: Value) {
        self.send(json!({ "action": "todos", "op": op }));
    }

    /// One operation of the page, and its one answer.
    pub fn op(&mut self, op: Value) -> (bool, String) {
        self.requests += 1;
        // A click with an id that the service knows is not done again.
        let request = format!("click-{}-{}", self.id, self.requests);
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

    #[track_caller]
    pub fn yes(&mut self, op: Value) -> String {
        let (ok, message) = self.op(op.clone());
        assert!(ok, "{op}: {message}");
        message
    }

    /// The person reads what the file asks for, and approves it.
    pub fn approve(&mut self, name: &str) {
        let offer = self.until(&format!("the file of {name} on the page"), |window| window.page.unconnected.iter().find(|one| one.group == name && !one.fingerprint.is_empty()).cloned());
        assert!(offer.findings.is_empty(), "{name}: {:?}", offer.findings);
        assert!(offer.parts.iter().any(|part| part.contains("claude")), "{name}: {:?}", offer.parts);
        self.yes(json!({ "op": "connect", "group": name, "fingerprint": offer.fingerprint }));
        self.factory(name, "the factory", |page| (page.source == PageSource::Engine).then_some(()));
    }

    pub fn tell(&mut self, name: &str, text: &str) {
        self.yes(json!({ "op": "tell", "factory": key(CANVAS, name), "kind": "task", "text": text }));
    }

    /// Something that waits for the person.
    pub fn need(&mut self, name: &str, what: &str, found: impl Fn(&NeedView) -> bool) -> NeedView {
        self.factory(name, what, |page| page.needs.iter().find(|need| found(need)).cloned())
    }

    pub fn answer(&mut self, name: &str, need: &NeedView, choice: &str) {
        let index = need.choices.iter().position(|one| one == choice).unwrap_or_else(|| panic!("no {choice:?} in {need:?}"));
        self.yes(json!({ "op": "answer", "factory": key(CANVAS, name), "need": need.id, "rev": need.rev, "choice": index }));
    }

    pub fn accept_proposal(&mut self, name: &str) -> NeedView {
        let need = self.need(name, "the proposal", |need| need.kind == NeedKind::Proposal);
        self.todo(json!({ "op": "accept", "id": need.todo }));
        need
    }
}
