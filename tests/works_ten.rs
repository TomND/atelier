//! One service with ten factories that work, beside one with one: its memory,
//! its processor time, and how long the page takes from a press to the page
//! that shows it. Each factory is a copy of the example "software"; a worker
//! is the stand-in, and takes 20 seconds. It takes minutes, so it runs only
//! when asked: `cargo test --test works_ten -- --ignored --nocapture`.

mod factory_room;

use std::time::{Duration, Instant};

use canvas_sys::process;
use factory_room::Room;
use serde_json::{Value, json};

const MB: u64 = 1024 * 1024;
const NAMES: [&str; 10] = ["one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten"];
/// Steps of each factory: more than it does in the time of the test.
const STEPS: usize = 100;
/// How long a worker takes: with less, the brake of 150 starts in an hour for
/// all factories together ends the work before the test does.
const SLEEP: u64 = 20_000;
const TIME: Duration = Duration::from_secs(60);

#[derive(Debug)]
struct Seen {
    factories: usize,
    /// Private memory before a factory was there, half way of the looks, and the most.
    before: u64,
    middle: u64,
    most: u64,
    /// Of one processor, in percent.
    processor: f64,
    /// From a press to its answer, and to the page that shows it, in ms.
    answers: Vec<u64>,
    pages: Vec<u64>,
    sent: usize,
    largest: usize,
    /// Workers that started, and how many ran at one time at most.
    starts: usize,
    runs: usize,
}

/// The value that `part` of a hundred are not above.
fn at(list: &[u64], part: usize) -> u64 {
    let mut list = list.to_vec();
    list.sort_unstable();
    list[(list.len() * part / 100).min(list.len() - 1)]
}

fn work(count: usize) -> Seen {
    let names = &NAMES[..count];
    let root = std::env::temp_dir().join(format!("cc-ten-{}", uuid::Uuid::new_v4()));
    let room = Room::own(root, names, false);
    for name in names {
        canvas_agents::works_examples::copy(&room.folder(name), "software").unwrap();
        // One name is one thing of the computer: with it, all reviews of the ten
        // factories would wait for each other.
        let file = room.folder(name).join(".canvas").join("factory.yaml");
        let text = std::fs::read_to_string(&file).unwrap();
        std::fs::write(&file, text.replace("test-port", &format!("test-port-{name}"))).unwrap();
    }
    let worker = json!({ "play": room.root.join("log"), "sleep_ms": SLEEP }).to_string();
    let mut window = room.start(&[("ATELIER_FAKE_WORKER", worker.as_str())]);
    let info: Value = window.until("the service's own file", |_| serde_json::from_slice(&std::fs::read(room.instance.home.join("reports").join("service.json")).ok()?).ok());
    let pid = info["pid"].as_u64().unwrap() as u32;
    let usage = || process::process_usage(Some(pid));
    let before = usage().private;
    for name in names {
        window.approve(name);
        window.yes(json!({ "op": "control", "factory": room.key(name), "act": { "do": "pause" } }));
        for n in 1..=STEPS {
            window.todo(json!({ "op": "add", "board": name, "title": format!("Step {n} of {name}"), "status": "todo", "level": "step" }));
        }
    }
    for name in names {
        window.factory(name, "its steps", |page| (page.queue_total as usize == STEPS).then_some(()));
        window.yes(json!({ "op": "control", "factory": room.key(name), "act": { "do": "resume" } }));
    }
    window.until("work in each factory", |window| window.page.factories.iter().filter(|one| !one.runs.is_empty() && one.queue_total > 20).count().eq(&count).then_some(()));

    let (begin, cpu, sent) = (Instant::now(), usage().cpu_ms, window.pages);
    let (mut memory, mut answers, mut pages, mut runs) = (Vec::new(), Vec::new(), Vec::new(), 0);
    for name in names.iter().cycle() {
        if begin.elapsed() >= TIME {
            break;
        }
        // The last one that waits goes on hold, and back.
        let (key, todo) = (room.key(name), window.factory(name, "a step that waits", |page| page.queue.last().cloned()));
        for (act, held) in [(json!({ "do": "hold", "why": "a look" }), true), (json!({ "do": "release" }), false)] {
            let press = Instant::now();
            window.yes(json!({ "op": "queue", "factory": key, "todo": todo, "act": act }));
            answers.push(press.elapsed().as_millis() as u64);
            window.factory(name, "the page after the press", |page| (page.held.iter().any(|one| one.ids.contains(&todo)) == held).then_some(()));
            pages.push(press.elapsed().as_millis() as u64);
        }
        memory.push(usage().private);
        runs = runs.max(window.page.factories.iter().map(|one| one.runs.len()).sum());
    }
    let wrong: std::collections::BTreeSet<String> = window.page.factories.iter().flat_map(|one| &one.wrong).map(|one| one.text.clone()).collect();
    println!("{count} factories, went wrong: {wrong:?}; queue {:?}", window.page.factories.iter().map(|one| one.queue_total).collect::<Vec<_>>());
    let processor = (usage().cpu_ms - cpu) as f64 * 100.0 / begin.elapsed().as_millis() as f64;
    assert!(names.iter().all(|name| room.runs(name, "build") > 3 && room.runs(name, "review") > 0), "each factory works");
    let most = memory.iter().copied().max().unwrap();
    Seen { factories: count, before, middle: at(&memory, 50), most, processor, answers, pages, sent: window.pages - sent, largest: window.largest, starts: room.starts().len(), runs }
}

#[test]
#[ignore = "minutes; the mark [ten] runs it"]
fn ten_factories_that_work_beside_one() {
    let seen = [work(1), work(10)];
    for one in &seen {
        println!(
            "{} factories: memory {} MB without one, {} MB in the middle, {} MB at most; {:.0} % of one processor; press to answer {}/{}/{} ms, press to page {}/{}/{} ms (half, 95 of 100, longest; {} presses); {} pages sent, the largest {} KB; {} workers started, {} at one time",
            one.factories, one.before / MB, one.middle / MB, one.most / MB, one.processor,
            at(&one.answers, 50), at(&one.answers, 95), at(&one.answers, 100), at(&one.pages, 50), at(&one.pages, 95), at(&one.pages, 100),
            one.pages.len(), one.sent, one.largest / 1024, one.starts, one.runs
        );
    }
    let [one, ten] = &seen;
    println!("each more factory: {} KB", ten.middle.saturating_sub(one.middle) / 9 / 1024);
    assert!(ten.middle < one.middle + 9 * 15 * MB, "a factory takes more than 15 MB");
    assert!(at(&ten.pages, 95) < 2_000, "the page is late");
}
