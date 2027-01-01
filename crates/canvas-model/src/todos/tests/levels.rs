//! Tests of goals, requests and steps: who may do what with them, their
//! lists, the archive and the migration of an old book.

use super::*;

pub(super) fn at(level: Level, title: &str, parent: Option<&str>) -> NewTodo {
    NewTodo { level: Some(level), parent: parent.map(str::to_owned), ..new("Decomps", title) }
}

#[test]
fn a_window_adds_requests_and_everything_else_steps() {
    assert_eq!(default_level(&you(), Via::Window, None), Level::Request);
    assert_eq!(default_level(&you(), Via::Window, Some(Level::Goal)), Level::Request);
    assert_eq!(default_level(&you(), Via::Window, Some(Level::Request)), Level::Step, "a child of a request is a step");
    assert_eq!(default_level(&you(), Via::Command { as_me: true }, None), Level::Step);
    assert_eq!(default_level(&agent("s1"), Via::Window, None), Level::Step);
    assert_eq!(serde_json::from_str::<Todo>("{}").unwrap().level, Level::Step, "missing: step");
}

#[test]
fn parents_make_the_chain() {
    let mut book = book();
    add(&mut book, at(Level::Goal, "Goal", None), &you()).unwrap(); // DEC-001
    add(&mut book, at(Level::Request, "Request", Some("DEC-001")), &you()).unwrap(); // DEC-002
    add(&mut book, at(Level::Step, "Step", Some("DEC-002")), &you()).unwrap(); // DEC-003
    add(&mut book, at(Level::Step, "Sub-step", Some("DEC-003")), &you()).unwrap(); // DEC-004
    assert_eq!(book.goal_of("DEC-004").map(|t| t.id.as_str()), Some("DEC-001"));
    assert_eq!(book.goal_of("DEC-001").map(|t| t.id.as_str()), Some("DEC-001"));
    for (level, parent) in [(Level::Goal, "DEC-001"), (Level::Request, "DEC-002"), (Level::Request, "DEC-003")] {
        let before = book.clone();
        assert!(add(&mut book, at(level, "No", Some(parent)), &you()).unwrap_err().contains("parent"));
        assert_eq!(book, before);
    }
}

#[test]
fn a_damaged_chain_never_hangs() {
    let mut book = book();
    add(&mut book, at(Level::Step, "A", None), &you()).unwrap();
    add(&mut book, at(Level::Step, "B", Some("DEC-001")), &you()).unwrap();
    book.todos[0].parent = Some("DEC-002".into()); // a loop, as a hand-edited file could have
    assert_eq!(book.goal_of("DEC-002"), None);
    book.todos[0].parent = Some("DEC-099".into()); // a parent that is gone
    assert_eq!(book.goal_of("DEC-002"), None);
}

#[test]
fn deleting_a_parent_leaves_steps_with_no_parent() {
    let mut book = book();
    add(&mut book, at(Level::Request, "R", None), &you()).unwrap();
    add(&mut book, at(Level::Step, "S", Some("DEC-001")), &you()).unwrap();
    book.apply(TodoOp::Delete { id: "DEC-001".into() }, &you(), &ctx()).unwrap();
    assert_eq!(book.todo("DEC-002").unwrap().parent, None);
}

pub(super) fn bot() -> Actor {
    Actor::bot("Triage")
}

fn asked() -> RequestedBy {
    RequestedBy { person: "Sam".into(), source: "chat".into(), link: "https://chat.example/1".into(), words: "Make it blue".into(), ..Default::default() }
}

#[test]
fn a_step_names_a_stage_that_its_factory_has() {
    let mut book = book();
    let factory = |group: &str, stages: &[&str], unread: Option<&str>| FactoryStages { group: group.into(), name: "Paint app".into(), stages: stages.iter().map(|s| (*s).to_owned()).collect(), roles: [("bug".to_owned(), "build".to_owned())].into(), unread: unread.map(str::to_owned) };
    let goal = add(&mut book, at(Level::Goal, "Goal", None), &you()).unwrap().created.unwrap();
    let board = book.todo(&goal).unwrap().board.clone();
    book.boards.iter_mut().find(|b| b.id == board).unwrap().canvas_groups = vec!["g1".into()];
    let step = |stage: &str, kind: TodoType, level: Level| NewTodo { stage: Some(stage.into()), kind, ..at(level, "Step", (level == Level::Step).then_some(goal.as_str())) };
    let with = |factories: Vec<FactoryStages>| Ctx { facts: Facts { factories, ..Default::default() }, ..ctx() };
    let mut run = |new: NewTodo, factories: Vec<FactoryStages>| book.apply(TodoOp::Add(Box::new(new)), &agent("s1"), &with(factories)).map(|a| a.created.unwrap());
    let good = || vec![factory("g1", &["build", "polish"], None)];
    let id = run(step("Polish", TodoType::Feature, Level::Step), good()).unwrap();
    let no = |answer: Result<String, String>, part: &str| assert!(answer.as_ref().is_err_and(|why| why.contains(part)), "{part}: {answer:?}");
    no(run(step("ghost", TodoType::Feature, Level::Step), good()), "no stage \"ghost\" for work (\"Paint app\" has build, polish)");
    no(run(step("polish", TodoType::Bug, Level::Step), good()), "only at the stage build");
    no(run(step("polish", TodoType::Feature, Level::Goal), good()), "only a step has a stage");
    no(run(step("polish", TodoType::Feature, Level::Step), vec![factory("g2", &["polish"], None)]), "no factory works on this board");
    no(run(step("polish", TodoType::Feature, Level::Step), vec![factory("g1", &[], Some("it has an error"))]), "it has an error");
    no(run(step("polish", TodoType::Feature, Level::Step), vec![FactoryStages { unread: Some("the list cannot be read".into()), ..Default::default() }]), "nobody can say");
    assert_eq!(book.todo(&id).unwrap().stage.as_deref(), Some("polish"), "as the file writes it");
    let mut change = |stage: &str| book.apply(TodoOp::Update(Box::new(TodoUpdate { id: id.clone(), stage: Some(stage.into()), ..Default::default() })), &agent("s1"), &with(good())).map(|_| book.todo(&id).unwrap().stage.clone());
    assert!(change("ghost").is_err());
    assert_eq!((change("build").unwrap().as_deref(), change("none").unwrap()), (Some("build"), None));
}

