//! Tests of the four views: the tab bar, People, Intake and Sources.

use canvas_model::todos::{Level, Link, LinkKind, Migration, Origin, Suggestion, TicketState, Todo, TodoUpdate, VerdictKind};
use canvas_model::works::RoundSummary;
use canvas_model::works::ask::{AskKind, NewAsk};
use canvas_model::works::sources::{SourceOp, SourceState, SourceSummary};

use super::*;

/// The whole screen as text.
fn text(buf: &Buffer) -> String {
    row_text(buf, buf.area)
}

/// A letter or a digit typed while the main area has the keyboard.
fn press(app: &mut App, c: char) {
    if app.modals.is_empty() {
        app.set_focus(Focus::Canvas);
    }
    key(app, KeyCode::Char(c));
}

/// The demo canvas with `book` as the service's, on People, drawn once.
fn with_book(book: TodoBook) -> Rig {
    let mut rig = rig(crate::demo::demo_doc("."), false);
    rig.app.bus.todos = Some(book);
    rig.app.switch_space(Space::Tasks);
    render(&mut rig.app, W, 50);
    rig
}

/// Goal G > R1 (in review); R2, recorded by an agent for "Sam", has no goal;
/// R3 is in round r1; a step with a label; an archived request; a proposed
/// step "Idea".
fn people_book() -> TodoBook {
    let mut book = TodoBook::default();
    let (you, bot, ctx) = (Actor::human(), Actor::agent("s9", "Listener"), Ctx::at(1_000));
    book.apply(TodoOp::AddBoard { name: "Board".into(), prefix: Some("BRD".into()), parent: None, groups: vec![], x: None, y: None }, &you, &ctx).unwrap();
    let new = |title: &str, level: Level| NewTodo { board: "Board".into(), title: title.into(), level: Some(level), ..Default::default() };
    let mut add = |new: NewTodo, by: &Actor| book.apply(TodoOp::Add(Box::new(new)), by, &ctx).unwrap().created.unwrap();
    let goal = add(new("G", Level::Goal), &you);
    let one = add(NewTodo { parent: Some(goal), status: Some(Status::InReview), ..new("R1", Level::Request) }, &you);
    let two = add(new("R2", Level::Request), &you);
    add(NewTodo { round: Some("r1".into()), ..new("R3", Level::Request) }, &you);
    add(NewTodo { parent: Some(one), labels: vec!["owner".into()], ..new("Old step", Level::Step) }, &you);
    let old = add(new("Old request", Level::Request), &you);
    add(NewTodo { propose: true, why: Some("Saves time".into()), ..new("Idea", Level::Step) }, &bot);
    for todo in &mut book.todos {
        if todo.id == two {
            todo.created_by = bot.clone();
            todo.requested_by = Some(canvas_model::todos::RequestedBy { person: "Sam".into(), source: "chat".into(), link: "https://chat.example/1".into(), words: "Please".into(), ..Default::default() });
        } else if todo.id == old {
            todo.archived_ms = Some(2_000);
        }
    }
    book
}

/// Selects the row of the todo with this title.
fn select(app: &mut App, title: &str) {
    let id = book(app).unwrap().todos.iter().find(|t| t.title == title).unwrap().id.clone();
    super::super::views::pick(app, Pick::Todo(id), false);
}

fn submit_prompt(app: &mut App, words: &str) {
    assert!(matches!(app.modals.last(), Some(Modal::Tasks(d)) if matches!(**d, Dialog::Prompt(_))), "a prompt is open");
    typed(app, words);
    key(app, KeyCode::Enter);
}

fn submit_form(app: &mut App, title: &str) {
    assert!(matches!(app.modals.last(), Some(Modal::Tasks(d)) if matches!(**d, Dialog::NewTodo(_))), "the form is open");
    typed(app, title);
    key(app, KeyCode::Enter);
    assert!(app.modals.is_empty());
}

/// Answers the dialog that is open, if any: a reason, or the first of a list.
fn finish_dialog(app: &mut App) {
    match app.modals.last() {
        Some(Modal::Tasks(d)) if matches!(**d, Dialog::Prompt(_)) => submit_prompt(app, "Not needed"),
        Some(_) => key(app, KeyCode::Enter),
        None => {}
    }
    assert!(app.modals.is_empty());
}

/// The operations sent since the last call.
fn sent_ops(rig: &Rig) -> Vec<TodoOp> {
    ops(&rig.sent).into_iter().map(|op| serde_json::from_value(op).unwrap()).collect()
}

/// The source operations sent since the last call.
fn sent_sources(rig: &Rig) -> Vec<(String, SourceOp)> {
    rig.sent
        .try_iter()
        .filter_map(|m| if let ClientMsg::Bus { json } = m { serde_json::from_str::<serde_json::Value>(&json).ok() } else { None })
        .filter(|v| v["action"] == "sources")
        .map(|v| (v["request"].as_str().unwrap().to_owned(), serde_json::from_value(v["op"].clone()).unwrap()))
        .collect()
}

#[test]
fn tasks_opens_on_people_and_keys_switch() {
    let mut rig = served();
    assert_eq!(rig.app.tasks.view, View::People);
    for (key, view) in [('2', View::Agents), ('3', View::Intake), ('4', View::Sources), ('1', View::People)] {
        press(&mut rig.app, key);
        render(&mut rig.app, W, 50);
        assert_eq!(rig.app.tasks.view, view);
    }
    assert!(rig.sent.try_recv().is_err(), "looking changes nothing");
}

#[test]
fn a_todo_opens_where_it_lives() {
    let mut rig = served();
    let book = rig.app.bus.todos.clone().unwrap();
    let find = |f: &dyn Fn(&Todo) -> bool| book.todos.iter().find(|t| f(t)).unwrap().id.clone();
    for (id, view) in [
        (find(&|t| t.level == Level::Goal), View::People),
        (find(&|t| t.level == Level::Step && t.status == Status::Todo), View::Agents),
        (find(&|t| t.status == Status::Proposed), View::Intake),
    ] {
        rig.app.navigate(Space::Tasks, NavTarget::Todo(id.clone()));
        assert_eq!((rig.app.tasks.view, rig.app.tasks.selected.as_deref()), (view, Some(id.as_str())));
    }
}

#[test]
fn the_board_shows_steps_and_finds_those_without_a_parent() {
    let mut rig = served();
    run(&mut rig.app, Action::Show(View::Agents));
    render(&mut rig.app, W, 50);
    let book = rig.app.bus.todos.clone().unwrap();
    let request = book.todos.iter().find(|t| t.level == Level::Request).unwrap();
    assert!(rig.app.tasks.scene.card(&request.id).is_none());
    let orphan = book.orphans()[0].id.clone();
    run(&mut rig.app, Action::Orphans(true));
    render(&mut rig.app, W, 50);
    assert!(rig.app.tasks.scene.card(&orphan).is_some());
    let area = rig.app.layout.canvas;
    assert!(board_at(&rig.app, area.x + 5, area.y + 5));
    run(&mut rig.app, Action::Show(View::People));
    assert!(!board_at(&rig.app, area.x + 5, area.y + 5), "a trackpad scrolls a list, it does not pan the hidden board");
}

