//! One event for each rule that only the example `project-care` has: with the
//! rule taken away, the event ends in another way. It has a service of its own,
//! after the month.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use canvas_model::works::{NeedKind, RunState};
use canvas_sys::process;
use serde_json::{Value, json};

use crate::factory_room::{CANVAS, DAY, EXE, HOUR, MIN, Room, Time, Window};

const NAME: &str = "project-care";
/// The name that the stand-in has as a program outside the factory.
const SERVER: &str = "paintd";

struct Rules {
    room: Room,
    window: Window,
    time: Time,
    /// The questions so far (kind and title), and the results with a verdict.
    asked: BTreeSet<(String, String)>,
    judged: BTreeSet<String>,
}

type Event = fn(&mut Rules);

/// A program outside the factory, which ends with the test.
struct Outside(Child);

impl Drop for Outside {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub fn all() {
    let room = Room::new(&[NAME]);
    let folder = room.folder(NAME);
    git(&folder, &["init", "-q"]);
    git(&folder, &["add", "README.md"]);
    git(&folder, &["-c", "user.name=A person", "-c", "user.email=person@example.com", "commit", "-q", "-m", "First"]);
    let file = folder.join(".canvas").join("factory.yaml");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("outside: [dev-server]"));
    let off = std::env::var("RULE_OFF").unwrap_or_default();
    let mut text = text.replace("\r\n", "\n");
    let block = |from: &str, to: &str| { let a = text.find(from).unwrap(); let b = a + text[a..].find(to).unwrap(); text[a..b].to_owned() };
    let gone = match off.as_str() {
        "" => String::new(),
        only if only.starts_with("only ") || only == "last keep" => String::new(),
        "checklist" => block("checklist: ", "\n"),
        "fast" => block("fast: ", "\nchecklist"),
        "commands" => block("commands: ", "    uses:"),
        "limits.put_back" => block("put_back: ", "\n"),
        "features: round" => block("features: round", "\n"),
        "mix" => block("mix: {", "\n"),
        "limits.waiting_checks" => block("waiting_checks: ", "\n"),
        "during_pause" => block("during_pause: ", "\n"),
        "repeat_limit" => block("repeat_limit: 12", "   "),
        "keep" => block("keep: {", "\n"),
        "helpers" => block("# helpers:", "loops:"),
        _ => panic!("{off}"),
    };
    if !off.is_empty() && !off.starts_with("only ") && off != "last keep" {
        println!("    WITHOUT {gone:?}");
        text = text.replace(&gone, if off == "commands" { "agent: worker\n    prompt: .canvas/prompts/build.md\n" } else if off == "repeat_limit" { "repeat_limit: 0" } else { "" });
    }
    std::fs::write(&file, text.replace("outside: [dev-server]", &format!("outside: [{SERVER}]"))).unwrap();
    let time = room.time();
    // The example has its helper in a comment: each project has another one.
    let text = std::fs::read_to_string(&file).unwrap();
    let helper = room.root.join("bin").join(format!("claude{}", std::env::consts::EXE_SUFFIX)).display().to_string().replace('\\', "/");
    let open: String = text.lines().map(|line| format!("{}\n", if line.starts_with("# helpers:") || line.starts_with("#   ") { &line[2..] } else { line })).collect();
    let mine = open.replace("[python, -m, http.server, \"8000\"]", &format!("[\"{helper}\", \"-p\", serve]"));
    assert!(open != mine || off == "helpers");
    std::fs::write(&file, mine).unwrap();
    let log = room.root.join("log");
    let worker = json!({ "play": log, "of": { "serve": { "append": log.join("helper"), "sleep_ms": 1_800_000 } } }).to_string();
    let mut window = room.start(&[("ATELIER_FAKE_WORKER", &worker)]);
    window.approve(NAME);
    let mut rules = Rules { room, window, time, asked: BTreeSet::new(), judged: BTreeSet::new() };
    let mut events: [(&str, Event); 11] = [
        // The first one: at most 50 folders go in an hour, the oldest first.
        ("keep", Rules::old_folders_go_and_failed_ones_stay),
        ("checklist", Rules::a_line_is_done_one_time),
        ("fast", Rules::a_small_request_needs_no_plan),
        ("commands", Rules::a_program_sends_work_back),
        ("limits.put_back", Rules::not_now_has_an_end),
        ("features: round", Rules::only_a_strange_feature_asks),
        ("mix", Rules::features_go_before_older_repairs),
        ("limits.waiting_checks", Rules::nothing_new_while_the_tests_wait),
        ("during_pause", Rules::one_loop_looks_in_a_pause),
        ("repeat_limit", Rules::the_same_again_and_again_ends),
        // The last one: it ends the factory.
        ("helpers", Rules::a_program_runs_as_long_as_the_factory),
    ];
    if off == "last keep" {
        events.swap(0, 9);
        assert_eq!(events[9].0, "keep");
    }
    for (rule, event) in events {
        if !off.is_empty() && off != "last keep" && off.trim_start_matches("only ") != rule {
            continue;
        }
        let begin = Instant::now();
        // Another hour of the limit of starts.
        rules.time.sleep(2 * HOUR);
        event(&mut rules);
        rules.rest();
        println!("    the rule {rule}: right, {} s", begin.elapsed().as_secs());
    }
}

