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
        Mutex::new(Hub::load(&self.0, CANVAS))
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
    change(hub, &home.0, op, NOW, &|_| Ok(())).unwrap();
    lock(hub).sources.last().unwrap().config.id.clone()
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

/// Windows read the tickets from the disk: "read" is said only when they are there.
#[test]
fn the_first_read_ends_when_its_tickets_are_stored() {
    let home = Home::new();
    let hub = std::sync::Arc::new(home.hub());
    let source = connect(&hub, &home, "paint");
    let board = MemoryBoard::new(vec![ticket("1", NOW - DAY_MS)]);
    let line = |hub: &Mutex<Hub>| lines(&lock(hub), NOW).pop().unwrap();
    let shown = || stored_tickets(&home.0, CANVAS, &source).len();
    assert!(line(&hub).first_read && line(&hub).open_words() == "first read in progress");
    let (seen, other) = (std::sync::Arc::new(Mutex::new(Vec::new())), hub.clone());
    let calls = seen.clone();
    board.during(move |_| lock(&calls).push(lines(&lock(&other), NOW).pop().unwrap()));
    // The disk takes nothing: the tickets are known here, but no window can see them.
    let file = home.file(&format!("{source}.json"));
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir_all(file.join("in the way")).unwrap();
    home.pass(&hub, &board, &source, NOW);
    assert!(lock(&seen).iter().all(|l| l.first_read && l.state == SourceState::Checking) && !lock(&seen).is_empty());
    let failed = line(&hub);
    assert!(failed.first_read && failed.last_ms.is_none() && failed.state == SourceState::Failed && failed.error.contains("cannot save"), "{failed:?}");
    assert_eq!((failed.open_words().as_str(), shown()), ("1 open so far, not read yet", 0));
    std::fs::remove_dir_all(&file).unwrap();
    home.pass(&hub, &board, &source, LATER);
    assert_eq!((line(&hub).first_read, line(&hub).open_words().as_str(), shown()), (false, "1 open", 1));
    // It stays read: after a restart, and when a later look fails.
    let again = home.hub();
    assert!(!line(&again).first_read);
    board.fail_next("changes_since", SourceError::Failed("502".into()));
    home.pass(&again, &board, &source, LATER + 300_000);
    assert!(!line(&again).first_read && line(&again).state == SourceState::Failed);
}

#[test]
fn a_long_first_read_says_so_until_its_end() {
    let home = Home::new();
    let hub = home.hub();
    let source = connect(&hub, &home, "paint");
    let board = MemoryBoard::new((1..=1_050).map(|n| ticket(&n.to_string(), NOW - DAY_MS)).collect());
    home.pass(&hub, &board, &source, NOW);
    let line = || lines(&lock(&hub), NOW).pop().unwrap();
    assert!(line().first_read && line().open_words() == "1000 open so far, first read in progress", "{}", line().open_words());
    home.pass(&hub, &board, &source, LATER);
    assert_eq!((line().first_read, line().open_words().as_str()), (false, "1050 open"));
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
    assert!(lock(&hub).ticket(&source, "1").is_none(), "no request uses it: it leaves the store");
}

#[test]
fn a_deleted_ticket_leaves_the_list_when_a_person_checks() {
    let home = Home::new();
    let hub = home.hub();
    let source = connect(&hub, &home, "paint");
    let board = MemoryBoard::new(vec![ticket("1", NOW - DAY_MS), ticket("2", NOW - DAY_MS), ticket("3", NOW - DAY_MS)]);
    home.pass(&hub, &board, &source, NOW);
    link(&hub, &source, "2");
    board.delete("1");
    board.delete("2");
    home.pass(&hub, &board, &source, LATER);
    assert_eq!(lines(&lock(&hub), LATER)[0].items, 2, "a short look sees only that the ticket of a request is gone");
    change(&hub, &home.0, SourceOp::CheckNow { source: source.clone() }, LATER + 1, &|_| Ok(())).unwrap();
    home.pass(&hub, &board, &source, LATER + 1);
    let line = lines(&lock(&hub), LATER).pop().unwrap();
    assert_eq!((line.items, line.linked, line.missing, line.first_read), (1, 1, 1, false));
    let shown: Vec<(String, bool)> = stored_tickets(&home.0, CANVAS, &source).into_iter().map(|t| (t.key, t.missing)).collect();
    assert_eq!(shown, [("2".to_owned(), true), ("3".to_owned(), false)], "the request keeps its ticket");
}