#[test]
fn the_board_finds_steps_in_review_that_wait_for_nobody() {
    let mut rig = served();
    let book = rig.app.bus.todos.as_mut().unwrap();
    let ids: Vec<String> = book.todos.iter().filter(|t| t.level == Level::Step && t.status == Status::Todo).map(|t| t.id.clone()).take(2).collect();
    book.todos.iter_mut().find(|t| t.id == ids[0]).unwrap().status = Status::InReview;
    run(&mut rig.app, Action::Show(View::Agents));
    // In words on a wide screen, short on a small one, and never left out.
    for (width, words) in [(340, "1 step in review waits for nobody"), (260, "1 stuck"), (200, "1 stuck"), (150, "1 stuck")] {
        let shown = text(&render(&mut rig.app, width, 50));
        assert!(shown.contains(words), "{width}: {shown}");
    }
    run(&mut rig.app, Action::Stuck(true));
    render(&mut rig.app, 200, 50);
    assert!(rig.app.tasks.scene.card(&ids[0]).is_some() && rig.app.tasks.scene.card(&ids[1]).is_none());
}

#[test]
fn an_older_service_keeps_the_old_screen() {
    let mut rig = served();
    let book = rig.app.bus.todos.as_mut().unwrap();
    book.version = 1;
    let request = book.todos.iter().find(|t| t.level == Level::Request && t.status.open()).unwrap().id.clone();
    let shown = text(&render(&mut rig.app, W, 50));
    assert!(!shown.contains("1 People") && rig.app.tasks.scene.card(&request).is_some());
}

#[test]
fn people_lists_rounds_goals_and_requests() {
    // goal G > R1; R2 has no goal; R3 is in round r1; a step, a proposal and an archived todo stay out.
    let book = people_book();
    let rounds = [RoundSummary { id: "r1".into(), label: "Review 7".into(), ..Default::default() }];
    let rows = people::rows(&book, &rounds);
    let id = |title: &str| book.todos.iter().find(|t| t.title == title).unwrap().id.clone();
    assert_eq!(rows, [
        people::Row::Round { id: "r1".into(), label: "Review 7".into(), open: 1 }, people::Row::Request(id("R3")),
        people::Row::Goal(id("G")), people::Row::Request(id("R1")),
        people::Row::NoGoal, people::Row::Request(id("R2")),
    ]);
    assert_eq!(people::rows(&TodoBook::default(), &[]), []);
}

#[test]
fn a_tasks_verdict_identifies_the_revision_the_person_saw() {
    for key in ['a', 'x'] {
        let mut rig = with_book(people_book());
        select(&mut rig.app, "R1");
        let seen = book(&rig.app).unwrap().todos.iter().find(|t| t.title == "R1").unwrap().rev;
        press(&mut rig.app, key);
        if key == 'x' {
            submit_prompt(&mut rig.app, "Too dark");
        }
        assert!(matches!(&sent_ops(&rig)[..], [TodoOp::Verdict { rev: Some(rev), .. }] if *rev == seen), "{key}");
    }
}

#[test]
fn accept_and_not_right_send_a_verdict() {
    let mut rig = with_book(people_book());
    select(&mut rig.app, "R1");
    press(&mut rig.app, 'x');
    submit_prompt(&mut rig.app, "  ");
    assert!(sent_ops(&rig).is_empty(), "it asks what is not right");
    submit_prompt(&mut rig.app, "Too dark");
    assert!(matches!(&sent_ops(&rig)[..], [TodoOp::Verdict { verdict: VerdictKind::NotRight, comment: Some(c), .. }] if c == "Too dark"));
    press(&mut rig.app, 'a');
    assert!(matches!(&sent_ops(&rig)[..], [TodoOp::Verdict { verdict: VerdictKind::Good, .. }]));
}

#[test]
fn a_new_todo_here_is_a_request_under_the_goal() {
    let mut rig = with_book(people_book());
    select(&mut rig.app, "G");
    press(&mut rig.app, 'n');
    submit_form(&mut rig.app, "Faster");
    assert!(matches!(&sent_ops(&rig)[..], [TodoOp::Add(new)] if new.level == Some(Level::Request) && new.parent.is_some()));
}

#[test]
fn an_agents_words_are_marked() {
    let mut rig = with_book(people_book()); // R2 was recorded by an agent for "Sam"
    let shown = text(&render(&mut rig.app, 120, 40));
    assert!(shown.contains("Sam") && shown.contains("recorded by"));
    assert!(text(&render(&mut rig.app, 60, 20)).contains("R1"), "narrow: titles stay readable");
}

#[test]
fn intake_answers_a_proposal_in_four_ways() {
    for (key, check) in [
        ('a', (|op| matches!(op, TodoOp::Accept { .. })) as fn(&TodoOp) -> bool),
        ('l', |op| matches!(op, TodoOp::NotNow { .. })),
        ('d', |op| matches!(op, TodoOp::Decline { .. })),
        ('m', |op| matches!(op, TodoOp::Merge { .. })),
    ] {
        let mut rig = with_book(people_book()); // one proposal, "Idea"
        run(&mut rig.app, Action::Show(View::Intake));
        select(&mut rig.app, "Idea");
        press(&mut rig.app, key);
        finish_dialog(&mut rig.app); // decline: a reason; merge: the first request in the list
        let ops = sent_ops(&rig);
        assert!(ops.len() == 1 && check(&ops[0]), "{key}: {ops:?}");
        let shown = render(&mut rig.app, W, 40);
        assert!(!row_text(&shown, rig.app.tasks.body_rect).contains("Idea"), "{key}: it leaves the list");
    }
}

#[test]
fn one_question_answers_the_proposals_of_the_list() {
    let mut book = people_book(); // one proposal, "Idea" of Listener
    let night = Actor::agent("s8", "Night shift");
    for n in 1..=29 {
        let why = Some("The owner said it".into());
        book.apply(TodoOp::Add(Box::new(NewTodo { board: "Board".into(), title: format!("Note {n}"), level: Some(Level::Request), propose: true, why, ..Default::default() })), &night, &Ctx::at(2_000)).unwrap();
    }
    let titles = |app: &App, status: Status| super::book(app).unwrap().todos.iter().filter(|t| t.status == status && t.created_by.is_agent() && t.title != "R2").count();
    for (letter, accept, word) in [('t', true, "Accept"), ('x', false, "Decline")] {
        let mut rig = with_book(book.clone());
        run(&mut rig.app, Action::Show(View::Intake));
        assert!(text(&render(&mut rig.app, W, 50)).contains("Accept these 30… (T)"));
        // The filter knows who wrote them down: the idea of the other session stays out.
        rig.app.tasks.filter = crate::dialogs::TextInput::new("night");
        let shown = text(&render(&mut rig.app, W, 50));
        assert!(shown.contains("Accept these 29… (T)") && shown.contains("Decline these 29… (X)") && !shown.contains("Idea"), "{shown}");
        press(&mut rig.app, letter);
        let shown = text(&render(&mut rig.app, W, 50));
        for part in [format!("{word} 29 proposals?").as_str(), "Note 1", "Note 2", "Note 3", "and 26 more", "“night”"] {
            assert!(shown.contains(part), "{part} in\n{shown}");
        }
        // Cancel is chosen.
        key(&mut rig.app, KeyCode::Enter);
        assert!(rig.app.modals.is_empty() && sent_ops(&rig).is_empty());
        press(&mut rig.app, letter);
        key(&mut rig.app, KeyCode::Left);
        key(&mut rig.app, KeyCode::Enter);
        let sent = sent_ops(&rig);
        assert!(matches!(&sent[..], [TodoOp::DecideMany { ids, accept: yes }] if ids.len() == 29 && *yes == accept), "{sent:?}");
        assert_eq!((titles(&rig.app, if accept { Status::Backlog } else { Status::Canceled }), titles(&rig.app, Status::Proposed)), (29, 1));
        press(&mut rig.app, letter);
        assert!(rig.app.modals.is_empty(), "nothing of the filter is left");
    }
}

