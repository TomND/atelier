//! What must not get lost or be undone: steps that nobody looks at, proven
//! lines, what a todo waits for, and the time of the last change.

use super::levels::{at, bot, proof};
use super::*;

fn submit(id: &str, pr: Option<&str>) -> TodoOp {
    TodoOp::Submit { id: id.into(), pr: pr.map(str::to_owned), summary: None, proof: Vec::new() }
}

fn to_review(id: &str) -> TodoOp {
    TodoOp::Move { id: id.into(), status: Some(Status::InReview), board: None, after: None, before: None, rank: None }
}

fn blocked_by(id: &str, other: &str) -> TodoOp {
    TodoOp::Relate { id: id.into(), kind: RelKind::BlockedBy, other: other.into() }
}

#[test]
fn a_step_is_submitted_only_with_a_pull_request_that_is_pending() {
    let mut book = book();
    add(&mut book, at(Level::Step, "S", None), &you()).unwrap();
    for op in [submit("DEC-001", None), to_review("DEC-001")] {
        let before = book.clone();
        let why = book.apply(op, &agent("s1"), &ctx()).unwrap_err();
        assert!(why.contains("todo done DEC-001 --proof"), "{why}");
        assert_eq!(book, before);
    }
    let made = book.apply(submit("DEC-001", Some("https://github.com/o/r/pull/4")), &agent("s1"), &ctx()).unwrap();
    assert!(made.message.contains("closes when its pull request is merged") && !made.message.contains("the user"), "{}", made.message);
    // A pull request that was looked at is not pending.
    book.apply(TodoOp::Release { id: "DEC-001".into() }, &you(), &ctx()).ok();
    let merged = Ctx { facts: Facts { merged: ["github.com/o/r#4".to_owned()].into(), ..Default::default() }, ..ctx() };
    book.apply(TodoOp::AddProof { id: "DEC-001".into(), proof: proof("https://github.com/o/r/pull/4") }, &bot(), &merged).unwrap();
    assert!(book.apply(submit("DEC-001", None), &agent("s1"), &ctx()).is_err());
    // What a person judges needs none.
    add(&mut book, NewTodo { lane: Some(Lane::Show), ..at(Level::Step, "Show", None) }, &you()).unwrap();
    let made = book.apply(submit("DEC-002", None), &agent("s1"), &ctx()).unwrap();
    assert!(made.message.contains("the user judges it"), "{}", made.message);
}

#[test]
fn steps_in_review_with_nothing_to_wait_for_are_one_list() {
    let mut book = book();
    for title in ["No PR", "Open PR", "Closed PR", "Judged"] {
        add(&mut book, at(Level::Step, title, None), &you()).unwrap();
    }
    book.apply(to_review("DEC-001"), &you(), &ctx()).unwrap();
    for (id, n) in [("DEC-002", 2), ("DEC-003", 3)] {
        book.apply(submit(id, Some(&format!("https://github.com/o/r/pull/{n}"))), &you(), &ctx()).unwrap();
    }
    book.apply(TodoOp::Update(Box::new(TodoUpdate { id: "DEC-003".into(), blocked: Some(format!("{CLOSED_PR}: https://github.com/o/r/pull/3")), ..Default::default() })), &bot(), &ctx()).unwrap();
    book.apply(TodoOp::Update(Box::new(TodoUpdate { id: "DEC-004".into(), lane: Some(Lane::Show), ..Default::default() })), &you(), &ctx()).unwrap();
    book.apply(to_review("DEC-004"), &you(), &ctx()).unwrap();
    let stuck = |book: &TodoBook| book.stuck().iter().map(|t| t.id.clone()).collect::<Vec<_>>();
    assert_eq!(stuck(&book), ["DEC-001", "DEC-003"]);
    assert!(group_summary(&book, "g1").unwrap().contains("2 step(s) in review wait for nobody"));
    // Another pull request takes the mark away.
    book.apply(submit("DEC-003", Some("https://github.com/o/r/pull/30")), &agent("s1"), &ctx()).unwrap();
    assert_eq!((stuck(&book), book.todo("DEC-003").unwrap().blocked.as_deref()), (vec!["DEC-001".to_owned()], None));
}

