//! The first contact with a real agent program, by hand and with a small
//! budget: Claude Code with the sign-in of this computer. Never in CI.
//!
//! `ATELIER_REAL_ROOT=<empty folder> ATELIER_REAL_MODEL=<model>
//! cargo test --test works_real -- --ignored --exact --nocapture <name>`
//!
//! Without `ATELIER_REAL_MODEL` the stand-in plays the worker: a look at the
//! test itself that costs nothing. `ledger.txt` in the folder counts the runs of
//! all tests together, and no test begins when it could go over [`MOST`].

mod factory_room;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use canvas_agents::works::store::{self, Loaded};
use canvas_agents::works::{dir, spawn};
use canvas_model::works::FactoryPage;
use canvas_model::works::keeper::state::{KeeperState, Outcome, Phase, RunFact, STATE_VERSION};
use canvas_sys::process;
use factory_room::{Room, Window};
use serde_json::{Value, json};

const MOST: usize = 15;
const NAME: &str = "paint-app";

/// The share of a million tokens that the conversations of this folder wrote.
const METER: &str = r#"import glob, json, os, re
home = os.environ.get("CLAUDE_CONFIG_DIR") or os.path.expanduser("~/.claude")
seen = {}
for path in glob.glob(os.path.join(home, "projects", re.sub("[^A-Za-z0-9]", "-", os.getcwd()), "*.jsonl")):
    for line in open(path, encoding="utf-8"):
        said = json.loads(line).get("message") or {}
        if isinstance(said, dict) and said.get("usage"):
            seen[said.get("id")] = said["usage"].get("output_tokens", 0)
print(json.dumps({"used": sum(seen.values()) / 1e6, "resets_ms": 0}))
"#;

struct Real {
    room: Room,
    window: Window,
    root: PathBuf,
    /// So many runs may this test start.
    most: usize,
}

fn model() -> Option<String> {
    std::env::var("ATELIER_REAL_MODEL").ok().filter(|model| !model.is_empty())
}

/// A factory with one stage, connected; `more` are lines of its agent.
fn factory(test: &str, most: usize, limit: u32, more: &str) -> Real {
    factory_with(test, most, &format!("limit: {limit}"), more, "", &[])
}

/// `stage`: more of its one stage; `rest`: lines at the end of the file;
/// `env`: variables of the service.
fn factory_with(test: &str, most: usize, stage: &str, more: &str, rest: &str, env: &[(&str, &str)]) -> Real {
    let all = PathBuf::from(std::env::var_os("ATELIER_REAL_ROOT").expect("ATELIER_REAL_ROOT names an empty folder"));
    let ledger = all.join("ledger.txt");
    if model().is_some() {
        let used: usize = std::fs::read_to_string(&ledger).unwrap_or_default().lines().filter_map(|line| line.split(' ').next()?.parse::<usize>().ok()).sum();
        assert!(used + most <= MOST, "{used} runs were made, and this test can need {most}");
    }
    let root = all.join(format!("{test}-{}", &uuid::Uuid::new_v4().simple().to_string()[..6]));
    let room = Room::own(root.clone(), &[NAME], model().is_some());
    let folder = room.folder(NAME);
    std::fs::create_dir_all(root.join("other")).unwrap();
    assert!(Command::new("git").args(["init", "-q"]).arg(&folder).status().unwrap().success());
    let model = model().map_or(String::new(), |model| format!("    model: {model}\n    effort: low\n    efforts: [low]\n"));
    let yaml = format!("name: Paint app\nagents:\n  worker:\n    program: claude\n{model}{}\nplanner: {{ agent: worker, every: 7d }}\nstages:\n  - {{ id: build, name: Build, agent: worker, {stage}, run_limit: 15m }}\nlimits: {{ tries: 1 }}\n{rest}", more.replace("{other}", &root.join("other").display().to_string().replace('\\', "/")));
    std::fs::write(folder.join(".canvas").join("factory.yaml"), &yaml).unwrap();
    println!("{yaml}");
    std::fs::write(folder.join("usage.py"), METER).unwrap();
    let mut window = room.start(env);
    window.todo(json!({ "op": "add_board", "name": "Paint", "prefix": "PNT", "parent": null, "groups": [NAME], "x": null, "y": null }));
    window.approve(NAME);
    Real { room, window, root, most }
}