#[test]
fn what_a_command_wrote_is_accepted_from_its_details() {
    let mut book = people_book();
    let id = book.todos.iter().find(|t| t.title == "R3").unwrap().id.clone();
    let mut rig = with_book(book.clone());
    run(&mut rig.app, Action::Select(id.clone()));
    assert!(!detail_text(&mut rig).contains("Accept as mine"));
    book.todos.iter_mut().find(|t| t.id == id).unwrap().by_command = true;
    let mut rig = with_book(book);
    run(&mut rig.app, Action::Select(id.clone()));
    assert!(detail_text(&mut rig).contains("Accept as mine"));
    run(&mut rig.app, Action::Op(Box::new(TodoOp::Accept { id: id.clone(), status: None })));
    assert!(!todo(&rig.app, &id).by_command && !detail_text(&mut rig).contains("Accept as mine"));
}

#[test]
fn an_old_books_steps_are_lifted_from_one_list() {
    let mut book = people_book();
    book.migration = Some(Migration { ms: 1, ..Default::default() });
    let mut rig = with_book(book);
    run(&mut rig.app, Action::Show(View::Intake));
    assert!(text(&render(&mut rig.app, W, 40)).contains("Which old todos are yours?"));
    run(&mut rig.app, Action::Op(Box::new(TodoOp::Candidates { labels: vec!["owner".into()] })));
    let shown = text(&render(&mut rig.app, W, 40));
    assert!(shown.contains("Lift to request") && shown.contains("Leave all as steps"));
}

#[test]
fn sources_says_what_is_connected() {
    let mut rig = with_book(people_book());
    run(&mut rig.app, Action::Show(View::Sources));
    assert!(text(&render(&mut rig.app, W, 40)).contains("No source is connected"));
    rig.app.bus.sources = Some(vec![SourceSummary { id: "s".into(), name: "Team chat".into(), kind: "chat".into(), state: SourceState::Failed, error: "not signed in".into(), ..Default::default() }]);
    let shown = text(&render(&mut rig.app, W, 40));
    assert!(shown.contains("! failed") && shown.contains("not signed in"), "a word and a glyph, not only a colour");
}

fn demo_source() -> SourceSummary {
    SourceSummary { id: "s".into(), name: "Issues".into(), kind: "github".into(), state: SourceState::Ok, items: 2, ..Default::default() }
}

#[test]
fn a_source_is_connected_checked_and_changed_from_its_buttons() {
    let mut rig = with_book(people_book());
    run(&mut rig.app, Action::Show(View::Sources));
    // An older service cannot: it says so and sends nothing.
    press(&mut rig.app, 'c');
    assert!(rig.app.modals.is_empty() && rig.app.notice.as_ref().is_some_and(|n| n.error));
    rig.app.bus.sources = Some(vec![]);
    let shown = text(&render(&mut rig.app, W, 40));
    assert!(shown.contains("To connect one") && shown.contains("Connect…"));
    press(&mut rig.app, 'c');
    key(&mut rig.app, KeyCode::Enter);
    assert!(!rig.app.modals.is_empty() && sent_sources(&rig).is_empty(), "it says what is missing");
    typed(&mut rig.app, "GitHub");
    key(&mut rig.app, KeyCode::Tab);
    typed(&mut rig.app, "o/r");
    key(&mut rig.app, KeyCode::Enter);
    let sent = sent_sources(&rig);
    assert!(rig.app.modals.is_empty());
    assert_eq!(sent[0].1, SourceOp::Connect { kind: "github".into(), name: "o/r".into(), target: "o/r".into(), board: book(&rig.app).unwrap().boards[0].id.clone() });
    // The answer to it is shown, another's is not.
    let answer = |request: &str| serde_json::json!({ "kind": "answer", "request": request, "ok": false, "message": "no such repository" }).to_string();
    rig.app.notice = None;
    answered(&mut rig.app, &answer("other"));
    assert!(rig.app.notice.is_none());
    answered(&mut rig.app, &answer(&sent[0].0));
    assert!(rig.app.notice.as_ref().is_some_and(|n| n.error && n.text.contains("no such repository")));
    // One connected: each button and its key.
    rig.app.bus.sources = Some(vec![demo_source()]);
    let shown = text(&render(&mut rig.app, W, 40));
    for part in ["✓ up to date", "Check now", "Send back: off", "Sort: off", "Tickets"] {
        assert!(shown.contains(part), "{part} in\n{shown}");
    }
    press(&mut rig.app, 'k');
    press(&mut rig.app, 's');
    let id = || "s".to_owned();
    assert_eq!(sent_sources(&rig).into_iter().map(|s| s.1).collect::<Vec<_>>(), [SourceOp::CheckNow { source: id() }, SourceOp::SetSort { source: id(), on: true }]);
    // Send back writes where others read: it asks, and Cancel is chosen.
    press(&mut rig.app, 'b');
    key(&mut rig.app, KeyCode::Enter);
    assert!(sent_sources(&rig).is_empty() && rig.app.modals.is_empty());
    press(&mut rig.app, 'b');
    key(&mut rig.app, KeyCode::Left);
    key(&mut rig.app, KeyCode::Enter);
    assert_eq!(sent_sources(&rig)[0].1, SourceOp::SetWriteBack { source: id(), on: true });
}

/// A service whose chats have this file behind them.
struct ThisChat(canvas_model::works::ChatView);

impl crate::rpc::Backend for ThisChat {
    fn call(&self, request: crate::rpc::Request) -> anyhow::Result<crate::rpc::Response> {
        match request {
            crate::rpc::Request::SourceChat { .. } => Ok(crate::rpc::Response::SourceChat(Some(Box::new(self.0.clone())))),
            other => Err(anyhow::anyhow!("no {}", other.name())),
        }
    }
}

