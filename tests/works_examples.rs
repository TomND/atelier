//! The example factories work as they are: `atelier factory check` finds
//! nothing, and each one comes to a result that a person can judge.

mod factory_room;

use std::process::Command;
use std::time::{Duration, Instant};

use canvas_model::works::{LoopWord, NeedKind};
use factory_room::{EXE, HOUR, Room, example};
use serde_json::{Value, json};

const ALL: [&str; 3] = ["software", "todo-bot", "notes-digest"];

#[test]
fn each_example_has_no_finding() {
    let room = Room::new(&[]);
    let mut wrong = Vec::new();
    // The page does not offer the last one: it shows the special settings.
    for name in ALL.into_iter().chain(["project-care"]) {
        let out = Command::new(EXE).args(["factory", "check"]).arg(example(name)).args(["--format", "json", "--home"]).arg(&room.instance.home).output().unwrap();
        let found: Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|e| panic!("{name}: {e}: {}", String::from_utf8_lossy(&out.stderr)));
        if !out.status.success() || found != json!([]) {
            wrong.push(format!("{name}: {found}"));
        }
        assert!(example(name).join("README.md").is_file());
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
}

#[test]
fn the_software_factory_merges_only_after_a_yes() {
    let room = Room::new(&["software"]);
    room.time();
    let mut window = room.start(&[]);
    window.approve("software");
    window.tell("software", "The start page shows the version");
    // Built, reviewed by another run, and then the person is asked.
    let ask = window.need("software", "the question before the merge", |need| need.choices.iter().any(|one| one == "Start it"));
    assert!(ask.title.contains("Merge"), "{ask:?}");
    assert_eq!((room.runs("software", "build"), room.runs("software", "review"), room.runs("software", "merge")), (1, 1, 0), "nothing is merged before a yes");
    window.answer("software", &ask, "Start it");
    // The yes was for this merge: nobody asks for it a second time.
    let ready = window.factory("software", "the result", |page| {
        assert!(!page.needs.iter().any(|need| need.choices.iter().any(|one| one == "Accept")), "{:?}", page.needs);
        page.ready.first().cloned()
    });
    assert_eq!(ready.title, "The start page shows the version");
    assert_eq!((room.runs("software", "build"), room.runs("software", "review"), room.runs("software", "merge")), (1, 1, 1), "each step once");
    window.todo(json!({ "op": "verdict", "id": ready.id, "verdict": "good" }));
    window.factory("software", "the end of the request", |page| (page.ready.is_empty() && page.requests.is_empty() && page.needs.is_empty()).then_some(()));
}

/// A file that does not say which stage merges: the step goes through "build"
/// and "merge", each with a worker that can merge. One yes starts one of them.
#[test]
fn each_stage_of_a_merge_needs_its_own_yes() {
    let room = Room::new(&["software"]);
    let file = room.folder("software").join(".canvas").join("factory.yaml");
    let text = std::fs::read_to_string(&file).unwrap();
    let less: String = text.lines().filter(|line| !line.starts_with("roles:")).map(|line| format!("{line}\n")).collect();
    assert_eq!(less.lines().count() + 1, text.lines().count());
    std::fs::write(&file, less).unwrap();
    room.time();
    let mut window = room.start(&[]);
    window.approve("software");
    window.tell("software", "The start page shows the version");
    let merge = "Merge: The start page shows the version";
    let stages = || room.starts().into_iter().filter(|start| start.title == merge && start.role == "maker").map(|start| start.stage).collect::<Vec<_>>();
    let question = |need: &canvas_model::works::NeedView| need.title.contains(merge) && need.choices.iter().any(|one| one == "Start it");
    // The work itself went through all stages too, and the person looks at it first.
    let work = window.need("software", "the work", |need| need.kind == NeedKind::Review);
    // The factory waits for the person. The Planner ran for the request, and can
    // run one time for the result of the step, but not again and again.
    let end = Instant::now() + Duration::from_secs(20);
    while Instant::now() < end {
        window.take();
    }
    let plans = room.starts().iter().filter(|start| start.role == "planner").count();
    assert!((1..=2).contains(&plans), "{plans} runs of the Planner while the person has to look");
    window.factory("software", "no alert", |page| (!page.wrong.iter().any(|one| one.id == "alert:slow")).then_some(()));
    window.todo(json!({ "op": "verdict", "id": work.todo, "verdict": "good" }));
    let first = window.need("software", "the question before the first stage", question);
    assert!(stages().is_empty(), "{:?}", stages());
    window.answer("software", &first, "Start it");
    let second = window.need("software", "the question before the second stage", |need| question(need) && need.id != first.id);
    assert_eq!(stages(), ["build"]);
    assert!(second.reason.contains("needs its own"), "{second:?}");
    window.answer("software", &second, "Start it");
    window.factory("software", "the result", |page| {
        assert!(!page.needs.iter().any(|need| question(need) && need.id != first.id && need.id != second.id), "{:?}", page.needs);
        page.ready.first().cloned()
    });
    assert_eq!(stages(), ["build", "merge"]);
}