#[test]
fn only_a_source_says_which_account_wrote_it() {
    let mut book = book();
    let new = || NewTodo { requested_by: Some(RequestedBy { account: "81726354".into(), ..asked() }), ..at(Level::Request, "Blue", None) };
    for actor in [you(), agent("s1"), bot()] {
        assert!(add(&mut book, new(), &actor).unwrap_err().contains("which account"), "{actor:?}");
    }
    let id = book.apply(TodoOp::Add(Box::new(new())), &bot(), &Ctx { via: Via::Service, ..ctx() }).unwrap().created.unwrap();
    assert_eq!(book.todo(&id).unwrap().requested_by.as_ref().unwrap().account, "81726354");
    for name in ["Ana Silva", "", "*", "ana\u{430}", "a\nb"] {
        assert_eq!(account_id(name), None, "{name:?}");
    }
}

#[test]
fn a_rule_accepts_only_a_message_of_a_known_account_and_no_person_did_it() {
    let mut book = book();
    let service = Ctx { via: Via::Service, ..ctx() };
    let message = |account: &str| NewTodo { propose: true, requested_by: Some(RequestedBy { account: account.into(), by_rule: true, ..asked() }), ..at(Level::Request, "Blue", None) };
    let mut take = |account: &str| book.apply(TodoOp::Add(Box::new(message(account))), &bot(), &service).unwrap().created.unwrap();
    let (mine, twice, nobody) = (take("42"), take("42"), take(""));
    assert!(!book.todo(&mine).unwrap().requested_by.as_ref().unwrap().by_rule, "whoever adds it cannot say so");
    assert!(book.accept_by_rule(&nobody, &[], &bot(), 9).unwrap_err().contains("which account"));
    let before = book.rev;
    assert!(book.accept_by_rule(&mine, &["DEC-999".into()], &bot(), 9).is_err());
    assert_eq!((book.rev, status(&book, &mine)), (before, Status::Proposed), "all or nothing");
    let done = book.accept_by_rule(&mine, std::slice::from_ref(&twice), &bot(), 9).unwrap();
    let todo = book.todo(&mine).unwrap();
    assert_eq!((todo.status, todo.rev, todo.updated_ms), (Status::Backlog, book.rev, 9));
    assert!(todo.requested_by.as_ref().unwrap().by_rule && !todo.live);
    assert!(todo.log.iter().any(|l| l.text.starts_with("accepted by the rule of the factory file")) && todo.log.iter().all(|l| !l.by.is_person()), "{:?}", todo.log);
    assert_eq!((status(&book, &twice), book.todo(&twice).unwrap().resolution), (Status::Canceled, Some(Resolution::Duplicate)));
    assert_eq!(done.events.iter().map(|e| e.kind.as_str()).collect::<Vec<_>>().first(), Some(&"todo.accepted"));
    assert!(book.accept_by_rule(&mine, &[], &bot(), 9).is_err(), "once");
}

#[test]
fn named_board_edits_keep_the_actor_and_cannot_delete_another_sessions_claim() {
    let mut book = book();
    let by = agent("s1").for_owner();
    let command = Ctx { via: Via::Command { as_me: false }, ..ctx() };
    let board = || "Decomps".to_owned();
    let edit = |book: &mut TodoBook, op| book.apply(op, &by, &command).unwrap();
    edit(&mut book, TodoOp::LinkBoard { board: board(), group: "g1".into(), unlink: true });
    edit(&mut book, TodoOp::LinkBoard { board: board(), group: "g2".into(), unlink: false });
    edit(&mut book, TodoOp::MoveBoard { board: board(), x: 12, y: 14, w: None, h: None });
    edit(&mut book, TodoOp::Import { board: board(), prefix: None, text: "- [ ] A new step".into() });
    let id = book.todos[0].id.clone();
    assert_eq!(book.todos[0].created_by, by);
    edit(&mut book, TodoOp::SetMirror { path: Some("Work.md".into()) });
    edit(&mut book, TodoOp::AddCheck { id: id.clone(), text: "Check".into() });
    edit(&mut book, TodoOp::RemoveCheck { id: id.clone(), index: 0 });
    edit(&mut book, TodoOp::UpdateBoard { board: board(), name: Some("Updated".into()), prefix: None, wip: None, notes: None, color: None, policy: None, statuses: None });
    book.apply(TodoOp::Claim { id: id.clone(), force: false, session: None }, &agent("s2"), &command).unwrap();
    let delete = TodoOp::DeleteBoard { board: "Updated".into(), with_todos: true };
    assert!(book.apply(delete.clone(), &by, &command).unwrap_err().contains("claimed by"));
    book.apply(TodoOp::Release { id }, &agent("s2"), &command).unwrap();
    edit(&mut book, delete);
    assert!(book.boards.is_empty());
}

#[test]
fn session_commands_decide_but_automatic_input_does_not() {
    // Owner decision 2026-12-31: explicit session commands can act for the owner.
    let (mut book, by) = (book(), agent("s1"));
    let command = Ctx { via: Via::Command { as_me: false }, ..ctx() };
    let apply = |book: &mut TodoBook, new| book.apply(TodoOp::Add(Box::new(new)), &by, &command).unwrap().created.unwrap();
    let id = apply(&mut book, at(Level::Goal, "Goal", None));
    assert_eq!(status(&book, &id), Status::Backlog);
    let quote = RequestedBy { link: String::new(), ..asked() };
    let child = apply(&mut book, NewTodo { requested_by: Some(quote), status: Some(Status::Todo), ..at(Level::Request, "Blue", Some(&id)) });
    assert_eq!(status(&book, &child), Status::Todo);
    book.apply(TodoOp::SetLevel { id: child.clone(), level: Level::Step }, &by, &command).unwrap();
    assert_eq!(book.todo(&child).unwrap().level, Level::Step);
    book.apply(TodoOp::Update(Box::new(TodoUpdate { id: child.clone(), parent: Some("none".into()), ..Default::default() })), &by, &command).unwrap();
    assert!(book.todo(&child).unwrap().parent.is_none());
    book.boards[0].policy.agent_adds = AddPolicy::Proposed;
    for parent in [None, Some(id.as_str())] {
        let step = apply(&mut book, NewTodo { kind: TodoType::Feature, ..at(Level::Step, "New feature", parent) });
        assert_eq!(status(&book, &step), Status::Backlog);
    }
    let draft = apply(&mut book, NewTodo { propose: true, why: Some("Worth considering".into()), ..at(Level::Step, "Maybe", None) });
    assert_eq!(status(&book, &draft), Status::Proposed);
}