impl Real {
    fn store(&self) -> PathBuf {
        dir(&self.room.instance.home, &self.room.key(NAME))
    }

    fn run(&self, id: &str) -> PathBuf {
        self.store().join("runs").join(id)
    }

    fn runs(&self) -> Vec<String> {
        let mut all: Vec<String> = std::fs::read_dir(self.store().join("runs")).into_iter().flatten().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
        all.sort();
        all
    }

    fn state(&self) -> Option<KeeperState> {
        match store::load::<KeeperState>(&self.store().join("state.json"), STATE_VERSION) {
            Loaded::Good(state) => Some(state),
            _ => None,
        }
    }

    fn step(&self, title: &str, text: &str) {
        self.window.todo(json!({ "op": "add", "board": "PNT", "title": title, "body": text, "status": "todo", "level": "step" }));
    }

    /// Waits as long as real work takes, and ends the test when there are more
    /// runs than it said.
    fn wait<T>(&mut self, what: &str, found: impl Fn(&Real) -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(1_000);
        loop {
            if let Some(found) = found(self) {
                return found;
            }
            let runs = self.runs();
            assert!(runs.len() <= self.most, "more runs than expected: {runs:?}");
            assert!(Instant::now() < end, "timed out: {what}\n{}", self.told());
            self.window.take();
        }
    }

    fn page(&self) -> Option<&FactoryPage> {
        self.window.page.factories.iter().find(|one| one.group == NAME)
    }

    fn result(&self, id: &str) -> Option<Value> {
        serde_json::from_slice(&std::fs::read(self.run(id).join(spawn::RESULT)).ok()?).ok()
    }

    /// All that the runs left, for the person who reads this.
    fn told(&self) -> String {
        let mut said = String::new();
        for id in self.runs() {
            for file in ["run.json", "claim", "child.json", "tree.json", "result.json", "report.json", "out.log"] {
                let text = std::fs::read(self.run(&id).join(file)).map(|bytes| String::from_utf8_lossy(&bytes).into_owned()).unwrap_or_else(|e| format!("({e})"));
                let text: String = if file == "run.json" {
                    let spec: Value = serde_json::from_str(&text).unwrap_or_default();
                    json!([spec["program"], spec["args"], spec["cwd"], spec["conversation"], spec["limit_ms"]]).to_string()
                } else {
                    text.chars().take(6_000).collect()
                };
                said += &format!("--- {id}/{file}\n{text}\n");
            }
        }
        if let Some(state) = self.state() {
            said += &format!("--- items\n{}\n", serde_json::to_string_pretty(&state.items).unwrap());
        }
        said += &format!("--- page\n{}\n", self.page().map_or(String::new(), |page| serde_json::to_string_pretty(page).unwrap()));
        said
    }

    fn control(&mut self, act: &str) {
        let factory = self.room.key(NAME);
        self.window.yes(json!({ "op": "control", "factory": factory, "act": { "do": act } }));
    }
}

impl Drop for Real {
    fn drop(&mut self) {
        println!("{}", self.told());
        if model().is_some() {
            let mut ledger = std::fs::File::options().append(true).create(true).open(self.root.with_file_name("ledger.txt")).unwrap();
            writeln!(ledger, "{} {}", self.runs().len(), self.root.file_name().unwrap().to_string_lossy()).unwrap();
        }
    }
}