#[test]
fn the_todo_bot_does_a_line_and_a_request() {
    let room = Room::new(&["todo-bot"]);
    room.time();
    let mut window = room.start(&[]);
    window.approve("todo-bot");
    // The loop is due at once and proposes the first line of the file.
    let line = window.accept_proposal("todo-bot");
    assert_eq!(line.title, "Write a packing list for a weekend trip into packing.md");
    let ask = window.need("todo-bot", "the result of the line", |need| need.kind == NeedKind::Decide);
    assert!(ask.title.contains("packing list") && ask.reason.contains("results/"), "{ask:?}");
    window.answer("todo-bot", &ask, "Accept");
    let file = std::fs::read_to_string(room.folder("todo-bot").join("requests.md")).unwrap();
    assert!(file.contains("- [x] Write a packing list"), "{file}");
    window.tell("todo-bot", "A list of birthdays");
    // Its one step is not judged for itself.
    let ready = window.factory("todo-bot", "the result", |page| {
        assert!(!page.needs.iter().any(|need| need.kind == NeedKind::Review), "{:?}", page.needs);
        page.ready.first().cloned()
    });
    assert_eq!((ready.title.as_str(), room.runs("todo-bot", "do")), ("A list of birthdays", 2));
}

/// No `git` can be found, and the folder is in no repository. Its loop waits
/// for the morning, also when the computer sleeps until then.
#[test]
fn the_digest_needs_no_git() {
    let room = Room::new(&["notes-digest"]);
    assert!(room.folder("notes-digest").ancestors().all(|dir| !dir.join(".git").exists()));
    let mut time = room.time();
    let path = room.root.join("bin").display().to_string();
    let mut window = room.start(&[("PATH", path.as_str())]);
    window.approve("notes-digest");
    let next = window.factory("notes-digest", "the loop", |page| page.loops.first().cloned());
    assert!(next.next_ms > 0 && next.last_ms == 0, "it waits for the morning: {next:?}");
    let key = room.key("notes-digest");
    assert!(room.starts().is_empty());
    time.sleep(HOUR);
    let done = window.factory("notes-digest", "the result of the loop", |page| page.loops.iter().find(|one| one.history.last().is_some_and(|last| last.word == LoopWord::Found)).cloned());
    assert_eq!(done.last, "1 notes in the digest.");
    let report = window.until("the report", |window| window.reports.reports.iter().find(|one| one.title == "Notes digest").cloned());
    assert_eq!((report.factory.as_str(), report.group.as_str(), report.filed), (key.as_str(), "notes-digest", true), "it is in the outbox of its factory");
    assert_eq!(report.work.loop_id, "digest");
    window.factory("notes-digest", "the way from the loop to its report", |page| page.loops.iter().any(|one| one.report == report.id).then_some(()));
}