#[test]
fn automatic_input_still_needs_provenance() {
    for actor in [agent("s1"), bot()] {
        let mut book = book();
        for level in [Level::Goal, Level::Request] {
            let id = add(&mut book, at(level, "Mine", None), &actor).unwrap().created.unwrap();
            assert_eq!(status(&book, &id), Status::Proposed, "{actor:?} {level:?}");
            assert!(!book.todo(&id).unwrap().proposal.as_ref().unwrap().why.is_empty());
        }
        let recorded = add(&mut book, NewTodo { requested_by: Some(asked()), status: Some(Status::InProgress), ..at(Level::Request, "Blue", None) }, &actor);
        assert!(recorded.is_err(), "a recorded request starts in the backlog");
        let id = add(&mut book, NewTodo { requested_by: Some(asked()), ..at(Level::Request, "Blue", None) }, &actor).unwrap().created.unwrap();
        assert_eq!((status(&book, &id), book.todo(&id).unwrap().created_by.clone()), (Status::Backlog, actor.clone()));
        for link in ["", "chat", "javascript:x"] {
            let no = NewTodo { requested_by: Some(RequestedBy { link: link.into(), ..asked() }), ..at(Level::Request, "Blue", None) };
            assert!(add(&mut book, no, &actor).unwrap_err().contains("link"));
        }
    }
}

#[test]
fn a_step_needs_a_parent_or_becomes_a_proposal() {
    for actor in [agent("s1"), bot()] {
        let mut book = book();
        add(&mut book, at(Level::Request, "R", None), &you()).unwrap();
        let child = add(&mut book, at(Level::Step, "S", Some("DEC-001")), &actor).unwrap().created.unwrap();
        let alone = add(&mut book, at(Level::Step, "Alone", None), &actor).unwrap().created.unwrap();
        assert_eq!((status(&book, &child), status(&book, &alone)), (Status::Backlog, Status::Proposed));
        let under = add(&mut book, at(Level::Step, "Under", Some(&alone)), &actor).unwrap().created.unwrap();
        assert_eq!(status(&book, &under), Status::Proposed);
    }
}

#[test]
fn only_a_person_ends_or_changes_the_people_list() {
    for actor in [agent("s1"), bot()] {
        let mut book = book();
        book.boards[0].policy.agents_may_close = true; // an old switch: it changes nothing now
        add(&mut book, at(Level::Request, "R", None), &you()).unwrap();
        let id = || "DEC-001".to_owned();
        let title = TodoUpdate { id: id(), title: Some("Other".into()), ..Default::default() };
        for op in [
            TodoOp::Done { id: id(), note: None, proof: vec![] },
            TodoOp::Cancel { id: id(), reason: Some("no".into()), resolution: None },
            TodoOp::Move { id: id(), status: Some(Status::Done), board: None, after: None, before: None, rank: None },
            TodoOp::Delete { id: id() },
            TodoOp::Update(Box::new(title)),
        ] {
            let before = book.clone();
            assert!(book.apply(op.clone(), &actor, &ctx()).is_err(), "{actor:?} {op:?}");
            assert_eq!(book, before);
        }
        book.apply(TodoOp::Submit { id: id(), pr: None, summary: Some("Ready".into()), proof: Vec::new() }, &actor, &ctx()).unwrap();
        assert_eq!(status(&book, "DEC-001"), Status::InReview);
    }
}

#[test]
fn a_step_is_canceled_with_a_reason() {
    let mut book = book();
    add(&mut book, at(Level::Step, "S", None), &you()).unwrap();
    let cancel = |reason: Option<&str>| TodoOp::Cancel { id: "DEC-001".into(), reason: reason.map(str::to_owned), resolution: None };
    assert!(book.apply(cancel(None), &agent("s1"), &ctx()).unwrap_err().contains("reason"));
    assert!(book.apply(cancel(Some("  ")), &bot(), &ctx()).unwrap_err().contains("reason"));
    book.apply(cancel(Some("Not needed")), &agent("s1"), &ctx()).unwrap();
    assert_eq!(status(&book, "DEC-001"), Status::Canceled);
    assert!(book.apply(TodoOp::Reopen { id: "DEC-001".into() }, &bot(), &ctx()).is_err(), "only a person reopens");
}

const PR: &str = "https://github.com/o/r/pull/4";

pub(super) fn proof(text: &str) -> Proof {
    Proof::parse(text).unwrap()
}

#[test]
fn proof_text_is_read_on_both_systems() {
    let read = |t: &str| Proof::parse(t).map(|p| (p.kind, p.target)).unwrap();
    assert_eq!(read("test:cargo test -p x"), ("test".into(), "cargo test -p x".into()));
    assert_eq!(read(PR), ("pr".into(), PR.into()));
    assert_eq!(read("https://example.com/a"), ("link".into(), "https://example.com/a".into()));
    assert_eq!(read(r"C:\out\a.png"), ("file".into(), r"C:\out\a.png".into()), "a drive letter is no kind");
    assert_eq!(read("/tmp/a.png"), ("file".into(), "/tmp/a.png".into()));
    assert!(Proof::parse("test:").is_err() && Proof::parse("").is_err());
}

#[test]
fn a_step_closes_with_proof_only() {
    let key = crate::prs::PrRef::parse(PR).unwrap().key();
    let close = |facts: Facts, proofs: Vec<Proof>, actor: &Actor| {
        let mut book = book();
        add(&mut book, at(Level::Step, "S", None), &you()).unwrap();
        let done = book.apply(TodoOp::Done { id: "DEC-001".into(), note: None, proof: proofs }, actor, &Ctx { facts, ..ctx() });
        (done, book.todo("DEC-001").unwrap().clone())
    };
    let (merged, open) = (Facts { merged: [key.clone()].into(), ..Default::default() }, Facts { unmerged: [key].into(), ..Default::default() });
    for actor in [agent("s1"), bot()] {
        assert!(close(Facts::default(), vec![], &actor).0.unwrap_err().contains("--proof"));
        let (_, todo) = close(merged.clone(), vec![proof(PR)], &actor);
        assert_eq!((todo.status, todo.proof[0].checked_ms), (Status::Done, Some(NOW)));
        assert!(close(open.clone(), vec![proof(PR)], &actor).0.unwrap_err().contains("not merged"));
        // The short form is the same pull request, also when it is called a link.
        for kind in ["pr", "link"] {
            let short = Proof { kind: kind.into(), target: "o/r#4".into(), ..Proof::default() };
            let (_, todo) = close(merged.clone(), vec![short.clone()], &actor);
            assert_eq!((todo.status, todo.proof[0].kind.as_str(), todo.proof[0].target.as_str()), (Status::Done, "pr", PR));
            assert!(close(open.clone(), vec![short], &actor).0.unwrap_err().contains("not merged"));
        }
        let (_, todo) = close(Facts::default(), vec![proof(PR)], &actor);
        assert_eq!((todo.status, todo.proof[0].checked()), (Status::InReview, false), "unknown: it waits for the merge check");
        let forged = Proof { checked_ms: Some(1), checked_by: Some("me".into()), ..proof("test:cargo test") };
        let (_, todo) = close(Facts::default(), vec![forged], &actor);
        assert_eq!((todo.status, todo.proof[0].checked()), (Status::Done, false));
        let gone = Facts { files: [("/tmp/a.png".to_owned(), false)].into(), ..Default::default() };
        assert!(close(gone, vec![proof("/tmp/a.png")], &actor).0.is_err());
    }
    assert_eq!(close(Facts::default(), vec![], &you()).1.status, Status::Done, "a person needs none");
}

