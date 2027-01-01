//! What a person or a session decides about pull requests and review
//! messages, with the real service: commands of sessions as the skills say
//! them, commands without a session, dropped files and a connection that does
//! not say which program it is. No agent runs (they are paused), no network.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use canvas_agents::prs_cli::{self, Answer};
use canvas_agents::reviews_cli;
use canvas_common::paths::Instance;
use canvas_common::protocol::{ClientMsg, ServiceMsg};
use canvas_core::conn::{self, ClientSession, Conn, ConnOptions, ConnTarget};
use canvas_model::prs::DispatchState;
use canvas_model::reviews::{MessageState, Review};
use canvas_model::works::keeper::KEEPER;
use serde_json::{Value, json};

const EXE: &str = env!("CARGO_BIN_EXE_atelier");
const CANVAS: &str = "c0000000-0000-0000-0000-000000000003";
const REFUSED: &str = "decide this in a window of Atelier";
const PROGRAM: &str = "a program on this computer";

struct Sandbox {
    root: PathBuf,
    instance: Instance,
}

impl Sandbox {
    fn new() -> Self {
        let id = uuid::Uuid::new_v4();
        let root = std::env::temp_dir().join(format!("cc-decides-{id}"));
        for dir in [root.join("home"), root.join("copilot").join("session-state")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let instance = Instance::new(Some(format!("decides{}", &id.simple().to_string()[..8])), Some(root.join("home")), Some(root.join("copilot").join("session-state"))).unwrap();
        Sandbox { root, instance }
    }

    fn home(&self) -> &Path {
        &self.instance.home
    }

    fn connect(&self, target: &ConnTarget) -> Conn {
        let end = Instant::now() + Duration::from_secs(60);
        loop {
            match conn::open(target, &ConnOptions::default(), &ClientSession::new()) {
                Ok(conn) => return conn,
                Err(e) => assert!(Instant::now() < end, "no service: {e:#}"),
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// The service, and a window with two sessions and the two agents, which
    /// are paused. The user turned the approval of messages off.
    fn start(&self) -> Conn {
        let copilot = self.root.join("copilot").display().to_string();
        let env = [("COPILOT_HOME", copilot.as_str()), ("ATELIER_FAKE_COPILOT", "1"), ("ATELIER_SELFTEST", "1"), ("ATELIER_LISTEN", "127.0.0.1:0")];
        conn::spawn_service_exe(Path::new(EXE), &self.instance, &env).unwrap();
        let window = self.connect(&ConnTarget::Local(self.instance.clone()));
        let agent = |key: &str, session: &str, name: &str| {
            json!({
                "key": key, "session_id": session, "name": name, "group": "", "slug": key, "canvas_wide": true, "subscribe": [], "filter": "", "every_minutes": 0, "daily_at": "", "paused": true,
                "rollover_runs": 0, "max_runs_per_day": 0, "mcp_off": []
            })
        };
        let (mut follow, mut coordinator) = (agent("kf", "s-follow", "Review follow-up"), agent("kc", "s-pr", "PR coordinator"));
        let outbox = canvas_model::reviews::ReviewSettings::parse("outbox somewhere no-approval every 60m").unwrap().unwrap();
        follow["reviews"] = serde_json::to_value(outbox).unwrap();
        coordinator["prs"] = serde_json::to_value(canvas_model::prs::PrSettings { allow: vec!["push".into()], ..Default::default() }).unwrap();
        let routing = json!({
            "canvas": CANVAS, "groups": [{ "id": "g1", "name": "Pay", "folder": null }], "members": { "s-own": "g1", "s-rev": "g1" },
            "names": { "s-own": "Owner", "s-rev": "Reviewer" }, "no_messages": [], "passive": [follow, coordinator]
        });
        window.tx.send(ClientMsg::Routing { json: routing.to_string() }).unwrap();
        self.until("the canvas", || canvas_agents::cli::routing(self.home()).canvas == CANVAS);
        self.until("the service for commands", || canvas_agents::reports::service_alive(self.home()));
        window
    }

    fn until(&self, what: &str, done: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(40);
        while !done() {
            assert!(Instant::now() < end, "timed out: {what}\n{}", self.log());
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.instance.log_path()).unwrap_or_default()
    }

    /// A command as it is typed, in the session `session` (empty: in none).
    fn cli(&self, session: &str, args: &[&str]) -> (bool, String) {
        let mut command = Command::new(EXE);
        command.args(args).arg("--home").arg(self.home()).env_remove("ATELIER_SESSION").env_remove("ATELIER_HOP");
        if !session.is_empty() {
            command.env("ATELIER_SESSION", session);
        }
        let output = command.output().unwrap();
        (output.status.success(), format!("{}{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr)))
    }

    fn does(&self, session: &str, args: &[&str]) -> String {
        let (ok, text) = self.cli(session, args);
        assert!(ok, "{args:?} from {session:?}: {text}");
        text
    }

    fn refuses(&self, session: &str, args: &[&str]) {
        let (ok, text) = self.cli(session, args);
        assert!(!ok && text.contains(REFUSED), "{args:?} from {session:?}: {text}");
    }

    /// A request that a program writes as a file, and what it is told.
    fn drop_file(&self, kind: &str, source: &str, op: Value) -> Answer {
        prs_cli::ask_from(self.home(), kind, source, op).unwrap().expect("an answer")
    }

    fn file(&self, name: &str, text: &str) -> String {
        let path = self.root.join(name);
        std::fs::write(&path, text).unwrap();
        path.display().to_string()
    }

    fn review(&self, id: &str) -> Review {
        reviews_cli::load(self.home(), CANVAS).review(id).cloned().expect("the review")
    }

    /// Hands a review off as the skill says it; its id.
    fn handoff(&self, session: &str, url: &str, more: &[&str]) -> String {
        let results = self.file("results.md", "Two comments: the retry loop never stops, and a test is missing.");
        let args = [&["review", "handoff", "--pr", url, "--author", "Ana", "--author-id", "ana", "--outcome", "changes-requested", "--results", &results, "--link", "comment=https://github.com/o/r/pull/7#c1"][..], more].concat();
        self.does(session, &args);
        reviews_cli::load(self.home(), CANVAS).reviews.last().unwrap().id.clone()
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if let Ok(conn) = conn::try_connect(&self.instance) {
            let _ = conn.tx.send(ClientMsg::Shutdown);
            let end = Instant::now() + Duration::from_secs(15);
            while conn::service_answers(&self.instance) && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        for _ in 0..50 {
            if std::fs::remove_dir_all(&self.root).is_ok() || !self.root.exists() {
                return;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

fn press(conn: &Conn, value: Value) {
    conn.tx.send(ClientMsg::Bus { json: value.to_string() }).unwrap();
}

/// The next refusal that this connection is told.
fn refusal(conn: &Conn) -> String {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        assert!(Instant::now() < end, "no refusal came");
        if let Ok(ServiceMsg::Error { message, .. }) = conn.rx.recv_timeout(Duration::from_millis(200)) {
            return message;
        }
    }
}

#[test]
fn a_message_to_another_person_needs_a_yes_from_a_known_caller() {
    let sandbox = Sandbox::new();
    let window = sandbox.start();
    let nameless = sandbox.connect(&ConnTarget::Loopback(sandbox.instance.clone()));
    let url = "https://github.com/o/r/pull/7";
    let draft = sandbox.file("draft.md", &format!("Hi Ana, about {url}: the retry loop never stops, and a test is missing."));

    // The review of a session: the user's setting counts, and the agent sends it.
    let own = sandbox.handoff("s-rev", url, &[]);
    sandbox.refuses("", &["review", "message", &own, "--draft", &draft]);
    sandbox.refuses("s-rev", &["review", "message", &own, "--draft", &draft]);
    sandbox.does("s-follow", &["review", "message", &own, "--draft", &draft]);
    assert_eq!(sandbox.review(&own).message.state, MessageState::Approved);
    sandbox.refuses("", &["review", "message", &own, "--sent", "--conversation", "c-ana"]);
    sandbox.refuses("", &["review", "message", &own, "--needs-you", "Which Ana?"]);
    sandbox.does("s-follow", &["review", "message", &own, "--sent", "--conversation", "c-ana", "--recipient", "Ana"]);
    // The checks and the requests, as the skill says them.
    let request = ["review", "request", "--conversation", "c-ana", "--message-id", "m1", "--kind", "re-review", "--text", "Again, please"];
    for args in [&request[..], &["review", "checked", "--conversation", "c-ana", "--mark", "m1"]] {
        sandbox.refuses("", args);
        sandbox.does("s-follow", args);
    }
    let asked = reviews_cli::load(sandbox.home(), CANVAS).requests[0].id.clone();
    sandbox.refuses("", &["review", "done", &asked]);
    sandbox.does("s-rev", &["review", "done", &asked]);
    let unwatch = json!({ "op": "unwatch", "conversation": "c-ana" });
    assert!(sandbox.drop_file(reviews_cli::REQUEST, "", unwatch.clone()).message.contains(REFUSED));
    let watched = || reviews_cli::load(sandbox.home(), CANVAS).conversation("c-ana").unwrap().watching;
    assert!(watched());
    assert!(sandbox.drop_file(reviews_cli::REQUEST, "s-follow", unwatch).ok && !watched());

    // A review that a program handed off waits for a yes, whatever the setting is.
    let other = "https://github.com/o/r/pull/8";
    let theirs = sandbox.handoff("", other, &["--session", "Reviewer"]);
    let draft = sandbox.file("draft8.md", &format!("Hi Ana, about {other}: two comments."));
    let said = sandbox.does("s-follow", &["review", "message", &theirs, "--draft", &draft]);
    assert!(said.contains("awaiting the user's approval"), "{said}");
    // Owner decision 2026-12-31: a known session can approve, not an anonymous program.
    let approve = json!({ "op": "approve", "review": theirs });
    for op in ["approve", "dismiss-message"] {
        let answer = sandbox.drop_file(reviews_cli::REQUEST, "", json!({ "op": op, "review": theirs }));
        assert!(!answer.ok && answer.message.contains(REFUSED), "{op}: {}", answer.message);
    }
    let lie = json!({ "type": reviews_cli::REQUEST, "source_name": "you", "by_person": true, "data": approve });
    std::fs::write(canvas_agents::bus::inbox_dir(sandbox.home()).join("lie.json"), lie.to_string()).unwrap();
    press(&window, json!({ "action": "emit", "event": lie }));
    sandbox.until("the two lies in the log", || sandbox.log().matches(&format!("review approve from {PROGRAM}: refused")).count() >= 3);
    // A connection that does not say which program it is, is no window.
    for op in ["approve", "dismiss-message"] {
        press(&nameless, json!({ "action": "reviews", "op": op, "review": theirs }));
        let why = refusal(&nameless);
        assert!(why.contains(REFUSED), "{op}: {why}");
    }
    assert_eq!(sandbox.review(&theirs).message.state, MessageState::AwaitingApproval);
    press(&window, json!({ "action": "reviews", "op": "approve", "review": theirs }));
    sandbox.until("the yes", || sandbox.review(&theirs).message.state == MessageState::Approved);
    assert!(sandbox.log().contains("review approve from you: Approved"), "{}", sandbox.log());
    sandbox.does("s-rev", &["review", "dismiss-message", &theirs]);
    assert_eq!(sandbox.review(&theirs).message.state, MessageState::Dismissed);
    let next = "https://github.com/o/r/pull/9";
    let pending = sandbox.handoff("", next, &["--session", "Reviewer"]);
    let draft = sandbox.file("draft9.md", &format!("Hi Ana, about {next}: one comment."));
    sandbox.does("s-follow", &["review", "message", &pending, "--draft", &draft]);
    sandbox.does("s-rev", &["review", "approve", &pending]);
    assert_eq!(sandbox.review(&pending).message.state, MessageState::Approved);
    assert!(sandbox.log().contains("done by Reviewer for the owner"));
    assert!(!sandbox.cli("s-rev", &["review", "approve", &pending]).0, "no second approval event");
}

#[test]
fn a_program_without_a_session_sends_a_follow_up_only_under_its_own_name() {
    let sandbox = Sandbox::new();
    let window = sandbox.start();
    let nameless = sandbox.connect(&ConnTarget::Loopback(sandbox.instance.clone()));
    let url = "https://github.com/o/r/pull/7";
    let tracked = |url: &str| prs_cli::load(sandbox.home(), CANVAS).prs.into_iter().find(|p| p.url == url);
    // What the skills say, from the sessions.
    sandbox.does("s-own", &["pr", "track", url]);
    sandbox.does("s-own", &["pr", "list"]);
    sandbox.does("s-pr", &["pr", "check", url]);
    sandbox.does("s-pr", &["pr", "dispatch", url, "--key", "k1", "--event", "pr.comment.new", "Read the new comments"]);
    assert_eq!(tracked(url).unwrap().dispatches[0].from, "PR coordinator");

    sandbox.does("", &["pr", "dispatch", url, "--key", "k2", "Do this now"]);
    let sent = tracked(url).unwrap().dispatches.into_iter().find(|d| d.key == "k2").unwrap();
    assert_eq!((sent.from.as_str(), sent.state), (PROGRAM, DispatchState::Blocked), "the owner does not run");
    let shown = || std::fs::read_dir(canvas_agents::reports::items_dir(sandbox.home())).into_iter().flatten().flatten().filter_map(|e| std::fs::read_to_string(e.path().join("body.txt")).ok()).any(|text| text.contains(&format!("Follow-up from {PROGRAM}: Do this now")));
    sandbox.until("its report", shown);

    // It takes nothing away and gives nothing to another session.
    sandbox.refuses("", &["pr", "untrack", url]);
    for op in [json!({ "op": "dismiss", "dispatch": sent.id }), json!({ "op": "retry", "dispatch": sent.id }), json!({ "op": "reassign", "dispatch": sent.id, "to": "Reviewer" })] {
        let answer = sandbox.drop_file(prs_cli::REQUEST, "", op.clone());
        assert!(!answer.ok && answer.message.contains(REFUSED), "{op}: {}", answer.message);
        let mut op = op;
        op["action"] = "prs".into();
        press(&nameless, op.clone());
        let why = refusal(&nameless);
        assert!(why.contains(REFUSED), "{op}: {why}");
    }
    let (ok, why) = sandbox.cli("", &["pr", "track", url, "--session", "Reviewer"]);
    assert_eq!(tracked(url).unwrap().owner, "s-own", "{ok} {why}");
    assert_eq!(tracked(url).unwrap().dispatches.len(), 2);

    // A window does, and so does the owner.
    press(&window, json!({ "action": "prs", "op": "dismiss", "dispatch": sent.id }));
    sandbox.until("the end of the follow-up", || tracked(url).unwrap().dispatches.iter().any(|d| d.id == sent.id && d.state == DispatchState::Dismissed));
    sandbox.does("s-own", &["pr", "untrack", url]);
    assert!(tracked(url).is_none());
    // A program can hand a new one off, and it is told who did it.
    sandbox.does("", &["pr", "track", url, "--session", "Owner"]);
    assert_eq!(tracked(url).unwrap().tracked_by, format!("handed off by {PROGRAM}"));
    press(&window, json!({ "action": "prs", "op": "untrack", "url": url }));
    sandbox.until("the end of the tracking", || tracked(url).is_none());
}

#[test]
fn reports_of_a_session_are_stored_as_its_skill_says() {
    let sandbox = Sandbox::new();
    let _window = sandbox.start();
    let brief = sandbox.file("brief.md", "# Morning brief\n\nNothing needs you.\n");
    let page = sandbox.file("triage.html", "<h1>Triage</h1><p>Two new.</p>");
    for args in [
        &["report", "publish", "--markdown", &brief, "--kind", "warn"][..],
        &["report", "publish", "--html", &page, "--title", "Daily triage"],
        &["report", "publish", "--message", "Sent to the owner", "--kind", "queued", "--pr", "https://github.com/o/r/pull/7", "--link", "Run=https://example.org/1", "--thread", "pr-7", "--session", "Owner"],
    ] {
        let said = sandbox.does("s-own", args);
        assert!(said.contains("Report stored"), "{said}");
    }
    let said = sandbox.does("", &["report", "publish", "--message", "Backup done", "--source", KEEPER]);
    assert!(said.contains("Report stored"), "{said}");
    let list = sandbox.does("", &["report", "list"]);
    assert!(list.contains("Owner") && list.contains("Backup done — from outside the canvas"), "{list}");
}
