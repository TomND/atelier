use std::sync::Arc;

use super::contract::{MemoryBoard, ticket};
use super::*;

pub(super) const NOW: u64 = 1_800_000_000_000;
pub(super) const CANVAS: &str = "c1";

pub(super) struct Home(pub PathBuf);

impl Home {
    pub fn new() -> Self {
        let home = std::env::temp_dir().join(format!("cc-sources-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&home).unwrap();
        Home(home)
    }

    /// The hub as the service reads it from the disk.
    pub fn hub(&self) -> Mutex<Hub> {
        let mut hub = Hub::default();
        hub.open(&self.0, CANVAS);
        Mutex::new(hub)
    }

    fn pass(&self, hub: &Mutex<Hub>, board: &MemoryBoard, source: &str, now: u64) -> Vec<Change> {
        let connect = |_: &SourceConfig| Ok(Box::new(board.clone()) as Box<dyn Connection>);
        pass(hub, &Env { home: &self.0, canvas: CANVAS, now, connect: &connect }, source)
    }

    pub fn file(&self, name: &str) -> PathBuf {
        sources_dir(&self.0, CANVAS).join(name)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn connect(hub: &Mutex<Hub>, home: &Home, name: &str) -> String {
    let op = SourceOp::Connect { kind: "memory".into(), name: name.into(), target: format!("example/{name}"), board: "Work".into() };
    let mut hub = lock(hub);
    hub.change(&home.0, op, NOW, &|_| Ok(())).unwrap();
    hub.sources.last().unwrap().config.id.clone()
}

/// A request uses the ticket.
fn link(hub: &Mutex<Hub>, source: &str, key: &str) {
    let mut hub = lock(hub);
    let held = hub.boards.get_mut(source).unwrap();
    held.board.tickets.get_mut(key).unwrap().todo = Some("WRK-001".into());
    held.dirty = true;
}

fn tickets(changes: &[Change]) -> Vec<&str> {
    changes.iter().filter_map(|c| if let Change::Ticket { key, .. } = c { Some(key.as_str()) } else { None }).collect()
}

fn missing(changes: &[Change]) -> usize {
    changes.iter().filter(|c| matches!(c, Change::Missing { .. })).count()
}

fn state(hub: &Mutex<Hub>, source: &str) -> SourceState {
    lines(&lock(hub), NOW).into_iter().find(|l| l.id == source).unwrap().state
}

const LATER: u64 = NOW + 300_000;
const NEXT_DAY: u64 = NOW + DAY_MS;

#[test]
fn a_pass_stores_new_and_changed_tickets() {
    let home = Home::new();
    let hub = home.hub();
    let source = connect(&hub, &home, "paint");
    let board = MemoryBoard::new(vec![ticket("1", NOW - DAY_MS), ticket("2", NOW - 5_000), ticket("3", NOW - 4_000)]);
    assert_eq!(state(&hub, &source), SourceState::New);
    assert_eq!(tickets(&home.pass(&hub, &board, &source, NOW)), ["1", "2", "3"]);
    assert_eq!(home.pass(&hub, &board, &source, NOW + 299_999), [], "it is not its time");
    board.edit("2", |t| {
        t.title = "Another title".into();
        t.updated_ms = NOW + 1_000;
    });
    assert_eq!(home.pass(&hub, &board, &source, LATER), [Change::Ticket { source: source.clone(), key: "2".into() }]);
    let again = home.hub();
    let (a, b) = (lock(&hub), lock(&again));
    assert_eq!((&a.sources, &a.boards[&source].board), (&b.sources, &b.boards[&source].board));
    assert_eq!(b.ticket(&source, "2").unwrap().title, "Another title");
    let line = &lines(&a, LATER)[0];
    assert_eq!((line.state, line.items, line.last_ms, line.next_ms), (SourceState::Ok, 3, Some(LATER), Some(LATER + 300_000)));
}

#[test]
fn only_the_time_of_a_ticket_is_no_change() {
    let home = Home::new();
    let hub = home.hub();
    let source = connect(&hub, &home, "paint");
    let board = MemoryBoard::new(vec![ticket("1", NOW - 5_000)]);
    home.pass(&hub, &board, &source, NOW);
    link(&hub, &source, "1");
    board.comment("1", "Me too", "m").unwrap();
    assert_eq!(home.pass(&hub, &board, &source, LATER), []);
    assert_eq!(lock(&hub).ticket(&source, "1").unwrap().comments.len(), 1, "but its new comment is read");
}

#[test]
fn a_linked_ticket_that_is_gone_is_missing() {
    let home = Home::new();
    let hub = home.hub();
    let source = connect(&hub, &home, "paint");
    let board = MemoryBoard::new(vec![ticket("1", NOW - DAY_MS), ticket("2", NOW - DAY_MS)]);
    home.pass(&hub, &board, &source, NOW);
    link(&hub, &source, "1");
    let held = board.ticket("1");
    board.delete("1");
    assert_eq!(home.pass(&hub, &board, &source, NEXT_DAY), [Change::Missing { source: source.clone(), key: "1".into() }]);
    {
        let hub = lock(&hub);
        let t = hub.ticket(&source, "1").unwrap();
        assert_eq!((t.title.as_str(), t.missing, t.todo.as_deref()), ("Ticket 1", true, Some("WRK-001")));
        assert_eq!((lines(&hub, NOW)[0].linked, lines(&hub, NOW)[0].missing, lines(&hub, NOW)[0].items), (1, 1, 1));
    }
    assert_eq!(missing(&home.pass(&hub, &board, &source, NEXT_DAY + DAY_MS)), 0, "said once");
    board.add(held);
    assert_eq!(tickets(&home.pass(&hub, &board, &source, NEXT_DAY + 2 * DAY_MS)), ["1"]);
    assert!(!lock(&hub).ticket(&source, "1").unwrap().missing);
}

#[test]
fn a_ticket_that_moved_is_missing_with_its_link() {
    let home = Home::new();
    let hub = home.hub();
    let source = connect(&hub, &home, "paint");
    let board = MemoryBoard::new(vec![ticket("1", NOW - DAY_MS)]);
    home.pass(&hub, &board, &source, NOW);
    link(&hub, &source, "1");
    board.edit("1", |t| {
        t.moved_to = Some("https://example.org/other/3".into());
        t.state = TicketState::Unknown; // not on the list of open ones
    });
    assert_eq!(missing(&home.pass(&hub, &board, &source, NEXT_DAY)), 1);
    let hub = lock(&hub);
    let t = hub.ticket(&source, "1").unwrap();
    assert_eq!((t.missing, t.moved_to.as_deref()), (true, Some("https://example.org/other/3")));
}

#[test]
fn an_open_ticket_that_left_the_list_is_looked_at() {
    let home = Home::new();
    let hub = home.hub();
    let source = connect(&hub, &home, "paint");
    let board = MemoryBoard::new(vec![ticket("1", NOW - 9 * DAY_MS), ticket("2", NOW - 9 * DAY_MS)]);
    home.pass(&hub, &board, &source, NOW);
    board.delete("1");
    // Closed, and the change was not seen.
    board.edit("2", |t| t.state = TicketState::Done);
    let changes = home.pass(&hub, &board, &source, NEXT_DAY);
    assert_eq!((missing(&changes), tickets(&changes)), (1, vec!["2"]));
    assert!(lock(&hub).ticket(&source, "1").unwrap().missing, "shown as missing, not deleted");
}

#[test]
fn lost_access_is_not_300_missing_tickets() {
    let home = Home::new();
    let hub = home.hub();
    let source = connect(&hub, &home, "paint");
    let board = MemoryBoard::new((1..=300).map(|n| ticket(&n.to_string(), NOW - DAY_MS)).collect());
    home.pass(&hub, &board, &source, NOW);
    (1..=300).for_each(|n| link(&hub, &source, &n.to_string()));
    let before = lock(&hub).boards[&source].board.tickets.clone();
    let gets = board.count("get");
    board.fail_next("list", SourceError::NoAccess("Not Found".into()));
    let changes = home.pass(&hub, &board, &source, NEXT_DAY);
    assert_eq!(changes, [Change::State { source: source.clone(), state: SourceState::NoAccess }]);
    assert_eq!((state(&hub, &source), board.count("get") - gets), (SourceState::NoAccess, 0));
    assert_eq!(lock(&hub).boards[&source].board.tickets, before);
    // Access goes away between the list and the tickets: still none is missing.
    let later = NEXT_DAY + DAY_MS;
    for _ in 0..GETS {
        board.fail_next("get", SourceError::Missing);
    }
    let lists = board.count("list");
    let flag = board.clone();
    board.during(move |call| {
        if call.starts_with("get ") {
            flag.fail_next("list", SourceError::NoAccess("Not Found".into()));
        }
    });
    assert_eq!(missing(&home.pass(&hub, &board, &source, later)), 0);
    assert!(board.count("list") > lists);
    assert_eq!(state(&hub, &source), SourceState::NoAccess);
    assert!(lock(&hub).boards[&source].board.tickets.values().all(|t| !t.missing));
}

#[test]
fn a_limited_source_makes_no_call_until_the_reset() {
    let home = Home::new();
    let hub = home.hub();
    let (one, two) = (connect(&hub, &home, "one"), connect(&hub, &home, "two"));
    let (a, b) = (MemoryBoard::new(vec![ticket("1", NOW)]), MemoryBoard::new(vec![ticket("1", NOW)]));
    a.fail_next("", SourceError::Limited { until_ms: NOW + 600_000 });
    home.pass(&hub, &a, &one, NOW);
    assert_eq!((state(&hub, &one), a.calls().len()), (SourceState::Waiting, 1));
    // The button does not go around it either.
    assert!(lock(&hub).change(&home.0, SourceOp::CheckNow { source: one.clone() }, NOW, &|_| Ok(())).unwrap_err().contains("10 min"));
    home.pass(&hub, &a, &one, NOW + 599_999);
    assert_eq!(a.calls().len(), 1);
    home.pass(&hub, &b, &two, NOW + 1);
    assert!(b.calls().len() > 1, "the second source is not delayed");
    a.fail_next("", SourceError::Limited { until_ms: NOW + 900_000 });
    home.pass(&hub, &a, &one, NOW + 600_000);
    assert_eq!(a.calls().len(), 2);
}

#[test]
fn failures_wait_longer_and_a_good_answer_ends_them() {
    let home = Home::new();
    let hub = home.hub();
    let source = connect(&hub, &home, "paint");
    let board = MemoryBoard::new(vec![ticket("1", NOW)]);
    let next = |hub: &Mutex<Hub>| lock(hub).source(&source).unwrap().next_ms;
    let mut now = NOW;
    for wait in [300_000, 600_000, 1_200_000] {
        board.fail_next("", SourceError::Failed("502\u{202e}".into()));
        home.pass(&hub, &board, &source, now);
        assert_eq!(next(&hub), now + wait);
        now = next(&hub);
    }
    assert_eq!(lines(&lock(&hub), now)[0].error, "502");
    home.pass(&hub, &board, &source, now);
    assert_eq!((state(&hub, &source), next(&hub)), (SourceState::Ok, now + 300_000));
}

#[test]
fn removing_a_source_during_a_call_keeps_it_removed() {
    let home = Home::new();
    let hub = Arc::new(home.hub());
    let source = connect(&hub, &home, "paint");
    let board = MemoryBoard::new(vec![ticket("1", NOW)]);
    let (other, path, id) = (hub.clone(), home.0.clone(), source.clone());
    // The lock is free while the call runs, or this would never return.
    board.during(move |_| {
        let _ = lock(&other).change(&path, SourceOp::Remove { source: id.clone() }, NOW, &|_| Ok(()));
    });
    assert_eq!(home.pass(&hub, &board, &source, NOW), []);
    assert_eq!(board.calls().len(), 1, "no further call");
    assert!(lines(&lock(&hub), NOW).is_empty() && !home.file(&format!("{source}.json")).exists());
    assert!(lock(&home.hub()).sources.is_empty());
}

#[test]
fn another_canvas_during_a_call_gets_nothing_of_this_one() {
    let home = Home::new();
    let hub = Arc::new(home.hub());
    let source = connect(&hub, &home, "paint");
    let board = MemoryBoard::new(vec![ticket("1", NOW)]);
    let (other, path) = (hub.clone(), home.0.clone());
    board.during(move |_| lock(&other).open(&path, "c2"));
    assert_eq!(home.pass(&hub, &board, &source, NOW), []);
    assert!(lock(&hub).sources.is_empty() && !sources_dir(&home.0, "c2").exists());
    // Back again, it is read as if nothing had been.
    lock(&hub).open(&home.0, CANVAS);
    let board = MemoryBoard::new(vec![ticket("1", NOW)]);
    assert_eq!(tickets(&home.pass(&hub, &board, &source, NOW)), ["1"]);
}

#[test]
fn a_newer_store_is_not_written() {
    let home = Home::new();
    let source = connect(&home.hub(), &home, "paint");
    let board = MemoryBoard::new(vec![ticket("1", NOW)]);
    for name in [format!("{source}.json"), "config.json".to_owned()] {
        let path = home.file(&name);
        let old = std::fs::read_to_string(&path).unwrap();
        let mut newer: serde_json::Value = serde_json::from_str(&old).unwrap();
        newer["version"] = 2.into();
        newer["of_next_year"] = "kept".into();
        std::fs::write(&path, newer.to_string()).unwrap();
        let hub = home.hub();
        assert_eq!(home.pass(&hub, &board, &source, NOW), []);
        let _ = lock(&hub).change(&home.0, SourceOp::CheckNow { source: source.clone() }, NOW, &|_| Ok(()));
        let _ = lock(&hub).save(&home.0);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer.to_string(), "{name}");
        let line = &lines(&lock(&hub), NOW)[0];
        assert!(line.state == SourceState::Newer && line.error.contains("update Atelier"), "{line:?}");
        std::fs::write(&path, old).unwrap();
    }
    assert!(board.calls().is_empty());
    // A damaged file is left alone too.
    std::fs::write(home.file("config.json"), "{ half").unwrap();
    let hub = home.hub();
    assert!(lock(&hub).change(&home.0, SourceOp::Remove { source }, NOW, &|_| Ok(())).unwrap_err().contains("damaged"));
    assert_eq!(std::fs::read_to_string(home.file("config.json")).unwrap(), "{ half");
}

#[test]
fn old_closed_tickets_leave_the_store() {
    let home = Home::new();
    let hub = home.hub();
    let source = connect(&hub, &home, "paint");
    let closed = |key: &str, ms| Ticket { state: TicketState::Done, ..ticket(key, ms) };
    let then = NOW + KEEP_CLOSED_MS;
    let board = MemoryBoard::new(vec![closed("1", NOW - 1), closed("2", NOW - 1), closed("3", NOW), ticket("4", NOW - DAY_MS)]);
    home.pass(&hub, &board, &source, NOW);
    link(&hub, &source, "2");
    home.pass(&hub, &board, &source, then);
    assert_eq!(lock(&hub).boards[&source].board.tickets.keys().collect::<Vec<_>>(), ["2", "3", "4"]);
}

#[test]
fn a_long_list_is_read_in_several_passes_and_kept_within_its_size() {
    let mut board = Board::default();
    for n in 0..MAX_TICKETS as u64 + 3 {
        board.take(ticket(&n.to_string(), n), false);
    }
    board.tickets.get_mut("0").unwrap().todo = Some("WRK-001".into());
    board.tickets.get_mut("5000").unwrap().state = TicketState::Done;
    board.trim(5_000);
    assert_eq!(board.tickets.len(), MAX_TICKETS);
    assert!(board.tickets.contains_key("0") && !board.tickets.contains_key("5000") && !board.tickets.contains_key("1") && board.tickets.contains_key("3"));

    let home = Home::new();
    let hub = home.hub();
    let source = connect(&hub, &home, "paint");
    let board = MemoryBoard::new((0..1_150).map(|n| ticket(&n.to_string(), NOW - DAY_MS)).collect());
    home.pass(&hub, &board, &source, NOW);
    assert_eq!((board.calls().len(), lines(&lock(&hub), NOW)[0].items), (PAGES as usize, 1_000));
    // The rest comes a minute later, also after a restart.
    let hub = home.hub();
    home.pass(&hub, &board, &source, NOW + MINUTE_MS);
    assert_eq!(lines(&lock(&hub), NOW)[0].items, 1_150);
    assert_eq!(lock(&hub).source(&source).unwrap().next_ms, NOW + MINUTE_MS + 300_000);
}

#[test]
fn a_quiet_source_stops_reading_an_old_bulk_edit() {
    let home = Home::new();
    let hub = home.hub();
    let source = connect(&hub, &home, "paint");
    let board = MemoryBoard::new((0..250).map(|n| ticket(&n.to_string(), NOW - 1_000)).collect());
    home.pass(&hub, &board, &source, NOW);
    home.pass(&hub, &board, &source, NOW + 26 * HOUR_MS);
    let calls = board.calls().len();
    home.pass(&hub, &board, &source, NOW + 26 * HOUR_MS + 300_000);
    assert_eq!(board.calls().len(), calls + 1, "one page: nothing is new");
}

#[test]
fn looking_calls_nothing() {
    let home = Home::new();
    let hub = home.hub();
    let source = connect(&hub, &home, "paint");
    let board = MemoryBoard::new(vec![ticket("1", NOW)]);
    home.pass(&hub, &board, &source, NOW);
    let calls = board.calls().len();
    for n in 0..100 {
        assert_eq!(lines(&lock(&hub), NOW + n * DAY_MS)[0].items, 1);
        assert!(lock(&hub).ticket(&source, "1").is_some());
    }
    assert_eq!(board.calls().len(), calls);
}

#[test]
fn a_source_starts_with_every_switch_off() {
    let home = Home::new();
    let hub = home.hub();
    let op = |target: &str, name: &str| SourceOp::Connect { kind: "github".into(), name: name.into(), target: target.into(), board: String::new() };
    let mut hub = lock(&hub);
    for (target, name) in [("example", "Paint"), ("example/paint --x", "Paint"), ("example/paint", " \u{202e}")] {
        assert!(hub.change(&home.0, op(target, name), NOW, &check).is_err(), "{target:?} {name:?}");
    }
    assert!(hub.change(&home.0, SourceOp::Connect { kind: "smoke".into(), name: "x".into(), target: "a/b".into(), board: String::new() }, NOW, &check).unwrap_err().contains("no connection"));
    assert!(hub.sources.is_empty());
    hub.change(&home.0, op("example/paint", "Paint"), NOW, &check).unwrap();
    assert!(hub.change(&home.0, op("Example/Paint", "Other"), NOW, &check).unwrap_err().contains("connected already"));
    let line = &lines(&hub, NOW)[0];
    assert!(!line.config.write_back && !line.config.sort && line.config.every_secs == 300 && valid_id(&line.id));
    assert!(hub.change(&home.0, SourceOp::Remove { source: "nobody".into() }, NOW, &check).is_err());
}