#[test]
fn opposite_verdicts_in_one_millisecond_are_distinct_to_the_keeper() {
    let mut book = book();
    add(&mut book, at(Level::Request, "R", None), &you()).unwrap();
    let now = ctx();
    let mut stamps = Vec::new();
    for verdict in [VerdictKind::Good, VerdictKind::NotRight] {
        let op = TodoOp::Verdict { id: "DEC-001".into(), verdict, comment: Some("The colour".into()), rev: None };
        book.apply(op, &you(), &now).unwrap();
        stamps.push(book.todo("DEC-001").unwrap().verdict.as_ref().unwrap().ms);
    }
    assert_ne!(stamps[0], stamps[1], "the Keeper would miss the send back");
}

#[test]
fn a_verdict_is_the_persons() {
    let mut book = book();
    add(&mut book, at(Level::Request, "R", None), &you()).unwrap();
    let verdict = |verdict, comment: Option<&str>| TodoOp::Verdict { id: "DEC-001".into(), verdict, comment: comment.map(str::to_owned), rev: None };
    for actor in [agent("s1"), bot()] {
        assert!(book.apply(verdict(VerdictKind::Good, None), &actor, &ctx()).is_err());
    }
    assert!(book.apply(verdict(VerdictKind::NotRight, Some(" ")), &you(), &ctx()).unwrap_err().contains("what is not right"));
    book.apply(TodoOp::Claim { id: "DEC-001".into(), force: false, session: None }, &agent("s1"), &ctx()).unwrap();
    book.apply(TodoOp::Submit { id: "DEC-001".into(), pr: None, summary: None, proof: Vec::new() }, &agent("s1"), &ctx()).unwrap();
    let live = |ids: &[&str]| Ctx { live: Some(ids.iter().map(|s| s.to_string()).collect()), ..ctx() };
    let mut gone = book.clone();
    let applied = book.apply(verdict(VerdictKind::NotRight, Some("Too dark")), &you(), &live(&["s1"])).unwrap();
    assert_eq!(status(&book, "DEC-001"), Status::InProgress);
    assert!(applied.events.iter().any(|e| e.kind == "todo.verdict" && e.data["comment"] == "Too dark"));
    gone.apply(verdict(VerdictKind::NotRight, Some("Too dark")), &you(), &live(&[])).unwrap();
    assert_eq!(status(&gone, "DEC-001"), Status::Todo, "nobody works on it");
    book.apply(verdict(VerdictKind::Good, None), &you(), &ctx()).unwrap();
    assert_eq!((status(&book, "DEC-001"), book.todo("DEC-001").unwrap().verdict.as_ref().unwrap().kind), (Status::Done, VerdictKind::Good));
}

#[test]
fn one_good_for_many_is_only_for_what_the_person_saw() {
    let id = |n: u32| format!("DEC-{n:03}");
    let mut book = book();
    for title in ["A", "B", "C", "D"] {
        add(&mut book, at(Level::Request, title, None), &you()).unwrap();
    }
    let submit = |book: &mut TodoBook, n: u32| {
        book.apply(TodoOp::Submit { id: id(n), pr: None, summary: None, proof: Vec::new() }, &agent("s1"), &ctx()).unwrap();
    };
    (1..=3).for_each(|n| submit(&mut book, n));
    let mut todos: Vec<Seen> = (1..=4).map(|n| Seen { id: id(n), rev: book.todo(&id(n)).unwrap().rev }).collect();
    todos.push(Seen { id: "DEC-099".into(), rev: 1 });
    todos.push(todos[0].clone());
    // One changes while the person reads.
    book.apply(TodoOp::Note { id: id(3), text: "One thing more.".into() }, &agent("s1"), &ctx()).unwrap();
    let op = TodoOp::GoodMany { todos };
    for (actor, via) in [(agent("s1"), Via::Window), (bot(), Via::Window), (you(), Via::Command { as_me: false }), (you(), Via::Command { as_me: true })] {
        let before = book.clone();
        assert!(book.apply(op.clone(), &actor, &Ctx { via, ..ctx() }).is_err(), "{actor:?} {via:?}");
        assert_eq!(book, before);
    }
    let backlog = status(&book, &id(4));
    let applied = book.apply(op.clone(), &you(), &ctx()).unwrap();
    assert_eq!((1..=4).map(|n| status(&book, &id(n))).collect::<Vec<_>>(), [Status::Done, Status::Done, Status::InReview, backlog]);
    for part in ["2 todos are accepted as done.", "changed after you saw it: DEC-003.", "does not wait for a verdict: DEC-004.", "is not in the book: DEC-099."] {
        assert!(applied.message.contains(part), "{part}: {}", applied.message);
    }
    assert_eq!(applied.changed, [id(1), id(2)]);
    assert_eq!(applied.events.iter().filter(|e| e.kind == "todo.verdict").count(), 2, "one for each");
    for n in [1, 2] {
        assert!(book.todo(&id(n)).unwrap().log.iter().any(|l| l.text == "verdict: good"), "its own history");
    }
    let ms = |n| book.todo(&id(n)).unwrap().verdict.as_ref().unwrap().ms;
    assert_eq!(ms(1), ms(2), "the mark of one answer: the Keeper counts them as one");
    // A question came while the person read: that todo stays open too.
    submit(&mut book, 4);
    let todos: Vec<Seen> = [3, 4].map(|n| Seen { id: id(n), rev: book.todo(&id(n)).unwrap().rev }).into();
    let asked = Ctx { facts: Facts { asked: [id(3)].into(), ..Facts::default() }, ..ctx() };
    let applied = book.clone().apply(TodoOp::GoodMany { todos }, &you(), &asked).unwrap();
    assert_eq!(applied.changed, [id(4)]);
    assert!(applied.message.contains("a question about it waits for you: DEC-003."), "{}", applied.message);
    // The same again finds nothing, and changes nothing.
    let before = book.clone();
    assert!(book.apply(op, &you(), &ctx()).unwrap_err().starts_with("Nothing was changed."));
    assert_eq!(book, before);
    let many = TodoOp::GoodMany { todos: vec![Seen { id: id(1), rev: 1 }; GOOD_MANY + 1] };
    assert!(book.apply(many, &you(), &ctx()).unwrap_err().contains("at most 500"));
}