#[test]
fn a_pull_requests_link_is_always_checked_as_one() {
    let url = "https://github.com/o/r/pull/4";
    for text in [format!("link:{url}"), format!("test:{url}"), format!("LINK:{url}/files"), url.to_owned()] {
        let unmerged = Facts { unmerged: ["github.com/o/r#4".to_owned()].into(), ..Default::default() };
        assert!(check_proof(Proof::parse(&text).unwrap(), &unmerged, NOW).is_err(), "{text}");
        assert!(matches!(check_proof(Proof::parse(&text).unwrap(), &Facts::default(), NOW).unwrap(), Checked::Wait(p) if p.kind == "pr" && p.target == url), "{text}");
    }
    assert!(matches!(check_proof(Proof::parse("test:cargo test o/r#4").unwrap(), &Facts::default(), NOW).unwrap(), Checked::Unchecked(p) if p.kind == "test"));
}

#[test]
fn only_a_person_lowers_a_line_that_was_proven() {
    let mut book = book();
    add(&mut book, NewTodo { done_when: vec!["Runs at 60".into()], ..at(Level::Goal, "Fast", None) }, &you()).unwrap();
    let set = |state, text: Option<&str>| TodoOp::SetDone { id: "DEC-001".into(), index: 0, state, proof: text.map(proof) };
    let merged = Ctx { facts: Facts { merged: ["github.com/o/r#4".to_owned()].into(), ..Default::default() }, ..ctx() };
    book.apply(set(DoneState::Partly, Some("test:a")), &agent("s1"), &ctx()).unwrap();
    book.apply(set(DoneState::Proven, Some("https://github.com/o/r/pull/4")), &agent("s1"), &merged).unwrap();
    // Not lower, not by a proof that still waits, and no weaker proof in its place.
    for op in [set(DoneState::Open, None), set(DoneState::Partly, Some("test:b")), set(DoneState::Proven, Some("https://github.com/o/r/pull/5")), set(DoneState::Proven, Some("test:b"))] {
        for (actor, ctx) in [(agent("s2"), ctx()), (bot(), ctx()), (you(), Ctx { via: Via::Command { as_me: false }, ..ctx() })] {
            let before = book.clone();
            assert!(book.apply(op.clone(), &actor, &ctx).is_err(), "{actor:?} {op:?}");
            assert_eq!(book, before);
        }
    }
    book.apply(set(DoneState::Open, None), &you(), &ctx()).unwrap();
    assert_eq!(book.todo("DEC-001").unwrap().done_when[0].proof, None);
}

#[test]
fn a_step_that_open_work_waits_for_is_not_archived() {
    let mut book = book();
    for title in ["Waits", "Is waited for", "Quiet"] {
        add(&mut book, at(Level::Step, title, None), &you()).unwrap();
    }
    book.apply(blocked_by("DEC-001", "DEC-002"), &you(), &ctx()).unwrap();
    let later = NOW + 60 * 86_400_000;
    assert_eq!(book.archive(later, |_| ARCHIVE_DAYS), 1);
    assert!(book.todo("DEC-002").unwrap().archived_ms.is_none() && book.todo("DEC-003").unwrap().archived_ms.is_some());
    book.apply(TodoOp::Cancel { id: "DEC-001".into(), reason: None, resolution: None }, &you(), &ctx()).unwrap();
    assert_eq!(book.archive(later, |_| ARCHIVE_DAYS), 1, "nothing open waits for it now");
}

#[test]
fn what_waited_for_a_merged_todo_waits_for_the_one_that_remains() {
    let mut book = book();
    for title in ["Old", "Remains", "Waits", "Both", "First"] {
        add(&mut book, at(Level::Step, title, None), &you()).unwrap();
    }
    // 3 and 4 wait for 1; 4 waits for 2 too; 2 waits for 5, and 5 for 1: that one would be a circle.
    for (id, other) in [("DEC-003", "DEC-001"), ("DEC-004", "DEC-001"), ("DEC-004", "DEC-002"), ("DEC-002", "DEC-005"), ("DEC-005", "DEC-001")] {
        book.apply(blocked_by(id, other), &you(), &ctx()).unwrap();
    }
    let made = book.apply(TodoOp::Merge { id: "DEC-001".into(), into: "DEC-002".into() }, &you(), &ctx()).unwrap();
    let waits = |id: &str| book.todo(id).unwrap().blocked_by().map(str::to_owned).collect::<Vec<_>>();
    assert_eq!((waits("DEC-003"), waits("DEC-004")), (vec!["DEC-002".to_owned()], vec!["DEC-002".to_owned()]));
    assert_eq!((waits("DEC-002"), waits("DEC-005")), (vec!["DEC-005".to_owned()], vec![]), "no circle");
    assert!(book.is_blocked(book.todo("DEC-003").unwrap()));
    assert!(made.changed.contains(&"DEC-003".to_owned()) && made.warnings.iter().any(|w| w.contains("DEC-005")), "{made:?}");
}