#[test]
fn a_chat_is_connected_named_tested_and_disconnected() {
    use canvas_model::works::{ChatOwner, ChatView};
    let mut rig = with_book(people_book());
    rig.app.bus.sources = Some(vec![]);
    run(&mut rig.app, Action::Show(View::Sources));
    press(&mut rig.app, 'h');
    key(&mut rig.app, KeyCode::Enter);
    assert!(!rig.app.modals.is_empty() && sent_sources(&rig).is_empty(), "it needs a name");
    typed(&mut rig.app, "Team chat");
    key(&mut rig.app, KeyCode::Enter);
    let board = book(&rig.app).unwrap().boards[0].id.clone();
    assert_eq!(sent_sources(&rig)[0].1, SourceOp::Connect { kind: "chat".into(), name: "Team chat".into(), target: String::new(), board: board.clone() });

    // It is there: its dialog opens by itself, once.
    let owner = |account: &str, at_once: bool, counts: bool| ChatOwner { account: account.into(), at_once, counts, counts_at_once: counts && at_once };
    let view = ChatView { group: "g1".into(), factory: "Paint".into(), path: "factory.yaml".into(), seen: "ab".into(), owners: vec![owner("42", true, true), owner("7", false, false)], waits: true, ..Default::default() };
    rig.app.backend = std::sync::Arc::new(ThisChat(view.clone()));
    let config = canvas_model::works::SourceConfig { id: "t".into(), kind: "chat".into(), name: "Team chat".into(), board, ..Default::default() };
    let snapshot = canvas_model::bus::Snapshot { todos: rig.app.bus.todos.clone(), sources: Some(vec![SourceSummary { id: "t".into(), name: "Team chat".into(), kind: "chat".into(), state: SourceState::Ok, chat: true, config, ..Default::default() }]), ..Default::default() };
    for _ in 0..2 {
        rig.app.on_bus(&serde_json::to_string(&snapshot).unwrap());
    }
    assert_eq!(rig.app.modals.len(), 1);
    receive_one(&mut rig);
    let shown = text(&render(&mut rig.app, W, 40));
    for part in ["connected · no message came yet", "factory Paint", "atelier intake add --source \"Team chat\"", "[x] accept at once", "✓ counts", "[ ] accept at once", "◆ after your approval", "agents can start", "Approve…", "Test message"] {
        assert!(shown.contains(part), "{part} in\n{shown}");
    }

    // A name is no account; then the third row, with its mark.
    for _ in 0..4 {
        key(&mut rig.app, KeyCode::Tab);
    }
    typed(&mut rig.app, "Ana Silva");
    key(&mut rig.app, KeyCode::Enter);
    assert!(sent_sources(&rig).is_empty() && text(&render(&mut rig.app, W, 40)).contains("not the name that it shows"));
    for _ in 0..9 {
        key(&mut rig.app, KeyCode::Backspace);
    }
    typed(&mut rig.app, "99");
    key(&mut rig.app, KeyCode::Tab);
    press(&mut rig.app, ' ');
    assert!(text(&render(&mut rig.app, W, 40)).contains("○ not saved"));
    key(&mut rig.app, KeyCode::Enter);
    let sent = sent_sources(&rig);
    let plain = |account: &str, at_once: bool| owner(account, at_once, false);
    assert_eq!(sent[0].1, SourceOp::SetOwners { source: "t".into(), seen: "ab".into(), owners: vec![plain("42", true), plain("7", false), plain("99", true)] });
    let answer = |request: &str, ok: bool, message: &str| serde_json::json!({ "kind": "answer", "request": request, "ok": ok, "message": message }).to_string();
    // Refused: what was typed stays, with why. Then it is written.
    answered(&mut rig.app, &answer(&sent[0].0, false, "The file changed"));
    let shown = text(&render(&mut rig.app, W, 40));
    assert!(shown.contains("The file changed") && shown.contains("99"), "{shown}");
    key(&mut rig.app, KeyCode::Enter);
    let sent = sent_sources(&rig);
    let new = ChatView { seen: "cd".into(), owners: [view.owners.clone(), vec![owner("99", true, false)]].concat(), ..view };
    rig.app.backend = std::sync::Arc::new(ThisChat(new));
    answered(&mut rig.app, &answer(&sent[0].0, true, "written"));
    receive_one(&mut rig);
    let shown = text(&render(&mut rig.app, W, 40));
    assert_eq!((shown.matches("◆ after your approval").count(), shown.contains("not saved")), (2, false), "{shown}");

    // Disconnect asks first, and Keep it is chosen.
    key(&mut rig.app, KeyCode::Esc);
    run(&mut rig.app, Action::RemoveSource("t".into()));
    assert!(text(&render(&mut rig.app, W, 40)).contains("leave the factory's file"));
    key(&mut rig.app, KeyCode::Enter);
    assert!(sent_sources(&rig).is_empty() && rig.app.modals.is_empty());
}

#[test]
fn a_chat_of_no_factory_names_no_account() {
    let mut rig = with_book(people_book());
    rig.app.bus.sources = Some(vec![SourceSummary { id: "t".into(), name: "Team chat".into(), state: SourceState::Ok, chat: true, last_ms: Some(1), ..Default::default() }]);
    rig.app.backend = std::sync::Arc::new(ThisChat(Default::default()));
    run(&mut rig.app, Action::Chat("t".into()));
    receive_one(&mut rig);
    let shown = text(&render(&mut rig.app, W, 40));
    assert!(shown.contains("belongs to no factory") && shown.contains("last message") && !shown.contains("Save accounts"), "{shown}");
    // The first button is the test.
    key(&mut rig.app, KeyCode::Enter);
    assert_eq!(sent_sources(&rig)[0].1, SourceOp::TestMessage { source: "t".into() });
    // Small windows keep the buttons.
    let shown = text(&render(&mut rig.app, 80, 20));
    assert!(shown.contains("Test message") && shown.contains("Close"), "{shown}");
}

/// A service that has these tickets.
struct TheseTickets(Vec<canvas_model::works::Ticket>);

impl crate::rpc::Backend for TheseTickets {
    fn call(&self, request: crate::rpc::Request) -> anyhow::Result<crate::rpc::Response> {
        match request {
            crate::rpc::Request::SourceTickets { .. } => Ok(crate::rpc::Response::SourceTickets(self.0.clone())),
            other => Err(anyhow::anyhow!("no {}", other.name())),
        }
    }
}

#[test]
fn a_first_read_is_no_empty_source_and_its_tickets_come_by_themselves() {
    let mut rig = with_book(people_book());
    let source = |first_read: bool, last_ms: Option<u64>, state: SourceState| SourceSummary { first_read, last_ms, state, items: 0, ..demo_source() };
    let came = |rig: &mut Rig, source: SourceSummary| {
        let snapshot = canvas_model::bus::Snapshot { todos: rig.app.bus.todos.clone(), sources: Some(vec![source]), ..Default::default() };
        rig.app.on_bus(&serde_json::to_string(&snapshot).unwrap());
    };
    rig.app.backend = std::sync::Arc::new(TheseTickets(Vec::new()));
    run(&mut rig.app, Action::Show(View::Sources));
    came(&mut rig, source(true, None, SourceState::Checking));
    run(&mut rig.app, Action::Tickets("s".into()));
    receive_one(&mut rig);
    let shown = text(&render(&mut rig.app, W, 40));
    assert!(shown.contains("first read in progress") && shown.contains("The first read is still in progress"), "{shown}");
    assert!(!shown.contains("No tickets") && !shown.contains("0 open"), "{shown}");
    came(&mut rig, source(true, None, SourceState::NoAccess));
    let shown = text(&render(&mut rig.app, W, 40));
    assert!(shown.contains("not read yet") && shown.contains("The first read did not end") && !shown.contains("in progress"), "{shown}");
    // The read ends: the list that shows is asked for again, without a key.
    let ticket = canvas_model::works::Ticket { key: "41".into(), title: "Paint the door".into(), ..Default::default() };
    rig.app.backend = std::sync::Arc::new(TheseTickets(vec![ticket]));
    came(&mut rig, SourceSummary { items: 1, ..source(false, Some(5), SourceState::Ok) });
    receive_one(&mut rig);
    let shown = text(&render(&mut rig.app, W, 40));
    assert!(shown.contains("Paint the door") && shown.contains("1 open") && !shown.contains("irst read"), "{shown}");
    // Read, and really empty.
    rig.app.backend = std::sync::Arc::new(TheseTickets(Vec::new()));
    came(&mut rig, source(false, Some(6), SourceState::Ok));
    receive_one(&mut rig);
    let shown = text(&render(&mut rig.app, W, 40));
    assert!(shown.contains("No tickets.") && shown.contains("0 open"), "{shown}");
}