#[test]
fn a_verdict_is_for_the_todo_that_the_person_saw() {
    let mut book = book();
    add(&mut book, at(Level::Request, "R", None), &you()).unwrap();
    let seen = book.todo("DEC-001").unwrap().rev;
    book.apply(TodoOp::Submit { id: "DEC-001".into(), pr: None, summary: None, proof: Vec::new() }, &agent("s1"), &ctx()).unwrap();
    let now = book.todo("DEC-001").unwrap().rev;
    assert_ne!(seen, now);
    for (verdict, comment) in [(VerdictKind::Good, None), (VerdictKind::NotRight, Some("Too dark".to_owned()))] {
        let op = |rev| TodoOp::Verdict { id: "DEC-001".into(), verdict, comment: comment.clone(), rev };
        let before = book.clone();
        assert!(book.apply(op(Some(seen)), &you(), &ctx()).unwrap_err().contains("changed after you saw it"));
        assert_eq!(book, before);
        book.clone().apply(op(Some(now)), &you(), &ctx()).unwrap();
        book.clone().apply(op(None), &you(), &ctx()).unwrap();
    }
}

#[test]
fn merging_keeps_the_words() {
    let mut book = book();
    add(&mut book, at(Level::Request, "Blue button", None), &you()).unwrap();
    add(&mut book, NewTodo { propose: true, why: Some("Asked in chat".into()), requested_by: Some(asked()), ..at(Level::Request, "Make it blue", None) }, &bot()).unwrap();
    let merge = TodoOp::Merge { id: "DEC-002".into(), into: "DEC-001".into() };
    assert!(book.apply(merge.clone(), &agent("s1"), &ctx()).is_err());
    book.apply(merge, &you(), &ctx()).unwrap();
    assert_eq!((status(&book, "DEC-002"), book.todo("DEC-002").unwrap().resolution), (Status::Canceled, Some(Resolution::Duplicate)));
    assert!(book.todo("DEC-001").unwrap().log.iter().any(|l| l.text.contains("Make it blue") && l.text.contains("https://chat.example/1")));
    assert!(book.apply(TodoOp::Merge { id: "DEC-001".into(), into: "DEC-001".into() }, &you(), &ctx()).is_err());
}

#[test]
fn not_now_and_lift() {
    let mut book = book();
    add(&mut book, at(Level::Step, "Idea", None), &agent("s1")).unwrap();
    book.apply(TodoOp::NotNow { id: "DEC-001".into(), until_ms: NOW + 10 }, &you(), &ctx()).unwrap();
    assert_eq!((status(&book, "DEC-001"), book.todo("DEC-001").unwrap().later_ms), (Status::Proposed, Some(NOW + 10)));
    assert!(book.apply(TodoOp::SetLevel { id: "DEC-001".into(), level: Level::Request }, &agent("s1"), &ctx()).is_err());
    book.apply(TodoOp::SetLevel { id: "DEC-001".into(), level: Level::Goal }, &you(), &ctx()).unwrap();
    add(&mut book, at(Level::Request, "R", Some("DEC-001")), &you()).unwrap();
    assert!(book.apply(TodoOp::SetLevel { id: "DEC-001".into(), level: Level::Step }, &you(), &ctx()).unwrap_err().contains("DEC-002"));
}

#[test]
fn a_goal_line_is_proven_with_proof() {
    let mut book = book();
    add(&mut book, NewTodo { done_when: vec!["Runs at 60".into()], ..at(Level::Goal, "Fast", None) }, &you()).unwrap();
    let set = |proof| TodoOp::SetDone { id: "DEC-001".into(), index: 0, state: DoneState::Proven, proof };
    assert!(book.apply(set(None), &bot(), &ctx()).unwrap_err().contains("proof"));
    book.apply(set(Some(proof("report:r1"))), &bot(), &ctx()).unwrap();
    assert_eq!((book.todo("DEC-001").unwrap().done_when[0].state, status(&book, "DEC-001")), (DoneState::Proven, Status::Backlog), "the goal stays open");
    assert!(book.apply(TodoOp::SetDone { id: "DEC-001".into(), index: 9, state: DoneState::Open, proof: None }, &you(), &ctx()).is_err());
}

#[test]
fn each_list_holds_its_own() {
    let mut book = book();
    add(&mut book, at(Level::Goal, "G1", None), &you()).unwrap(); // 1
    add(&mut book, at(Level::Goal, "G2", None), &you()).unwrap(); // 2
    let todo = |level, title: &str, parent| NewTodo { status: Some(Status::Todo), ..at(level, title, parent) };
    add(&mut book, todo(Level::Request, "R", Some("DEC-001")), &you()).unwrap(); // 3
    add(&mut book, todo(Level::Step, "S", Some("DEC-003")), &you()).unwrap(); // 4
    add(&mut book, todo(Level::Step, "Alone", None), &you()).unwrap(); // 5
    add(&mut book, todo(Level::Request, "Whole", None), &you()).unwrap(); // 6
    add(&mut book, at(Level::Step, "Idea", None), &agent("s1")).unwrap(); // 7
    let ids = |todos: Vec<&Todo>| todos.iter().map(|t| t.id.clone()).collect::<Vec<_>>();
    // The order of goals is the person's and survives a change of status.
    book.apply(TodoOp::Move { id: "DEC-002".into(), status: None, board: None, after: None, before: Some("DEC-001".into()), rank: None }, &you(), &ctx()).unwrap();
    book.apply(TodoOp::Move { id: "DEC-001".into(), status: Some(Status::InProgress), board: None, after: None, before: None, rank: None }, &you(), &ctx()).unwrap();
    assert_eq!(ids(book.goals()), ["DEC-002", "DEC-001"]);
    assert_eq!((ids(book.requests(Some("DEC-001"))), ids(book.requests(None))), (vec!["DEC-003".to_owned()], vec!["DEC-006".to_owned()]));
    // Ready: steps, and a request nobody split into steps. Never a goal.
    assert_eq!(ids(book.ready(None)), ["DEC-004", "DEC-005", "DEC-006"]);
    assert_eq!(ids(book.orphans()), ["DEC-005"]);
    assert_eq!(ids(book.intake(NOW)), ["DEC-007"]);
    book.apply(TodoOp::NotNow { id: "DEC-007".into(), until_ms: NOW + 10 }, &you(), &ctx()).unwrap();
    assert_eq!((ids(book.intake(NOW)).len(), ids(book.intake(NOW + 10)).len()), (0, 1));
    // A step in review is the agents' business, unless it is one to show.
    for (id, pr) in [("DEC-003", None), ("DEC-004", Some("https://github.com/o/r/pull/9".to_owned()))] {
        book.apply(TodoOp::Submit { id: id.into(), pr, summary: None, proof: Vec::new() }, &agent("s1"), &ctx()).unwrap();
    }
    let waits = |book: &TodoBook| book.needs_you(NOW, |_| false).iter().map(|n| n.todo.id.clone()).collect::<Vec<_>>();
    assert_eq!(waits(&book), ["DEC-003"]);
    book.apply(TodoOp::Update(Box::new(TodoUpdate { id: "DEC-004".into(), lane: Some(Lane::Show), ..Default::default() })), &you(), &ctx()).unwrap();
    assert_eq!(waits(&book).len(), 2);
    let cards = |shown| book.board_view("decomps", shown).unwrap().columns.iter().map(|c| c.count).sum::<usize>();
    assert!(cards(Shown::Steps) < cards(Shown::All));
    // The Markdown mirror keeps the level.
    let mut copy = TodoBook::default();
    add_board(&mut copy, "Decomps", None, None, &[]);
    copy.apply(TodoOp::Import { board: "decomps".into(), prefix: None, text: mirror_markdown(&book) }, &you(), &ctx()).unwrap();
    assert_eq!(copy.todo("DEC-003").unwrap().level, Level::Request);
}