fn git(folder: &Path, args: &[&str]) {
    let out = Command::new("git").arg("-C").arg(folder).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

impl Rules {
    /// Reads what came, and answers as a person who is there.
    fn work(&mut self) {
        while self.window.take() {}
        let Some(page) = self.window.page.factories.iter().find(|one| one.group == NAME).cloned() else { return };
        for ready in page.ready {
            if self.judged.insert(ready.title) {
                self.window.todo(json!({ "op": "verdict", "id": ready.id, "verdict": "good" }));
            }
        }
        for need in page.needs {
            // One answer is enough: the page can still show it for a moment.
            // A proposal and the look at its result have the same title.
            if !self.asked.insert((format!("{:?}", need.kind), need.title.clone())) {
                continue;
            }
            println!("    asked ({:?}, after {} starts): {:?}: {:?}", need.kind, self.makers().len(), need.title, need.reason);
            match need.kind {
                NeedKind::Proposal => self.window.todo(json!({ "op": "accept", "id": need.todo })),
                NeedKind::Review => self.window.todo(json!({ "op": "verdict", "id": need.todo, "verdict": "good" })),
                _ => {
                    let word = ["Accept", "Start it", "Try again"].into_iter().find(|word| need.choices.iter().any(|one| one == word)).unwrap_or_else(|| panic!("no answer to {need:?}"));
                    self.window.answer(NAME, &need, word);
                }
            }
        }
    }

    #[track_caller]
    fn until<T>(&mut self, what: &str, found: impl Fn(&Rules) -> Option<T>) -> T {
        self.within(150, what, found)
    }

    #[track_caller]
    fn within<T>(&mut self, seconds: u64, what: &str, found: impl Fn(&Rules) -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(seconds);
        loop {
            self.work();
            if let Some(found) = found(self) {
                return found;
            }
            assert!(Instant::now() < end, "timed out: {what}\nstarts: {:?}\npage: {}", self.makers(), serde_json::to_string_pretty(&self.window.page).unwrap());
        }
    }

    /// So many real seconds go by, each one half a minute of the factory.
    fn pass(&mut self, seconds: u64) {
        let end = Instant::now() + Duration::from_secs(seconds);
        while Instant::now() < end {
            self.work();
        }
    }

    /// Nothing runs, waits or is open.
    fn rest(&mut self) {
        self.until("the factory is at rest", |rules| {
            let page = rules.window.page.factories.iter().find(|one| one.group == NAME)?;
            (page.runs.is_empty() && page.requests.is_empty() && page.ready.is_empty() && page.needs.is_empty() && page.waits.is_empty()).then_some(())
        });
    }

    /// The titles of the steps in the order of their starts.
    fn makers(&self) -> Vec<String> {
        self.room.starts().into_iter().filter(|start| start.role == "maker" && !start.words).map(|start| start.title).collect()
    }

    fn times(&self, title: &str) -> usize {
        self.makers().iter().filter(|one| *one == title).count()
    }

    /// Its result waited for a yes.
    fn asked_at_end(&self, title: &str) -> bool {
        self.asked.iter().any(|(kind, asked)| kind == "Review" && asked == title || *asked == format!("{title}: is this right?"))
    }

    fn tell(&mut self, text: &str) {
        self.window.tell(NAME, text);
    }

    fn lines(&self, lines: &[&str]) {
        let file = self.room.folder(NAME).join("TODO.md");
        let old = std::fs::read_to_string(&file).unwrap();
        std::fs::write(file, format!("{old}{}\n", lines.join("\n"))).unwrap();
    }

    fn todos(&self) -> Vec<Value> {
        let book = self.room.instance.home.join("canvas-agents").join(CANVAS).join("todos").join("book.json");
        let book: Value = std::fs::read(book).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
        book["todos"].as_array().cloned().unwrap_or_default()
    }

    /// Without `checklist` no line starts; without its memory one starts two times.
    fn a_line_is_done_one_time(&mut self) {
        self.lines(&["- [ ] Sharpen the icon", "- [x] An old line"]);
        self.until("the line", |rules| (rules.times("Sharpen the icon") == 1).then_some(()));
        self.rest();
        let file = self.room.folder(NAME).join("TODO.md");
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("- [x] Sharpen the icon"), "{text}");
        // The line moves, and somebody takes its tick away.
        let rest = text.replace("- [x] Sharpen the icon\n", "");
        std::fs::write(&file, format!("- [ ] Sharpen the icon\n{rest}")).unwrap();
        self.time.sleep(HOUR);
        self.pass(10);
        std::fs::write(&file, text).unwrap();
        assert_eq!((self.times("Sharpen the icon"), self.times("An old line")), (1, 0));
        // It was accepted one time: that it belongs to no goal is no second question.
        let asked: Vec<_> = self.asked.iter().filter(|(_, title)| title.contains("Sharpen the icon")).map(|(kind, _)| kind.as_str()).collect();
        assert!(asked.contains(&"Proposal") && !asked.contains(&"Decide"), "{asked:?}");
    }

    /// Without `fast` the step has the key of a run of the Planner.
    fn a_small_request_needs_no_plan(&mut self) {
        let title = "Say hello on the first page";
        let factory = self.room.key(NAME);
        self.window.yes(json!({ "op": "tell", "factory": factory, "kind": "live", "text": title }));
        self.until("the worker", |rules| (rules.times(title) == 1).then_some(()));
        let keys: Vec<String> = self.todos().iter().filter(|todo| todo["title"] == title).filter_map(|todo| todo["made"]["key"].as_str().map(str::to_owned)).collect();
        assert!(keys.iter().any(|key| key.starts_with("fast:")), "{keys:?}");
        self.rest();
        self.window.yes(json!({ "op": "control", "factory": self.room.key(NAME), "act": { "do": "end_live" } }));
        // Its request is closed already: the factory's own step needs no yes for that.
        let clean = "Clean up after the live work";
        self.until("the clean-up", |rules| (rules.times(clean) == 1).then_some(()));
        self.rest();
        assert!(!self.asked.iter().any(|(kind, title)| kind != "Review" && title.contains(clean)), "{:?}", self.asked);
    }

    /// Without `commands` nobody sees the spaces that the first try leaves.
    fn a_program_sends_work_back(&mut self) {
        let title = "Untidy: a line about colours";
        self.tell(title);
        self.until("its result", |rules| rules.judged.contains(title).then_some(()));
        assert_eq!(self.times(title), 2);
        assert!(self.prompt(title).contains("git diff --check"), "the worker does not know why: {}", self.prompt(title));
    }

    /// The prompt of the last run of a step.
    fn prompt(&self, title: &str) -> String {
        let run = self.room.starts().into_iter().rfind(|start| start.role == "maker" && !start.words && start.title == title).unwrap().run;
        std::fs::read_to_string(canvas_agents::works::dir(&self.room.instance.home, &self.room.key(NAME)).join("runs").join(run).join("prompt.md")).unwrap()
    }

    /// The stand-in says "not now" four times. Without `put_back` that is never a failed try.
    fn not_now_has_an_end(&mut self) {
        let title = "Not now: wait for the paint";
        self.tell(title);
        let end = Instant::now() + Duration::from_secs(150);
        while !self.judged.contains(title) {
            assert!(Instant::now() < end, "no end after {} starts", self.times(title));
            self.work();
            self.time.sleep(10 * MIN);
        }
        assert_eq!(self.times(title), 5);
        assert!(self.prompt(title).contains("it put the step off more than 3 times in a row"), "{}", self.prompt(title));
    }

    /// Without `features: round` each part of the owner's own feature asks at its end too.
    fn only_a_strange_feature_asks(&mut self) {
        let (own, strange) = ("Feature: a page of help in two parts", "Feature: a second colour");
        self.tell(own);
        self.lines(&[&format!("- [ ] {strange}")]);
        self.until("both features", |rules| (rules.judged.contains(own) && rules.asked_at_end(strange)).then_some(()));
        self.rest();
        // Each part is there to be looked at, and none is a question.
        let kinds: BTreeSet<&str> = self.asked.iter().filter(|(_, title)| title.contains(own)).map(|(kind, _)| kind.as_str()).collect();
        assert_eq!(kinds, BTreeSet::from(["Review"]), "{:?}", self.asked);
        // It was built already when it was known to be new: before its tests nobody is asked.
        assert!(!self.asked.iter().any(|(_, title)| *title == format!("Start this? {strange}")), "{:?}", self.asked);
    }

    /// Without `mix` the repairs start first: they came first.
    fn features_go_before_older_repairs(&mut self) {
        let hold = self.room.root.join("log").join("hold");
        std::fs::write(&hold, "").unwrap();
        self.tell("A step that holds the only place");
        self.until("the first step", |rules| (rules.times("A step that holds the only place") == 1).then_some(()));
        let titles: Vec<String> = ["Repair", "Feature"].iter().flat_map(|kind| (0..4).map(move |n| format!("{kind}: the part {n}"))).collect();
        for title in &titles {
            self.tell(title);
        }
        // Each one is in the book as a step of the Planner.
        self.until("the plans", |rules| {
            let todos = rules.todos();
            titles.iter().all(|title| todos.iter().any(|todo| todo["title"] == title.as_str() && todo["made"]["key"].is_string())).then_some(())
        });
        let before = self.makers().len();
        std::fs::remove_file(&hold).unwrap();
        self.until("all steps", |rules| titles.iter().all(|title| rules.times(title) >= 1).then_some(()));
        let order = self.makers()[before..].to_vec();
        assert!(order[..4].iter().filter(|title| title.starts_with("Feature: ")).count() >= 2, "{order:?}");
    }

    /// Without `waiting_checks` all lines of the list are built while no test can run.
    fn nothing_new_while_the_tests_wait(&mut self) {
        let server = self.room.root.join("bin").join(format!("{SERVER}{}", std::env::consts::EXE_SUFFIX));
        std::fs::copy(EXE, &server).unwrap();
        let mine = json!({ "sleep_ms": 600_000 }).to_string();
        let server = Outside(Command::new(server).args(["-p", "below"]).env("ATELIER_FAKE_COPILOT", "1").env("ATELIER_FAKE_WORKER", mine).stdin(Stdio::null()).stdout(Stdio::null()).spawn().unwrap());
        // The service looks for it from time to time.
        self.time.sleep(5 * MIN);
        self.pass(5);
        let titles: Vec<String> = (0..6).map(|n| format!("The small part {n}")).collect();
        self.lines(&titles.iter().map(|title| format!("- [ ] {title}")).collect::<Vec<_>>().iter().map(String::as_str).collect::<Vec<_>>());
        let why = self.until("the words of the wait", |rules| rules.window.page.factories.iter().flat_map(|one| &one.waits).find(|wait| wait.why.contains("no new work")).map(|wait| wait.why.clone()));
        println!("    {why:?}");
        // The person's own work goes on.
        let own = "A thing that the person needs";
        self.tell(own);
        self.until("the person's work", |rules| (rules.times(own) == 1).then_some(()));
        let built = titles.iter().filter(|title| self.times(title) > 0).count();
        assert_eq!(built, 3, "{:?}", self.makers());
        drop(server);
        self.until("the other lines", |rules| titles.iter().all(|title| rules.times(title) == 1).then_some(()));
    }

    /// Without `during_pause` the loop does not look, as all other work.
    fn one_loop_looks_in_a_pause(&mut self) {
        let factory = self.room.key(NAME);
        self.window.yes(json!({ "op": "control", "factory": factory, "act": { "do": "pause" } }));
        self.window.factory(NAME, "the pause", |page| (page.state == RunState::Paused).then_some(()));
        let looked = |rules: &Rules| rules.window.page.factories.iter().flat_map(|one| &one.loops).find(|one| one.id.ends_with("/look")).expect("the loop is on the page").last_ms;
        let (mut before, title) = (looked(self), "Work that waits for the end of the pause");
        self.tell(title);
        for _ in 0..2 {
            self.time.sleep(HOUR + 20 * MIN);
            before = self.until("one more look", |rules| Some(looked(rules)).filter(|at| *at > before));
        }
        assert_eq!(self.times(title), 0);
        self.window.yes(json!({ "op": "control", "factory": self.room.key(NAME), "act": { "do": "resume" } }));
        self.until("the work after the pause", |rules| rules.judged.contains(title).then_some(()));
    }

    /// The folders of the runs of a step, in the order of their starts.
    fn folders(&self, title: &str) -> Vec<PathBuf> {
        let runs = canvas_agents::works::dir(&self.room.instance.home, &self.room.key(NAME)).join("runs");
        self.room.starts().into_iter().filter(|start| start.role == "maker" && start.title == title).map(|start| runs.join(start.run)).collect()
    }

    /// Where the files of the factory still name a run, and which folders are left.
    fn names(&self, run: &Path) -> String {
        let dir = canvas_agents::works::dir(&self.room.instance.home, &self.room.key(NAME));
        let id = run.file_name().unwrap().to_string_lossy().into_owned();
        let mut found = Vec::new();
        for name in ["state.json", "state.json.prev"] {
            let text = std::fs::read_to_string(dir.join(name)).unwrap_or_default();
            for (at, _) in text.match_indices(&id).filter(|(at, _)| !text[at + id.len()..].starts_with(|c: char| c.is_ascii_alphanumeric())).take(6) {
                let from = (0..=at.saturating_sub(120)).rev().find(|n| text.is_char_boundary(*n)).unwrap_or(0);
                found.push(format!("{name}: {}", text[from..].chars().take(200).collect::<String>()));
            }
        }
        let files: Vec<_> = std::fs::read_dir(run).into_iter().flatten().flatten().map(|file| file.file_name()).collect();
        let left = std::fs::read_dir(dir.join("runs")).into_iter().flatten().flatten().count();
        let health = self.window.page.factories.iter().map(|one| format!("{} {:?}", one.summary, one.health)).collect::<Vec<_>>();
        format!("{id}, {left} folders left, its files {files:?}, named at {found:#?}, the factory {health:?}")
    }

    /// With `repeat_limit: 0` the first run goes on to its end, and is the only one.
    fn the_same_again_and_again_ends(&mut self) {
        let title = "Again and again: a look at one file";
        self.tell(title);
        self.until("its result", |rules| rules.judged.contains(title).then_some(()));
        assert_eq!(self.times(title), 2);
        assert!(self.prompt(title).contains("I look at the same file once more"), "the worker does not know why: {}", self.prompt(title));
    }

    /// With the usual 30 days the folder of the good run stays.
    fn old_folders_go_and_failed_ones_stay(&mut self) {
        let (good, bad) = ("A step that goes well", "Again and again: a step that ends badly");
        for title in [good, bad] {
            self.tell(title);
        }
        self.until("both results", |rules| (rules.judged.contains(good) && rules.judged.contains(bad)).then_some(()));
        self.rest();
        let (well, badly) = (self.folders(good), self.folders(bad));
        assert!(well.len() == 1 && badly.len() == 2 && well.iter().chain(&badly).all(|dir| dir.is_dir()), "{well:?} {badly:?}");
        self.time.sleep(8 * DAY);
        // It cleans up when the clock was steady for an hour: two minutes here.
        let end = Instant::now() + Duration::from_secs(300);
        while well[0].exists() {
            assert!(Instant::now() < end, "the folder of the good run stays: {}", self.names(&well[0]));
            self.work();
        }
        assert!(badly[0].is_dir(), "the folder of the failed run is gone");
    }

    /// Without `helpers` nobody starts it.
    fn a_program_runs_as_long_as_the_factory(&mut self) {
        let log = self.room.root.join("log").join("helper");
        let pids = || std::fs::read_to_string(&log).unwrap_or_default().lines().map(|line| line.parse().unwrap()).collect::<Vec<u32>>();
        let lives = |pid: u32| process::process_start_ms(pid).is_some();
        let one = self.until("the helper", |_| (pids().len() == 1).then(|| pids()[0]));
        self.window.yes(json!({ "op": "control", "factory": self.room.key(NAME), "act": { "do": "pause" } }));
        self.pass(4);
        assert!(lives(one) && pids().len() == 1, "it runs since the approval, and also in the pause: {:?}", pids());
        self.window.yes(json!({ "op": "control", "factory": self.room.key(NAME), "act": { "do": "resume" } }));
        // It ends each time: after three starts in an hour the person hears it.
        let wrong = |rules: &Rules| rules.window.page.factories.iter().flat_map(|one| &one.wrong).find(|one| one.id.contains("helper:preview")).map(|one| one.text.clone());
        // Each one is ended only one time: later its number can be of another program.
        let ended = std::cell::Cell::new(0);
        let why = self.until("the alert", |rules| {
            for pid in pids().into_iter().skip(ended.get()) {
                ended.set(ended.get() + 1);
                process::process_start_ms(pid).map(|started| process::kill_started(pid, started));
            }
            wrong(rules)
        });
        // The first one was no longer in this hour.
        let starts = pids().len();
        println!("    after {starts} starts: {why:?}");
        assert!((3..=4).contains(&starts), "{starts}");
        self.pass(25);
        assert_eq!(pids().len(), starts, "it starts again after its alert");
        for act in ["pause", "resume"] {
            self.window.yes(json!({ "op": "control", "factory": self.room.key(NAME), "act": { "do": act } }));
            self.pass(2);
        }
        let last = self.until("a start by the person", |_| (pids().len() == starts + 1).then(|| pids()[starts]));
        self.window.yes(json!({ "op": "control", "factory": self.room.key(NAME), "act": { "do": "stop_now" } }));
        self.until("its end with the factory", |_| (!lives(last)).then_some(()));
    }
}
