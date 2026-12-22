//! Tests of goals, requests and steps: who may do what with them, their
//! lists, the archive and the migration of an old book.

use super::*;

fn at(level: Level, title: &str, parent: Option<&str>) -> NewTodo {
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