#[test]
fn quiet_steps_go_to_the_archive() {
    const DAY: u64 = 86_400_000;
    let mut book = book();
    add(&mut book, at(Level::Request, "R", None), &you()).unwrap(); // 1: a request
    for title in ["Quiet", "Claimed", "Blocked", "Parent", "Started"] {
        add(&mut book, at(Level::Step, title, None), &you()).unwrap(); // 2 to 6
    }
    add(&mut book, at(Level::Step, "Child", Some("DEC-005")), &you()).unwrap(); // 7
    book.apply(TodoOp::Claim { id: "DEC-003".into(), force: false, session: None }, &agent("s1"), &ctx()).unwrap();
    book.apply(TodoOp::Move { id: "DEC-003".into(), status: Some(Status::Todo), board: None, after: None, before: None, rank: None }, &you(), &ctx()).unwrap();
    book.apply(TodoOp::Update(Box::new(TodoUpdate { id: "DEC-004".into(), blocked: Some("waits".into()), ..Default::default() })), &you(), &ctx()).unwrap();
    book.apply(TodoOp::Move { id: "DEC-006".into(), status: Some(Status::InProgress), board: None, after: None, before: None, rank: None }, &you(), &ctx()).unwrap();
    let (rev, updated) = (book.rev, book.todo("DEC-002").unwrap().updated_ms);
    assert_eq!(book.archive(NOW + 14 * DAY - 1, |_| ARCHIVE_DAYS), 0);
    assert_eq!(book.rev, rev, "nothing to do: no new book");
    assert_eq!(book.archive(NOW + 14 * DAY, |_| ARCHIVE_DAYS), 2);
    let archived: Vec<&str> = book.todos.iter().filter(|t| t.archived_ms.is_some()).map(|t| t.id.as_str()).collect();
    assert_eq!(archived, ["DEC-002", "DEC-007"], "the parent of an open child stays");
    assert_eq!((book.rev, book.todo("DEC-002").unwrap().updated_ms), (rev + 1, updated));
    assert_eq!(book.archive(NOW + 14 * DAY, |_| ARCHIVE_DAYS), 1, "then the parent, whose child is archived");
    book.apply(TodoOp::Note { id: "DEC-002".into(), text: "Still wanted".into() }, &you(), &ctx()).unwrap();
    assert_eq!(book.todo("DEC-002").unwrap().archived_ms, None, "a change brings it back");
}

/// Everybody who is not surely the person.
fn others() -> Vec<(Actor, Ctx)> {
    let quiet = Ctx { via: Via::Command { as_me: false }, ..ctx() };
    // Owner decision 2026-12-31: a named command may decide; service input may not.
    vec![(agent("s1"), ctx()), (bot(), ctx()), (you(), quiet.clone()), (agent("s1"), Ctx { nameless: true, ..quiet }), (bot(), Ctx { via: Via::Service, ..ctx() })]
}

/// A goal (1), a request under it (2), a step under that (3), a proposed
/// request (4), a loose step (5), a done request (6), a canceled request (7).
fn chain() -> TodoBook {
    let mut book = book();
    add(&mut book, NewTodo { done_when: vec!["Runs".into()], ..at(Level::Goal, "G", None) }, &you()).unwrap();
    add(&mut book, NewTodo { checklist: vec!["one".into()], ..at(Level::Request, "R", Some("DEC-001")) }, &you()).unwrap();
    add(&mut book, at(Level::Step, "S", Some("DEC-002")), &you()).unwrap();
    add(&mut book, at(Level::Request, "P", None), &agent("s2")).unwrap();
    add(&mut book, at(Level::Step, "L", None), &you()).unwrap();
    for (n, title) in [(6, "D"), (7, "C")] {
        add(&mut book, at(Level::Request, title, None), &you()).unwrap();
        let id = format_id("DEC", n);
        book.apply(if n == 6 { TodoOp::Done { id, note: None, proof: vec![] } } else { TodoOp::Cancel { id, reason: None, resolution: None } }, &you(), &ctx()).unwrap();
    }
    book
}

/// The people's list: every goal and request that is accepted, with what
/// only a person may change about it.
fn peoples(book: &TodoBook) -> Vec<String> {
    let mut list: Vec<_> = book.todos.iter().filter(|t| t.level != Level::Step && t.status != Status::Proposed).map(|t| format!("{:?}", (&t.id, &t.title, t.level, t.status.closed(), &t.verdict, &t.parent, &t.rank, &t.board))).collect();
    list.sort();
    list
}

