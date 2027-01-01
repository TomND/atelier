//! The controls of the Factory page against a real factory: the example
//! "software", approved, in the real service with the stand-in worker. A person
//! presses in the window ([`Ui`]); a second connection reads the page that the
//! service sends, and the files that it writes. So each press is proven by its
//! effect, not by its answer.

use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use canvas_model::works::keeper::state::{KeeperState, STATE_VERSION};
use canvas_model::works::{ASK_REQUEST, BudgetMode, FactoryPage, Msg, NeedKind, PageSource, RunState, WorksPage, key};
use serde_json::{Value, json};

use super::{SIDEBAR, Ui, ctrl_digit, step};
use crate::client::conn::{self, ClientSession, Conn, ConnOptions, ConnTarget};
use crate::client::doc::{Doc, Group};
use crate::paths::{Instance, now_ms};
use crate::protocol::{CAP_WORKS, ClientMsg, ServiceMsg};

const SECS: Duration = Duration::from_secs(30);
const WORK: Duration = Duration::from_secs(150);
/// The page beside the sidebar, in columns.
const PAGE: (u16, u16) = (34, 170);
const LEFT: &[u8] = b"\x1b[D";
const RIGHT: &[u8] = b"\x1b[C";
const GROUP: &str = "g-paint";
const NAME: &str = "Paint";

/// What the service says and stores.
struct Eyes {
    conn: Conn,
    page: WorksPage,
    state: std::path::PathBuf,
    book: std::path::PathBuf,
}

impl Eyes {
    fn take(&mut self) -> Result<Option<Msg>> {
        let Ok(ServiceMsg::Works { json }) = self.conn.rx.recv_timeout(Duration::from_millis(50)) else { return Ok(None) };
        let message = serde_json::from_str(&json)?;
        if let Msg::Page(page) = &message {
            self.page = page.clone();
        }
        Ok(Some(message))
    }

    fn until<T>(&mut self, what: &str, time: Duration, found: impl Fn(&WorksPage) -> Option<T>) -> Result<T> {
        let end = Instant::now() + time;
        loop {
            if let Some(found) = found(&self.page) {
                return Ok(found);
            }
            ensure!(Instant::now() < end, "timed out: {what}\n{}", serde_json::to_string_pretty(&self.page)?);
            self.take()?;
        }
    }

    /// The page of the factory.
    fn page<T>(&mut self, what: &str, found: impl Fn(&FactoryPage) -> Option<T>) -> Result<T> {
        self.until(what, WORK, |page| found(page.factories.iter().find(|one| one.group == GROUP)?))
    }