#[test]
fn a_renamed_place_shows_its_new_name() {
    let home = Home::new();
    let hub = home.hub();
    let (named, plain) = (connect(&hub, &home, "paint"), connect(&hub, &home, "wall"));
    // Its name was never given: it is what it reads.
    lock(&hub).source_mut(&plain).unwrap().config.name = "example/wall".into();
    let boards = [(&named, MemoryBoard::default()), (&plain, MemoryBoard::default())];
    for (n, (source, board)) in boards.iter().enumerate() {
        home.pass(&hub, board, source, NOW);
        board.rename(&format!("other/colour{n}"));
        home.pass(&hub, board, source, LATER);
    }
    let shown = |hub: &Mutex<Hub>| lock(hub).sources.iter().map(|s| (s.config.name.clone(), s.config.target.clone())).collect::<Vec<_>>();
    let new = [("paint".to_owned(), "other/colour0".to_owned()), ("other/colour1".to_owned(), "other/colour1".to_owned())];
    assert_eq!(shown(&hub), new);
    assert_eq!(shown(&home.hub()), new, "on the disk too");
    // Another place under the old name renames nothing.
    boards[0].1.replace();
    boards[0].1.rename("evil/colour");
    home.pass(&hub, &boards[0].1, &named, LATER + 300_000);
    assert_eq!((shown(&hub), state(&hub, &named)), (new.to_vec(), SourceState::Failed));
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
    assert!(change(&hub, &home.0, SourceOp::CheckNow { source: one.clone() }, NOW, &|_| Ok(())).unwrap_err().contains("10 min"));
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
        let _ = change(&other, &path, SourceOp::Remove { source: id.clone() }, NOW, &|_| Ok(()));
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
    board.during(move |_| open(&other, &path, "c2"));
    assert_eq!(home.pass(&hub, &board, &source, NOW), []);
    assert!(lock(&hub).sources.is_empty() && !sources_dir(&home.0, "c2").exists());
    // Back again, it is read as if nothing had been.
    open(&hub, &home.0, CANVAS);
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
        let _ = change(&hub, &home.0, SourceOp::CheckNow { source: source.clone() }, NOW, &|_| Ok(()));
        flush(&hub, &home.0).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer.to_string(), "{name}");
        let line = &lines(&lock(&hub), NOW)[0];
        assert!(line.state == SourceState::Newer && line.error.contains("update Atelier"), "{line:?}");
        std::fs::write(&path, old).unwrap();
    }
    assert!(board.calls().is_empty());
    // A damaged file is left alone too.
    std::fs::write(home.file("config.json"), "{ half").unwrap();
    let hub = home.hub();
    assert!(change(&hub, &home.0, SourceOp::Remove { source }, NOW, &|_| Ok(())).unwrap_err().contains("damaged"));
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
    assert_eq!((board.count("list"), lines(&lock(&hub), NOW)[0].items), (PAGES as usize, 1_000));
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
    assert_eq!(board.calls().len(), calls + 2, "the board's identity and one page: nothing is new");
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
    for (target, name) in [("example", "Paint"), ("example/paint --x", "Paint"), ("example/paint", " \u{202e}")] {
        assert!(change(&hub, &home.0, op(target, name), NOW, &check).is_err(), "{target:?} {name:?}");
    }
    assert!(change(&hub, &home.0, SourceOp::Connect { kind: "smoke".into(), name: "x".into(), target: "a/b".into(), board: String::new() }, NOW, &check).unwrap_err().contains("no connection"));
    assert!(lock(&hub).sources.is_empty());
    change(&hub, &home.0, op("example/paint", "Paint"), NOW, &check).unwrap();
    for same in ["Example/Paint", "https://github.com/example/paint", "https://www.github.com/Example/paint/issues/", " example/paint.git "] {
        assert!(change(&hub, &home.0, op(same, "Other"), NOW, &check).unwrap_err().contains("connected already"), "{same}");
    }
    let line = &lines(&lock(&hub), NOW)[0];
    assert!(!line.config.write_back && !line.config.sort && line.config.every_secs == 300 && valid_id(&line.id));
    assert!(change(&hub, &home.0, SourceOp::Remove { source: "nobody".into() }, NOW, &check).is_err());
}

// ---------- the place and the tickets are the ones that were chosen ----------