#[test]
fn spreading_the_ranks_is_no_change_of_a_todo() {
    let mut book = book();
    for title in ["A", "B", "Archived"] {
        add(&mut book, at(Level::Step, title, None), &you()).unwrap();
    }
    book.todos[2].rank = format!("z{}", "y".repeat(30));
    book.todos[2].archived_ms = Some(NOW);
    let later = |ms: u64| Ctx { now: NOW + ms, ..ctx() };
    for n in 1..=6 {
        book.apply(TodoOp::Add(Box::new(at(Level::Step, &format!("New {n}"), None))), &you(), &later(n)).unwrap();
        assert!(book.todos.iter().all(|t| t.rank.len() <= 24), "one spread is enough: {:?}", book.todos.iter().map(|t| &t.rank).collect::<Vec<_>>());
    }
    assert!(book.todos[..3].iter().all(|t| t.updated_ms == NOW) && book.todos[2].archived_ms == Some(NOW));
    let mut order: Vec<&Todo> = book.todos.iter().collect();
    order.sort_by(|a, b| a.rank.cmp(&b.rank));
    assert_eq!(order.iter().map(|t| t.title.as_str()).collect::<Vec<_>>(), ["A", "B", "Archived", "New 1", "New 2", "New 3", "New 4", "New 5", "New 6"]);
}

#[test]
fn a_step_without_a_parent_says_why_it_waits() {
    let mut book = book();
    let made = add(&mut book, at(Level::Step, "Alone", None), &agent("s1")).unwrap();
    assert!(made.message.contains("no parent") && made.message.contains("--parent ID"), "{}", made.message);
    let made = add(&mut book, NewTodo { propose: true, why: Some("Useful".into()), ..at(Level::Step, "Idea", None) }, &agent("s1")).unwrap();
    assert!(!made.message.contains("--parent"), "it was meant as a proposal: {}", made.message);
}

#[test]
fn what_a_factory_closed_long_ago_leaves_the_book_and_the_counts_stay() {
    const DAY: u64 = 86_400_000;
    let mut book = book();
    let you = you();
    for (level, title, parent) in [
        (Level::Goal, "Goal", None),                 // 1
        (Level::Request, "Closed", Some("DEC-001")), // 2
        (Level::Request, "Open", Some("DEC-001")),   // 3
        (Level::Step, "a", Some("DEC-002")),         // 4
        (Level::Step, "b", Some("DEC-003")),         // 5
        (Level::Step, "c", None),                    // 6
        (Level::Step, "Under c", Some("DEC-006")),   // 7
        (Level::Step, "Waits", None),                // 8
        (Level::Step, "From a ticket", None),        // 9
        (Level::Step, "Needed", None),               // 10
        (Level::Step, "Canceled", Some("DEC-001")),  // 11
    ] {
        add(&mut book, at(level, title, parent), &you).unwrap();
    }
    book.apply(blocked_by("DEC-008", "DEC-010"), &you, &ctx()).unwrap();
    book.apply(blocked_by("DEC-003", "DEC-004"), &you, &ctx()).unwrap();
    for todo in &mut book.todos {
        match todo.id.as_str() {
            "DEC-001" | "DEC-003" | "DEC-008" => {}
            "DEC-011" => todo.status = Status::Canceled,
            _ => todo.status = Status::Done,
        }
    }
    book.todos[8].origin = Some(Origin::default());
    let (board, last) = (book.todos[0].board.clone(), book.todos.iter().map(|t| t.updated_ms).max().unwrap());
    let ids = |todos: &[Todo]| todos.iter().map(|t| t.id.clone()).collect::<Vec<_>>();
    let ours: BTreeSet<String> = [board.clone()].into();
    let (before, day) = (book.clone(), last + LEAVE_DAYS * DAY);
    assert!(book.leave(day - DAY, &ours).is_empty() && book.leave(last + 99 * DAY, &BTreeSet::new()).is_empty(), "too new, or the board of no factory");
    assert_eq!(book, before, "nothing to do: no new book");
    let counts = |book: &TodoBook| [Shown::Steps, Shown::All].map(|shown| book.board_view(&board, shown).map(|view| (view.progress(), view.canceled)).unwrap());
    let told = canvas_summary(&book, &BTreeMap::new());
    let was = counts(&book);
    // 3 is open and waits for 4, which belongs to 2: that family stays.
    let mut left = book.leave(day, &ours);
    assert_eq!(ids(&left), ["DEC-006", "DEC-007", "DEC-011"], "whole families; not under an open request, not what something waits for, not from a ticket");
    book.todos.iter_mut().find(|t| t.id == "DEC-003").unwrap().status = Status::Done;
    let was_open = counts(&book);
    left.extend(book.leave(day, &ours));
    assert_eq!(ids(&left)[3..], ["DEC-002", "DEC-003", "DEC-004", "DEC-005"]);
    assert_eq!((counts(&book), was[1].0.1), (was_open, was_open[1].0.1), "the counts are those of before");
    assert_ne!(told, canvas_summary(&book, &BTreeMap::new()), "one more is done now");
    assert_eq!(book.todo("DEC-001").unwrap().left, Some(Left { asked: 2, canceled_steps: 1, ..Left::default() }), "a goal knows what was under it");
    let new = add(&mut book, at(Level::Step, "New", None), &you).unwrap().created.unwrap();
    assert_eq!(new, "DEC-012", "an id is never used again");
    assert!(book.may_have_left("dec-2") && !book.may_have_left("DEC-008") && !book.may_have_left("DEC-013"));
    // To read, everything is there again, once and with its relations.
    let mut whole = book.clone();
    whole.with_left([left.clone(), left].concat());
    assert_eq!((whole.todos.len(), whole.blocking("DEC-004").len(), whole.chain("DEC-004").len()), (12, 0, 3));
    assert_eq!(counts(&whole)[1].1, counts(&book)[1].1);
}

