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
fn what_a_factory_closed_long_ago_leaves_the_book() {
    const DAY: u64 = 86_400_000;
    let mut book = book();
    let made = |title: &str, parent: Option<&str>| at(Level::Step, title, parent);
    add(&mut book, at(Level::Goal, "Goal", None), &you()).unwrap(); // 1
    add(&mut book, at(Level::Request, "Closed", None), &you()).unwrap(); // 2
    add(&mut book, at(Level::Request, "Open", None), &you()).unwrap(); // 3
    add(&mut book, made("a", Some("DEC-002")), &bot()).unwrap(); // 4
    add(&mut book, made("b", Some("DEC-003")), &bot()).unwrap(); // 5
    add(&mut book, made("c", None), &bot()).unwrap(); // 6
    add(&mut book, at(Level::Step, "By a person", None), &you()).unwrap(); // 7
    add(&mut book, at(Level::Step, "Waits", None), &you()).unwrap(); // 8
    book.apply(blocked_by("DEC-008", "DEC-006"), &you(), &ctx()).unwrap();
    for todo in &mut book.todos[3..6] {
        todo.made = Some(Made { key: format!("r1:steps#{}", todo.title), kind: "work".into() });
    }
    for todo in &mut book.todos {
        if !["DEC-003", "DEC-008"].contains(&todo.id.as_str()) {
            todo.status = Status::Done;
        }
    }
    let (board, last) = (book.todos[0].board.clone(), book.todos.iter().map(|t| t.updated_ms).max().unwrap());
    let ids = |todos: &[Todo]| todos.iter().map(|t| t.id.clone()).collect::<Vec<_>>();
    let ours: BTreeSet<String> = [board].into();
    let before = book.clone();
    assert!(book.leave(last + LEAVE_DAYS * DAY - DAY, &ours).is_empty() && book.leave(last + 99 * DAY, &BTreeSet::new()).is_empty());
    assert_eq!(book, before, "nothing to do: no new book");
    assert_eq!(ids(&book.leave(last + LEAVE_DAYS * DAY, &ours)), ["DEC-004"], "not under an open request, and not when something waits for it");
    assert_eq!(ids(&book.leave(last + LEAVE_OLD_DAYS * DAY, &ours)), ["DEC-002", "DEC-007"], "a goal stays");
    book.todos.iter_mut().find(|t| t.id == "DEC-008").unwrap().status = Status::Done;
    assert_eq!(ids(&book.leave(last + LEAVE_OLD_DAYS * DAY, &ours)), ["DEC-006", "DEC-008"]);
    let new = add(&mut book, at(Level::Step, "New", None), &you()).unwrap().created.unwrap();
    assert_eq!(new, "DEC-009", "an id is never used again");
}