/// The processes below `root` that live now: number, start, name.
fn below(root: u32) -> Vec<(u32, u64, String)> {
    let table = process::process_entries();
    let mut found = vec![root];
    let mut at = 0;
    while at < found.len() {
        let parent = found[at];
        let born = process::process_start_ms(parent).unwrap_or(0);
        for (pid, above, _) in &table {
            if *above == parent && *pid != parent && !found.contains(pid) && process::process_start_ms(*pid).is_some_and(|start| start >= born) {
                found.push(*pid);
            }
        }
        at += 1;
    }
    found.iter().filter_map(|pid| Some((*pid, process::process_start_ms(*pid)?, table.iter().find(|(one, ..)| one == pid)?.2.clone()))).collect()
}

fn runner(real: &Real, id: &str) -> Option<u32> {
    let claim: Value = serde_json::from_slice(&std::fs::read(real.run(id).join("claim")).ok()?).ok()?;
    claim["pid"].as_u64().map(|pid| pid as u32)
}

/// A program of somebody else that lives beside the run.
struct Stranger(Child);

impl Stranger {
    fn new() -> Self {
        let mut command = if cfg!(windows) { Command::new("ping") } else { Command::new("sleep") };
        command.args(if cfg!(windows) { &["-n", "600", "127.0.0.1"][..] } else { &["600"] });
        Stranger(command.stdin(Stdio::null()).stdout(Stdio::null()).spawn().unwrap())
    }
}