/// Goal 1 > request 2 (done, "good") > steps 3 (done) and 4 (canceled), and
/// request 5 (open) that is related to 2; 2 to 4 left the book. Answers the
/// book, the book of before, and what left.
fn with_a_family_that_left() -> (TodoBook, TodoBook, Vec<Todo>) {
    let mut book = book();
    let you = you();
    for (level, title, parent) in [(Level::Goal, "Goal", None), (Level::Request, "Old", Some("DEC-001")), (Level::Step, "a", Some("DEC-002")), (Level::Step, "b", Some("DEC-002")), (Level::Request, "New", Some("DEC-001"))] {
        add(&mut book, at(level, title, parent), &you).unwrap();
    }
    book.apply(TodoOp::Relate { id: "DEC-005".into(), kind: RelKind::Related, other: "DEC-002".into() }, &you, &ctx()).unwrap();
    book.apply(blocked_by("DEC-004", "DEC-003"), &you, &ctx()).unwrap();
    for (id, status) in [("DEC-002", Status::Done), ("DEC-003", Status::Done), ("DEC-004", Status::Canceled)] {
        let i = book.index(id).unwrap();
        book.set_status(i, status, None, &you, ctx().now);
    }
    book.todos[1].verdict = Some(Verdict { kind: VerdictKind::Good, by: you.clone(), ms: ctx().now, comment: String::new() });
    book.todos[1].live = true;
    let before = book.clone();
    let left = book.leave(before.todos[1].updated_ms + (LEAVE_DAYS + 1) * 86_400_000, &[before.todos[0].board.clone()].into());
    assert_eq!(left.len(), 3);
    (book, before, left)
}

fn open_again(id: &str, closed: &[Todo], via: Via) -> (TodoOp, Ctx) {
    (TodoOp::Reopen { id: id.into() }, Ctx { now: 9_000_000_000, via, facts: Facts { closed: closed.to_vec(), ..Default::default() }, ..ctx() })
}

