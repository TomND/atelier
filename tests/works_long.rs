//! A month in the life of three factories: the examples in one service with a
//! fast clock (`canvas_common::clock`) and the stand-in agent. Each day the
//! service is killed and one file is damaged; once the computer sleeps for
//! three days, and once the disk is full for an hour. It runs in a job of its
//! own: `cargo test --test works_long -- --ignored --nocapture`.
//! `LONG_DAYS=2` is a short look on a developer's computer.

mod factory_room;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use canvas_agents::works::{dir, spawn};
use canvas_common::clock::{self, Line};
use canvas_model::works::{NeedKind, RunState};
use canvas_sys::process;
use factory_room::{Room, Window};
use serde_json::json;

const MIN: u64 = 60_000;
const HOUR: u64 = 60 * MIN;
const DAY: u64 = 24 * HOUR;
/// A real second is a minute of the factories.
const RATE: u64 = 60;
const ALL: [&str; 3] = ["software", "todo-bot", "notes-digest"];
/// Told on each day: a software request is three runs, one of the bot one.
const SOFTWARE: usize = 26;
const BOT: usize = 60;
/// How often the bot's loop is due on a day.
const ROUNDS: usize = 20;
const MB: u64 = 1 << 20;

/// The clock of the sandbox. Only the test sets it.
struct Time {
    file: PathBuf,
    line: Line,
}

impl Time {
    /// It begins at six in the morning, local time.
    fn new(file: PathBuf) -> Time {
        let (real, offset) = (clock::real_ms(), canvas_sys::host::local_offset_minutes() as i64 * MIN as i64);
        let local = real as i64 + offset;
        let six = local - local.rem_euclid(DAY as i64) + DAY as i64 + 6 * HOUR as i64 - offset;
        let time = Time { file, line: Line { real, wall: six as u64, awake: 1_000, rate: RATE } };
        time.line.write(&time.file).unwrap();
        time
    }

    fn now(&self) -> u64 {
        self.line.at(clock::real_ms()).wall
    }