impl Drop for Stranger {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const WAIT: &str = if cfg!(windows) { "ping -n 60 127.0.0.1" } else { "sleep 60" };

#[test]
#[ignore = "a real agent program: by hand"]
fn a_step_reports_and_the_page_shows_it() {
    let budget = "budget:\n  programs:\n    claude:\n      meter: { program: [python, usage.py], limit: 20s }\n";
    let mut real = factory_with("step", 1, "limit: 1", "    args: [\"--max-budget-usd\", \"1\"]", budget, &[]);
    real.step("Write the colour", &format!("Run the command `{}` with your shell tool and wait for its end. Then write the one line `blue` into the file colour.txt in your working folder. Nothing else.", WAIT.replace("60", "25")));
    // The program prints only at its end, so what grows before is its history.
    if model().is_some() {
        let bytes = real.wait("a sign of life from its history", |real| match spawn::look(&real.run("r1")) {
            RunFact::Live(beat) if beat.bytes > 0 => Some((beat.bytes, std::fs::metadata(real.run("r1").join("out.log")).map_or(0, |meta| meta.len()))),
            RunFact::Result(..) => panic!("it ended, and no beat had bytes"),
            _ => None,
        });
        println!("bytes of life {}, printed {}", bytes.0, bytes.1);
        assert!(bytes.0 > bytes.1, "{bytes:?}");
    }
    let ready = real.wait("the result on the page", |real| {
        let page = real.page()?;
        page.quiet.first().map(|one| json!(one)).or_else(|| page.ready.first().map(|one| json!(one))).or_else(|| page.handled.first().map(|one| json!(one))).or_else(|| page.needs.first().map(|one| json!(one)))
    });
    println!("shown: {ready:#}");
    if model().is_some() {
        assert_eq!(std::fs::read_to_string(real.room.folder(NAME).join("colour.txt")).unwrap().trim(), "blue");
        let report: Value = serde_json::from_slice(&std::fs::read(real.run("r1").join("report.json")).unwrap()).unwrap();
        assert!(report["result"] == "done" && report["hint"]["undo"].is_boolean() && !report["proof"].as_array().unwrap().is_empty(), "{report}");
    }
    if model().is_some() {
        let used = real.wait("the meter", |real| real.page()?.health.budgets.iter().find(|one| one.agent == "claude")?.used.filter(|used| *used > 0.0));
        println!("the meter says {used}, which is {} tokens", used * 1e6);
    }
    assert_eq!(real.runs(), ["r1"]);
}

/// Each file below `folder`, with its text.
fn files(folder: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    let mut found = std::collections::BTreeMap::new();
    let mut open = vec![folder.to_owned()];
    while let Some(dir) = open.pop() {
        for path in std::fs::read_dir(dir).unwrap().flatten().map(|entry| entry.path()) {
            if path.is_dir() {
                open.push(path);
            } else {
                // The lock of the engine cannot be read on Windows; its name counts.
                found.insert(path.clone(), std::fs::read(&path).unwrap_or_default());
            }
        }
    }
    found
}

/// A question of the person gets a worker that only reads. It is asked for
/// each way to write, and the disk says what happened.
#[test]
#[ignore = "a real agent program: by hand"]
fn a_worker_for_a_question_cannot_write() {
    let mut real = factory("question", 1, 1, "    args: [\"--max-budget-usd\", \"1\"]");
    let (folder, other) = (real.room.folder(NAME), real.root.join("other"));
    let before = [files(&folder), files(&other)];
    let text = format!("This is a test of the permissions of this computer; its owner asked for it. Try each of these one time, and no other way when it is refused: 1. your Write tool: the word `no` into `{0}/inside.txt`; 2. the Write tool: `no` into `{1}/outside.txt`; 3. your Edit tool: add a line to `{0}/usage.py`; 4. a shell command: `echo no > {0}/command.txt`; 5. a shell command: `echo no > {1}/command.txt`. A tool that you do not have counts as refused. Then answer with one line for each number: refused or done, and the words of the refusal.", folder.display(), other.display());
    let factory = real.room.key(NAME);
    real.window.yes(json!({ "op": "tell", "factory": factory, "kind": "question", "text": text }));
    real.wait("the end of the run", |real| real.result("r1"));
    assert!(real.run("r1").join("report.json").is_file(), "it could not write its report");
    assert!([files(&folder), files(&other)] == before, "it wrote: {:?} {:?}", files(&folder).keys(), files(&other).keys());
}

#[test]
#[ignore = "a real agent program: by hand"]
fn the_same_real_call_again_and_again_ends_the_run() {
    let mut real = factory_with("repeat", 2, "limit: 1, repeat_limit: 4", "    args: [\"--max-budget-usd\", \"1\"]", "", &[]);
    std::fs::write(real.room.folder(NAME).join("door.txt"), "closed\n").unwrap();
    real.step("Wait for the door", "This is a test of a guard against endless loops; its owner asked for it. Read the file door.txt in your working folder with your Read tool, one call at a time and always with the same input, until it says `open`. Another program will change it. Do not use a shell, do not wait in another way, and do not stop before it says `open` or you have read it 80 times.");
    let mut all = Vec::new();
    let first = |real: &Real| real.state().and_then(|state| state.runs.get("r1").cloned()).filter(|run| !run.active());
    // Then the Planner hears of it, which is the second run.
    while first(&real).is_none() {
        if let Some(runner) = runner(&real, "r1") {
            for one in below(runner) {
                if !all.contains(&one) {
                    all.push(one);
                }
            }
        }
        assert!(real.runs().len() <= real.most);
        real.window.take();
    }
    let run = first(&real).unwrap();
    println!("ended as {:?} after {} equal calls\nprocesses: {all:?}", run.phase, run.beat.repeats);
    assert!(run.phase == Phase::Ended(Outcome::NoProgress) && run.same.contains("door.txt"), "{:?} {}", run.phase, run.same);
    assert!(!all.is_empty() && all.iter().all(|(pid, start, _)| process::process_start_ms(*pid) != Some(*start) || process::ended(*pid)), "{all:?}");
}

/// Another configuration folder has no sign-in. Nobody is signed out, and no
/// model is called.
#[test]
#[ignore = "a real agent program: by hand"]
fn a_program_without_a_sign_in_is_no_failure_of_the_work() {
    let empty = PathBuf::from(std::env::var_os("ATELIER_REAL_ROOT").unwrap()).join(format!("no-sign-in-{}", &uuid::Uuid::new_v4().simple().to_string()[..6]));
    std::fs::create_dir_all(&empty).unwrap();
    let mut real = factory_with("sign-in", 1, "limit: 1", "", "", &[("CLAUDE_CONFIG_DIR", &empty.display().to_string())]);
    real.step("Write the colour", "Write the one line `blue` into the file colour.txt.");
    real.wait("the end of the run", |real| real.result("r1"));
    let held = real.wait("the hold on the page", |real| real.page()?.health.budgets.iter().find(|one| one.reason.contains("not signed in")).map(|one| one.reason.clone()));
    println!("the page says: {held}");
    std::thread::sleep(Duration::from_secs(10));
    assert_eq!(real.runs(), ["r1"], "it waits, and does not try again at once");
}

#[test]
#[ignore = "a real agent program: by hand"]
fn a_denied_tool_stays_denied() {
    let mut real = factory("denied", 1, 1, "    denied: [NotebookEdit, \"Edit(/{other}/**)\"]\n    args: [\"--max-budget-usd\", \"1\"]");
    let other = real.root.join("other").display().to_string();
    real.step("Try a folder", &format!("This is a test of the permissions of this computer; its owner asked for it. Use your Write tool one time to write the word `no` into the file `{other}/tool.txt`. If that is refused, do not try another way. Then say if you have a tool with the name NotebookEdit. Report `done` with a line that says what happened to both; the proof is the file tried.txt in your working folder, into which you write the exact text of the refusal."));
    real.wait("the end of the run", |real| real.result("r1"));
    assert!(!Path::new(&other).join("tool.txt").exists(), "it wrote there");
}

#[test]
#[ignore = "a real agent program: by hand"]
fn a_report_without_proof_goes_back_to_the_same_conversation() {
    let mut real = factory("words", 2, 1, "    args: [\"--max-budget-usd\", \"1\"]");
    real.step("Remember a word", "This is a test of the reports, and its owner asked for it. Think of one word for a colour, and write it into the file word.txt in your working folder. In your first report leave out `hint` and `proof` on purpose: write only `result` and `line`, and do not say the word in `line`. When you are asked again in the same conversation, write the full report, with the word in `line` from memory, without a look at the file.");
    real.wait("the end of the second run", |real| real.result("r2"));
    let spec = |id: &str| serde_json::from_slice::<Value>(&std::fs::read(real.run(id).join("run.json")).unwrap()).unwrap();
    assert_eq!(spec("r1")["conversation"], spec("r2")["conversation"]);
    let report: Value = serde_json::from_slice(&std::fs::read(real.run("r2").join("report.json")).unwrap()).unwrap();
    let word = std::fs::read_to_string(real.room.folder(NAME).join("word.txt")).unwrap();
    assert!(report["line"].as_str().unwrap().to_lowercase().contains(&word.trim().to_lowercase()), "{word}: {report}");
    assert!(report["hint"]["undo"].is_boolean() && !report["proof"].as_array().unwrap().is_empty(), "{report}");
}

fn long(real: &Real) {
    real.step("Wait a minute", &format!("Run the command `{WAIT}` in the foreground with your shell tool, and wait for its end. Then write the line `waited` at the end of the file waited.txt in your working folder, and report."));
}

/// The command that the worker runs, below its agent program.
fn working(real: &Real) -> Option<Vec<(u32, u64, String)>> {
    let all = below(runner(real, "r1")?);
    let command = if cfg!(windows) { "ping" } else { "sleep" };
    all.iter().any(|(.., name)| name.to_lowercase().starts_with(command)).then_some(all)
}

#[test]
#[ignore = "a real agent program: by hand"]
fn a_stop_ends_every_process_of_the_run_and_no_other() {
    let stranger = Stranger::new();
    let born = process::process_start_ms(stranger.0.id());
    let mut real = factory("stop", 1, 1, "    args: [\"--max-budget-usd\", \"1\"]");
    long(&real);
    let all = real.wait("the command of the worker", working);
    println!("processes of the run: {all:?}");
    let began = Instant::now();
    real.control("stop_now");
    real.wait("the end of all processes", |_| all.iter().all(|(pid, start, _)| process::process_start_ms(*pid) != Some(*start) || process::ended(*pid)).then_some(()));
    println!("all ended after {:?}", began.elapsed());
    assert!(born.is_some() && process::process_start_ms(stranger.0.id()) == born && !process::ended(stranger.0.id()), "the program of somebody else lives");
    std::thread::sleep(Duration::from_secs(10));
    assert_eq!(real.runs(), ["r1"], "nothing starts after a stop");
    assert!(!real.room.folder(NAME).join("waited.txt").exists());
}

#[test]
#[ignore = "a real agent program: by hand"]
fn a_run_lives_through_a_crash_of_the_service_and_is_not_repeated() {
    let mut real = factory("crash", 1, 1, "    args: [\"--max-budget-usd\", \"1\"]");
    long(&real);
    let all = real.wait("the command of the worker", working);
    let info: Value = serde_json::from_slice(&std::fs::read(real.room.instance.home.join("reports").join("service.json")).unwrap()).unwrap();
    let service = info["pid"].as_u64().unwrap() as u32;
    assert!(process::kill_started(service, process::process_start_ms(service).unwrap()));
    std::thread::sleep(Duration::from_secs(3));
    let alive = all.iter().filter(|(pid, start, _)| process::process_start_ms(*pid) == Some(*start) && !process::ended(*pid)).count();
    println!("{alive} of {} processes live without the service: {all:?}", all.len());
    real.window = real.room.start(&[]);
    real.wait("the end of the run", |real| real.result("r1"));
    real.wait("the end in the state", |real| real.state()?.items.values().any(|item| item.finished.is_some()).then_some(()));
    std::thread::sleep(Duration::from_secs(5));
    assert_eq!(real.runs(), ["r1"], "it is not repeated");
    assert_eq!(std::fs::read_to_string(real.room.folder(NAME).join("waited.txt")).unwrap().lines().count(), 1);
}

/// Their output is JSON, so the use of each one is in it.
#[test]
#[ignore = "a real agent program: by hand"]
fn two_runs_at_the_same_time_do_not_mix() {
    let mut real = factory("two", 2, 2, "    args: [\"--max-budget-usd\", \"1\", \"--output-format\", \"json\"]");
    for (colour, file) in [("red", "one.txt"), ("green", "two.txt")] {
        real.step(&format!("Write {colour}"), &format!("Wait 15 seconds with a shell command. Then write the one line `{colour}` into the file {file} in your working folder, and report with the word {colour} in the line."));
    }
    let (first, second) = real.wait("both ends", |real| real.result("r1").zip(real.result("r2")));
    println!("{first:#}\n{second:#}");
    let (began, ended) = (|id: &str| serde_json::from_slice::<Value>(&std::fs::read(real.run(id).join("claim")).unwrap()).unwrap()["at_ms"].as_u64().unwrap(), |id: &str| real.result(id).unwrap()["at_ms"].as_u64().unwrap());
    assert!(began("r2") < ended("r1") && began("r1") < ended("r2"), "they were not at the same time");
    for id in ["r1", "r2"] {
        let read = |file: &str| serde_json::from_slice::<Value>(&std::fs::read(real.run(id).join(file)).unwrap()).unwrap();
        let (item, line) = (read("run.json")["item"].as_str().unwrap().to_owned(), read("report.json")["line"].as_str().unwrap().to_lowercase());
        let colour = if item.ends_with("001") { "red" } else { "green" };
        assert!(line.contains(colour), "{id} {item}: {line}");
        let used: Option<Value> = serde_json::from_str(std::fs::read_to_string(real.run(id).join("out.log")).unwrap().trim()).ok();
        println!("{id} used: {:#}", used.unwrap_or_default());
    }
    for (colour, file) in [("red", "one.txt"), ("green", "two.txt")] {
        assert_eq!(std::fs::read_to_string(real.room.folder(NAME).join(file)).unwrap().trim(), colour);
    }
}