#[test]
fn no_operation_lets_others_touch_the_peoples_list() {
    let id = |n: u32| format_id("DEC", n);
    let mv = |n, status| TodoOp::Move { id: id(n), status, board: None, after: None, before: None, rank: None };
    let mut ops = vec![
        TodoOp::Import { board: "Decomps".into(), prefix: None, text: "- [ ] **DEC-090: [[DEC-090 - Mine]]** - (canvas: request)\n".into() },
        TodoOp::Import { board: "New".into(), prefix: None, text: "- [x] Mine - (canvas: goal)\n".into() },
        TodoOp::DeleteBoard { board: "Decomps".into(), with_todos: true },
        TodoOp::Merge { id: id(5), into: id(2) },
        TodoOp::Merge { id: id(2), into: id(1) },
        TodoOp::Merge { id: id(4), into: id(2) },
        TodoOp::Candidates { labels: vec![] },
        TodoOp::KeepSteps { ids: vec![id(3)] },
        TodoOp::DecideMany { ids: vec![id(4)], accept: true },
        TodoOp::DecideMany { ids: vec![id(4)], accept: false },
        TodoOp::Move { id: id(2), status: Some(Status::Todo), board: Some("Parser".into()), after: None, before: None, rank: None },
        TodoOp::Move { id: id(1), status: None, board: None, after: None, before: None, rank: Some("z".into()) },
        TodoOp::EditCheck { id: id(2), index: 0, text: "other".into() },
        TodoOp::RemoveCheck { id: id(2), index: 0 },
    ];
    for level in [Level::Goal, Level::Request, Level::Unknown] {
        ops.push(TodoOp::SetLevel { id: id(3), level });
        ops.push(TodoOp::SetLevel { id: id(5), level });
        ops.push(TodoOp::Add(Box::new(at(level, "Mine", None))));
        ops.push(TodoOp::Add(Box::new(NewTodo { status: Some(Status::Done), requested_by: Some(asked()), ..at(level, "Mine", None) })));
        ops.push(TodoOp::Add(Box::new(NewTodo { origin: Some(Origin::default()), ..at(level, "Mine", None) })));
    }
    for n in [1, 2, 4, 6, 7] {
        ops.extend([
            TodoOp::Accept { id: id(n), status: Some(Status::Todo) },
            TodoOp::Decline { id: id(n), reason: None },
            TodoOp::Done { id: id(n), note: None, proof: vec![proof("test:x")] },
            TodoOp::Cancel { id: id(n), reason: Some("x".into()), resolution: None },
            TodoOp::Reopen { id: id(n) },
            TodoOp::Delete { id: id(n) },
            TodoOp::Verdict { id: id(n), verdict: VerdictKind::Good, comment: None, rev: None },
            TodoOp::Verdict { id: id(n), verdict: VerdictKind::NotRight, comment: Some("x".into()), rev: None },
            TodoOp::SetLevel { id: id(n), level: Level::Step },
            TodoOp::NotNow { id: id(n), until_ms: NOW + 1 },
            mv(n, Some(Status::Done)),
            mv(n, Some(Status::Canceled)),
        ]);
        for update in [TodoUpdate { title: Some("T".into()), ..Default::default() }, TodoUpdate { parent: Some(String::new()), ..Default::default() }, TodoUpdate { done_when: Some(vec![]), ..Default::default() }, TodoUpdate { round: Some("r".into()), ..Default::default() }] {
            ops.push(TodoOp::Update(Box::new(TodoUpdate { id: id(n), ..update })));
        }
    }
    for n in [4, 6, 7] {
        ops.push(mv(n, Some(Status::Todo)));
    }
    let start = chain();
    for (actor, ctx) in others() {
        for op in &ops {
            let mut book = start.clone();
            let result = book.apply(op.clone(), &actor, &ctx);
            assert_eq!(peoples(&book), peoples(&start), "{actor:?} {:?} {op:?}", ctx.via);
            assert_eq!(status(&book, "DEC-004"), Status::Proposed, "{actor:?} {op:?}");
            if result.is_ok() {
                // What goes through is a proposal, a proposer's own wording of one, or a move to where it is.
                let stays = matches!(op, TodoOp::Move { id, status: Some(s), .. } if status(&start, id) == *s);
                assert!(stays || matches!(op, TodoOp::Add(_)) || op.todo_id() == Some("DEC-004") && matches!(op, TodoOp::Update(_)), "{actor:?} {:?} {op:?}", ctx.via);
            }
        }
        // The same through the way that applies several at once.
        let mut book = start.clone();
        assert!(book.apply_once("k", vec![TodoOp::Note { id: id(2), text: "x".into() }, TodoOp::Done { id: id(2), note: None, proof: vec![proof("test:x")] }], &actor, &ctx).is_err());
        assert_eq!(book, start);
    }
    // The person may, from a window and with --as-me.
    for via in [Via::Window, Via::Command { as_me: true }] {
        let mut book = start.clone();
        book.apply(TodoOp::Verdict { id: id(2), verdict: VerdictKind::Good, comment: None, rev: None }, &you(), &Ctx { via, ..ctx() }).unwrap();
        book.apply(TodoOp::Accept { id: id(4), status: None }, &you(), &Ctx { via, ..ctx() }).unwrap();
    }
}

/// "Good" says that the work is right. That is no merge.
#[test]
fn good_for_a_step_with_an_open_pull_request_waits_for_the_merge() {
    let mut start = chain();
    let step = start.todos.iter().position(|t| t.level == Level::Step && t.status.open()).unwrap();
    let n = start.todos[step].id.clone();
    start.todos[step].lane = Some(Lane::Show);
    start.todos[step].links.push(Link { kind: LinkKind::Pr, target: "https://github.com/octo/paint/pull/5".into(), title: String::new() });
    start.apply(TodoOp::Submit { id: n.clone(), pr: None, summary: None, proof: Vec::new() }, &bot(), &ctx()).unwrap();
    let rev = start.todo(&n).unwrap().rev;
    let one = || TodoOp::Verdict { id: n.clone(), verdict: VerdictKind::Good, comment: None, rev: None };
    let window = Ctx { via: Via::Window, ..ctx() };
    // The page and the phone, the terminal and a command, and one for many.
    let ways = [(one(), window.clone()), (one(), Ctx { via: Via::Command { as_me: true }, ..ctx() }), (TodoOp::GoodMany { todos: vec![Seen { id: n.clone(), rev }] }, window.clone())];
    for (op, way) in ways {
        let mut book = start.clone();
        let applied = book.apply(op.clone(), &you(), &way).unwrap();
        let todo = book.todo(&n).unwrap();
        assert_eq!((todo.status, todo.verdict.as_ref().map(|v| v.kind), book.waits_for_verdict(todo)), (Status::InReview, Some(VerdictKind::Good), false), "{op:?}");
        assert!(applied.events.iter().all(|e| e.kind != "todo.done") && !book.stuck().iter().any(|t| t.id == n));
        // The merge closes it, as the service says it.
        let merged = Ctx { via: Via::Service, facts: Facts { merged: ["github.com/octo/paint#5".to_owned()].into(), ..Facts::default() }, ..ctx() };
        let mut later = book.clone();
        later.apply(TodoOp::Done { id: n.clone(), note: None, proof: vec![proof("https://github.com/octo/paint/pull/5")] }, &bot(), &merged).unwrap();
        assert_eq!(later.todo(&n).unwrap().status, Status::Done);
        // One that was merged before is done at once.
        let mut known = start.clone();
        known.apply(op, &you(), &Ctx { facts: merged.facts.clone(), ..way }).unwrap();
        assert_eq!((known.todo(&n).unwrap().status, known.todo(&n).unwrap().pending_prs().len()), (Status::Done, 0));
        // And a person can still close it.
        book.apply(TodoOp::Cancel { id: n.clone(), reason: None, resolution: None }, &you(), &window).unwrap();
        assert!(book.todo(&n).unwrap().status.closed());
    }
}