#[test]
fn a_result_that_left_shows_in_the_tickets_and_a_cut_list_says_so() {
    use canvas_model::works::{Ticket, TicketState};
    let mut rig = with_book(people_book());
    let ticket = |key: &str, state| Ticket { key: key.into(), title: format!("Ticket {key}"), todo: (key == "41").then(|| "BRD-002".into()), state, ..Default::default() };
    let came = |rig: &mut Rig, items: usize, state: TicketState| {
        rig.app.backend = std::sync::Arc::new(TheseTickets(vec![ticket("41", state), ticket("42", TicketState::Open)]));
        let source = SourceSummary { items, last_ms: Some(5), ..demo_source() };
        let snapshot = canvas_model::bus::Snapshot { todos: rig.app.bus.todos.clone(), sources: Some(vec![source]), ..Default::default() };
        rig.app.on_bus(&serde_json::to_string(&snapshot).unwrap());
    };
    came(&mut rig, 2, TicketState::Open);
    run(&mut rig.app, Action::Show(View::Sources));
    run(&mut rig.app, Action::Tickets("s".into()));
    receive_one(&mut rig);
    let shown = text(&render(&mut rig.app, W, 40));
    assert!(shown.contains("Ticket 41") && !shown.contains("The newest"), "{shown}");
    // The service closed one there; the source was not read again since.
    came(&mut rig, 1, TicketState::Done);
    receive_one(&mut rig);
    let shown = text(&render(&mut rig.app, W, 40));
    assert!(shown.lines().any(|l| l.contains("Ticket 41") && l.contains("done")), "{shown}");
    // More open ones than the list has.
    came(&mut rig, 150, TicketState::Done);
    receive_one(&mut rig);
    let shown = text(&render(&mut rig.app, W, 40));
    assert!(shown.contains("The newest 1 of 150 open tickets are here."), "{shown}");
}

#[test]
fn a_ticket_that_ended_at_its_source_says_so_on_people() {
    use canvas_model::works::TicketState;
    let (mut rig, id) = with_a_linked_request();
    for (state, words) in [(TicketState::Done, "✓ done there"), (TicketState::Declined, "– declined there"), (TicketState::Open, "○ open there")] {
        change_todo(&mut rig, &id, |t| t.origin.as_mut().unwrap().offered = Some(state));
        let shown = text(&render(&mut rig.app, W, 50));
        assert!(shown.contains(words), "{words} in\n{shown}");
    }
}

#[test]
fn a_ticket_is_used_from_its_row() {
    use canvas_model::works::Ticket;
    let mut rig = with_book(people_book());
    run(&mut rig.app, Action::Show(View::Sources));
    rig.app.bus.sources = Some(vec![demo_source()]);
    let ticket = |key: &str, todo: Option<&str>| Ticket { key: key.into(), title: format!("Ticket {key}"), words: format!("seen-{key}"), todo: todo.map(str::to_owned), ..Default::default() };
    rig.app.tasks.tickets = Some(("s".into(), Tickets::Got(vec![ticket("41", Some("BRD-002")), ticket("42", None)])));
    let shown = text(&render(&mut rig.app, W, 40));
    assert!(shown.contains("→ BRD-002") && shown.contains("Ticket 42"), "{shown}");
    for _ in 0..3 {
        rig.app.set_focus(Focus::Canvas);
        key(&mut rig.app, KeyCode::Down);
    }
    press(&mut rig.app, 'u');
    let (request, op) = sent_sources(&rig).pop().unwrap();
    assert_eq!(op, SourceOp::Use { source: "s".into(), key: "42".into(), words: "seen-42".into() });
    // A body-only change cannot be seen in the refreshed row.
    rig.app.backend = std::sync::Arc::new(OneTicket(Ticket { text: "Revised body".into(), words: "revised".into(), ..ticket("42", None) }));
    let refusal = canvas_model::works::Msg::Answer { request, ok: false, message: canvas_model::works::sources::USE_CHANGED.into() };
    sources::answered(&mut rig.app, &serde_json::to_string(&refusal).unwrap());
    receive_one(&mut rig);
    receive_one(&mut rig);
    let shown = text(&render(&mut rig.app, W, 40));
    assert!(shown.contains("Revised body") && !shown.contains("Take the new text"), "{shown}");
    key(&mut rig.app, KeyCode::Tab);
    key(&mut rig.app, KeyCode::Enter);
    assert!(rig.app.modals.is_empty() && sent_sources(&rig).is_empty());
}

/// The demo source with write back, the request R2 linked to its ticket 41,
/// and a question about it.
fn with_a_linked_request() -> (Rig, String) {
    let mut book = people_book();
    let todo = book.todos.iter_mut().find(|t| t.title == "R2").unwrap();
    todo.origin = Some(Origin { source: "s".into(), key: "41".into(), ..Default::default() });
    todo.requested_by.as_mut().unwrap().via = "session Fixer (s1)".into();
    let id = todo.id.clone();
    let mut rig = with_book(book);
    let mut source = demo_source();
    source.config.write_back = true;
    rig.app.bus.sources = Some(vec![source]);
    (rig, id)
}

/// The todo as the service has it from now on.
fn change_todo(rig: &mut Rig, id: &str, f: impl FnOnce(&mut Todo)) {
    f(rig.app.bus.todos.as_mut().unwrap().todos.iter_mut().find(|t| t.id == id).unwrap());
}

/// The details, with everything between two lines joined: a long word may
/// go on in the next line.
fn detail_text(rig: &mut Rig) -> String {
    let buf = render(&mut rig.app, W, 70);
    let r = rig.app.layout.terms;
    row_text(&buf, Rect::new(r.x + 2, r.y + 1, r.width - 4, r.height - 2))
}

