//! Ten days of two factories in one service: the programs of one look each
//! minute, about 1,000 times a day, and mostly find nothing; the other has
//! usual runs of an agent. Each kind of run folder stays for its own time.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use canvas_model::works::NeedKind;
use canvas_sys::process;
use serde_json::json;

use crate::factory_room::{HOUR, MIN, RATE, Room, Window};
use crate::{Folders, Keeps, MB, Peak, service_of};

/// Short times, so that ten days show the end of both.
const KEEPS: Keeps = &[("watch", 3, 6), ("todo-bot", 3, 6)];
/// Loops of one minute. One cleaning takes 50 folders each 5 minutes: with 10
/// or more loops in this short day it could not keep up.
const LOOPS: usize = 7;
/// The computer works so often a day, each time for 20 minutes.
const ROUNDS: usize = 8;

/// A person who is there: each result is good, and each question gets a yes.
fn work(window: &mut Window, done: &mut BTreeSet<String>) {
    while window.take() {}
    for page in window.page.factories.clone() {
        for ready in page.ready {
            if done.insert(format!("ready {} {}", ready.id, ready.rev)) {
                window.todo(json!({ "op": "verdict", "id": ready.id, "verdict": "good" }));
            }
        }
        for need in page.needs {
            if !done.insert(format!("need {} {}", need.id, need.rev)) {
                continue;
            }
            match need.kind {
                NeedKind::Proposal => window.todo(json!({ "op": "accept", "id": need.todo })),
                NeedKind::Review => window.todo(json!({ "op": "verdict", "id": need.todo, "verdict": "good" })),
                _ => {
                    println!("    asked in {}: {:?}: {:?}", page.group, need.title, need.reason);
                    let word = ["Accept", "Start it", "Try again", "Yes"].into_iter().find(|word| need.choices.iter().any(|one| one == word)).unwrap_or_else(|| panic!("no answer to {need:?}"));
                    window.answer(&page.group, &need, word);
                }
            }
        }
    }
}

pub fn ten_days() {
    let mut room = Room::new(&["todo-bot"]);
    room.add("watch", "todo-bot");
    let program = room.root.join("bin").join(format!("claude{}", std::env::consts::EXE_SUFFIX));
    let log = room.root.join("log");
    for (name, good, bad) in KEEPS {
        let file = room.folder(name).join(".canvas").join("factory.yaml");
        let mut text = std::fs::read_to_string(&file).unwrap();
        if *name == "watch" {
            text = text.split("\nloops:").next().unwrap().replace("name: Todo bot ", "name: Watch ") + "\nloops:\n";
            for n in 0..LOOPS {
                text += &format!("  - id: look-{n}\n    name: Look {n}\n    kind: watcher\n    why: A thing can break in each minute.\n    every: 1m\n    run: {{ program: ['{}', works-look, '{}'] }}\n", program.display(), log.display());
            }
        }
        std::fs::write(&file, format!("{text}\nkeep: {{ runs: {good}d, failed: {bad}d }}\n")).unwrap();
    }
    let mut time = room.time();
    let mut window = room.start(&[]);
    KEEPS.iter().for_each(|(name, ..)| window.approve(name));
    let (first, peak, begin) = (service_of(&room), Peak::new(&room), Instant::now());
    let (mut folders, mut done, mut memory) = (Folders::new(KEEPS), BTreeSet::new(), Vec::new());
    for day in 0..10 {
        let morning = time.now();
        for round in 0..ROUNDS {
            for n in 0..2 {
                window.tell("todo-bot", &format!("Day {day}, request {round}.{n}"));
            }
            if round == 1 {
                window.tell("todo-bot", &format!("Breaks: the first try of day {day}"));
            }
            let end = Instant::now() + Duration::from_millis(20 * MIN / RATE);
            while Instant::now() < end {
                work(&mut window, &mut done);
            }
            folders.look(&room, &window, time.now());
            time.sleep(HOUR + 30 * MIN);
        }
        assert_eq!(service_of(&room), first, "the service started again");
        let private = process::process_usage(Some(first)).private;
        println!("day {day}: {} s, {} runs of an agent, {} looks, memory {} MB (peak of the day {} MB)", begin.elapsed().as_secs(), room.starts().len(), folders.looks.len(), private / MB, peak.take().max(private) / MB);
        memory.push(private);
        // The folders of a day go in the course of the next one.
        folders.evening(&room, &window, time.now(), 2);
        time.sleep_until(morning + 24 * HOUR);
    }
    let kinds = |gone: bool| {
        let of = |name: &'static str, kind: &dyn Fn(&str, bool) -> bool| folders.seen.iter().filter(|((of, id), end)| *of == name && folders.gone.contains(&(name, id.clone())) == gone && end.is_some_and(|(_, well)| kind(id, well))).count();
        [
            ("a look that found nothing", of("watch", &|id, well| well && folders.is_quiet("watch", id))),
            ("a look that found something", of("watch", &|id, well| well && folders.looks.get(&("watch", id.to_owned())) == Some(&false))),
            ("a look that failed", of("watch", &|id, well| !well && folders.looks.contains_key(&("watch", id.to_owned())))),
            ("a good run of an agent", of("todo-bot", &|_, well| well)),
            ("a failed run of an agent", of("todo-bot", &|_, well| !well)),
        ]
    };
    let (gone, left) = (kinds(true), kinds(false));
    println!("folders that went: {gone:?}\nfolders that are left: {left:?}");
    println!("memory of each day in MB: {:?}", memory.iter().map(|bytes| bytes / MB).collect::<Vec<_>>());
    assert!(gone.iter().all(|(_, count)| *count > 0), "a kind of folder never went");
    assert!(folders.looks.len() >= 10_000, "only {} looks in ten days", folders.looks.len());
    let mean = |days: &[u64]| days.iter().sum::<u64>() / days.len() as u64;
    let (before, last) = (mean(&memory[4..7]), mean(&memory[7..]));
    assert!(last < before + 5 * MB, "the service grows: {} MB, then {} MB", before / MB, last / MB);
}