#[test]
fn others_still_do_the_work_on_a_request() {
    let mut book = chain();
    let s1 = agent("s1");
    for op in [
        TodoOp::Claim { id: "DEC-002".into(), force: false, session: None },
        TodoOp::Note { id: "DEC-002".into(), text: "x".into() },
        TodoOp::Check { id: "DEC-002".into(), index: 0, done: true },
        TodoOp::Update(Box::new(TodoUpdate { id: "DEC-002".into(), try_it: Some("Open it".into()), blocked: Some("waits".into()), ..Default::default() })),
        TodoOp::AddProof { id: "DEC-002".into(), proof: proof("test:x") },
        TodoOp::Submit { id: "DEC-002".into(), pr: None, summary: None, proof: Vec::new() },
    ] {
        let word = op.word();
        book.apply(op, &s1, &ctx()).unwrap_or_else(|e| panic!("{word}: {e}"));
    }
    assert_eq!((status(&book, "DEC-002"), book.todo("DEC-002").unwrap().try_it.as_deref()), (Status::InReview, Some("Open it")));
    // A step keeps a parent, and a lane that shows it to the person.
    let update = |u: TodoUpdate| TodoOp::Update(Box::new(TodoUpdate { id: "DEC-003".into(), ..u }));
    assert!(book.apply(update(TodoUpdate { parent: Some("none".into()), ..Default::default() }), &s1, &ctx()).unwrap_err().contains("parent"));
    book.apply(update(TodoUpdate { lane: Some(Lane::Show), ..Default::default() }), &s1, &ctx()).unwrap();
    assert!(book.apply(update(TodoUpdate { lane: Some(Lane::Do), ..Default::default() }), &s1, &ctx()).unwrap_err().contains("less say"));
    book.apply(TodoOp::Done { id: "DEC-003".into(), note: None, proof: vec![proof("test:x")] }, &s1, &ctx()).unwrap();
    assert_eq!(status(&book, "DEC-003"), Status::InReview, "a step to show is the person's to judge");
}

#[test]
fn an_old_book_becomes_steps_and_the_person_lifts_some() {
    let mut book: TodoBook = serde_json::from_str(r#"{"boards":[{"id":"b","name":"B","prefix":"BB"}],"todos":[
        {"id":"BB-001","board":"b","title":"Old","status":"backlog","labels":["owner"],"updated_ms":5,"created_by":{"kind":"human"}},
        {"id":"BB-002","board":"b","title":"Done","status":"done","labels":["owner"]},
        {"id":"BB-003","board":"b","title":"Other","status":"todo","labels":["owner"]}]}"#).unwrap();
    assert_eq!(book.version, 1, "no version: the first one");
    let created = book.todos[0].created_by.clone();
    book.migrate(NOW);
    assert_eq!((book.version, book.todos[0].level, &book.todos[0].created_by, book.todos[0].updated_ms), (2, Level::Step, &created, 5));
    assert_eq!(book.archive(NOW + 1, |_| ARCHIVE_DAYS), 0, "the clock starts at the migration");
    assert!(book.candidates().is_empty(), "none before the person gives labels");
    let labels = TodoOp::Candidates { labels: vec!["Owner".into()] };
    assert!(book.apply(labels.clone(), &agent("s1"), &ctx()).is_err());
    book.apply(labels, &you(), &ctx()).unwrap();
    assert_eq!(book.candidates().len(), 2, "open ones only");
    book.apply(TodoOp::SetLevel { id: "BB-001".into(), level: Level::Request }, &you(), &ctx()).unwrap();
    book.apply(TodoOp::KeepSteps { ids: vec!["BB-003".into()] }, &you(), &ctx()).unwrap();
    assert!(book.candidates().is_empty());
    let once = book.clone();
    book.migrate(NOW + 9);
    assert_eq!(book, once, "a migrated book stays as it is");
}

#[test]
fn only_the_service_follows_a_ticket() {
    let mut book = book();
    let service = Ctx { via: Via::Service, ..ctx() };
    book.apply(TodoOp::Add(Box::new(NewTodo { board: "Decomps".into(), title: "Ask".into(), level: Some(Level::Request), ..Default::default() })), &you(), &ctx()).unwrap();
    let id = book.todos.last().unwrap().id.clone();
    let origin = |key: &str, uid: &str, new_text| Origin { source: "s".into(), key: key.into(), uid: uid.into(), new_text, ..Default::default() };
    let change = |origin: Option<Origin>, suggestion: Option<Suggestion>| TodoOp::SourceChanged { id: id.clone(), origin, suggestion };
    let bot = Actor::bot("Atelier");
    assert!(book.apply(change(Some(origin("4", "", false)), None), &you(), &ctx()).unwrap_err().contains("only Atelier"));
    book.apply(change(Some(origin("4", "", false)), None), &bot, &service).unwrap();
    book.apply(change(Some(origin("4", "u4", false)), None), &bot, &service).unwrap();
    for other in [origin("5", "u4", false), origin("4", "u5", false), origin("4", "", false)] {
        assert!(book.apply(change(Some(other), None), &bot, &service).unwrap_err().contains("another ticket"));
    }
    // It has nothing to say about the words, and it is no work on the todo.
    book.todos.last_mut().unwrap().archived_ms = Some(7);
    let old = book.todo(&id).unwrap().clone();
    let later = Ctx { now: NOW + 9, ..service.clone() };
    for _ in 0..2 {
        book.apply(change(Some(origin("4", "u4", true)), Some(Suggestion::default())), &bot, &later).unwrap();
    }
    let new = book.todo(&id).unwrap().clone();
    assert_eq!((new.log.len(), new.rev), (old.log.len() + 1, book.rev), "said once");
    assert!(new.log.last().unwrap().text.contains("a new text at its source"));
    assert_eq!(new.origin, Some(origin("4", "u4", true)));
    assert_eq!(Todo { origin: old.origin.clone(), log: old.log.clone(), suggestion: None, rev: old.rev, ..new }, old);
    // Words in the operation of an older program are not read.
    let text = format!(r#"{{"op":"source_changed","id":"{id}","title":"New words","body":"New words"}}"#);
    book.apply(serde_json::from_str(&text).unwrap(), &bot, &later).unwrap();
    assert!(!serde_json::to_string(&book).unwrap().contains("New words"));
    // Where the person made another level of it, the link stays and follows.
    book.todos.last_mut().unwrap().level = Level::Step;
    book.apply(change(Some(origin("4", "u4", false)), None), &bot, &later).unwrap();
    assert!(book.apply(change(None, Some(Suggestion::default())), &bot, &later).is_err());
}
