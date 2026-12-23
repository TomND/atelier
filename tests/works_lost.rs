//! Files of a factory get lost between a yes and its merge, with a real
//! service and real run folders: one yes starts a merge one time.

mod factory_room;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use canvas_agents::works::dir;
use canvas_model::works::RunState;
use canvas_sys::process;
use factory_room::{MIN, Room, Window};
use serde_json::json;

/// The service ends as by a loss of power; its workers live on.
fn kill(room: &Room) {
    let info: serde_json::Value = serde_json::from_slice(&std::fs::read(room.instance.home.join("reports").join("service.json")).unwrap()).unwrap();
    let pid = info["pid"].as_u64().unwrap() as u32;
    assert!(process::kill_started(pid, process::process_start_ms(pid).unwrap()));
    let end = Instant::now() + Duration::from_secs(20);
    while canvas_core::conn::service_answers(&room.instance) {
        assert!(Instant::now() < end, "the service still answers");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// The merge got its yes and runs, and the service is gone. `lose` gets the
/// folder of the factory and its state from before the yes.
fn merge_is_lost(lose: fn(&Path, &[u8])) -> (Room, Window) {
    let room = Room::new(&["software"]);
    room.time();
    let mut window = room.start(&[]);
    window.approve("software");
    window.tell("software", "The start page shows the version");
    let ask = window.need("software", "the question before the merge", |need| need.title.starts_with("Start this?"));
    let own = dir(&room.instance.home, &room.key("software"));
    let older = std::fs::read(own.join("state.json")).unwrap();
    window.answer("software", &ask, "Start it");
    let end = Instant::now() + Duration::from_secs(60);
    while room.runs("software", "merge") == 0 {
        assert!(Instant::now() < end, "no merge starts");
        std::thread::sleep(Duration::from_millis(5));
    }
    kill(&room);
    // It ends while no service runs.
    let run = room.starts().into_iter().find(|start| start.stage == "merge").unwrap().run;
    let result = own.join("runs").join(run).join("result.json");
    while !result.is_file() {
        assert!(Instant::now() < end, "the merge does not end: {}", result.display());
        std::thread::sleep(Duration::from_millis(20));
    }
    lose(&own, &older);
    let window = room.start(&[]);
    (room, window)
}

fn asks_again(room: &Room, window: &mut Window) {
    let paused = window.factory("software", "the pause", |page| (page.state == RunState::Paused).then(|| page.wrong.iter().map(|one| one.text.clone()).collect::<Vec<_>>()));
    let run = room.starts().into_iter().find(|start| start.stage == "merge").unwrap().run;
    assert!(paused.iter().any(|line| line.contains(&format!("The run {run}")) && line.contains("has ended")), "it is named: {paused:?}");
    window.yes(json!({ "op": "control", "factory": room.key("software"), "act": { "do": "resume" } }));
    let ask = window.need("software", "the question about the lost run", |need| need.title.starts_with("Run this again?"));
    assert!(ask.reason.contains("already ran") && ask.reason.contains(&run), "{}", ask.reason);
    room.time().sleep(10 * MIN);
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(room.runs("software", "merge"), 1, "one yes, one merge");
    window.answer("software", &ask, "Start it");
    window.until("the second merge, after a second yes", |_| (room.runs("software", "merge") == 2).then_some(()));
}

fn files(own: &Path) -> [PathBuf; 2] {
    [own.join("state.json"), own.join("state.json.prev")]
}

#[test]
fn a_merge_whose_state_was_damaged_is_asked_for_again() {
    let (room, mut window) = merge_is_lost(|own, older| {
        let [state, before] = files(own);
        std::fs::write(before, older).unwrap();
        std::fs::write(state, &older[..older.len() / 2]).unwrap();
    });
    asks_again(&room, &mut window);
}

#[test]
fn a_merge_is_asked_for_again_when_both_states_are_gone() {
    let (room, mut window) = merge_is_lost(|own, _| files(own).into_iter().for_each(|path| std::fs::remove_file(path).unwrap()));
    asks_again(&room, &mut window);
}
