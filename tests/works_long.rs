//! A month in the life of three factories: the examples in one service with a
//! fast clock (`canvas_common::clock`) and the stand-in agent. Each day the
//! service is killed and one file is damaged; once the computer sleeps for
//! three days, and once the disk is full for an hour. It runs in a job of its
//! own: `cargo test --test works_long -- --ignored --nocapture`.
//! `LONG_DAYS=2` is a short look on a developer's computer.
//!
//! It is a proof only when [`FAULTS`] is empty and the month has its 30 days;
//! the output says which of the two it is.

mod factory_room;
mod each_minute;
mod elsewhere;
mod new_rules;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use canvas_agents::works::store::{self, Loaded};
use canvas_agents::works::{dir, spawn};
use canvas_model::works::keeper::state::{KeeperState, Outcome, Phase, Role, STATE_VERSION};
use canvas_model::works::{FactoryPage, NeedKind, NeedView, RunState, WaitView};
use canvas_sys::process;
use factory_room::{CANVAS, DAY, HOUR, MIN, RATE, Room, Time, Window};
use serde_json::json;

const ALL: [&str; 3] = ["software", "todo-bot", "notes-digest"];
/// Told on each day: a software request is three runs, one of the bot one.
const SOFTWARE: usize = 30;
const BOT: usize = 72;
/// Each two hours comes a part of the day's requests, as from a person who is
/// there. All at once would be more than the 60 starts that an hour may have.
const ROUNDS: usize = 6;
/// So many questions a day may a factory ask, without those before a merge.
/// Measured: 0 (software), 4 (todo-bot) and 0 (notes-digest).
const QUESTIONS: usize = 10;
const MB: u64 = 1 << 20;

/// A fault of the product that its owner knows and has not corrected yet. The
/// month goes around it, and at its end it must still happen: if not, take it
/// out of the list, and the month takes no way around it any more.
#[allow(dead_code)] // The list is empty now.
struct Fault {
    name: &'static str,
    /// What to do to see it.
    sequence: &'static str,
    owner: &'static str,
    /// When the owner was told (UTC).
    told: &'static str,
    /// What the month does not do because of it.
    around: &'static str,
    happens: fn(&Room, &mut Window, &mut Seen, &mut Time) -> bool,
}

const FAULTS: &[Fault] = &[];

/// Faults that were here and are corrected: at its end the month does the
/// same again, and they must not come back.
type Again = fn(&Room, &mut Window, &mut Seen, &mut Time) -> bool;
const CORRECTED: [(&str, Again); 4] = [("the steps of a plan are lost when another factory has the same run number", same_number), ("an endless question after a lost state", lost_state), ("a question for each request that a full plan has no room for", full_plan), ("a watcher proposes the same thing again while its proposal waits", same_proposal)];

/// Lines of "went wrong" that are true: what the month itself does causes
/// them. (part of the text, the event that must be there, why)
const CAUSED: [(&str, &str, &str); 12] = [
    ("the work was checked and is not right: the second wall is not painted", "reviews", "a review sends work back each day"),
    ("is not known, so it did not pass", "forge down", "the forge could not be asked"),
    ("no scheduler that Atelier can use", "always", "the test forbids the scheduler of the computer"),
    ("did not run when it should", "always", "the clock jumps some hours for each part of a day, as in a sleep"),
    ("is not whole", "damage", "a file was damaged"),
    ("factory.yaml has an error, so its last good version is used", "damage", "a file was damaged"),
    ("The last state was damaged", "damage", "a file was damaged"),
    ("the state of the factory does not know it", "damage", "a run began after the state that is left"),
    ("the state of the factory did not know it", "damage", "a run began after the state that is left"),
    ("when the runs that its state does not know have ended", "damage", "a run began after the state that is left"),
    ("no storage space", "full disk", "the disk was full"),
    ("Disk is below its floor", "full disk", "the disk was full"),
];