#[test]
fn a_question_shows_its_exact_text_and_sends_the_answer() {
    let (mut rig, id) = with_a_linked_request();
    let link = format!("https://example.org/{}/end", "a-long-path/".repeat(25));
    let ask = NewAsk { key: "source:comment:s:41:abc".into(), kind: AskKind::Approve, title: format!("Post these links when {id} is done?"), reason: format!("Done. Result: {link}"), choices: vec!["Post this text".into(), "No links".into()], no_answer: "The comment has no link.".into(), todo: id.clone(), ..Default::default() };
    rig.app.bus.sources.as_mut().unwrap()[0].asks = vec![ask.clone()];
    // On People it is a mark and words; the details and Sources have all of it.
    assert!(text(&render(&mut rig.app, W, 50)).contains("◆ a question for you"));
    select(&mut rig.app, "R2");
    run(&mut rig.app, Action::Select(id.clone()));
    let joined = |text: String| text.split_whitespace().collect::<String>();
    let details = joined(detail_text(&mut rig));
    assert!(details.contains(&link) && details.contains("PostthistextNolinks"), "{details}");
    run(&mut rig.app, Action::Show(View::Sources));
    let buf = render(&mut rig.app, W, 50);
    let shown = joined(row_text(&buf, rig.app.tasks.body_rect));
    assert!(shown.contains(&link) && shown.contains("1foryoutoanswer") && shown.contains("Noanswer:Thecommenthasnolink."), "{shown}");
    // By keys: the question is a row; Later is chosen, and nothing is sent by it.
    rig.app.set_focus(Focus::Canvas);
    key(&mut rig.app, KeyCode::Down);
    key(&mut rig.app, KeyCode::Down);
    key(&mut rig.app, KeyCode::Enter);
    assert!(matches!(rig.app.modals.last(), Some(Modal::Confirm(_))));
    key(&mut rig.app, KeyCode::Enter);
    assert!(rig.app.modals.is_empty() && sent_sources(&rig).is_empty());
    for (steps, choice) in [(2, 0), (1, 1)] {
        key(&mut rig.app, KeyCode::Enter);
        for _ in 0..steps {
            key(&mut rig.app, KeyCode::Left);
        }
        key(&mut rig.app, KeyCode::Enter);
        assert_eq!(sent_sources(&rig).pop().unwrap().1, SourceOp::Answer { ask: ask.key.clone(), choice });
    }
}

/// A service that has one ticket.
struct OneTicket(canvas_model::works::Ticket);

impl crate::rpc::Backend for OneTicket {
    fn call(&self, request: crate::rpc::Request) -> anyhow::Result<crate::rpc::Response> {
        match request {
            crate::rpc::Request::SourceTickets { .. } => Ok(crate::rpc::Response::SourceTickets(vec![self.0.clone()])),
            crate::rpc::Request::SourceTicket { source, key, .. } if source == "s" && key == self.0.key => Ok(crate::rpc::Response::SourceTicket(Some(Box::new(self.0.clone())))),
            other => Err(anyhow::anyhow!("no {}", other.name())),
        }
    }
}

/// A service whose archive has these, the newest first, two on a page; it
/// counts what it was asked.
struct ArchiveOf(Vec<Todo>, std::sync::Mutex<Vec<String>>);

impl crate::rpc::Backend for ArchiveOf {
    fn call(&self, request: crate::rpc::Request) -> anyhow::Result<crate::rpc::Response> {
        use crate::rpc::{Request, Response};
        self.1.lock().unwrap().push(request.name().to_owned());
        match request {
            Request::ClosedTodos { find, before, .. } => {
                let from = before.unwrap_or(0) as usize;
                let part: Vec<&Todo> = self.0.iter().skip(from).take(2).collect();
                let next = (from + 2 < self.0.len()).then_some(from as u64 + 2);
                Ok(Response::ClosedTodos(canvas_model::todos::ClosedPage { todos: part.into_iter().filter(|t| t.title.to_lowercase().contains(&find.to_lowercase())).map(Todo::brief).collect(), next }))
            }
            Request::ClosedTodo { id, .. } => {
                let todo = self.0.iter().find(|t| t.id == id).cloned();
                Ok(Response::ClosedTodo(todo.map(|todo| Box::new(canvas_model::todos::ClosedTodo { family: self.0.iter().filter(|t| t.id != todo.id && (t.parent.as_ref() == Some(&todo.id) || todo.parent.as_ref() == Some(&t.id))).map(Todo::brief).collect(), todo }))))
            }
            other => Err(anyhow::anyhow!("no {}", other.name())),
        }
    }
}

/// The people's book, with ids up to BRD-040 given out and three todos in the
/// archive: request BRD-030 with step BRD-031, and BRD-032.
fn with_an_archive() -> (Rig, std::sync::Arc<ArchiveOf>) {
    let mut book = people_book();
    book.seq.insert("BRD".into(), 40);
    let board = book.boards[0].id.clone();
    book.left.insert(board.clone(), canvas_model::todos::Left { steps: 2, asked: 1, ..Default::default() });
    let old = |id: &str, title: &str| Todo { id: id.into(), title: title.into(), board: board.clone(), status: Status::Done, body: format!("All the words of {title}."), done_ms: Some(1_700_000_000_000), ..Default::default() };
    let request = Todo { level: Level::Request, links: vec![Link { kind: LinkKind::Url, target: "https://example.com/door".into(), title: String::new() }], log: vec![canvas_model::todos::LogEntry { ms: 1_700_000_000_000, text: "The hinge was new".into(), ..Default::default() }], checklist: vec![canvas_model::todos::CheckItem { text: "Try the lock".into(), done: true }], ..old("BRD-030", "Paint the door") };
    let step = Todo { parent: Some("BRD-030".into()), ..old("BRD-031", "Buy paint") };
    let service = std::sync::Arc::new(ArchiveOf(vec![old("BRD-032", "Clean the floor"), step, request], Default::default()));
    let mut rig = with_book(book);
    rig.app.backend = service.clone();
    (rig, service)
}

fn hit_of(app: &App, action: &Action) -> Option<Rect> {
    app.layout.hits.iter().find(|(_, h)| *h == crate::dialogs::Hit::Tasks(Hit::Do(action.clone()))).map(|(r, _)| *r)
}

#[test]
fn the_sidebar_looks_in_the_archive_only_when_asked_and_a_page_at_a_time() {
    let (mut rig, service) = with_an_archive();
    let shown = text(&render(&mut rig.app, W, 50));
    assert!(shown.contains("▣ ARCHIVE 3") && shown.contains("Look in the archive…"), "{shown}");
    assert!(service.1.lock().unwrap().is_empty(), "nothing is read before");
    // The filter first finds what is on the boards; the archive on request.
    rig.app.tasks.filter = TextInput::new("paint");
    let shown = text(&render(&mut rig.app, W, 50));
    assert!(shown.contains("Also in the archive…") && !shown.contains("BRD-031"), "{shown}");
    let at = hit_of(&rig.app, &Action::Archive).expect("the row");
    click(&mut rig.app, (at.x as i32 + 2, at.y as i32));
    let waits = text(&render(&mut rig.app, W, 50));
    assert!(waits.contains("Looking in the archive…"), "{waits}");
    receive_one(&mut rig);
    let shown = text(&render(&mut rig.app, W, 50));
    assert!(shown.contains("▣ BRD-031 Buy paint") && !shown.contains("BRD-030") && shown.contains("Look further back…"), "{shown}");
    flows::run(&mut rig.app, Action::Archive);
    receive_one(&mut rig);
    let shown = text(&render(&mut rig.app, W, 50));
    assert!(shown.contains("BRD-031") && shown.contains("▣ BRD-030") && !shown.contains("Look further back"), "{shown}");
    assert_eq!(service.1.lock().unwrap().len(), 2, "one question for each page");
    // Another text: what was found does not stand for it.
    rig.app.tasks.filter = TextInput::new("floor");
    let shown = text(&render(&mut rig.app, W, 50));
    assert!(!shown.contains("▣ BRD-031") && shown.contains("Also in the archive…"), "{shown}");
    // A service that cannot say it: the reason, and another try.
    rig.app.backend = std::sync::Arc::new(crate::rpc::Offline);
    flows::run(&mut rig.app, Action::Archive);
    receive_one(&mut rig);
    let shown = text(&render(&mut rig.app, W, 50));
    assert!(shown.contains("⚠ no backend") && shown.contains("Try again…"), "{shown}");
}