#[test]
fn another_place_under_the_same_name_is_not_read() {
    let home = Home::new();
    let hub = home.hub();
    let source = connect(&hub, &home, "paint");
    let board = MemoryBoard::new(vec![ticket("1", NOW - DAY_MS)]);
    home.pass(&hub, &board, &source, NOW);
    let old = lock(&hub).boards[&source].board.tickets.clone();
    board.replace();
    board.edit("1", |t| {
        t.title = "Words of another place".into();
        t.updated_ms = NOW + 1;
    });
    // Also after a restart: the id is in the store.
    for hub in [hub, home.hub()] {
        home.pass(&hub, &board, &source, LATER);
        let line = lines(&lock(&hub), LATER).remove(0);
        assert!(line.state == SourceState::Failed && line.error.contains("another place"), "{line:?}");
        assert_eq!(lock(&hub).boards[&source].board.tickets, old);
    }
    assert_eq!(board.count("list"), 1);
}

#[test]
fn another_ticket_under_the_same_key_is_not_taken() {
    let home = Home::new();
    let hub = home.hub();
    let source = connect(&hub, &home, "paint");
    let board = MemoryBoard::new(vec![ticket("1", NOW - DAY_MS), ticket("2", NOW - DAY_MS)]);
    home.pass(&hub, &board, &source, NOW);
    for key in ["1", "2"] {
        board.edit(key, |t| {
            t.title = "New words".into();
            t.updated_ms = NOW + 1;
        });
    }
    board.edit("1", |t| t.uid = "u900".into());
    assert_eq!(tickets(&home.pass(&hub, &board, &source, LATER)), ["2"]);
    let hub = lock(&hub);
    assert_eq!((hub.ticket(&source, "1").unwrap().title.as_str(), hub.ticket(&source, "2").unwrap().title.as_str()), ("Ticket 1", "New words"));
    let line = &lines(&hub, LATER)[0];
    assert!(line.state == SourceState::Failed && line.error.contains("ticket 1 is another one"), "{line:?}");
}

#[test]
fn one_place_under_two_names_is_read_once() {
    let home = Home::new();
    let hub = home.hub();
    let (one, two) = (connect(&hub, &home, "paint"), connect(&hub, &home, "colour"));
    let board = MemoryBoard::new(vec![ticket("1", NOW)]);
    home.pass(&hub, &board, &one, NOW);
    home.pass(&hub, &board, &two, NOW);
    let found = lines(&lock(&hub), NOW);
    assert_eq!((found[0].state, found[1].state, found[1].items), (SourceState::Ok, SourceState::Failed, 0));
    assert!(found[1].error.contains("same place as “paint”"), "{:?}", found[1]);
}

// ---------- the store's files ----------

#[test]
fn a_pass_that_finds_nothing_new_writes_no_tickets() {
    let home = Home::new();
    let hub = home.hub();
    let source = connect(&hub, &home, "paint");
    let board = MemoryBoard::new(vec![ticket("1", NOW - 5_000)]);
    home.pass(&hub, &board, &source, NOW);
    home.pass(&hub, &board, &source, LATER);
    let file = home.file(&format!("{source}.json"));
    std::fs::remove_file(&file).unwrap();
    home.pass(&hub, &board, &source, LATER + 300_000);
    assert!(!file.exists(), "nothing changed, so nothing was written");
    board.edit("1", |t| t.updated_ms = LATER);
    home.pass(&hub, &board, &source, LATER + 600_000);
    assert!(file.exists());
}

#[test]
fn a_slow_disk_does_not_hold_the_lock() {
    let home = Home::new();
    let hub = Arc::new(home.hub());
    let source = connect(&hub, &home, "paint");
    // As if a file were being written for long.
    let slow = lock(&WRITER);
    let (other, path) = (hub.clone(), home.0.clone());
    let writer = std::thread::spawn(move || change(&other, &path, SourceOp::SetSort { source, on: true }, NOW, &|_| Ok(())).unwrap());
    let seen = || hub.try_lock().is_ok_and(|hub| hub.sources[0].config.sort);
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while !seen() && std::time::Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    let (free, waits) = (seen(), !writer.is_finished());
    drop(slow);
    writer.join().unwrap();
    assert!(free, "windows read the sources meanwhile");
    assert!(waits, "the answer comes when it is on the disk");
    assert!(lock(&home.hub()).sources[0].config.sort);
}

#[test]
fn what_could_not_be_written_is_written_later() {
    let home = Home::new();
    let hub = home.hub();
    let source = connect(&hub, &home, "paint");
    let config = home.file("config.json");
    std::fs::remove_file(&config).unwrap();
    std::fs::create_dir_all(config.join("in the way")).unwrap();
    let sort = |on| change(&hub, &home.0, SourceOp::SetSort { source: source.clone(), on }, NOW, &|_| Ok(()));
    assert!(sort(true).unwrap_err().contains("cannot save"));
    std::fs::remove_dir_all(&config).unwrap();
    flush(&hub, &home.0).unwrap();
    assert!(lock(&home.hub()).sources[0].config.sort);
}