#[test]
fn what_left_the_book_comes_back_whole_and_once_and_starts_no_work() {
    let (mut book, before, left) = with_a_family_that_left();
    // The file can hold a line twice, the older one first.
    let mut older = left[0].clone();
    older.title = "An older line".into();
    let lines = [vec![older], left.clone()].concat();
    let (op, ctx) = open_again("dec-2", &lines, Via::Window);
    let made = book.apply(op.clone(), &you(), &ctx).unwrap();
    assert!(made.message.contains("again from the archive with 2 todos of its family"), "{}", made.message);
    assert_eq!(made.changed, ["DEC-002", "DEC-003", "DEC-004"]);
    let todo = |id: &str| book.todo(id).unwrap().clone();
    let request = todo("DEC-002");
    assert_eq!((request.title.as_str(), request.status, request.verdict.is_none(), request.live, request.parent.as_deref()), ("Old", Status::Todo, true, false, Some("DEC-001")));
    assert_eq!(request.blocked.as_deref(), Some(OPENED_AGAIN), "a factory works on what is open and not blocked");
    assert!(!book.ready(None).iter().any(|t| t.id == "DEC-002"));
    let last = request.log.last().unwrap();
    assert!(last.by.is_person() && last.text.contains("opened again from the archive"), "{last:?}");
    // The steps are as they were, but for the time of the change.
    for id in ["DEC-003", "DEC-004"] {
        let (now, then) = (todo(id), before.todo(id).unwrap());
        assert_eq!(now, Todo { rev: now.rev, updated_ms: 9_000_000_000, ..then.clone() });
    }
    assert_eq!((book.left.len(), book.todo("DEC-001").unwrap().left), (0, None), "nobody counts them twice");
    assert_eq!(book.todos.len(), before.todos.len());
    assert_eq!(book.todo("DEC-005").unwrap().relations, before.todo("DEC-005").unwrap().relations);
    // A second press: nothing is doubled.
    let once = book.clone();
    assert!(book.apply(op, &you(), &ctx).is_err());
    assert_eq!(book, once);
    // Closed again, it does not leave at once.
    let i = book.index("DEC-002").unwrap();
    book.set_status(i, Status::Done, None, &you(), 9_000_000_000);
    assert!(book.leave(9_000_000_000 + 86_400_000, &[request.board].into()).is_empty());
}

#[test]
fn the_owner_or_a_named_session_can_reopen_archived_work() {
    let (mut book, _, left) = with_a_family_that_left();
    let before = book.clone();
    // Owner decision 2026-12-31: a session's explicit command may reopen a family.
    // A service event and an anonymous command still cannot do so.
    for (who, via) in [(agent("s1"), Via::Service), (bot(), Via::Service), (you(), Via::Command { as_me: false })] {
        // A step too: its request would come with it.
        for id in ["DEC-002", "DEC-003"] {
            let (op, ctx) = open_again(id, &left, via);
            book.apply(op, &who, &ctx).unwrap_err();
            assert_eq!(book, before, "{who:?}");
        }
    }
    for id in ["DEC-002", "DEC-003"] {
        let mut copy = before.clone();
        let (op, ctx) = open_again(id, &left, Via::Command { as_me: false });
        let by = agent("s1");
        let applied = copy.apply(op.clone(), &by, &ctx).unwrap();
        assert_eq!(applied.events.len(), 1);
        assert_eq!(applied.events[0].data["by_session"], "s1");
        let opened = copy.todo(id).unwrap();
        assert_eq!((opened.status, opened.blocked.as_deref()), (Status::Todo, Some(OPENED_AGAIN)));
        assert_eq!(opened.log.last().unwrap().by, by);
        let once = copy.clone();
        assert!(copy.apply(op, &by, &ctx).is_err());
        assert_eq!(copy, once);
    }
    let (op, ctx) = open_again("DEC-003", &left, Via::Command { as_me: true });
    book.apply(op, &you(), &ctx).unwrap();
    assert_eq!((book.todo("DEC-003").unwrap().status, book.todo("DEC-002").unwrap().status), (Status::Todo, Status::Done), "the one that was named");
    // Not in the file: as for every id that is not there.
    let (op, ctx) = open_again("DEC-099", &left, Via::Window);
    assert!(book.apply(op, &you(), &ctx).unwrap_err().contains("no todo DEC-099"));
}

#[test]
fn it_comes_back_also_when_its_goal_or_its_board_was_deleted() {
    let (mut book, _, left) = with_a_family_that_left();
    book.apply(TodoOp::Delete { id: "DEC-001".into() }, &you(), &ctx()).unwrap();
    let elsewhere: Vec<Todo> = left.iter().map(|t| Todo { board: "gone".into(), ..t.clone() }).collect();
    let (op, ctx) = open_again("DEC-002", &elsewhere, Via::Window);
    let mut without = book.clone();
    book.apply(op.clone(), &you(), &ctx).unwrap();
    let request = book.todo("DEC-002").unwrap();
    assert_eq!((request.parent.as_deref(), book.board(&request.board).is_some()), (None, true));
    assert_eq!(book.todo("DEC-003").unwrap().parent.as_deref(), Some("DEC-002"));
    without.boards.clear();
    let before = without.clone();
    assert!(without.apply(op, &you(), &ctx).unwrap_err().contains("the board of DEC-002 was deleted"));
    assert_eq!(without, before);
}