    /// The state of the Keeper on the disk.
    fn state(&self, what: &str, is: impl Fn(&KeeperState) -> bool) -> Result<()> {
        use canvas_agents::works::store::{Loaded, load};
        let end = Instant::now() + SECS;
        loop {
            if let Loaded::Good(state) = load::<KeeperState>(&self.state, STATE_VERSION) && is(&state) {
                return Ok(());
            }
            ensure!(Instant::now() < end, "not in the stored state: {what}\n{}", std::fs::read_to_string(&self.state).unwrap_or_default());
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// The todos on the disk.
    fn book(&self, what: &str, is: impl Fn(&[Value]) -> bool) -> Result<()> {
        let end = Instant::now() + SECS;
        loop {
            let book: Value = std::fs::read(&self.book).ok().and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
            if book["todos"].as_array().is_some_and(|todos| is(todos)) {
                return Ok(());
            }
            ensure!(Instant::now() < end, "not in the stored todos: {what}\n{book}");
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn op(&mut self, op: Value) -> Result<()> {
        let id = uuid::Uuid::new_v4().to_string();
        self.conn.tx.send(ClientMsg::Bus { json: json!({ "action": "works", "request": id, "op": op }).to_string() })?;
        let end = Instant::now() + SECS;
        loop {
            if let Some(Msg::Answer { request, ok, message }) = self.take()? && request == id {
                ensure!(ok, "{op}: {message}");
                return Ok(());
            }
            ensure!(Instant::now() < end, "no answer to {op}");
        }
    }

    /// Steps of the person, ready to start.
    fn add(&self, titles: &[&str]) -> Result<()> {
        for title in titles {
            let op = json!({ "op": "add", "board": NAME, "title": title, "status": "todo", "level": "step" });
            self.conn.tx.send(ClientMsg::Bus { json: json!({ "action": "todos", "op": op }).to_string() })?;
        }
        Ok(())
    }

    /// The number of the todo with this title.
    fn id(&self, title: &str) -> Result<String> {
        let book: Value = serde_json::from_slice(&std::fs::read(&self.book)?)?;
        let found = book["todos"].as_array().into_iter().flatten().find(|todo| todo["title"] == title);
        Ok(found.and_then(|todo| todo["id"].as_str()).with_context(|| format!("no todo {title:?} in {book}"))?.to_owned())
    }
}

/// On a retry the previous press can take effect while we look for the button.
fn reveal<U: Ui>(ui: &mut U, label: &str, after_press: Option<&dyn Fn(&str) -> bool>) -> Result<Option<(u16, u16)>> {
    let end = Instant::now() + SECS;
    loop {
        // From the top to the end, one page at a time.
        for key in [b"".as_slice(), b"\x1b[H", b"\x1b[6~", b"\x1b[6~", b"\x1b[6~"] {
            ui.send(key)?;
            std::thread::sleep(Duration::from_millis(250));
            if after_press.is_some_and(|check| check(&ui.text())) {
                return Ok(None);
            }
            if let Some(at) = ui.find_in(label, PAGE.0, PAGE.1) {
                return Ok(Some(at));
            }
        }
        ensure!(Instant::now() < end, "{label:?} is not on the page\n--- screen ---\n{}", ui.text());
    }
}

/// Presses `label` until `done`. The page does not count a press right after it
/// moved, so the press comes again.
fn press<U: Ui>(ui: &mut U, label: &str, done: impl Fn(&str) -> bool) -> Result<()> {
    press_until(ui, label, Some(&done))
}

fn press_until<U: Ui>(ui: &mut U, label: &str, effect: Option<&dyn Fn(&str) -> bool>) -> Result<()> {
    let end = Instant::now() + SECS;
    let mut after_press = None;
    while let Some((x, y)) = reveal(ui, label, after_press)? {
        ui.click(x + 2, y)?;
        // Scrolling can hide a button, so only look for positive evidence in reveal.
        after_press = effect;
        let look = Instant::now() + Duration::from_millis(1_200);
        while Instant::now() < look {
            let text = ui.text();
            if effect.map_or_else(|| !text.contains(label), |done| done(&text)) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        ensure!(Instant::now() < end, "nothing came after {label:?}\n--- screen ---\n{}", ui.text());
    }
    Ok(())
}

#[test]
fn release_arrives_as_the_driver_looks_for_a_second_press() {
    #[derive(Default)]
    struct Port {
        pressed: bool,
        free: bool,
    }
    impl Ui for Port {
        fn send(&mut self, bytes: &[u8]) -> Result<()> {
            assert!(bytes.is_empty(), "the port is on the first screen");
            self.free = self.pressed;
            Ok(())
        }
        fn click(&mut self, _: u16, _: u16) -> Result<()> {
            assert!(!self.pressed, "already released");
            self.pressed = true;
            Ok(())
        }
        fn text(&self) -> String {
            let label = if self.free { "Take it for yourself" } else { "Give it back" };
            format!("{:34}[{label}]", "")
        }
        fn paste(&mut self, _: &str) -> Result<()> { unreachable!() }
        fn wait_exit(&mut self, _: Duration) -> Result<u32> { unreachable!() }
    }
    let mut port = Port::default();
    press(&mut port, "Give it back", |t| t.contains("Take it for yourself")).unwrap();
    assert!(port.free);
}

/// Presses a button that asks nothing: what it did, the service says.
fn at_once<U: Ui>(ui: &mut U, label: &str) -> Result<()> {
    press_until(ui, label, None)
}

/// Yes to a question that has Cancel selected.
fn yes<U: Ui>(ui: &mut U, title: &str) -> Result<()> {
    ui.wait(title, SECS, |t| t.contains(title))?;
    ui.send(LEFT)?;
    ui.send(b"\r")?;
    ui.wait("the end of the question", SECS, |t| !t.contains(title))
}

/// A screen of the factory, in the sidebar.
fn go<U: Ui>(ui: &mut U, name: &str, there: &str) -> Result<()> {
    let end = Instant::now() + SECS;
    loop {
        let (x, y) = ui.locate(name, SIDEBAR)?;
        ui.click(x + 1, y)?;
        std::thread::sleep(Duration::from_millis(400));
        if ui.find_in(there, PAGE.0, PAGE.1).is_some() {
            return Ok(());
        }
        ensure!(Instant::now() < end, "{name:?} does not open\n{}", ui.text());
    }
}

/// Tells the factory something of this kind.
fn tell<U: Ui>(ui: &mut U, kind: &str, text: &str) -> Result<()> {
    ui.send(b"/")?;
    std::thread::sleep(Duration::from_millis(300));
    for _ in 0..5 {
        if ui.text().contains(&format!("{kind} ▾")) {
            break;
        }
        ui.send(b"\t")?;
        std::thread::sleep(Duration::from_millis(300));
    }
    ensure!(ui.text().contains(&format!("{kind} ▾")), "no kind {kind:?}\n{}", ui.text());
    ui.send(text.as_bytes())?;
    ui.wait(text, SECS, |t| t.contains(text))?;
    std::thread::sleep(Duration::from_millis(100));
    ui.send(b"\r")
}

pub(super) fn control_steps<U: Ui>(instance: &Instance, work: &Path, env: &[(&str, &Path)], start: &impl Fn(&[String], &[(&str, &Path)]) -> Result<U>) -> Result<()> {
    step("the controls of a real factory: hold, move and release, budget, claim, live work, a question, many results, an approval, stop and disconnect; each one by what the service stores or sends");
    let home = instance.home.join("factory-controls");
    let (folder, log, empty) = (work.join("controls"), home.join("log"), home.join("agent-home"));
    for dir in [&folder, &log, &empty] {
        std::fs::create_dir_all(dir)?;
    }
    canvas_agents::works_examples::copy(&folder, "software").map_err(anyhow::Error::msg)?;
    let own = Instance::new(Some(format!("ctrl{}", std::process::id())), Some(home.clone()), Some(instance.sessions_dir.clone()))?;
    let text = |path: &Path| path.display().to_string();
    let mut doc = Doc { canvas_id: Some(uuid::Uuid::new_v4().to_string()), ..Doc::default() };
    doc.groups.push(Group { id: GROUP.into(), name: NAME.into(), x: 0, y: 0, w: 66, h: 13, color: 5, folder: Some(text(&folder)), ..Default::default() });
    let canvas = home.join("canvas.json");
    std::fs::write(&canvas, serde_json::to_string_pretty(&doc)?)?;
    let args: Vec<String> = ["--instance", &own.name, "--home", &text(&home), "--sessions-dir", &text(&own.sessions_dir), "--cwd", &text(&folder), "--canvas", &text(&canvas)].iter().map(|word| (*word).to_owned()).collect();
    let worker = json!({ "play": text(&log) }).to_string();
    let mut env: Vec<(&str, &Path)> = env.iter().copied().filter(|(name, _)| *name != "COPILOT_HOME").collect();
    env.push(("COPILOT_HOME", &empty));
    env.push((crate::fake_worker::ENV, Path::new(&worker)));
    let result = run(&own, &folder, &log, &doc, start(&args, &env));
    // No worker waits for the test any more.
    let _ = std::fs::remove_file(log.join("hold"));
    let stopped = super::stop_test_service(&own);
    result.and(stopped)
}

fn eyes(instance: &Instance, folder: &Path, canvas: &str) -> Result<Eyes> {
    let options = ConnOptions { caps: CAP_WORKS, name: "selftest".into(), ..Default::default() };
    let conn = conn::open(&ConnTarget::Local(instance.clone()), &options, &ClientSession::new())?;
    let routing = json!({ "canvas": canvas, "groups": [{ "id": GROUP, "name": NAME, "folder": folder.display().to_string() }], "members": {}, "names": {}, "no_messages": [], "passive": [] });
    conn.tx.send(ClientMsg::Routing { json: routing.to_string() })?;
    let state = canvas_agents::works::dir(&instance.home, &key(canvas, GROUP)).join("state.json");
    Ok(Eyes { conn, page: WorksPage::default(), state, book: canvas_agents::todos_cli::book_path(&instance.home, canvas) })
}

fn run<U: Ui>(instance: &Instance, folder: &Path, log: &Path, doc: &Doc, ui: Result<U>) -> Result<()> {
    let mut ui = ui?;
    ui.wait("the canvas", Duration::from_secs(40), |t| t.contains("SESSIONS") && t.contains(NAME))?;
    let canvas = doc.canvas_id.clone().context("a canvas with an id")?;
    let factory = key(&canvas, GROUP);
    let mut eyes = eyes(instance, folder, &canvas)?;
    // The approval by hand is in the steps of the first factory.
    let print = eyes.until("the file of the example", SECS, |page| page.unconnected.iter().find(|one| one.group == GROUP && !one.fingerprint.is_empty()).map(|one| one.fingerprint.clone()))?;
    eyes.op(json!({ "op": "connect", "group": GROUP, "fingerprint": print }))?;
    eyes.page("the factory", |page| (page.source == PageSource::Engine && page.state == RunState::Idle).then_some(()))?;
    ui.send(&ctrl_digit(4))?;
    ui.wait("the page of the factory", SECS, |t| t.contains("THIS FACTORY") && t.contains("Queue"))?;

    // Nothing starts while the queue is put in order.
    go(&mut ui, "Health", "BUDGET")?;
    at_once(&mut ui, "Pause new work")?;
    eyes.page("the pause", |page| (page.state == RunState::Paused).then_some(()))?;
    let titles = ["Alpha one", "Alpha two", "Alpha three", "Beta one", "Beta two"];
    eyes.add(&titles)?;
    eyes.page("five steps that wait", |page| (page.queue.len() == 5).then_some(()))?;
    let id = |eyes: &Eyes, title: &str| eyes.id(title);
    let (alpha, beta) = (id(&eyes, "Alpha one")?, id(&eyes, "Beta two")?);

    go(&mut ui, "Queue", "WAITING, IN THIS ORDER")?;
    press(&mut ui, "Beta two", |t| t.contains("To the front]"))?;
    ensure!(eyes.page("the order before", |page| Some(page.queue[0].clone()))? != beta, "it is not the first one");
    press(&mut ui, "To the front]", |t| t.contains("1. Beta two"))?;
    eyes.page("one moved step", |page| (page.queue.first() == Some(&beta)).then_some(()))?;

    // One on hold, and released again.
    press(&mut ui, "Beta two", |t| t.contains("[Hold]"))?;
    press(&mut ui, "[Hold]", |t| t.contains("· Beta two"))?;
    eyes.page("one step on hold", |page| (page.held_total == 1 && page.held[0].ids == [beta.clone()] && !page.queue.contains(&beta)).then_some(()))?;
    eyes.state("the hold", |state| state.items.get(&beta).is_some_and(|rec| rec.hold.is_some()))?;
    press(&mut ui, "· Beta two", |t| t.contains("[Release]"))?;
    at_once(&mut ui, "[Release]")?;
    eyes.page("the released step", |page| (page.held_total == 0 && page.queue.len() == 5).then_some(()))?;
    eyes.state("the release", |state| state.items.values().all(|rec| rec.hold.is_none()))?;

    // Those that a filter shows, all at once.
    press(&mut ui, "[Filter]", |t| t.contains("Filter the queue"))?;
    ui.send(b"Alpha")?;
    ui.wait("the words", SECS, |t| t.contains("Alpha"))?;
    std::thread::sleep(Duration::from_millis(150));
    ui.send(b"\r")?;
    press(&mut ui, "Hold these 3", |t| t.contains("Hold 3 todos"))?;
    ui.send(b"\r")?;
    eyes.page("three steps on hold", |page| (page.held_total == 3 && page.queue.len() == 2).then_some(()))?;
    press(&mut ui, "Release these 3", |t| t.contains("Release 3 todos?"))?;
    yes(&mut ui, "Release 3 todos?")?;
    eyes.page("the three released steps", |page| (page.held_total == 0 && page.queue.len() == 5).then_some(()))?;
    eyes.state("no hold", |state| state.items.values().all(|rec| rec.hold.is_none()))?;

    // A budget until a time: Slow, for 30 minutes (the first time after "until you change it").
    go(&mut ui, "Health", "BUDGET")?;
    press(&mut ui, "Change the budget of claude", |t| t.contains("Budget of claude"))?;
    for keys in [RIGHT, b"\t", RIGHT] {
        ui.send(keys)?;
    }
    ui.wait("the choices", SECS, |t| t.contains("Slow: less than normal") && t.contains("for 30 minutes"))?;
    let before = now_ms();
    ui.send(b"\r")?;
    let until = eyes.page("the budget", |page| page.health.budgets.iter().find(|one| one.agent == "claude" && one.mode == BudgetMode::Slow && one.until_ms > 0).map(|one| one.until_ms))?;
    ensure!((before + 29 * 60_000..=now_ms() + 31 * 60_000).contains(&until), "it ends in 30 minutes: {until}");
    eyes.state("the budget", |state| state.budgets.get("claude").and_then(|one| one.over.as_ref()).is_some_and(|over| over.mode == BudgetMode::Slow && over.until_ms == Some(until)))?;

    // The test port is the person's for an hour, and then free again.
    press(&mut ui, "Take it for yourself", |t| t.contains("Take “The test port” for yourself"))?;
    ui.send(b"\r")?;
    let until = eyes.page("the claim", |page| page.resources.iter().find(|one| one.id == "test-port" && one.by == "you").map(|one| one.yours_until_ms))?;
    ensure!((before + 59 * 60_000..=now_ms() + 61 * 60_000).contains(&until), "it is for an hour: {until}");

    // The builds run now, and no review: it needs the port.
    at_once(&mut ui, "Start new work again")?;
    eyes.page("five builds, and reviews that wait for the port", |page| (page.runs.is_empty() && page.finished_total >= 5 && page.waits_total == 5).then_some(()))?;
    ensure!(!starts(log)?.iter().any(|run| run["stage"] == "review"), "a review started without the port");
    press(&mut ui, "Give it back", |t| t.contains("Take it for yourself"))?;
    eyes.page("the free port", |page| page.resources.iter().any(|one| one.id == "test-port" && one.yours_until_ms == 0).then_some(()))?;

    // Five results, one question. While it is open, one of them gets a question.
    let results = eyes.page("five results", |page| {
        let all: Vec<String> = page.needs.iter().filter(|need| need.kind == NeedKind::Review).map(|need| need.todo.clone()).chain(page.ready.iter().map(|one| one.id.clone())).collect();
        (all.len() == 5).then_some(all)
    })?;
    ensure!(results.contains(&alpha), "{results:?}");
    go(&mut ui, "Needs you", "finished results")?;
    press(&mut ui, "All of these 5 are good", |t| t.contains("Are these 5 results good?"))?;
    let ask = json!({ "kind": "decide", "title": "Which blue for Alpha?", "choices": ["Light", "Dark"], "todo": alpha });
    let said = canvas_agents::prs_cli::ask_from(&instance.home, ASK_REQUEST, "", json!({ "op": "new", "factory": factory, "ask": ask }))?.context("an answer")?;
    ensure!(said.ok, "{}", said.message);
    eyes.page("the new question", |page| page.needs.iter().any(|need| need.title.contains("Which blue")).then_some(()))?;
    yes(&mut ui, "Are these 5 results good?")?;
    ui.wait("which one stays open", SECS, |t| t.contains("4 todos are accepted as done.") && t.contains("a question about it waits for you"))?;
    eyes.book("four verdicts, each with its history", |todos| {
        let good = |todo: &&Value| todo["status"] == "done" && todo["verdict"]["kind"] == "good" && todo["log"].to_string().contains("verdict: good");
        let one = todos.iter().find(|todo| todo["id"] == alpha.as_str());
        todos.iter().filter(good).count() == 4 && one.is_some_and(|todo| todo["status"] != "done" && todo["verdict"].is_null())
    })?;
    // Enter is its "OK".
    ui.send(b"\r")?;
    ui.wait("the end of the message", SECS, |t| !t.contains("4 todos are accepted"))?;

    // A question, and its answer.
    tell(&mut ui, "Question", "How many brushes are there?")?;
    eyes.page("the answer", |page| page.requests.iter().any(|one| one.question && one.answer.as_ref().is_some_and(|answer| answer.text.contains("Seven brushes"))).then_some(()))?;
    go(&mut ui, "Overview", "ANSWERS TO YOUR QUESTIONS")?;
    press(&mut ui, "How many brushes", |t| t.contains("The answer"))?;
    ui.send(b"\r")?;
    ui.wait("the end of the answer", SECS, |t| !t.contains("The answer"))?;

    // "Do it now" makes the live time, and the person ends it.
    tell(&mut ui, "Do it now", "Make the sky blue")?;
    eyes.page("the live time", |page| (page.live_until_ms > now_ms()).then_some(()))?;
    go(&mut ui, "Health", "YOU WORK ALONG")?;
    at_once(&mut ui, "I am away: end this now")?;
    eyes.page("the end of the live time", |page| (page.live_until_ms == 0).then_some(()))?;
    eyes.state("no live time", |state| state.live.is_none())?;

    // An approval: proposed by a command, granted and changed by the person.
    let proposal = json!({ "kind": "push", "remote": "origin", "branch": "main" });
    let said = canvas_agents::prs_cli::ask_from(&instance.home, "works.standing", "", json!({ "factory": factory, "proposal": proposal, "only": ["build"], "why": "It is routine." }))?.context("an answer")?;
    ensure!(said.ok, "{}", said.message);
    let need = eyes.page("the proposal", |page| page.needs.iter().find(|need| need.kind == NeedKind::Standing).map(|need| need.id.trim_start_matches("standing:").to_owned()))?;
    go(&mut ui, "Needs you", "QUEUE")?;
    press(&mut ui, "origin", |t| t.contains("Allow it for some time"))?;
    press(&mut ui, "Allow it for some time", |t| t.contains("Allow this without asking?"))?;
    // Enter goes on to the next choice, then to "Allow".
    ui.send(b"\r")?;
    ui.send(b"\r")?;
    ui.send(b"\r")?;
    let held = |page: &FactoryPage| page.standing.iter().find(|one| one.id == need && one.granted).map(|one| (one.until_ms, one.per_day));
    let (until, often) = eyes.page("the approval", held)?;
    ensure!(often == 10 && until > now_ms() + 6 * 86_400_000, "a week, 10 times: {until} {often}");
    go(&mut ui, "Health", "MAY DO WITHOUT ASKING")?;
    press(&mut ui, "[Change it]", |t| t.contains("Change this approval?"))?;
    ui.send(b"\r")?;
    ui.send(RIGHT)?;
    ui.wait("another number", SECS, |t| t.contains("12 times in 24 hours"))?;
    ui.send(b"\r")?;
    ui.send(b"\r")?;
    let changed = eyes.page("the changed approval", |page| held(page).filter(|(_, often)| *often != 10))?;
    ensure!(changed == (until, 12), "only the number changed: {changed:?}, before {until}");

    // Stop first when an agent works, and then the end of the connection.
    std::fs::write(log.join("hold"), "")?;
    eyes.add(&["Long work"])?;
    eyes.page("a run", |page| (!page.runs.is_empty()).then_some(()))?;
    go(&mut ui, "Health", "BUDGET")?;
    press(&mut ui, "Disconnect this factory", |t| t.contains("Stop the factory first?"))?;
    yes(&mut ui, "Stop the factory first?")?;
    eyes.page("the stop", |page| (page.state == RunState::Stopped && page.runs.is_empty()).then_some(()))?;
    std::fs::remove_file(log.join("hold"))?;
    press(&mut ui, "Disconnect this factory", |t| t.contains("Disconnect Software?"))?;
    yes(&mut ui, "Disconnect Software?")?;
    eyes.until("a group without a factory", SECS, |page| (page.factories.iter().all(|one| one.source != PageSource::Engine) && page.unconnected.iter().any(|one| one.group == GROUP)).then_some(()))?;
    let list = std::fs::read_to_string(canvas_agents::works::root(&instance.home).join("factories.json"))?;
    ensure!(!list.contains(&factory), "it is still in the list: {list}");
    ensure!(folder.join(".canvas").join("factory.yaml").is_file(), "its file stays");
    eyes.book("the todos stay", |todos| todos.len() >= 6)?;
    drop(eyes);
    super::factory::leave(instance, ui)
}

/// The starts of workers, as the workers wrote them.
fn starts(log: &Path) -> Result<Vec<Value>> {
    std::fs::read_to_string(log.join("starts.jsonl")).unwrap_or_default().lines().map(|line| Ok(serde_json::from_str(line)?)).collect()
}