#[test]
fn an_archived_todo_opens_whole_only_to_read_and_comes_back_on_one_press() {
    let (mut rig, _) = with_an_archive();
    let view = rig.app.tasks.view;
    flows::show_todo(&mut rig.app, "BRD-030", true);
    receive_one(&mut rig);
    let buf = render(&mut rig.app, W, 60);
    let pane = rig.app.layout.terms;
    let shown = row_text(&buf, pane);
    for part in ["BRD-030", "▣ Archived · only to read", "Paint the door", "Status   Done", "All the words of Paint the door.", "https://example.com/door", "Try the lock", "The hinge was new", "STEPS 1/1", "BRD-031", "Open again", "No work starts"] {
        assert!(shown.contains(part), "{part} in\n{shown}");
    }
    assert_eq!((rig.app.tasks.view, rig.app.tasks.selected.as_deref()), (view, None), "the view stays, and no key of the lists changes it");
    // Nothing in the pane changes it but Open again.
    let changes: Vec<_> = rig.app.layout.hits.iter().filter(|(r, _)| r.x >= pane.x && r.y >= pane.y).filter_map(|(_, h)| if let crate::dialogs::Hit::Tasks(Hit::Do(action)) = h { Some(action.clone()) } else { None }).filter(|a| !matches!(a, Action::CloseDetail | Action::OpenUrl(_) | Action::OpenAgain(_))).collect();
    assert!(changes.is_empty(), "{changes:?}");
    assert!(ops(&rig.sent).is_empty());
    let at = hit_of(&rig.app, &Action::OpenAgain("BRD-030".into())).expect("the button");
    click(&mut rig.app, (at.x as i32 + 1, at.y as i32));
    // A second press, before the answer.
    flows::run(&mut rig.app, Action::OpenAgain("BRD-030".into()));
    let sent = ops(&rig.sent);
    assert_eq!((sent.len(), &sent[0]["op"], &sent[0]["id"]), (1, &"reopen".into(), &"BRD-030".into()));
    assert!(row_text(&render(&mut rig.app, W, 60), pane).contains("Opening it again…"));
    // Refused: it can be tried again.
    super::super::refused(&mut rig.app);
    render(&mut rig.app, W, 60);
    assert!(hit_of(&rig.app, &Action::OpenAgain("BRD-030".into())).is_some());
    // The service's next book has it: its details, and work starts only on a press.
    let mut book = book(&rig.app).unwrap().clone();
    let board = book.boards[0].id.clone();
    book.left.clear();
    book.todos.push(Todo { id: "BRD-030".into(), title: "Paint the door".into(), board, level: Level::Request, status: Status::Todo, blocked: Some(canvas_model::todos::OPENED_AGAIN.into()), ..Default::default() });
    let came = receive(&mut rig.app, Some(book));
    rig.app.bus.todos = came;
    let shown = row_text(&render(&mut rig.app, W, 60), pane);
    assert!(!shown.contains("Archived") && shown.contains("Let work start") && shown.contains("⚑ opened again"), "{shown}");
    let start = Action::Op(Box::new(TodoOp::Update(Box::new(TodoUpdate { id: "BRD-030".into(), blocked: Some("none".into()), ..Default::default() }))));
    let at = hit_of(&rig.app, &start).expect("the button");
    click(&mut rig.app, (at.x as i32 + 1, at.y as i32));
    assert_eq!(super::super::book(&rig.app).unwrap().todo("BRD-030").unwrap().blocked, None);
}

#[test]
fn an_archived_todo_that_cannot_be_read_says_why() {
    let (mut rig, _) = with_an_archive();
    flows::show_todo(&mut rig.app, "BRD-039", true);
    receive_one(&mut rig);
    let shown = text(&render(&mut rig.app, W, 50));
    assert!(shown.contains("not in the archive"), "{shown}");
    rig.app.backend = std::sync::Arc::new(crate::rpc::Offline);
    flows::show_todo(&mut rig.app, "BRD-030", true);
    receive_one(&mut rig);
    let shown = text(&render(&mut rig.app, W, 50));
    assert!(shown.contains("The archive cannot be read") && shown.contains("Try again"), "{shown}");
}

/// Waits for the answer that a thread of the app sends, and runs it.
fn receive_one(rig: &mut Rig) {
    loop {
        if let AppEvent::Run(run) = rig.events.recv_timeout(std::time::Duration::from_secs(10)).unwrap() {
            return run(&mut rig.app);
        }
    }
}

#[test]
fn a_new_text_is_taken_or_kept_for_the_words_that_showed() {
    let (mut rig, id) = with_a_linked_request();
    let ticket = canvas_model::works::Ticket { key: "41".into(), title: "New title".into(), text: format!("New words\n{}\nThe last line", "x\n".repeat(60)), author: "ana".into(), todo: Some(id.clone()), words: "d1".into(), ..Default::default() };
    rig.app.backend = std::sync::Arc::new(OneTicket(ticket.clone()));
    rig.app.tasks.tickets = Some(("s".into(), Tickets::Got(vec![ticket.clone()])));
    // Nothing new: no mark and no button.
    run(&mut rig.app, Action::Show(View::Sources));
    assert!(!text(&render(&mut rig.app, W, 50)).contains("≠"));
    change_todo(&mut rig, &id, |t| t.origin.as_mut().unwrap().new_text = true);
    assert!(text(&render(&mut rig.app, W, 50)).contains("≠ New text…"));
    rig.app.tasks.source_pick = Some(Pick::Ticket("41".into()));
    press(&mut rig.app, 'n');
    assert!(matches!(rig.app.modals.last(), Some(Modal::Tasks(d)) if matches!(**d, Dialog::NewText(_))));
    key(&mut rig.app, KeyCode::Esc);
    receive_one(&mut rig);
    assert!(rig.app.modals.is_empty(), "a late answer opens nothing");
    run(&mut rig.app, Action::Show(View::People));
    assert!(text(&render(&mut rig.app, W, 50)).contains("≠ new text"));
    run(&mut rig.app, Action::Select(id.clone()));
    let details = detail_text(&mut rig);
    assert!(details.contains("≠ The ticket has a new text") && details.contains("Look at the new text…") && !details.contains("New words"), "{details}");
    let open = |rig: &mut Rig| run(&mut rig.app, Action::NewText { source: "s".into(), key: "41".into() });
    open(&mut rig);
    // Before the text is there, nothing can be decided.
    let shown = text(&render(&mut rig.app, W, 40));
    assert!(shown.contains("Reading the ticket…") && !shown.contains("Take the new text"));
    key(&mut rig.app, KeyCode::Left);
    receive_one(&mut rig);
    let shown = text(&render(&mut rig.app, W, 40));
    assert!(shown.contains("New title") && shown.contains("New words") && shown.contains("↓ 1/") && shown.contains("Take the new text") && !shown.contains("The last line"), "{shown}");
    // All of it can be read, and the accepted text under it.
    for _ in 0..20 {
        key(&mut rig.app, KeyCode::PageDown);
    }
    let shown = text(&render(&mut rig.app, W, 40));
    assert!(shown.contains("The last line") && shown.contains(&format!("WHAT {id} KEEPS")) && shown.contains("↑ "), "{shown}");
    key(&mut rig.app, KeyCode::Up);
    assert!(text(&render(&mut rig.app, W, 40)).contains("↓ "), "one step back is one step");
    // Enter closes: it takes nothing.
    key(&mut rig.app, KeyCode::Enter);
    assert!(rig.app.modals.is_empty() && sent_sources(&rig).is_empty());
    let (source, key_of, words) = (|| "s".to_owned(), || "41".to_owned(), || "d1".to_owned());
    for (steps, op) in [(1, SourceOp::TakeText { source: source(), key: key_of(), words: words() }), (2, SourceOp::KeepText { source: source(), key: key_of(), words: words() })] {
        open(&mut rig);
        receive_one(&mut rig);
        for _ in 0..steps {
            key(&mut rig.app, KeyCode::Tab);
        }
        key(&mut rig.app, KeyCode::Enter);
        assert_eq!(sent_sources(&rig).into_iter().map(|s| s.1).collect::<Vec<_>>(), [op]);
        assert!(rig.app.modals.is_empty());
    }
    // A service that cannot: it says why.
    rig.app.backend = std::sync::Arc::new(crate::rpc::Offline);
    open(&mut rig);
    receive_one(&mut rig);
    assert!(text(&render(&mut rig.app, W, 40)).contains("The ticket could not be read"));
}