/// What the person saw in the month.
#[derive(Default)]
struct Seen {
    told: Vec<(&'static str, String)>,
    /// Requests with a verdict, by title: how often they were ready.
    judged: BTreeMap<String, BTreeSet<String>>,
    home: PathBuf,
    /// Briefs by title: the ids of their reports.
    briefs: BTreeMap<String, BTreeSet<String>>,
    digests: BTreeSet<String>,
    asked: BTreeMap<String, Instant>,
    /// The titles of all questions, and how often each "found no step" came.
    questions: BTreeSet<String>,
    /// The questions of this day by factory and sort: their ids.
    today: BTreeMap<(String, &'static str), BTreeSet<String>>,
    /// The questions before each merge, by its step.
    merges: BTreeMap<(String, String), BTreeSet<String>>,
    /// The revisions actually answered, by step title.
    yeses: BTreeMap<String, BTreeSet<u64>>,
    /// The person's successful answers, also where different factories or
    /// steps have the same title. The only standing grant is for trunk.
    answers: BTreeSet<(String, String, u64)>,
    grant: Option<String>,
    /// A saved intention without a folder at the instant we killed the service.
    intended: BTreeMap<String, (String, u64)>,
    interrupted: BTreeMap<String, (String, u64)>,
    /// The questions to run a step again, by its title.
    again: BTreeMap<String, BTreeSet<String>>,
    /// The titles of steps that waited for a review.
    reviewed: BTreeSet<String>,
    no_step: BTreeMap<String, usize>,
    /// Merges of the factory elsewhere that were a question before their check passed.
    waited: BTreeSet<String>,
    /// The merges there that a person started again after a crash of their run.
    repeated: BTreeSet<String>,
    /// The lines of "went wrong" since this morning; what happened today and
    /// yesterday; and the lines that nothing of it causes.
    wrong: BTreeSet<String>,
    events: BTreeMap<&'static str, usize>,
    slept: bool,
    mended: Option<String>,
    unknown: BTreeSet<String>,
    paused: usize,
}

impl Seen {
    fn morning(&mut self, day: usize) {
        self.wrong.clear();
        self.today.clear();
        self.slept = false;
        self.mended = None;
        self.events.retain(|event, at| *event == "always" || *at + 1 >= day);
        self.events.insert("always", day);
    }
}

const START: &str = "Start this? ";
const AGAIN: &str = "Run this again? ";

/// The step that a question wants to start, the first time or once more.
fn start_of(question: &str) -> Option<&str> {
    [START, AGAIN].iter().find_map(|words| question.strip_prefix(words))
}

/// What the person says, by the word: the place of an answer means nothing.
fn answer_to(need: &NeedView) -> &'static str {
    let has = |word: &str| need.choices.iter().any(|one| one == word);
    if need.title.starts_with(AGAIN) {
        // A run that left a result is done; "Look first" is there when it left none.
        let word = if has("Look first") { "Run it again" } else { "It is done" };
        assert!(has(word), "no {word:?} in {need:?}");
        return word;
    }
    ["Start it", "Accept", "Try again", "Plan it again", "Keep it", "Start it anyway", "Yes"].into_iter().find(|word| has(word)).unwrap_or_else(|| panic!("no answer to {need:?}"))
}

// LongWait counts wall time. On day 9 we deliberately add 72 hours while
// the merge waits. The rest of its wait must still be below the 24-hour rule.
fn slept_through(alert: &str, slept: bool) -> bool {
    // Core also reports the individual wait without its duration. Only
    // accept an immediately runnable merge on the day of the jump.
    if slept && alert.strip_prefix("\"Merge: Wände streichen, Tag 9, ").and_then(|text| text.strip_suffix("\" waits very long: it is next")).is_some_and(|title| !title.contains([';', '"'])) {
        return true;
    }
    slept && alert.strip_prefix("The factory is slow: Merge: Wände streichen, Tag 9, ")
        .and_then(|text| text.strip_suffix(" h"))
        .and_then(|text| text.split_once(" waits for "))
        .is_some_and(|(title, hours)| !title.contains(';') && hours.parse::<u32>().is_ok_and(|n| (72..96).contains(&n)))
}

#[test]
fn only_the_sleep_of_three_days_explains_the_long_wait() {
    let alert = "The factory is slow: Merge: Wände streichen, Tag 9, gemeinsame Datei 1 waits for 76 h";
    assert!(slept_through(alert, true));
    assert!(!slept_through(alert, false));
    assert!(!slept_through(&alert.replace("76 h", "96 h"), true));
    assert!(!slept_through(&alert.replace("Tag 9", "Tag 8"), true));
    assert!(!slept_through(&format!("{alert}; another cause"), true));
    let next = "\"Merge: Wände streichen, Tag 9, gemeinsame Datei 1\" waits very long: it is next";
    assert!(slept_through(next, true));
    assert!(!slept_through(next, false));
    assert!(!slept_through(&next.replace("it is next", "it waits for another step"), true));
}

// On day 12 of 51661628557 the test itself restored factory.yaml between
// reading the file and preparing a worker. Waiting was the required result.
fn during_repair(mended: Option<&str>, group: &str, text: &str) -> bool {
    mended == Some(group) && text.strip_prefix("The run r").and_then(|s| s.strip_suffix(" waits: the factory's file changed at this moment"))
        .is_some_and(|id| id.parse::<u64>().is_ok())
}

#[test]
fn only_the_factory_file_we_just_restored_explains_a_changed_file() {
    let text = "The run r1439 waits: the factory's file changed at this moment";
    assert!(during_repair(Some("software"), "software", text));
    assert!(!during_repair(None, "software", text));
    assert!(!during_repair(Some("todo-bot"), "software", text));
    assert!(!during_repair(Some("software"), "software", &format!("{text}; another fault")));
}

/// Reads what came, and answers as a person who is there.
fn work(window: &mut Window, seen: &mut Seen) {
    while window.take() {}
    for report in &window.reports.reports {
        if report.title.starts_with("Brief of ") {
            seen.briefs.entry(report.title.clone()).or_default().insert(report.id.clone());
        } else if report.title == "Notes digest" {
            seen.digests.insert(report.id.clone());
        }
    }
    let page = window.page.clone();
    for factory in &page.factories {
        let elsewhere = factory.group == elsewhere::NAME;
        let waits = |need: &&NeedView| elsewhere && need.title.starts_with(START);
        for one in &factory.wrong {
            let text = format!("{}: {}", factory.group, one.text);
            if seen.wrong.insert(text.clone()) {
                if during_repair(seen.mended.as_deref(), &factory.group, &one.text) {
                    println!("    wrong: {text} [the test restored factory.yaml]");
                    continue;
                }
                if elsewhere && slept_through(&one.text, seen.slept) {
                    println!("    wrong: {text} [the computer slept for 72 hours]");
                    continue;
                }
                let cause = CAUSED.iter().find(|(part, event, _)| text.contains(part) && seen.events.contains_key(event));
                println!("    wrong: {text} [{}]", cause.map_or("NOT KNOWN", |(_, _, why)| *why));
                if cause.is_none() {
                    seen.unknown.insert(text);
                }
            }
        }
        for ready in &factory.ready {
            // One verdict for each: the page still shows it until the next one comes.
            let now = Instant::now();
            if seen.judged.entry(ready.title.clone()).or_default().insert(ready.id.clone()) || seen.asked.get(&ready.id).is_some_and(|at| at.elapsed() > Duration::from_secs(20)) {
                seen.asked.insert(ready.id.clone(), now);
                window.todo(json!({ "op": "verdict", "id": ready.id, "verdict": "good" }));
            }
        }
        for need in &factory.needs {
            // The approval is there: the question goes when the check has passed.
            if waits(&need) {
                seen.waited.insert(need.todo.clone());
                continue;
            }
            // One answer; again when the question still stands after a while (an
            // answer can be lost with a damaged file).
            let sort = match need.kind {
                NeedKind::Proposal => "proposals",
                _ if start_of(&need.title).is_some() => "to start",
                _ if need.title.ends_with(": is this right?") => "is this right",
                _ => "others",
            };
            seen.today.entry((factory.group.clone(), sort)).or_default().insert(need.id.clone());
            if sort == "to start" && !elsewhere {
                seen.merges.entry((factory.group.clone(), need.todo.clone())).or_default().insert(need.id.clone());
            }
            let key = format!("{}:{}:{}", factory.group, need.id, need.rev);
            if seen.asked.get(&key).is_some_and(|at| at.elapsed() < Duration::from_secs(20)) {
                continue;
            }
            if seen.asked.insert(key, Instant::now()).is_some() {
                println!("    asked again: {} {:?}", factory.group, need.title);
            } else if need.title.ends_with(NO_STEP) {
                *seen.no_step.entry(need.title.clone()).or_default() += 1;
            }
            // The person mended factory.yaml while the work ran: nobody can say who changed the rules,
            // so its result is a question. For the only step of a request that is its verdict.
            let rules = seen.events.contains_key("rules") && need.reason.contains("it changes the rules");
            if let Some(title) = need.title.strip_suffix(": is this right?").filter(|title| seen.told.iter().any(|(_, told)| told == title)) {
                println!("    a question for the result of {title:?}: {:?}", need.reason);
                if rules && need.reason.contains("the only step of your request") {
                    seen.judged.entry(title.to_owned()).or_default().insert(need.id.clone());
                }
            }
            if !rules {
                seen.questions.insert(need.title.clone());
            }
            if need.kind == NeedKind::Review {
                if factory.group == "todo-bot" && seen.told.iter().any(|(_, title)| *title == need.title) {
                    println!("    a step has its own review: {}", steps_of(&seen.home, &factory.id, &need.todo));
                }
                seen.reviewed.insert(need.title.clone());
            }
            match need.kind {
                NeedKind::Proposal => window.todo(json!({ "op": "accept", "id": need.todo })),
                NeedKind::Review => window.todo(json!({ "op": "verdict", "id": need.todo, "verdict": "good" })),
                _ if !need.choices.is_empty() => {
                    let word = answer_to(need);
                    if let Some(title) = need.title.strip_prefix(AGAIN) {
                        seen.again.entry(title.to_owned()).or_default().insert(need.id.clone());
                        println!("    {:?}: {word:?}, because {:?}", need.title, need.reason);
                    }
                    let choice = need.choices.iter().position(|one| one == word).unwrap();
                    let (ok, message) = window.op(json!({ "op": "answer", "factory": factory.id, "need": need.id, "rev": need.rev, "choice": choice }));
                    if !ok {
                        eprintln!("    {}: {:?} was not answered: {message}", factory.group, need.title);
                    } else if let Some(title) = start_of(&need.title).filter(|_| word != "It is done") {
                        assert!(matches!(word, "Start it" | "Run it again"));
                        seen.answers.insert((factory.id.clone(), need.todo.clone(), need.rev));
                        if elsewhere {
                            seen.repeated.insert(need.todo.clone());
                        }
                        if !elsewhere && word == "Run it again"
                            && let Some((run, rev)) = seen.intended.get(&need.todo)
                            && need.reason.contains(&format!("the run {run} was interrupted at "))
                        {
                            assert!(seen.interrupted.insert(title.to_owned(), (need.todo.clone(), *rev)).is_none());
                        }
                        seen.yeses.entry(title.to_owned()).or_default().insert(need.rev);
                    }
                }
                _ => {}
            }
        }
        if factory.state == RunState::Paused {
            let (ok, message) = window.op(json!({ "op": "control", "factory": factory.id, "act": { "do": "resume" } }));
            seen.paused += usize::from(!seen.events.contains_key("damage"));
            eprintln!("    {} was paused ({}); resume: {ok} {message}", factory.group, factory.summary);
        }
    }
}

/// A step, its request and the other steps of the request, as the book has
/// them, and what the Keeper knows of the request.
fn steps_of(home: &Path, factory: &str, id: &str) -> String {
    let path = home.join("canvas-agents").join(CANVAS).join("todos").join("book.json");
    let book: serde_json::Value = std::fs::read(path).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default();
    let todos = book["todos"].as_array().cloned().unwrap_or_default();
    let parent = todos.iter().find(|one| one["id"] == id).map(|one| one["parent"].clone()).unwrap_or_default();
    let family: Vec<_> = todos.iter().filter(|one| one["id"] == id || !parent.is_null() && (one["id"] == parent || one["parent"] == parent)).map(|one| json!([one["id"], one["level"], one["status"], one["lane"], one["created_ms"], one["parent"], one["made"]])).collect();
    let known = match store::load::<KeeperState>(&dir(home, factory).join("state.json"), STATE_VERSION) {
        Loaded::Good(state) => format!("{:?}", parent.as_str().and_then(|parent| state.items.get(parent))),
        _ => "its state cannot be read".into(),
    };
    format!("{} {known}", json!(family))
}

const NO_STEP: &str = ": the Planner found no step";

/// The service goes on without what its state knew of the steps of a request.
fn lost_state(room: &Room, window: &mut Window, seen: &mut Seen, time: &mut Time) -> bool {
    time.sleep(2 * HOUR);
    let title = "a request whose state is lost";
    window.tell("software", title);
    // Its second step waits for a yes, so the request has an open step now.
    window.need("software", "the question of the merge", |need| need.title.starts_with("Start this?") && need.title.contains(title));
    kill(room);
    let path = dir(&room.instance.home, &room.key("software")).join("state.json");
    let Loaded::Good(mut state) = store::load::<KeeperState>(&path, STATE_VERSION) else { panic!("{} is not whole", path.display()) };
    state.items.values_mut().for_each(|item| item.had_steps = false);
    store::save(&path, &state).unwrap();
    *window = room.start(&[]);
    let asked = |seen: &Seen| seen.no_step.iter().filter(|(one, _)| one.contains(title)).map(|(_, n)| n).sum::<usize>();
    let end = Instant::now() + Duration::from_secs(300);
    while asked(seen) < 2 && !seen.judged.contains_key(title) {
        assert!(Instant::now() < end, "neither the question nor an end: {}", serde_json::to_string_pretty(&window.page).unwrap());
        work(window, seen);
        time.sleep(MIN);
    }
    asked(seen) >= 2
}

/// Two factories of one canvas plan with the same run number on the same day.
fn same_number(room: &Room, window: &mut Window, seen: &mut Seen, time: &mut Time) -> bool {
    // How many numbers the loop of the bot takes before its Planner starts.
    let mut lead = 1;
    for n in 0..5 {
        time.sleep(2 * HOUR);
        let before = room.starts().len();
        kill(room);
        let paths = ["software", "todo-bot"].map(|name| dir(&room.instance.home, &room.key(name)).join("state.json"));
        let mut states = paths.clone().map(|path| match store::load::<KeeperState>(&path, STATE_VERSION) {
            Loaded::Good(state) => state,
            _ => panic!("{} is not whole", path.display()),
        });
        let next = states.iter().map(|state| state.next_run).max().unwrap() + 10;
        for ((path, state), lead) in paths.iter().zip(&mut states).zip([0, lead]) {
            state.next_run = next - lead;
            store::save(path, state).unwrap();
        }
        *window = room.start(&[]);
        window.until("the factories after a restart", |window| (window.page.factories.len() >= ALL.len()).then_some(()));
        let titles = ["software", "todo-bot"].map(|name| (name, format!("{name} with the number of another, try {n}")));
        titles.iter().for_each(|(name, title)| window.tell(name, title));
        let end = Instant::now() + Duration::from_secs(300);
        while !titles.iter().all(|(_, title)| seen.judged.contains_key(title)) {
            assert!(Instant::now() < end, "no end: {}", serde_json::to_string_pretty(&window.page).unwrap());
            work(window, seen);
        }
        // The first plan of each.
        let plans = titles.each_ref().map(|(name, _)| room.starts()[before..].iter().find(|start| start.factory == room.key(name) && start.role == "planner").unwrap().run.clone());
        if plans[0] != plans[1] {
            println!("    {plans:?} are not the same number: again");
            let number = |run: &String| run[1..].parse::<u64>().unwrap();
            lead = (lead + number(&plans[1])).saturating_sub(number(&plans[0])).min(9);
            continue;
        }
        let book: serde_json::Value = serde_json::from_slice(&std::fs::read(room.instance.home.join("canvas-agents").join(CANVAS).join("todos").join("book.json")).unwrap()).unwrap();
        let made = |title: &String| book["todos"].as_array().unwrap().iter().any(|todo| todo["title"] == title.as_str() && todo["made"]["key"].as_str().is_some_and(|key| key.starts_with(&format!("{}:", plans[0]))));
        println!("    both planned with {}", plans[0]);
        return !titles.iter().all(|(_, title)| made(title)) || titles.iter().any(|(name, title)| *name == "todo-bot" && seen.reviewed.contains(title));
    }
    panic!("the two factories never planned with the same number");
}

/// One open line, and nobody is there to accept it.
fn same_proposal(room: &Room, window: &mut Window, seen: &mut Seen, time: &mut Time) -> bool {
    let end = Instant::now() + Duration::from_secs(300);
    while !is_idle(window) {
        assert!(Instant::now() < end, "it does not come to rest: {}", serde_json::to_string_pretty(&window.page).unwrap());
        work(window, seen);
    }
    let line = "a line that waits for a yes";
    let file = room.folder("todo-bot").join("requests.md");
    std::fs::write(&file, format!("{}- [ ] {line}\n", std::fs::read_to_string(&file).unwrap())).unwrap();
    let key = room.key("todo-bot");
    let looks = || room.starts().iter().filter(|start| start.factory == key && start.role == "loop").count();
    for _ in 0..3 {
        let before = looks();
        time.sleep(31 * MIN);
        window.until("one more look at the file", |_| (looks() > before).then_some(()));
        // Its report is read, and the page shows what came of it.
        let end = Instant::now() + Duration::from_secs(5);
        while Instant::now() < end {
            window.take();
        }
    }
    let count = window.page.factories.iter().flat_map(|one| &one.needs).filter(|need| need.kind == NeedKind::Proposal && need.title == line).count();
    println!("    {count} equal proposals after 3 looks");
    assert!(count > 0, "no proposal: {}", serde_json::to_string_pretty(&window.page).unwrap());
    count > 1
}

/// What is left of a run that the state does not know.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Left {
    /// The worker and its runner end too, as when the power fails: what it did
    /// nobody knows, so a second run needs a second yes.
    Nothing,
    /// The worker comes to its end: its report counts, and nobody is asked.
    Worker,
    /// The worker comes to its end, but its `run.json` is damaged: one
    /// question, and the person says that it is done.
    Damaged,
}