    /// The computer slept for `ms`.
    fn sleep(&mut self, ms: u64) {
        self.line = self.line.at(clock::real_ms());
        self.line.wall += ms;
        let end = Instant::now() + Duration::from_secs(5);
        // On Windows a reader can hold the file for a moment.
        while let Err(e) = self.line.write(&self.file) {
            assert!(Instant::now() < end, "the clock: {e}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn sleep_until(&mut self, wall: u64) {
        self.sleep(wall.saturating_sub(self.now()));
    }
}

/// What the person saw in the month.
#[derive(Default)]
struct Seen {
    told: Vec<(&'static str, String)>,
    /// Requests with a verdict, by title: how often they were ready.
    judged: BTreeMap<String, BTreeSet<String>>,
    /// Briefs by title: the ids of their reports.
    briefs: BTreeMap<String, BTreeSet<String>>,
    digests: BTreeSet<String>,
    asked: BTreeSet<String>,
    wrong: BTreeSet<String>,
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
        seen.wrong.extend(factory.wrong.iter().map(|one| format!("{}: {}", factory.group, one.text)));
        for ready in &factory.ready {
            // One verdict for each: the page still shows it until the next one comes.
            if seen.judged.entry(ready.title.clone()).or_default().insert(ready.id.clone()) {
                window.todo(json!({ "op": "verdict", "id": ready.id, "verdict": "good" }));
            }
        }
        for need in &factory.needs {
            if !seen.asked.insert(format!("{}:{}:{}", factory.group, need.id, need.rev)) {
                continue;
            }
            match need.kind {
                NeedKind::Proposal => window.todo(json!({ "op": "accept", "id": need.todo })),
                NeedKind::Review => window.todo(json!({ "op": "verdict", "id": need.todo, "verdict": "good" })),
                _ if !need.choices.is_empty() => {
                    let choice = need.choices.iter().position(|one| one == "Start it").unwrap_or(0);
                    let (ok, message) = window.op(json!({ "op": "answer", "factory": factory.id, "need": need.id, "rev": need.rev, "choice": choice }));
                    if !ok {
                        eprintln!("    {}: {:?} was not answered: {message}", factory.group, need.title);
                    }
                }
                _ => {}
            }
        }
        if factory.state == RunState::Paused {
            let (ok, message) = window.op(json!({ "op": "control", "factory": factory.id, "act": { "do": "resume" } }));
            eprintln!("    {} was paused; resume: {ok} {message}", factory.group);
        }
    }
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

/// Damages one file while no service runs, and says how to mend it.
fn damage(room: &Room, day: usize) -> Option<(PathBuf, Vec<u8>)> {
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
    // The service has the version before of its own files; a person mends the others.
    matches!(day % 5, 2 | 4).then_some((path, old))
}

#[test]
#[ignore = "runs for a long time: it has a job of its own"]
fn thirty_days() {
    let days: usize = std::env::var("LONG_DAYS").ok().and_then(|days| days.parse().ok()).unwrap_or(30);
    let room = Room::new(&ALL);
    let mut time = Time::new(room.root.join("clock"));
    let clock = time.file.display().to_string();
    let env = [(clock::ENV, clock.as_str())];
    let mut window = room.start(&env);
    let mut seen = Seen::default();
    ALL.iter().for_each(|name| window.approve(name));
    let (mut early, mut largest, begin) = (0, 0, Instant::now());
    for day in 0..days {
        let morning = time.now();
        // The digest at seven and the brief at eight.
        time.sleep(55 * MIN);
        for n in 0..SOFTWARE.max(BOT) {
            for (name, count) in [("software", SOFTWARE), ("todo-bot", BOT)] {
                if n < count {
                    let title = format!("{name} day {day} request {n}");
                    window.tell(name, &title);
                    seen.told.push((name, title));
                }
            }
        }
        let line = format!("a line of day {day}");
        let file = room.folder("todo-bot").join("requests.md");
        std::fs::write(&file, format!("{}- [ ] {line}\n", std::fs::read_to_string(&file).unwrap_or_default())).unwrap();
        let (mut rounds, mut killed) = (0, false);
        let end = Instant::now() + Duration::from_secs(600);
        let done = seen.judged.len();
        loop {
            work(&mut window, &mut seen);
            assert!(Instant::now() < end, "day {day} does not end: {}", serde_json::to_string_pretty(&window.page).unwrap());
            // In the middle of the work.
            if !killed && seen.judged.len() >= done + (SOFTWARE + BOT) / 3 {
                killed = true;
                largest = largest.max(window.largest);
                kill(&room);
                let mend = damage(&room, day);
                window = room.start(&env);
                window.until("the factories after a restart", |window| (window.page.factories.len() == ALL.len()).then_some(()));
                if day == 9 {
                    println!("    three days of sleep");
                    time.sleep(3 * DAY);
                }
                if day == 14 {
                    println!("    a full disk for an hour");
                    let full = time.file.with_extension("full");
                    std::fs::write(&full, "").unwrap();
                    let until = Instant::now() + Duration::from_millis(HOUR / RATE);
                    while Instant::now() < until {
                        work(&mut window, &mut seen);
                    }
                    std::fs::remove_file(full).unwrap();
                }
                if let Some((path, old)) = mend {
                    std::thread::sleep(Duration::from_secs(3));
                    std::fs::write(path, old).unwrap();
                }
            }
            // The rest of the day in steps of the bot's loop.
            if rounds < ROUNDS && (rounds * 2 < ROUNDS || killed) {
                let of_loop = |room: &Room| room.starts().iter().filter(|start| start.of_loop == "next").count();
                let before = of_loop(&room);
                time.sleep(31 * MIN);
                rounds += 1;
                let until = Instant::now() + Duration::from_secs(20);
                while of_loop(&room) == before && Instant::now() < until {
                    work(&mut window, &mut seen);
                }
            } else if rounds == ROUNDS && killed && is_idle(&window) && seen.judged.len() == seen.told.len() {
                break;
            }
        }
        let pid = service_of(&room);
        let memory = process::process_usage(Some(pid)).private;
        if day == 5.min(days - 1) {
            early = memory;
        }
        let stores: Vec<u64> = ALL.iter().map(|name| size(&dir(&room.instance.home, &room.key(name))) / 1024).collect();
        println!("day {day}: {} s, {} runs, memory {} MB, stores {stores:?} KB, page {} KB, wrong {}", begin.elapsed().as_secs(), room.starts().len(), memory / MB, window.largest.max(largest) / 1024, seen.wrong.len());
        assert!(memory < early + 50 * MB || day <= 5, "the service grew from {} to {} MB", early / MB, memory / MB);
        assert!(stores.iter().all(|kb| *kb < 64 * 1024), "{stores:?}");
        // The night.
        let next = morning + DAY * (1 + time.now().saturating_sub(morning) / DAY);
        time.sleep_until(next);
    }
    println!("went wrong on the page: {:#?}", seen.wrong);

    // Quiet: a page message only when something changed.
    let quiet = Instant::now() + Duration::from_secs(5);
    while Instant::now() < quiet || !is_idle(&window) {
        work(&mut window, &mut seen);
    }
    let pages = window.pages;
    let quiet = Instant::now() + Duration::from_secs(10);
    while Instant::now() < quiet {
        window.take();
    }
    println!("pages in 10 quiet minutes: {}", window.pages - pages);
    assert!(window.pages - pages <= 2, "{} pages while nothing happened", window.pages - pages);
    assert!(window.largest.max(largest) < 256 * 1024, "the largest page has {} bytes", window.largest.max(largest));

    // Each step once at each stage.
    let starts = room.starts();
    let mut once: BTreeMap<(String, String, String), usize> = BTreeMap::new();
    for start in starts.iter().filter(|start| !start.item.is_empty()) {
        *once.entry((start.factory.clone(), start.item.clone(), start.stage.clone())).or_default() += 1;
    }
    let twice: Vec<_> = once.iter().filter(|(_, n)| **n > 1).collect();
    assert!(twice.is_empty(), "started twice: {twice:?}");
    assert!(starts.len() * 30 >= 5_000 * days, "only {} runs", starts.len());

    // The days of the long sleep have no brief of their own; the day after it has one.
    let days = days + usize::from(days > 9);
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
}