#[test]
fn a_linked_request_says_where_it_stands() {
    let (mut rig, id) = with_a_linked_request();
    let people = text(&render(&mut rig.app, W, 50));
    assert!(people.contains("Sam · chat · handed over by session Fixer (s1)"), "{people}");
    run(&mut rig.app, Action::Select(id.clone()));
    let details = detail_text(&mut rig);
    assert!(details.contains("ticket 41 of “Issues”") && details.contains("handed over by session Fixer (s1)"), "{details}");
    assert!(!details.contains("Comment with links"), "it has none");
    change_todo(&mut rig, &id, |t| {
        t.links.push(Link { kind: LinkKind::Url, target: "https://example.org/pr/4".into(), title: String::new() });
        t.origin.as_mut().unwrap().offered = Some(TicketState::Done);
    });
    let details = detail_text(&mut rig);
    assert!(details.contains("the source says it is done") && details.contains("Comment with links…"), "{details}");
    rig.app.bus.sources.as_mut().unwrap()[0].config.write_back = false;
    assert!(!detail_text(&mut rig).contains("Comment with links"), "nothing is sent back: there is no comment");
}

#[test]
fn a_long_word_is_shown_whole() {
    let whole = super::super::views::whole;
    assert_eq!(whole("Done. Result: https://example.org/1234", 14), ["Done. Result: ", "https://exampl", "e.org/1234"]);
    assert_eq!(whole("a\n\n\tb", 10), ["a", "", "    b"]);
    assert_eq!(whole("ab cd", 2), ["ab", "cd"]);
}

#[test]
fn a_suggested_goal_shows_in_intake() {
    let mut book = people_book();
    let goal = book.todos.iter().find(|t| t.title == "G").unwrap().id.clone();
    book.todos.iter_mut().find(|t| t.title == "Idea").unwrap().suggestion = Some(Suggestion { goal: Some(goal.clone()), duplicate_of: None });
    let mut rig = with_book(book);
    run(&mut rig.app, Action::Show(View::Intake));
    assert!(text(&render(&mut rig.app, W, 40)).contains(&format!("maybe for {goal}")));
}

#[test]
fn messages_with_one_id_say_so() {
    let mut book = people_book();
    let todo = book.todos.iter_mut().find(|t| t.title == "Idea").unwrap();
    todo.origin = Some(Origin { source: "chat:team".into(), key: "m-1".into(), same_id: true, ..Default::default() });
    let id = todo.id.clone();
    let mut rig = with_book(book);
    run(&mut rig.app, Action::Show(View::Intake));
    assert!(text(&render(&mut rig.app, W, 40)).contains("≠ two messages have this id"));
    run(&mut rig.app, Action::Select(id));
    assert!(detail_text(&mut rig).contains("≠ Another message came with the same id"));
}

#[test]
fn a_goal_moves_and_its_order_is_kept() {
    let mut book = people_book();
    book.apply(TodoOp::Add(Box::new(NewTodo { board: "Board".into(), title: "Second".into(), level: Some(Level::Goal), ..Default::default() })), &Actor::human(), &Ctx::at(3_000)).unwrap();
    let mut rig = with_book(book);
    select(&mut rig.app, "Second");
    rig.app.set_focus(Focus::Canvas);
    rig.app.on_input(vec![InputEvent::Key(crate::input::KeyEvent::new(KeyCode::Up, Modifiers::SHIFT))]);
    assert_eq!(super::book(&rig.app).unwrap().goals().iter().map(|g| g.title.as_str()).collect::<Vec<_>>(), ["Second", "G"]);
    assert!(matches!(&sent_ops(&rig)[..], [TodoOp::Move { status: None, .. }]));
}

#[test]
fn a_long_list_follows_the_selection_and_scrolls() {
    let mut book = people_book();
    for i in 0..80 {
        book.apply(TodoOp::Add(Box::new(NewTodo { board: "Board".into(), title: format!("Ask {i:02}"), level: Some(Level::Request), ..Default::default() })), &Actor::human(), &Ctx::at(5_000 + i)).unwrap();
    }
    let mut rig = with_book(book);
    rig.app.set_focus(Focus::Canvas);
    assert!(!text(&render(&mut rig.app, W, 30)).contains("Ask 79"));
    key(&mut rig.app, KeyCode::End);
    assert!(text(&render(&mut rig.app, W, 30)).contains("Ask 79"));
    key(&mut rig.app, KeyCode::Home);
    render(&mut rig.app, W, 30);
    assert_eq!(rig.app.tasks.list_scroll, 0);
    let area = rig.app.tasks.body_rect;
    mouse(&mut rig.app, MouseEventKind::ScrollDown, (area.x as i32 + 5, area.y as i32 + 5));
    scroll(&mut rig.app, area.x + 5, area.y + 5, 2);
    assert_eq!(rig.app.tasks.list_scroll, 5);
}

#[test]
fn narrow_tabs_are_numbers_but_the_open_one() {
    let mut rig = with_book(people_book());
    render(&mut rig.app, 60, 20);
    let bar = rig.app.tasks.body_rect;
    let shown = text(&render(&mut rig.app, 60, 20));
    assert!(bar.width < 60 && shown.contains("1 People") && !shown.contains("2 Agents"), "{shown}");
}