/// The power fails for these runs too: their runners and workers end.
fn end_runs(runs: &[PathBuf]) {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let living: Vec<_> = runs.iter().flat_map(|run| spawn::living(run)).map(|one| one.pid).collect();
        if living.is_empty() {
            return;
        }
        assert!(Instant::now() < end, "the runs do not end: {living:?}");
        for pid in living {
            process::process_start_ms(pid).map(|started| process::kill_started(pid, started));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The last state is damaged, and the one before it is `before`.
fn lose_state(path: &Path, before: &[u8]) {
    std::fs::write(store::previous(path), before).unwrap();
    let last = std::fs::read(path).unwrap();
    std::fs::write(path, [&last[..last.len() / 2], b"\xff\xfe\x00"].concat()).unwrap();
}

/// The power fails just after the steps of a plan came into the todo book, and
/// the last state is damaged: the state that is left still waits for the
/// Planner. Nobody is asked more than with a whole state: one yes for the merge.
fn plan_lost(room: &Room, window: &mut Window, seen: &mut Seen, time: &mut Time) {
    time.sleep(2 * HOUR);
    let title = "a request whose plan is lost";
    let merge = format!("Merge: {title}");
    let (log, path) = (room.root.join("log"), dir(&room.instance.home, &room.key("software")).join("state.json"));
    let (hold, copy) = (log.join("hold"), log.join("state-copy.json"));
    let book = room.instance.home.join("canvas-agents").join(CANVAS).join("todos").join("book.json");
    // The first step does not begin its work before the power fails.
    std::fs::write(&hold, "").unwrap();
    window.tell("software", title);
    let (mut before, end) = (None, Instant::now() + Duration::from_secs(90));
    while !std::fs::read_to_string(&book).is_ok_and(|text| text.contains(&merge)) {
        assert!(Instant::now() < end, "the plan does not come into the book");
        let Ok(bytes) = std::fs::read(&path) else { continue };
        std::fs::write(&copy, &bytes).unwrap();
        if let Loaded::Good(state) = store::load::<KeeperState>(&copy, STATE_VERSION)
            && let Some((id, _)) = state.runs.iter().find(|(_, run)| run.role == Role::Planner && run.active())
        {
            before = Some((bytes, id.clone()));
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    kill(room);
    let (bytes, plan) = before.expect("a state that waits for the Planner");
    let runs: Vec<PathBuf> = std::fs::read_dir(path.with_file_name("runs")).unwrap().flatten().map(|entry| entry.path()).collect();
    end_runs(&runs);
    lose_state(&path, &bytes);
    println!("    lost the plan {plan} of {title:?} after its steps came into the book");
    std::fs::remove_file(&hold).unwrap();
    seen.events.insert("damage", usize::MAX - 1);
    *window = room.start(&[]);
    window.until("the factories after a restart", |window| (window.page.factories.len() >= ALL.len()).then_some(()));
    let end = Instant::now() + Duration::from_secs(300);
    while !(seen.judged.contains_key(title) && is_idle(window)) {
        assert!(Instant::now() < end, "no end: {}", serde_json::to_string_pretty(&window.page).unwrap());
        work(window, seen);
    }
    let asked: Vec<_> = seen.questions.iter().filter(|question| question.contains(title)).collect();
    assert_eq!(asked, [&format!("Start this? {merge}")], "the questions after a lost plan");
    let merges = one_run_for_a_yes(room, seen);
    assert_eq!(merges[&merge].len(), 1, "the merge ran more than one time");
}

/// The power fails between the start of a merge and the next save, and the last
/// state is damaged: the state that is left does not know the run, and the yes
/// is in `asks.json`. What becomes of the merge depends on its worker ([`Left`]).
fn merge_cut_off(room: &Room, window: &mut Window, seen: &mut Seen, time: &mut Time, left: Left) {
    time.sleep(2 * HOUR);
    let title = match left {
        Left::Nothing => "a request whose merge is cut off",
        Left::Worker => "a request whose merge is forgotten",
        Left::Damaged => "a request whose merge is damaged",
    };
    let merge = format!("Merge: {title}");
    window.tell("software", title);
    let need = window.need("software", "the question of the merge", |need| start_of(&need.title) == Some(merge.as_str()));
    let (log, path) = (room.root.join("log"), dir(&room.instance.home, &room.key("software")).join("state.json"));
    let (hold, copy) = (log.join("hold"), log.join("state-copy.json"));
    std::fs::write(&hold, "").unwrap();
    window.answer("software", &need, "Start it");
    seen.answers.insert((room.key("software"), need.todo.clone(), need.rev));
    seen.yeses.entry(merge.clone()).or_default().insert(need.rev);
    // The last state on the disk that does not know the run.
    let (mut before, end) = (None, Instant::now() + Duration::from_secs(60));
    loop {
        assert!(Instant::now() < end, "the merge does not start");
        let Ok(bytes) = std::fs::read(&path) else { continue };
        std::fs::write(&copy, &bytes).unwrap();
        let Loaded::Good(state) = store::load::<KeeperState>(&copy, STATE_VERSION) else { continue };
        if state.runs.values().any(|run| run.stage == "merge" && run.item.as_ref() == Some(&need.todo)) {
            break;
        }
        before = Some((bytes, state.items.get(&need.todo).is_some_and(|item| item.yes.is_some())));
        std::thread::sleep(Duration::from_millis(5));
    }
    let (bytes, yes) = before.expect("a state from before the run");
    let first = window.until("the worker of the merge", |_| room.starts().into_iter().find(|start| start.title == merge));
    kill(room);
    let run = path.with_file_name("runs").join(&first.run);
    if left == Left::Nothing {
        end_runs(std::slice::from_ref(&run));
    }
    if left == Left::Damaged {
        let file = run.join(spawn::RUN);
        let old = std::fs::read(&file).unwrap();
        std::fs::write(&file, &old[..old.len() / 2]).unwrap();
    }
    lose_state(&path, &bytes);
    println!("    cut off after the start of {merge:?} as {}; the state that is left has its yes: {yes}, its run: false; what is left of the run: {left:?}", first.run);
    seen.events.insert("damage", usize::MAX - 1);
    *window = room.start(&[]);
    // The service has seen a worker that lives before it ends its work.
    window.until("the factories after a restart", |window| (window.page.factories.len() >= ALL.len()).then_some(()));
    std::fs::remove_file(&hold).unwrap();
    let end = Instant::now() + Duration::from_secs(300);
    while !(seen.judged.contains_key(title) && is_idle(window)) {
        assert!(Instant::now() < end, "no end: {}", serde_json::to_string_pretty(&window.page).unwrap());
        work(window, seen);
    }
    let runs = one_run_for_a_yes(room, seen)[&merge].len();
    let asked = seen.again.get(&merge).map_or(0, BTreeSet::len);
    let right = match left {
        Left::Nothing => (2, 1),
        Left::Worker => (1, 0),
        Left::Damaged => (1, 1),
    };
    assert_eq!((runs, asked), right, "runs and questions to run it again, with {left:?}");
}

/// A person writes in factory.yaml while the only step of a request runs: one
/// question says so, and its answer is the verdict of the request.
fn rules_while_it_runs(room: &Room, window: &mut Window, seen: &mut Seen, time: &mut Time) {
    time.sleep(2 * HOUR);
    let title = "a request while the rules change";
    let (hold, file) = (room.clock().with_file_name("log").join("hold"), room.folder("todo-bot").join(".canvas").join("factory.yaml"));
    std::fs::write(&hold, "").unwrap();
    let (before, key) = (room.starts().len(), room.key("todo-bot"));
    window.tell("todo-bot", title);
    seen.told.push(("todo-bot", title.into()));
    window.until("the work of the request", |_| room.starts()[before..].iter().any(|start| start.factory == key && start.role == "maker").then_some(()));
    let old = std::fs::read(&file).unwrap();
    std::fs::write(&file, [old.as_slice(), b"\n# A person was here.\n"].concat()).unwrap();
    seen.events.insert("rules", usize::MAX - 1);
    std::fs::remove_file(hold).unwrap();
    let end = Instant::now() + Duration::from_secs(120);
    while !(seen.judged.contains_key(title) && is_idle(window)) {
        assert!(Instant::now() < end, "no end: {}", serde_json::to_string_pretty(&window.page).unwrap());
        work(window, seen);
    }
    // Not also ready for a second verdict.
    assert_eq!(seen.judged[title].len(), 1, "{:?}", seen.judged[title]);
    assert!(seen.judged[title].iter().all(|id| id.starts_with('q')), "it was no question: {:?}", seen.judged[title]);
    println!("    the rules changed while it ran: one question, and it was the verdict");
    std::fs::write(&file, old).unwrap();
}

/// More requests at once than one plan has steps.
fn full_plan(_: &Room, window: &mut Window, seen: &mut Seen, time: &mut Time) -> bool {
    time.sleep(2 * HOUR);
    let titles: Vec<String> = (0..24).map(|n| format!("one of many {n}")).collect();
    titles.iter().for_each(|title| window.tell("todo-bot", title));
    let asked = |seen: &Seen| seen.no_step.keys().any(|one| one.contains("one of many"));
    let end = Instant::now() + Duration::from_secs(300);
    while !asked(seen) && !titles.iter().all(|title| seen.judged.contains_key(title)) {
        assert!(Instant::now() < end, "neither the question nor an end: {}", serde_json::to_string_pretty(&window.page).unwrap());
        work(window, seen);
    }
    asked(seen)
}

fn is_idle(window: &Window) -> bool {
    window.page.factories.iter().filter(|one| ALL.contains(&one.group.as_str())).all(|one| one.runs.is_empty() && one.requests.is_empty() && one.ready.is_empty() && one.needs.is_empty() && one.waits.is_empty())
}

fn service_of(room: &Room) -> u32 {
    let info: serde_json::Value = serde_json::from_slice(&std::fs::read(room.instance.home.join("reports").join("service.json")).unwrap()).unwrap();
    info["pid"].as_u64().unwrap() as u32
}

/// The service ends as by a loss of power; its workers live on.
fn kill(room: &Room) {
    let pid = service_of(room);
    let started = process::process_start_ms(pid).unwrap();
    assert!(process::kill_started(pid, started));
    let end = Instant::now() + Duration::from_secs(20);
    while canvas_core::conn::service_answers(&room.instance) {
        assert!(Instant::now() < end, "the service still answers");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn size(path: &Path) -> u64 {
    std::fs::read_dir(path).into_iter().flatten().flatten().map(|entry| if entry.path().is_dir() { size(&entry.path()) } else { entry.metadata().map_or(0, |meta| meta.len()) }).sum()
}

/// All files of a factory without the folders of its runs, in KB. Measured: 16
/// MB for the two parts of its record (8 MB each), and less than 1 MB more.
const REST: u64 = 24 * 1024;
/// A look at the folder before a run goes 10 minutes after it, with the next
/// cleaning. That time is of the real clock, so here the looks of some days are
/// there: they have a limit of their own, in real time.
const LOOK_STAYS: Duration = Duration::from_secs(25 * 60);
/// So much may a run folder have on average, in KB.
const FOLDER: u64 = 48;
/// What `keep` of each factory says, in days (good and failed runs).
type Keeps = &'static [(&'static str, u64, u64)];
/// The todo bot shows the cleaning; the others keep what is usual.
const KEEPS: Keeps = &[("software", 30, 90), ("todo-bot", 7, 14), ("notes-digest", 30, 90)];
/// So many finished runs of a factory always stay, whatever their age.
const NEWEST: usize = 20;

/// When a run ended (by the clock of the factory), and if it ended well.
type End = (u64, bool);

/// The folders of all runs that this test saw. Each one stays as long as `keep`
/// says, and not much longer.
#[derive(Default)]
struct Folders {
    keeps: Keeps,
    /// The runs of program loops, by factory: true when it found nothing.
    looks: BTreeMap<(&'static str, String), bool>,
    seen: BTreeMap<(&'static str, String), Option<End>>,
    gone: BTreeSet<(&'static str, String)>,
    /// So many starts at the end of each day.
    starts: BTreeMap<&'static str, Vec<usize>>,
    quiet: BTreeMap<&'static str, Vec<usize>>,
}

impl Folders {
    fn new(keeps: Keeps) -> Self {
        Folders { keeps, ..Folders::default() }
    }

    /// Reads what the program loops wrote about their runs.
    fn read_looks(&mut self, room: &Room) {
        for line in std::fs::read_to_string(room.root.join("log").join("looks")).unwrap_or_default().lines() {
            let [factory, run, word] = line.split(' ').collect::<Vec<_>>()[..] else { panic!("{line:?}") };
            let (name, ..) = self.keeps.iter().find(|(name, ..)| room.key(name) == factory).unwrap();
            self.looks.insert((name, run.to_owned()), word == "quiet");
        }
    }

    fn is_quiet(&self, name: &'static str, id: &str) -> bool {
        self.looks.get(&(name, id.to_owned())).is_some_and(|quiet| *quiet)
    }

    /// No folder went too early, and none that the page still names.
    fn look(&mut self, room: &Room, window: &Window, now: u64) {
        self.read_looks(room);
        for (name, good, bad) in self.keeps.iter().copied() {
            let runs = dir(&room.instance.home, &room.key(name)).join("runs");
            let there: BTreeSet<String> = std::fs::read_dir(&runs).into_iter().flatten().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
            for id in &there {
                let end = self.seen.entry((name, id.clone())).or_default();
                if end.is_none() {
                    *end = spawn::result_of(&runs.join(id)).map(|end| (end.at_ms, end.outcome == Outcome::Good && end.exit == Some(0) && end.flags.is_some_and(|flags| flags.is_empty())));
                }
            }
            for ((_, id), end) in self.seen.iter().filter(|((of, id), _)| *of == name && !there.contains(id)) {
                if self.gone.insert((name, id.clone())) {
                    // Without an end only the times of its files count, and those are of the real clock.
                    let Some((at, well)) = *end else { continue };
                    let quiet = well && self.is_quiet(name, id);
                    let days = if quiet { 1 } else if well { good } else { bad };
                    assert!(now.saturating_sub(at) >= days * DAY, "{name}: the folder of {id} is gone after {} hours, and it stays {days} days (it ended well: {well}, and found nothing: {quiet})", now.saturating_sub(at) / HOUR);
                }
            }
            // What is open on the page, with its proof.
            let Some(page) = window.page.factories.iter().find(|one| one.group == name) else { continue };
            let open = serde_json::to_string(&(&page.needs, &page.ready, &page.quiet, &page.rounds, &page.runs)).unwrap();
            let lost: Vec<_> = run_ids(&open).into_iter().filter(|id| self.gone.contains(&(name, id.clone()))).collect();
            assert!(lost.is_empty(), "{name}: the page still names runs whose folders are gone: {lost:?} in {open}");
        }
    }

    /// At the end of a day: old folders are gone, and what is left has its limit.
    /// `late`: so many days after its time a folder can still be there.
    fn evening(&mut self, room: &Room, window: &Window, now: u64, late: u64) {
        let all = room.starts();
        self.read_looks(room);
        let looks = self.looks.clone();
        self.look(room, window, now);
        for (name, good, bad) in self.keeps.iter().copied() {
            let factory = dir(&room.instance.home, &room.key(name));
            let looked: Vec<_> = looks.iter().filter(|((of, _), _)| *of == name).collect();
            let mine: Vec<&String> = all.iter().filter(|start| start.factory == room.key(name)).map(|start| &start.run).chain(looked.iter().map(|((_, id), _)| id)).collect();
            let unseen: Vec<_> = mine.iter().filter(|run| !self.seen.contains_key(&(name, (**run).clone()))).collect();
            assert!(unseen.is_empty(), "{name}: runs without a folder: {unseen:?}");
            let left: Vec<_> = self.seen.iter().filter(|((of, id), _)| *of == name && !self.gone.contains(&(name, id.clone()))).map(|((_, id), end)| (id, *end)).collect();
            // The factory itself can still need a run, or say that it ended badly.
            let mut named = BTreeSet::new();
            let (mut badly, mut texts) = (BTreeSet::new(), String::new());
            for file in ["state.json", "state.json.prev"] {
                let Loaded::Good(mut state) = store::load::<KeeperState>(&factory.join(file), STATE_VERSION) else { continue };
                badly.extend(state.runs.iter().filter(|(_, run)| !matches!(run.phase, Phase::Ended(Outcome::Good))).map(|(id, _)| id.clone()));
                state.runs.clear();
                texts = serde_json::to_string(&state).unwrap();
                named.extend(run_ids(&texts));
            }
            let old: Vec<_> = left.iter().filter(|(id, end)| end.is_some_and(|(at, well)| now.saturating_sub(at) > (if !well || badly.contains(*id) { bad } else if self.is_quiet(name, id) { 1 } else { good } + late) * DAY)).map(|(id, _)| (*id).clone()).collect();
            // The newest of all, and the newest without the quiet ones.
            let newest: BTreeSet<u64> = [false, true]
                .into_iter()
                .flat_map(|all| {
                    let mut some: Vec<u64> = left.iter().filter(|(id, _)| all || !self.is_quiet(name, id)).filter_map(|(id, _)| id[1..].parse().ok()).collect();
                    some.sort_unstable_by(|a, b| b.cmp(a));
                    // Some of them can have no end that this test knows.
                    some.truncate(NEWEST + 5);
                    some
                })
                .collect();
            let (needed, old): (Vec<_>, Vec<_>) = old.into_iter().partition(|id| named.contains(id) || id[1..].parse().is_ok_and(|n| newest.contains(&n)));
            if let Some((id, at)) = needed.iter().find_map(|id| Some((id, texts.match_indices(id.as_str()).find(|(at, _)| !texts[at + id.len()..].starts_with(|c: char| c.is_ascii_digit()))?.0))) {
                let from = (0..=at.saturating_sub(160)).rev().find(|n| texts.is_char_boundary(*n)).unwrap_or(0);
                println!("    {name}: the state still names {id}: {}", texts[from..].chars().take(260).collect::<String>());
            }
            let unknown = left.iter().filter(|(_, end)| end.is_none()).count();
            let failed = left.iter().filter(|(id, end)| badly.contains(*id) || end.is_some_and(|(_, well)| !well)).count();
            let starts = self.starts.entry(name).or_default();
            starts.push(mine.len());
            let quiet = self.quiet.entry(name).or_default();
            quiet.push(looked.iter().filter(|(_, quiet)| **quiet).count());
            let quiet_left = left.iter().filter(|(id, _)| self.looks.get(&(name, (*id).clone())).is_some_and(|quiet| *quiet)).count();
            let quiet_most = quiet[quiet.len() - 1] - quiet.len().checked_sub(late as usize + 2).map_or(0, |day| quiet[day]) + needed.len() + NEWEST;
            let kb = size(&factory.join("runs")) / 1024;
            let shots = factory.join("looks");
            let shots_kb = size(&shots) / 1024;
            let ages: Vec<Duration> = std::fs::read_dir(&shots).into_iter().flatten().flatten().filter_map(|file| file.metadata().ok()?.modified().ok()?.elapsed().ok()).collect();
            let oldest = ages.iter().max().copied().unwrap_or_default();
            println!("    {name}: {} looks before a run with {shots_kb} KB, the oldest is {} real seconds old", ages.len(), oldest.as_secs());
            assert!(oldest < LOOK_STAYS, "{name}: a look before a run stays");
            let rest = (size(&factory) / 1024).saturating_sub(kb + shots_kb);
            // The good runs of the days that `keep` names, and all others.
            let before = starts.len().checked_sub((good + late) as usize + 1).map_or(0, |day| starts[day]);
            let most = mine.len() - before + failed + unknown + needed.len();
            println!("    {name}: {} run folders with {kb} KB (at most {most}; {failed} of runs that ended badly, {unknown} without an end, {} gone), {quiet_left} of runs that found nothing (at most {quiet_most}), all other files {rest} KB; old and still needed: {needed:?}", left.len(), self.gone.iter().filter(|(of, _)| *of == name).count());
            assert!(old.is_empty(), "{name}: these folders stay too long: {old:?}");
            assert!(left.len() <= most, "{name}: {} run folders", left.len());
            // Those that began in this moment are not in the list of the looks.
            assert!(quiet_left <= quiet_most + 50, "{name}: {quiet_left} folders of runs that found nothing");
            assert!(kb <= left.len() as u64 * FOLDER + 1024, "{name}: {} run folders have {kb} KB", left.len());
            assert!(rest < REST, "{name}: the other files have {rest} KB");
        }
    }
}

/// The words of a text that are numbers of runs.
fn run_ids(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| word.strip_prefix('r').is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))).map(str::to_owned).collect()
}

fn approval(item: &str, spends: &str) -> u64 {
    let key = spends.strip_prefix(item).unwrap().strip_prefix('|').unwrap();
    key.rsplit_once('|').unwrap().0.rsplit_once('@').unwrap().1.parse().unwrap()
}

/// Compare the workers' own append-only log to what the window sent and the
/// grant log. Do not use the current state or count successful merges as runs.
fn check_launches(room: &Room, seen: &Seen, starts: &[factory_room::Start]) {
    let yard = room.key(elsewhere::NAME);
    let mut logged = BTreeSet::new();
    if let Some(grant) = &seen.grant {
        let text = std::fs::read_to_string(dir(&room.instance.home, &yard).join("standing.log")).unwrap();
        for line in text.lines() {
            let line: serde_json::Value = serde_json::from_str(line).unwrap();
            if line["outcome"].is_null() {
                assert_eq!(line["approval"].as_str(), Some(grant.as_str()));
                assert_eq!(line["action"], json!({"kind":"merge_after", "target":"trunk", "check":"build"}));
                assert!(logged.insert((line["run"].as_str().unwrap().to_owned(), line["item"].as_str().unwrap().to_owned())), "duplicate use: {line}");
            }
        }
    }
    let mut workers = BTreeSet::new();
    let mut answers = seen.answers.clone();
    let mut stages = BTreeMap::new();
    for start in starts {
        assert!(workers.insert((&start.factory, &start.run)), "two workers for one claim: {start:?}");
        let merge = matches!(start.stage.as_str(), "merge" | "land");
        if let Some(spend) = &start.spends {
            assert!(!start.words && start.role == "maker", "not an acting worker: {start:?}");
            if spend.starts_with("standing|") {
                assert!(start.factory == yard && start.stage == "land" && *spend == format!("standing|{}", start.run));
                assert!(logged.remove(&(start.run.clone(), start.item.clone())), "missing use: {start:?}");
            } else {
                let key = (start.factory.clone(), start.item.clone(), approval(&start.item, spend));
                assert!(answers.remove(&key), "no distinct answer: {start:?}");
            }
        } else {
            assert!(!merge, "unapproved merge worker: {start:?}");
        }
        if start.factory == yard && !merge && !start.item.is_empty() && !start.words {
            let count = stages.entry((&start.item, start.stage.as_str())).or_insert(0);
            *count += 1;
            // Only the first negative review repeats both stages. The deliberate
            // crash before a report repeats the build alone, never its review.
            let repeat = start.title.ends_with("mit Rückfrage") || start.stage == "build" && start.title.ends_with("bricht ab");
            assert!(*count <= 1 + usize::from(repeat), "unexpected repeat: {start:?}");
        }
    }
}

fn approved_once(yeses: &BTreeSet<u64>, workers: &[u64], interrupted: Option<u64>) -> bool {
    !workers.is_empty() && workers.len() + usize::from(interrupted.is_some()) == yeses.len()
        && workers.iter().copied().chain(interrupted).collect::<BTreeSet<_>>() == *yeses
}

#[test]
fn power_loss_before_the_worker_needs_a_distinct_yes_for_the_retry() {
    let yeses = BTreeSet::from([11, 12]);
    assert!(approved_once(&yeses, &[12], Some(11)));
    assert!(!approved_once(&yeses, &[11], Some(11)), "the interrupted yes cannot start the retry");
    assert!(!approved_once(&yeses, &[12], None), "no evidence of an interrupted launch");
    assert!(!approved_once(&yeses, &[12, 12], None), "two answers do not excuse reusing one");
    assert!(!approved_once(&yeses, &[], Some(11)), "there must be a real worker");
}

/// Prints how often each merge ran, and gives its steps, one for each run. One
/// yes is for one run: a second run needs a second yes, and is right only when
/// the worker of the run before never came to its end. It goes by the title, so
/// a merge that a lost plan made two times counts as one.
fn one_run_for_a_yes(room: &Room, seen: &Seen) -> BTreeMap<String, Vec<String>> {
    let finished = std::fs::read_to_string(room.root.join("log").join("finished")).unwrap_or_default();
    let finished: BTreeSet<&str> = finished.lines().collect();
    let mut merges: BTreeMap<String, Vec<_>> = BTreeMap::new();
    for start in room.starts().into_iter().filter(|start| start.stage == "merge" && !start.words) {
        let end = finished.contains(format!("{} {}", start.factory, start.run).as_str());
        let rev = approval(&start.item, start.spends.as_deref().unwrap());
        merges.entry(start.title).or_default().push((start.run, start.item, rev, if end { "finished" } else { "interrupted" }));
    }
    let yeses = |title: &String| seen.yeses.get(title).map_or(0, BTreeSet::len);
    println!("    merges until now: {} runs of {} merges, {} yeses", merges.values().map(Vec::len).sum::<usize>(), merges.len(), merges.keys().map(yeses).sum::<usize>());
    let mut wrong = Vec::new();
    for (title, runs) in &merges {
        let workers: Vec<_> = runs.iter().map(|run| run.2).collect();
        let interrupted = seen.interrupted.get(title).map(|(step, rev)| {
            assert_eq!(step, &runs[0].1, "a different step cannot use the retry");
            *rev
        });
        let (_, before) = runs.split_last().unwrap();
        if !seen.yeses.get(title).is_some_and(|yes| approved_once(yes, &workers, interrupted)) || before.iter().any(|(.., end)| *end == "finished") {
            println!("    {title:?}: yeses {:?}, interrupted {interrupted:?}, runs {runs:?}", seen.yeses.get(title));
            wrong.push(title);
        }
    }
    assert!(wrong.is_empty(), "not one run for each yes, or again after a whole run: {wrong:?}");
    merges.into_iter().map(|(title, runs)| (title, runs.into_iter().map(|(_, item, ..)| item).collect())).collect()
}

/// Damages one file while no service runs, and says how to mend it.
fn damage(room: &Room, seen: &mut Seen, day: usize) -> Option<(PathBuf, Vec<u8>)> {
    let name = ALL[day % 2];
    let store = dir(&room.instance.home, &room.key(name));
    let path = match day % 5 {
        0 => store.join("state.json"),
        1 => store.join("asks.json"),
        2 => room.folder(name).join(".canvas").join("factory.yaml"),
        3 => store.join("person.json"),
        _ => room.folder("notes-digest").join("notes").join("welcome.md"),
    };
    let old = std::fs::read(&path).ok()?;
    std::fs::write(&path, [&old[..old.len() / 2], b"\xff\xfe\x00"].concat()).unwrap();
    println!("    damaged: {}", path.display());
    seen.events.insert("damage", day);
    if day % 5 == 2 {
        seen.events.insert("rules", day);
    }
    // The service has the version before of its own files; a person mends the others.
    matches!(day % 5, 2 | 4).then_some((path, old))
}

#[test]
#[ignore = "runs for a long time: it has a job of its own"]
fn thirty_days() {
    life(30, true);
    new_rules::all();
}

/// Only the events of the rules, for who changes one of them.
#[test]
#[ignore = "runs for a long time: it has a job of its own"]
fn each_new_rule() {
    new_rules::all();
}

/// A real service runs for weeks. Nothing is killed or damaged, so its memory
/// is that of all these days; the todo book has its full size after 14. It
/// stays where it is: the last ten days have no more than the ten before.
#[test]
#[ignore = "runs for a long time: it has a job of its own"]
fn forty_five_days_in_one_process() {
    life(45, false);
}

/// Ten days of a factory whose programs look each minute.
#[test]
#[ignore = "runs for a long time: it has a job of its own"]
fn ten_days_of_looks() {
    each_minute::ten_days();
}

/// Looks ten times a second how much memory the service has: a burst between
/// two looks is not seen.
struct Peak {
    most: Arc<AtomicU64>,
    least: Arc<AtomicU64>,
    end: Arc<AtomicBool>,
}

impl Peak {
    fn new(room: &Room) -> Self {
        let (most, least, end) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(u64::MAX)), Arc::new(AtomicBool::new(false)));
        let (file, seen, low, over) = (room.instance.home.join("reports").join("service.json"), most.clone(), least.clone(), end.clone());
        std::thread::spawn(move || {
            while !over.load(Ordering::Relaxed) {
                // While the service starts again there is none.
                let pid = std::fs::read(&file).ok().and_then(|text| serde_json::from_slice::<serde_json::Value>(&text).ok()).and_then(|info| info["pid"].as_u64());
                if let Some(pid) = pid {
                    let now = process::process_usage(Some(pid as u32)).private;
                    seen.fetch_max(now, Ordering::Relaxed);
                    // 0: the process is over.
                    if now > 0 {
                        low.fetch_min(now, Ordering::Relaxed);
                    }
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        Peak { most, least, end }
    }

    /// The most since the last call.
    fn take(&self) -> u64 {
        self.most.swap(0, Ordering::Relaxed)
    }

    /// The least since the last call: it does not depend on the moment of a burst.
    fn take_least(&self) -> u64 {
        self.least.swap(u64::MAX, Ordering::Relaxed)
    }
}

impl Drop for Peak {
    fn drop(&mut self) {
        self.end.store(true, Ordering::Relaxed);
    }
}

/// Where two pages are not the same: how often, and the last new value.
fn differences(old: &serde_json::Value, new: &serde_json::Value, at: &str, found: &mut BTreeMap<String, (usize, String)>) {
    use serde_json::Value;
    match (old, new) {
        (Value::Object(a), Value::Object(b)) if a.keys().eq(b.keys()) => a.iter().for_each(|(key, one)| differences(one, &b[key], &format!("{at}.{key}"), found)),
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => a.iter().zip(b).enumerate().for_each(|(n, (one, two))| differences(one, two, &format!("{at}.{n}"), found)),
        _ if old != new => {
            let one = found.entry(at.to_owned()).or_default();
            *one = (one.0 + 1, new.to_string().chars().take(200).collect());
        }
        _ => {}
    }
}

/// What can hold the memory of the service: its own files say how large it is.
fn holds(room: &Room, window: &Window) -> String {
    let read = |path: PathBuf| std::fs::read(path).ok().and_then(|text| serde_json::from_slice::<serde_json::Value>(&text).ok()).unwrap_or_default();
    let len = |value: &serde_json::Value| value.as_array().map(Vec::len).or(value.as_object().map(serde_json::Map::len)).unwrap_or(0);
    // The largest parts of a file: name, entries, KB.
    let parts = |file: &serde_json::Value| {
        let mut parts: Vec<(usize, String)> = file.as_object().into_iter().flatten().map(|(name, value)| (value.to_string().len(), format!("{name} {}", len(value)))).collect();
        parts.sort_by(|a, b| b.cmp(a));
        parts.iter().take(5).map(|(bytes, name)| format!("{name} ({} KB)", bytes / 1024)).collect::<Vec<_>>().join(", ")
    };
    let heap = std::fs::read_to_string(room.clock().with_extension("heap")).unwrap_or_default();
    let bytes = heap.split_whitespace().map(str::parse::<u64>).collect::<Result<Vec<_>, _>>().unwrap_or_default();
    let mut lines = vec![match bytes.as_slice() {
        [held, kept, private] => format!("last tick: private {} KB, default heap allocated {} KB, other commit on that heap {} KB", private / 1024, held / 1024, kept / 1024),
        [held, kept] => format!("the service holds {} KB, the C library counts {} KB as free (a part can be back with the system)", held / 1024, kept / 1024),
        _ => "heap sample unavailable".into(),
    }];
    // Of the service that runs now: it writes the file anew.
    if let Ok(text) = std::fs::read_to_string(room.clock().with_extension("trim")) {
        let mut took: Vec<u64> = text.split(' ').filter_map(|us| us.parse().ok()).collect();
        took.sort_unstable();
        lines.push(format!("memory given back {} times: half took under {} us, the longest {} us", took.len(), took[took.len() / 2], took[took.len() - 1]));
        assert!(took[took.len() / 2] < 20_000, "to give memory back holds the factories up: {took:?} us");
    }
    lines.push(format!("page now {} KB", serde_json::to_string(&window.page).unwrap().len() / 1024));
    let home = &room.instance.home;
    lines.push(format!("book: {}", parts(&read(home.join("canvas-agents").join(CANVAS).join("todos").join("book.json")))));
    lines.push(format!("bus: {}", parts(&read(home.join("bus").join("state.json")))));
    for name in ALL {
        let dir = dir(home, &room.key(name));
        let state = match store::load::<KeeperState>(&dir.join("state.json"), STATE_VERSION) {
            Loaded::Good(state) => state,
            _ => KeeperState::default(),
        };
        let over = state.runs.values().filter(|run| !run.active()).count();
        lines.push(format!("{name}: {} runs that are over; {}", over, parts(&serde_json::to_value(&state).unwrap())));
        let mut files: Vec<(u64, String)> = std::fs::read_dir(&dir).into_iter().flatten().flatten().filter_map(|entry| Some((entry.metadata().ok().filter(|meta| meta.is_file())?.len() / 1024, entry.file_name().to_string_lossy().into_owned()))).collect();
        files.sort_by(|a, b| b.cmp(a));
        lines.push(format!("{name}, its files in KB: {:?}", &files[..files.len().min(5)]));
    }
    lines.iter().map(|line| format!("    {line}")).collect::<Vec<_>>().join("\n")
}

/// Waiting work that nothing moves: the step that it waits for (over other
/// waiting steps) is not in work, and no question is about it. A question about
/// something else is no excuse: it would hide the standstill.
fn standing(one: &FactoryPage) -> Vec<String> {
    let step = |wait: &WaitView| Some(wait.why.strip_prefix("it waits for ")?.split(',').next()?.to_owned()).filter(|id| id.rsplit_once('-').is_some_and(|(_, number)| number.parse::<u32>().is_ok()));
    let quiet = one.runs.is_empty() && one.needs.is_empty() && one.ready.is_empty();
    let moves = |id: &str| one.runs.iter().any(|run| run.todo == id) || one.needs.iter().any(|need| need.todo == id) || one.ready.iter().any(|ready| ready.id == id);
    let stands = |wait: &&WaitView| {
        let mut at = *wait;
        // Never more steps than there are: two can wait for each other.
        for _ in 0..one.waits.len() {
            let Some(id) = step(at) else { return quiet && !moves(&at.id) };
            if moves(&at.id) || moves(&id) {
                return false;
            }
            match one.waits.iter().find(|next| next.id == id) {
                Some(next) => at = next,
                None => return true,
            }
        }
        true
    };
    one.waits.iter().filter(stands).map(|wait| format!("{}: {} ({}): {}", one.group, wait.id, wait.title, wait.why)).collect()
}

#[test]
fn a_question_about_other_work_does_not_hide_a_standstill() {
    let wait = |id: &str, why: &str| WaitView { id: id.into(), why: why.into(), ..Default::default() };
    let ask = |todo: &str| NeedView { todo: todo.into(), ..Default::default() };
    let of = |waits: Vec<WaitView>, needs: Vec<NeedView>| standing(&FactoryPage { waits, needs, ..Default::default() }).len();
    let chain = || vec![wait("A-3", "it waits for A-2"), wait("A-2", "it waits for A-1")];
    assert_eq!(of(chain(), vec![]), 2, "nothing moves A-1");
    assert_eq!(of(chain(), vec![ask("A-9")]), 2, "the question is about other work");
    assert_eq!(of(chain(), vec![ask("A-1")]), 0, "the answer moves both");
    assert_eq!(of(vec![wait("A-1", "it waits for A-2"), wait("A-2", "it waits for A-1")], vec![ask("A-9")]), 2, "two that wait for each other");
    assert_eq!(of(vec![wait("A-1", "every place of its stage is in use")], vec![]), 1);
    assert_eq!(of(vec![], vec![]), 0);
}

/// Work that stands still while nobody is asked: a person would never learn of
/// it. The forge is asked once a minute, so a short time says nothing.
fn no_standstill(window: &mut Window, seen: &mut Seen, yard: Option<&elsewhere::Yard>, day: usize) {
    let begin = Instant::now();
    let (mut quiet, mut moved) = (begin, begin);
    loop {
        let stands: Vec<String> = window.page.factories.iter().flat_map(standing).collect();
        // The factory elsewhere merges all of its day, also what waits for a check.
        let busy = window.page.factories.iter().any(|one| !one.runs.is_empty()) || yard.is_some_and(|yard| !yard.is_done(window));
        if stands.is_empty() {
            moved = Instant::now();
        }
        if busy || !stands.is_empty() {
            quiet = Instant::now();
        }
        if quiet.elapsed() > Duration::from_secs(1) {
            return;
        }
        assert!(moved.elapsed() < Duration::from_secs(200), "day {day}: work stands still, and no question is about it: {stands:#?}");
        assert!(begin.elapsed() < Duration::from_secs(900), "day {day}: the work does not come to an end");
        work(window, seen);
        yard.iter().for_each(|yard| yard.tick());
    }
}

/// `hard`: with a kill and a damaged file each day, a long sleep and a full disk.
fn life(days: usize, hard: bool) {
    let days: usize = std::env::var("LONG_DAYS").ok().and_then(|days| days.parse().ok()).unwrap_or(days);
    let mut room = Room::new(&ALL);
    let yard = hard.then(|| elsewhere::Yard::new(&mut room));
    let room = room;
    // One factory shows the cleaning; the others keep what is usual.
    let file = room.folder("todo-bot").join(".canvas").join("factory.yaml");
    let text = std::fs::read_to_string(&file).unwrap();
    std::fs::write(&file, format!("{text}\nkeep: {{ runs: {}d, failed: {}d }}\n", KEEPS[1].1, KEEPS[1].2)).unwrap();
    let mut time = room.time();
    let mut window = room.start(&[]);
    let (mut folders, mut up) = (Folders::new(KEEPS), Instant::now());
    let mut seen = Seen { home: room.instance.home.clone(), ..Seen::default() };
    let mut largest_store = (0, 0, "");
    seen.morning(0);
    // Some reports do not say everything.
    std::fs::write(room.clock().with_file_name("log").join("forget"), "").unwrap();
    for fault in FAULTS {
        println!("KNOWN FAULT: {}\n    {}\n    owner: {}, told {}\n    the month goes around it: {}", fault.name, fault.sequence, fault.owner, fault.told, fault.around);
    }
    ALL.iter().for_each(|name| window.approve(name));
    if let Some(yard) = &yard {
        seen.grant = Some(yard.approve(&room, &mut window, &time));
    }
    let (mut each, mut peaks, mut floors): (Vec<u64>, Vec<u64>, Vec<u64>) = (Vec::new(), Vec::new(), Vec::new());
    let peak = Peak::new(&room);
    let (mut early, mut largest, begin) = (0, 0, Instant::now());
    let first = service_of(&room);
    for day in 0..days {
        let morning = time.now();
        seen.morning(day);
        // The digest at seven and the brief at eight.
        time.sleep(55 * MIN);
        let line = format!("a line of day {day}");
        let file = room.folder("todo-bot").join("requests.md");
        std::fs::write(&file, format!("{}- [ ] {line}\n", std::fs::read_to_string(&file).unwrap_or_default())).unwrap();
        let (mut rounds, mut killed) = (0, !hard);
        if yard.is_some() {
            seen.events.insert("reviews", day);
        }
        if yard.as_ref().is_some_and(|yard| yard.tell(&mut window, day)) {
            seen.events.insert("forge down", day);
        }
        let end = Instant::now() + Duration::from_secs(600);
        loop {
            work(&mut window, &mut seen);
            yard.iter().for_each(elsewhere::Yard::tick);
            assert!(Instant::now() < end, "day {day} does not end: {}", serde_json::to_string_pretty(&window.page).unwrap());
            // In the middle of the day, just after new requests came.
            if !killed && rounds > ROUNDS / 2 {
                killed = true;
                largest = largest.max(window.largest);
                kill(&room);
                // A kill can land between saving Intended and creating the folder
                // (day 29 of 51534335739). The worker log cannot see that yes.
                // Require the saved revision, no folder, and a fresh retry naming
                // this interrupted run. Never count it as a worker or a merge.
                let software = dir(&room.instance.home, &room.key("software"));
                seen.intended.clear();
                if let Loaded::Good(state) = store::load::<KeeperState>(&software.join("state.json"), STATE_VERSION) {
                    for (id, run) in &state.runs {
                        if run.stage == "merge" && run.phase == Phase::Intended && run.yes.is_some()
                            && let Some(item) = &run.item
                            && !software.join("runs").join(id).try_exists().unwrap()
                        {
                            seen.intended.insert(item.clone(), (id.clone(), approval(item, &run.spends)));
                        }
                    }
                }
                let mend = damage(&room, &mut seen, day);
                window = room.start(&[]);
                up = Instant::now();
                window.until("the factories after a restart", |window| (window.page.factories.len() >= ALL.len()).then_some(()));
                if day == 9 {
                    println!("    three days of sleep");
                    seen.slept = true;
                    time.sleep(3 * DAY);
                }
                if day == 14 {
                    println!("    a full disk for an hour");
                    seen.events.insert("full disk", day);
                    let full = room.clock().with_extension("full");
                    std::fs::write(&full, "").unwrap();
                    let until = Instant::now() + Duration::from_millis(HOUR / RATE);
                    while Instant::now() < until {
                        work(&mut window, &mut seen);
                    }
                    std::fs::remove_file(full).unwrap();
                }
                if let Some((path, old)) = mend {
                    std::thread::sleep(Duration::from_secs(3));
                    if path.ends_with("factory.yaml") { seen.mended = Some(ALL[day % 2].to_owned()); }
                    std::fs::write(path, old).unwrap();
                }
            }
            let done = is_idle(&window) && seen.told.iter().all(|(_, title)| seen.judged.contains_key(title));
            if done {
                folders.look(&room, &window, time.now());
            }
            if rounds < ROUNDS && done {
                time.sleep(2 * HOUR);
                for (name, count) in [("software", SOFTWARE / ROUNDS), ("todo-bot", BOT / ROUNDS)] {
                    for n in 0..count {
                        let title = format!("{name} day {day} request {rounds}.{n}");
                        window.tell(name, &title);
                        seen.told.push((name, title));
                    }
                }
                rounds += 1;
            } else if done && killed {
                break;
            }
        }
        // The service of this day is new, and it cleans up only after an hour. In
        // a longer month the computer stays on so long in the evening.
        let evening = Duration::from_millis((HOUR + if (9..=11).contains(&day) { 45 } else { 15 } * MIN) / RATE);
        while hard && days >= 9 && up.elapsed() < evening {
            work(&mut window, &mut seen);
            yard.iter().for_each(elsewhere::Yard::tick);
        }
        let pid = service_of(&room);
        assert!(hard || pid == first, "the service started again");
        let usage = process::process_usage(Some(pid));
        let memory = usage.private;
        // The limit counts for the end of the day; the peak shows the bursts.
        let most = peak.take().max(memory);
        peaks.push(most);
        floors.push(peak.take_least().min(memory));
        if day == 5.min(days - 1) {
            early = memory;
        }
        let stores: Vec<u64> = ALL.iter().map(|name| size(&dir(&room.instance.home, &room.key(name))) / 1024).collect();
        // The old ceiling was per factory, including runs and looks. Keep
        // every day's sample, but finish measuring memory before reporting a
        // breach: a large store must not hide growth in the last ten days.
        for (name, &kb) in ALL.iter().zip(&stores) {
            largest_store = largest_store.max((kb, day, *name));
        }
        println!("    aggregate storage {} KB across the three examples; largest factory so far {} KB ({}, day {}), old ceiling {} KB", stores.iter().sum::<u64>(), largest_store.0, largest_store.2, largest_store.1, 64 * 1024);
        let rest: Vec<u64> = ["canvas-agents", "bus", "reports"].iter().map(|name| size(&room.instance.home.join(name)) / 1024).collect();
        println!("day {day}: {} s, {} runs, memory {} MB (peak of the day {} MB), CPU {} s since its start, stores {stores:?} KB, todos, bus and reports {rest:?} KB, page {} KB, book {} KB, wrong {}", begin.elapsed().as_secs(), room.starts().len(), memory / MB, most / MB, usage.cpu_ms / 1000, window.largest.max(largest) / 1024, std::fs::metadata(room.instance.home.join("canvas-agents").join(CANVAS).join("todos").join("book.json")).map_or(0, |meta| meta.len() / 1024), seen.wrong.len());
        println!("    questions of the day: {:?}", seen.today.iter().map(|((factory, sort), ids)| format!("{factory}, {sort}: {}", ids.len())).collect::<Vec<_>>());
        println!("{}", holds(&room, &window));
        // A clean-up comes after an hour of work, and the computer works less than
        // an hour on most days of the long life. After three days of sleep there is more to do.
        folders.evening(&room, &window, time.now(), if hard && (9..=13).contains(&day) { 6 } else { 3 });
        for name in ALL {
            let count: usize = seen.today.iter().filter(|((factory, sort), _)| factory == name && *sort != "to start").map(|(_, ids)| ids.len()).sum();
            assert!(count <= QUESTIONS, "{name} asked {count} questions on day {day}: {:?}", seen.today);
        }
        // More only for a merge that was interrupted.
        let steps: Vec<String> = one_run_for_a_yes(&room, &seen).into_values().flatten().collect();
        let attempts = steps.iter().chain(seen.interrupted.values().map(|(step, _)| step));
        let twice: Vec<_> = seen.merges.iter().filter(|((_, step), ids)| ids.len() > attempts.clone().filter(|one| *one == step).count().max(1)).collect();
        assert!(twice.is_empty(), "more than one question before one merge, on day {day}: {twice:?}");
        each.push(memory);
        assert!(memory < early + 50 * MB || day <= 5, "the service grew from {} to {} MB", early / MB, memory / MB);
        if let Some(yard) = &yard {
            yard.print(&room, &seen.waited);
        }
        no_standstill(&mut window, &mut seen, yard.as_ref(), day);
        // The night.
        let next = morning + DAY * (1 + time.now().saturating_sub(morning) / DAY);
        time.sleep_until(next);
    }
    if days >= 9 {
        assert!(folders.gone.iter().any(|(name, _)| *name == "todo-bot"), "no run folder of the todo bot went away");
    }
    if let Some(yard) = &yard {
        let end = Instant::now() + Duration::from_secs(600);
        while !yard.is_done(&window) {
            assert!(Instant::now() < end, "merges are left: {}\n{}", yard.print(&room, &seen.waited), serde_json::to_string_pretty(&window.page).unwrap());
            work(&mut window, &mut seen);
            yard.tick();
        }
        yard.right(&room, days, &seen.waited, &seen.repeated);
    }
    println!("memory of each day in MB: {:?}", each.iter().map(|bytes| bytes / MB).collect::<Vec<_>>());
    println!("peak of each day in MB: {:?}", peaks.iter().map(|bytes| bytes / MB).collect::<Vec<_>>());
    println!("lowest of each day in MB: {:?}", floors.iter().map(|bytes| bytes / MB).collect::<Vec<_>>());
    if days >= 40 && !hard {
        // The lowest value: the memory at one moment depends on when the service gave some back.
        let mean = |days: &[u64]| days.iter().sum::<u64>() / days.len() as u64;
        let (before, last) = (mean(&floors[days - 20..days - 10]), mean(&floors[days - 10..]));
        println!("mean of the lowest memory of the last 10 days {} KB, of the 10 before {} KB", last / 1024, before / 1024);
        let (early_end, late_end) = (mean(&each[days - 20..days - 10]), mean(&each[days - 10..]));
        println!("mean end-of-day memory of the last 10 days {} KB, of the 10 before {} KB, change {:+} KB", late_end / 1024, early_end / 1024, (late_end as i64 - early_end as i64) / 1024);
        assert!(last <= before + 3 * MB, "the memory still grows: {} KB, and {} KB in the 10 days before", last / 1024, before / 1024);
        assert!(late_end <= early_end + 3 * MB, "end-of-day memory still grows: {} KB, and {} KB in the 10 days before", late_end / 1024, early_end / 1024);
    }
    assert!(largest_store.0 < 64 * 1024, "{} reached {} KB on day {}", largest_store.2, largest_store.0, largest_store.1);
    assert!(seen.unknown.is_empty(), "went wrong, and nothing that the month did causes it: {:#?}", seen.unknown);
    let again: Vec<_> = seen.questions.iter().filter(|title| title.starts_with("Merge: ") && title.ends_with("is this right?")).collect();
    assert!(again.is_empty(), "the yes to the start of a merge is asked for again: {again:?}");
    assert!(seen.no_step.is_empty(), "a request that has its steps, or waits for the next plan, asks nothing: {:?}", seen.no_step);
    let twice: Vec<_> = seen.told.iter().filter(|(name, title)| *name == "todo-bot" && seen.reviewed.contains(title)).collect();
    assert!(twice.is_empty(), "a request with one step is judged once, at the request: {twice:?}");
    assert_eq!(seen.paused, 0, "paused on a day without a damaged file");

    // Quiet: a page message only when something changed.
    let quiet = Instant::now() + Duration::from_secs(5);
    while Instant::now() < quiet || !is_idle(&window) {
        work(&mut window, &mut seen);
    }
    let pages = window.pages;
    let quiet = Instant::now() + Duration::from_secs(20);
    let (mut last, mut changed) = (serde_json::to_value(&window.page).unwrap(), BTreeMap::new());
    while Instant::now() < quiet {
        window.take();
        let now = serde_json::to_value(&window.page).unwrap();
        differences(&last, &now, "", &mut changed);
        last = now;
    }
    // Times alone (when the Keeper looked last) go out once a minute.
    println!("pages in 10 quiet minutes: {}", window.pages - pages);
    assert!(window.pages - pages <= 11, "{} pages while nothing happened, and in them changed: {changed:#?}", window.pages - pages);
    assert!(window.largest.max(largest) < 256 * 1024, "the largest page has {} bytes", window.largest.max(largest));

    // Each step once at each stage; the merges have their own rule.
    let starts = room.starts();
    check_launches(&room, &seen, &starts);
    let mut once: BTreeMap<(String, String, String), usize> = BTreeMap::new();
    let words: Vec<_> = starts.iter().filter(|start| start.words).map(|start| (&start.factory, &start.item)).collect();
    println!("{} reports went back once for what they did not say", words.len());
    assert!(!words.is_empty(), "no report went back, but some said not everything");
    assert_eq!(words.iter().collect::<BTreeSet<_>>().len(), words.len(), "a report went back two times: {words:?}");
    for start in starts.iter().filter(|start| !start.item.is_empty() && !start.words && start.stage != "merge" && start.factory != room.key(elsewhere::NAME)) {
        *once.entry((start.factory.clone(), start.item.clone(), start.stage.clone())).or_default() += 1;
    }
    let merges = one_run_for_a_yes(&room, &seen);
    for (_, title) in seen.told.iter().filter(|(name, _)| *name == "software") {
        assert!(merges.contains_key(&format!("Merge: {title}")), "no merge of {title}");
    }
    let twice: Vec<_> = once.iter().filter(|(_, n)| **n > 1).collect();
    assert!(twice.is_empty(), "started twice: {twice:?}");
    assert!(starts.len() * 30 >= 5_000 * days, "only {} runs", starts.len());

    // The days of the long sleep have no brief of their own; the day after it has one.
    let (month, days) = (days, days + usize::from(hard && days > 9));
    // Each request came to its result, once.
    for (_, title) in &seen.told {
        assert_eq!(seen.judged.get(title).map_or(0, BTreeSet::len), 1, "{title}");
    }
    let twice: Vec<_> = seen.briefs.iter().filter(|(_, ids)| ids.len() != 1).collect();
    assert!(twice.is_empty(), "{twice:?}");
    for name in ["Software", "Todo bot", "Notes digest"] {
        let count = seen.briefs.keys().filter(|title| title.starts_with(&format!("Brief of {name},"))).count();
        assert_eq!(count, days, "briefs of {name}: {:?}", seen.briefs.keys());
    }
    assert_eq!(seen.digests.len(), days, "one digest a day");
    // Each line of the file was done once, also when the loop saw it open two times.
    let mut lines: BTreeMap<String, usize> = BTreeMap::new();
    for entry in std::fs::read_dir(room.folder("todo-bot").join("results")).unwrap().flatten() {
        let text = std::fs::read_to_string(entry.path()).unwrap();
        if let Some(title) = text.lines().next().and_then(|line| line.strip_prefix("# ")).filter(|title| title.starts_with("a line of day ")) {
            *lines.entry(title.to_owned()).or_default() += 1;
        }
    }
    assert_eq!(lines.len(), month, "a line a day: {lines:?}");
    let twice: Vec<_> = lines.iter().filter(|(_, n)| **n != 1).collect();
    assert!(twice.is_empty(), "a line was done two times: {twice:?}");

    if hard {
        plan_lost(&room, &mut window, &mut seen, &mut time);
        for left in [Left::Nothing, Left::Worker, Left::Damaged] {
            merge_cut_off(&room, &mut window, &mut seen, &mut time, left);
        }
        rules_while_it_runs(&room, &mut window, &mut seen, &mut time);
    }
    for (name, again) in CORRECTED.iter().filter(|_| hard) {
        assert!(!again(&room, &mut window, &mut seen, &mut time), "it is back: {name}");
        println!("corrected, and tried again: {name}");
    }
    // Last, because they leave questions: each known fault is still there.
    for fault in FAULTS.iter().filter(|_| hard) {
        assert!((fault.happens)(&room, &mut window, &mut seen, &mut time), "corrected: take {:?} out of FAULTS", fault.name);
        println!("still there: {}", fault.name);
    }

    // Nothing runs after the end.
    for name in ALL {
        window.yes(json!({ "op": "disconnect", "factory": room.key(name) }));
    }
    let runs: Vec<PathBuf> = ALL.iter().flat_map(|name| std::fs::read_dir(dir(&room.instance.home, &room.key(name)).join("runs")).into_iter().flatten().flatten().map(|entry| entry.path())).collect();
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        let left: Vec<_> = runs.iter().flat_map(|run| spawn::living(run)).map(|one| one.pid).collect();
        if left.is_empty() {
            break;
        }
        assert!(Instant::now() < end, "processes left: {left:?}");
        std::thread::sleep(Duration::from_millis(200));
    }
    if !hard {
        println!("{month} days in one process, with {} known faults", FAULTS.len());
        return;
    }
    match (month, FAULTS.len()) {
        (30.., 0) => println!("PROOF: a whole month without a known fault"),
        (_, n) => println!("NO PROOF: {month} of 30 days, green except {n} known faults: {:?}", FAULTS.iter().map(|fault| fault.name).collect::<Vec<_>>()),
    }
}
