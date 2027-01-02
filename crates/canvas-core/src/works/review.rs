//! The page never says something that it does not know, and a press acts only
//! on what the person saw.

use std::time::Duration;

use canvas_model::todos::{Level, Status, Todo, TodoBook, Verdict};
use canvas_model::works::{LinkState, LoopState, NeedKind, NeedView, NoteState, PageSource, ReadyView, Stake, Unconnected, WrongView};

use super::finished::Group;
use super::tests::{Sent, answer, go, key, ops, receive, screen, shown, told, type_};
use super::*;

fn need(id: &str, kind: NeedKind) -> NeedView {
    NeedView { id: id.into(), rev: 1, kind, title: format!("Title of {id}"), choices: vec!["Yes".into(), "No".into()], undo: true, by: "Build".into(), at_ms: demo::NOW, todo: if kind == NeedKind::Review { id.into() } else { String::new() }, ..Default::default() }
}

fn with_needs(needs: Vec<NeedView>) -> FactoryPage {
    FactoryPage { needs_total: needs.len() as u32, needs, rounds: Vec::new(), ready: Vec::new(), ready_total: 0, tiles: Vec::new(), ..demo::nothing_to_do() }
}

/// Runs what a click on the line `id` runs.
fn open_line(app: &mut App, id: &str) {
    let place = app.works.drawn.places.iter().find(|p| p.id == id).unwrap_or_else(|| panic!("{id} is not on the page")).clone();
    run(app, place.open.expect("it opens something"));
}

/// Presses the button drawn with this action.
fn drawn(app: &App, f: impl Fn(&Action) -> bool) -> bool {
    app.works.drawn.buttons.iter().any(|(a, _)| f(a))
}

fn book(app: &mut App, todos: Vec<Todo>) {
    app.bus.todos = Some(TodoBook { todos, ..TodoBook::default() });
    app.tasks.book_gen += 1;
}

fn later(app: &mut App, secs: u64) {
    super::send::tick(app, Instant::now() + Duration::from_secs(secs));
}

fn ready(id: &str) -> ReadyView {
    ReadyView { id: id.into(), rev: 1, title: format!("Result {id}"), undo: true, ..Default::default() }
}

fn page_of_two() -> FactoryPage {
    FactoryPage { ready: vec![ready("PA-7"), ready("PA-8")], ready_total: 2, ..with_needs(vec![need("PA-1", NeedKind::Review)]) }
}

#[test]
fn source_filters_hide_other_questions_and_do_not_answer_them() {
    let mut p = with_needs(vec![need("q1", NeedKind::Decide), need("q2", NeedKind::Approve)]);
    p.work_sources = [("q1".into(), "factory".into()), ("q2".into(), "owner".into())].into();
    let (mut app, sent) = shown(vec![p]);
    go(&mut app, Screen::Needs, "q1");
    run(&mut app, Action::WorkSource("owner".into()));
    let text = screen(&mut app, 140, 40);
    assert!(text.contains("Owner 1") && text.contains("Factory 1") && text.contains("Title of q2") && !text.contains("Title of q1"), "{text}");
    assert!(ops(&sent).is_empty());
}

#[test]
fn a_ready_result_opens_itself_and_is_judged_itself() {
    let (mut app, sent) = shown(vec![page_of_two()]);
    app.set_focus(Focus::Canvas);
    screen(&mut app, 120, 40);
    open_line(&mut app, "ready:PA-8");
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("G Good"), "{text}");
    key(&mut app, KeyCode::Char('g'));
    let out = ops(&sent);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].0["id"].as_str(), Some("PA-8"), "never the first one instead: {out:?}");
}

#[test]
fn what_is_not_there_is_said_and_nothing_stands_in_for_it() {
    let (mut app, sent) = shown(vec![FactoryPage { needs: vec![need("PA-1", NeedKind::Review), need("ask-2", NeedKind::Decide)], needs_total: 2, ..demo::paint_app() }]);
    for (at, first) in [(Screen::Needs, "Asked by Build"), (Screen::Goals, "DONE WHEN, WITH PROOF"), (Screen::Loops, "LAST RESULT")] {
        go(&mut app, at, "gone");
        let text = screen(&mut app, 120, 40);
        assert!(text.contains("What you opened is not on this page now."), "{at:?}: {text}");
        assert!(!text.contains(first), "{at:?} shows another one: {text}");
        for code in ['g', 'b', '1', '2'] {
            key(&mut app, KeyCode::Char(code));
        }
        assert!(ops(&sent).is_empty() && app.modals.is_empty(), "{at:?}");
    }
    // The arrows choose a line again.
    go(&mut app, Screen::Needs, "gone");
    key(&mut app, KeyCode::Down);
    assert!(!screen(&mut app, 120, 40).contains("What you opened is not on this page now."));
}

#[test]
fn the_page_of_another_canvas_makes_this_one_old() {
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    app.set_focus(Focus::Canvas);
    receive(&mut app, WorksPage { canvas: "c2".into(), sent_ms: demo::NOW + 60_000, ..Default::default() });
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("◌ The service shows another canvas."), "{text}");
    assert!(!text.contains("ready to try."), "not told as the state of now: {text}");
    run(&mut app, Action::Good("PA-031".into()));
    assert!(ops(&sent).is_empty());
    receive(&mut app, demo::of(vec![demo::paint_app()]));
    app.notice = None;
    assert!(!screen(&mut app, 120, 40).contains("another canvas"));
}

#[test]
fn an_approval_hides_no_part_of_its_text() {
    let part = format!("Program: tool {} --delete-everything", "word ".repeat(200));
    let mut page = demo::page();
    page.unconnected = vec![Unconnected { group: "g-new".into(), name: "New one".into(), path: r"C:\work\factory.yaml".into(), fingerprint: "f1".into(), parts: vec![part], ..Default::default() }];
    let (mut app, _sent) = shown(Vec::new());
    receive(&mut app, page);
    run(&mut app, Action::Connect("g-new".into()));
    screen(&mut app, 100, 24);
    key(&mut app, KeyCode::End);
    let text = screen(&mut app, 100, 24);
    assert!(text.contains("--delete-everything") && text.contains("End of the list."), "{text}");
}

#[test]
fn a_known_factory_is_approved_again_also_when_only_the_order_changed() {
    for difference in [Vec::new(), vec!["Only the order changed. Now: loop b, loop a.".to_owned()]] {
        let factory = demo::paint_app();
        let mut page = demo::of(vec![factory.clone()]);
        page.unconnected = vec![Unconnected { group: factory.group.clone(), name: "Paint app".into(), path: r"C:\work\factory.yaml".into(), fingerprint: "f2".into(), parts: vec!["agent w: args \u{202e}x".into()], difference: difference.clone(), ..Default::default() }];
        let (mut app, sent) = shown(Vec::new());
        receive(&mut app, page);
        run(&mut app, Action::Connect(factory.group.clone()));
        let text = screen(&mut app, 100, 30);
        assert!(text.contains(r"\u{202e}x") && difference.iter().all(|line| text.contains(line)), "{text}");
        key(&mut app, KeyCode::End);
        screen(&mut app, 100, 30);
        key(&mut app, KeyCode::Tab);
        key(&mut app, KeyCode::Enter);
        let op = &ops(&sent)[0].0;
        assert_eq!((op["op"].as_str(), op["factory"].as_str(), op["fingerprint"].as_str()), (Some("approve"), Some(factory.id.as_str()), Some("f2")));
    }
}

#[test]
fn a_verdict_carries_what_the_person_saw() {
    let page = FactoryPage { ready: vec![ReadyView { rev: 4, ..ready("PA-7") }], ready_total: 1, ..demo::paint_app() };
    let (mut app, sent) = shown(vec![page.clone()]);
    run(&mut app, Action::Good("PA-7".into()));
    assert_eq!(ops(&sent)[0].0["rev"], 4);
    let (mut app, sent) = shown(vec![page.clone()]);
    run(&mut app, Action::NotRight("PA-7".into()));
    type_(&mut app, "too thin");
    // It changes while the person writes: the words are for the one of before.
    receive(&mut app, demo::of(vec![FactoryPage { ready: vec![ReadyView { rev: 5, ..ready("PA-7") }], ..page }]));
    key(&mut app, KeyCode::Enter);
    let (op, request) = ops(&sent)[0].clone();
    assert_eq!((op["rev"].as_u64(), op["comment"].as_str()), (Some(4), Some("too thin")));
    // Refused: the words come back, for the todo of now.
    answer(&mut app, &request, false, "PA-7 changed after you saw it");
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("too thin") && text.contains("changed after you saw it"), "{text}");
    key(&mut app, KeyCode::Enter);
    assert_eq!(ops(&sent)[0].0["rev"], 5);
}

#[test]
fn what_got_no_answer_goes_out_again_with_the_same_id() {
    let mut page = demo::paint_app();
    page.chat.agent = "writer".into();
    let (mut app, sent) = shown(vec![page]);
    app.set_focus(Focus::Canvas);
    let tell = |app: &mut App| {
        key(app, KeyCode::Enter);
        ops(&sent)[0].1.clone()
    };
    type_(&mut app, "/Make it blue");
    let first = tell(&mut app);
    later(&mut app, 11);
    assert!(told(&app).contains("did not answer"), "{}", told(&app));
    let second = tell(&mut app);
    assert_eq!(first, second, "one paid task, not two");
    answer(&mut app, &second, true, "");
    later(&mut app, 6);
    type_(&mut app, "Make it blue");
    assert_ne!(tell(&mut app), first, "after an answer the same words are a new wish");
}

#[test]
fn an_answer_that_comes_late_is_told() {
    let mut page = demo::paint_app();
    page.chat.agent = "writer".into();
    let (mut app, sent) = shown(vec![page]);
    app.set_focus(Focus::Canvas);
    type_(&mut app, "/Make it blue");
    key(&mut app, KeyCode::Enter);
    let request = ops(&sent)[0].1.clone();
    later(&mut app, 11);
    answer(&mut app, &request, true, "It is a request now.");
    assert!(told(&app).contains("did what you sent before. It is a request now."), "{}", told(&app));
}

#[test]
fn a_standing_approval_is_granted_with_its_scope_and_its_end() {
    let ask = NeedView { rev: 3, choices: Vec::new(), title: "May the factory do this without asking you: push main to origin (only build)?".into(), reason: "It is routine.\nAt most 10 times on one day.".into(), ..need("standing:s1", NeedKind::Standing) };
    let (mut app, sent) = shown(vec![with_needs(vec![ask])]);
    go(&mut app, Screen::Needs, "standing:s1");
    let page = screen(&mut app, 120, 40);
    assert!(page.contains("[Allow it for some time]") && page.contains("[No]"), "{page}");
    run(&mut app, Action::Grant { need: "standing:s1".into(), rev: 3 });
    let text = screen(&mut app, 120, 40);
    for part in ["push main to origin (only", "build)?", "At most 10 times on one day.", "◂ for 7 days ▸", "◂ 10 times in 24 hours ▸"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    // Enter goes from one choice to the next: it is no yes.
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Left);
    assert!(screen(&mut app, 120, 40).contains("◂ 8 times in 24 hours ▸"));
    key(&mut app, KeyCode::Tab);
    assert!(ops(&sent).is_empty(), "nothing before the yes");
    key(&mut app, KeyCode::Enter);
    let op = ops(&sent)[0].0.clone();
    assert_eq!((op["op"].as_str(), op["id"].as_str()), (Some("standing"), Some("s1")));
    assert_eq!(op["act"], serde_json::json!({ "do": "grant", "rev": 3, "until_ms": demo::NOW + 7 * 86_400_000, "per_day": 8 }), "{op}");
    // An older one is not granted.
    run(&mut app, Action::Grant { need: "standing:s1".into(), rev: 2 });
    assert!(app.modals.is_empty() && told(&app).contains("changed"));
}

#[test]
fn an_approval_that_holds_is_changed_in_health() {
    let why = "It is routine.\nIt starts nothing more until you say where the run r5 did its work.";
    let one = canvas_model::works::StandingView { id: "s1".into(), rev: 4, text: "push main to origin".into(), why: why.into(), granted: true, until_ms: demo::NOW + 3 * 86_400_000, uses: 2, last_ms: demo::NOW - 3_600_000, per_day: 7, ..Default::default() };
    let (mut app, sent) = shown(vec![FactoryPage { standing: vec![one], ..demo::paint_app() }]);
    go(&mut app, Screen::Health, "");
    let text = screen(&mut app, 160, 60);
    assert!(text.contains("at most 7 in 24 hours") && text.contains("[Change it] [End it]") && text.contains("until you say where the run r5"), "{text}");
    run(&mut app, Action::Grant { need: "s1".into(), rev: 4 });
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("Change this approval?") && text.contains("◂ as now, for 3d more ▸") && text.contains("◂ 7 times in 24 hours ▸"), "{text}");
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Right);
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Enter);
    assert_eq!(ops(&sent)[0].0["act"], serde_json::json!({ "do": "grant", "rev": 4, "until_ms": demo::NOW + 3 * 86_400_000, "per_day": 8 }));
}

#[test]
fn a_long_answer_shows_all_of_it() {
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    run(&mut app, Action::StopNow(true));
    let request = ops(&sent)[0].1.clone();
    answer(&mut app, &request, false, "It is not stopped yet.\nStill there: the process 4711 (paintd)\nStill there: the process 4712 (node)");
    tick(&mut app);
    let text = screen(&mut app, 120, 40);
    assert!(["Not done", "It is not stopped yet.", "4711 (paintd)", "4712 (node)"].iter().all(|part| text.contains(part)), "{text}");
}

#[test]
fn a_handover_is_read_shown_and_then_sent() {
    let file = std::env::temp_dir().join(format!("cc-handover-{}.json", uuid::Uuid::new_v4()));
    let given = serde_json::json!({ "format": 1, "factory": "Paint app", "from": "the old program", "items": [{ "id": "PNT-1" }], "loops": [] });
    std::fs::write(&file, given.to_string()).unwrap();
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    let give = |app: &mut App, path: &str| {
        run(app, Action::TakeOver);
        type_(app, path);
        key(app, KeyCode::Enter);
        screen(app, 120, 40)
    };
    assert!(give(&mut app, "no such file").contains("cannot be read"));
    app.modals.clear();
    let text = give(&mut app, &file.display().to_string());
    assert!(text.contains("From: the old program") && text.contains("Pieces of work: 1") && ops(&sent).is_empty(), "{text}");
    // What was read goes out, also when the file changed after that.
    std::fs::remove_file(&file).unwrap();
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Enter);
    let op = ops(&sent)[0].0.clone();
    assert_eq!((op["op"].as_str(), &op["handover"]), (Some("take_over"), &given));
}

#[test]
fn a_person_sees_what_shows_the_result() {
    use canvas_model::works::ProofView;
    let proof = vec![ProofView { text: "file: results/a.md".into(), open: r"C:\work\results\a.md".into() }, ProofView { text: "file: gone.md".into(), open: String::new() }];
    let review = NeedView { reason: "The list is there.".into(), proof: proof.clone(), ..need("PA-1", NeedKind::Review) };
    let page = FactoryPage { ready: vec![ReadyView { said: "Paint: it is blue.".into(), proof, ..ready("PA-7") }], ready_total: 1, ..with_needs(vec![review]) };
    let (mut app, _sent) = shown(vec![page]);
    for (item, said) in [("PA-1", "The list is there."), ("ready:PA-7", "Paint: it is blue.")] {
        go(&mut app, Screen::Needs, item);
        let text = screen(&mut app, 120, 40);
        assert!([said, "Proof: file: results/a.md", "Proof: file: gone.md"].iter().all(|part| text.contains(part)), "{text}");
        assert_eq!(app.works.drawn.buttons.iter().filter(|(a, _)| matches!(a, Action::OpenProof(_))).count(), 1);
    }
}

#[test]
fn a_paused_owner_step_has_one_selectable_queue_row_and_one_reason() {
    let mut page = demo::nothing_to_do();
    page.queue = vec!["O".into()];
    page.queue_total = 1;
    page.waits = vec![canvas_model::works::WaitView { id: "O".into(), title: "Prepare playtest".into(), why: "the factory is paused by you".into(), ..Default::default() }];
    page.work_sources.insert("O".into(), "owner".into());
    let (mut app, sent) = shown(vec![page]);
    go(&mut app, Screen::Queue, "");
    let body = text(&app, 130).join("\n");
    assert_eq!(body.matches("Prepare playtest").count(), 1, "{body}");
    assert_eq!(body.matches("the factory is paused by you").count(), 1, "{body}");
    open_line(&mut app, "step:O");
    assert!(screen(&mut app, 130, 40).contains("To the front"));
    assert!(ops(&sent).is_empty());
}

#[test]
fn an_owner_wait_is_visible_without_opening_health() {
    let mut page = demo::nothing_to_do();
    page.waits = vec![canvas_model::works::WaitView { id: "O".into(), title: "Prepare playtest".into(), why: "Editor A is used by the background check".into(), ..Default::default() }];
    page.work_sources.insert("O".into(), "owner".into());
    let (mut app, sent) = shown(vec![page]);
    for at in [Screen::Overview, Screen::Queue] {
        go(&mut app, at, "");
        let body = text(&app, 130).join("\n");
        assert!(body.contains("Prepare playtest") && body.contains("Editor A is used by the background check"), "{body}");
    }
    assert!(ops(&sent).is_empty());
}

#[test]
fn health_names_the_rules_and_the_step_each_one_answered() {
    let mut page = demo::paint_app();
    page.health.rule_answers = Some(vec!["PA-5 · Prepare a playtest · owner request PA-4".into()]);
    page.health.rights = vec!["open-prs".into()];
    let (mut app, sent) = shown(vec![page]);
    go(&mut app, Screen::Health, "");
    let body = text(&app, 160).join("\n");
    for s in ["Answered for you by rules today: 1", "Prepare a playtest", "open-prs", "Edit factory rules"] { assert!(body.contains(s), "{body}"); }
    assert!(ops(&sent).is_empty());
}

#[test]
fn a_busy_page_groups_questions_and_keeps_the_full_context_one_press_away() {
    let mut p = with_needs((0..6).map(|i| need(&format!("q{i}"), NeedKind::Decide)).collect());
    p.work_sources = p.needs.iter().map(|n| (n.id.clone(), "factory".into())).collect();
    p.needs[0].reason = format!("Choose the release date. {}Last detail.", "detail ".repeat(100));
    p.needs[0].no_answer = "The release waits.".into();
    let (mut app, sent) = shown(vec![p]);
    go(&mut app, Screen::Needs, "q0");
    let summary = text(&app, 150).join("\n");
    for word in ["Why you", "If you do nothing", "The release waits.", "More", "DECIDE 6"] { assert!(summary.contains(word), "{summary}"); }
    assert!(!summary.contains("Last detail."));
    run(&mut app, Action::NeedMore("q0".into(), 1));
    assert!(text(&app, 150).join("\n").contains("Last detail."));
    assert!(ops(&sent).is_empty());
}

#[test]
fn a_question_shows_its_whole_reason() {
    let mut ask = need("ask-1", NeedKind::Approve);
    ask.reason = format!("{}and then it deletes all of it.", "word ".repeat(150));
    let (mut app, sent) = shown(vec![with_needs(vec![ask])]);
    go(&mut app, Screen::Needs, "ask-1");
    assert!(app.works.drawn.buttons.iter().any(|(a, _)| matches!(a, Action::Answer { .. })));
    let whole = text(&app, 90).join("\n");
    assert!(whole.contains("deletes all of it."), "{whole}");
    // The keys answer only what is on the screen.
    app.works.scroll.insert(Screen::Needs, 0);
    screen(&mut app, 80, 20);
    let drawn = app.works.drawn.clone();
    key(&mut app, KeyCode::Char('1'));
    let out = ops(&sent);
    assert!(app.modals.is_empty() && out.is_empty(), "{out:?} {drawn:?}");
    assert_eq!(told(&app), "Read it to its end first.");
}

#[test]
fn only_a_simple_choice_is_answered_in_the_calm_view() {
    let asks = [
        need("simple", NeedKind::Decide),
        need("approve", NeedKind::Approve),
        NeedView { undo: false, ..need("final", NeedKind::Decide) },
        NeedView { difference: vec!["+ new".into()], ..need("changed", NeedKind::Decide) },
        NeedView { title: "Buy the icon set for 40 €?".into(), ..need("money", NeedKind::Decide) },
        NeedView { reason: "It will delete the old drawings.".into(), ..need("delete", NeedKind::Decide) },
        NeedView { stakes: vec![Stake::Outside], ..need("stake", NeedKind::Decide) },
        NeedView { stakes: vec![Stake::Unknown], ..need("newer", NeedKind::Do) },
        NeedView { choices: vec!["Publish it".into(), "Wait".into()], ..need("publish", NeedKind::Do) },
    ];
    for ask in asks {
        let simple = ask.id == "simple";
        let id = ask.id.clone();
        let (mut app, _sent) = shown(vec![with_needs(vec![ask])]);
        screen(&mut app, 120, 40);
        assert_eq!(drawn(&app, |a| matches!(a, Action::Answer { .. })), simple, "{id} in the calm view");
        assert!(simple || drawn(&app, |a| *a == overview::show(Screen::Needs, &id)), "{id} opens");
        go(&mut app, Screen::Needs, &id);
        assert!(drawn(&app, |a| matches!(a, Action::Answer { .. })), "{id} on its own screen");
        let text = screen(&mut app, 120, 40);
        assert_eq!((text.contains("! At stake: something outside its folder."), text.contains("! At stake: not known.")), (id == "stake", id == "newer"), "{text}");
    }
}

#[test]
fn a_question_that_takes_choices_only_offers_nothing_else() {
    let ask = NeedView { choices_only: true, at_ms: 0, by: "the source “Paint issues”".into(), ..need("source:s1:7:open:done", NeedKind::Decide) };
    let (mut app, sent) = shown(vec![with_needs(vec![ask])]);
    go(&mut app, Screen::Needs, "source:s1:7:open:done");
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("Asked by the source “Paint issues”") && !text.contains(" ago") && !text.contains("Ask back") && !text.contains("Add a note"), "{text}");
    key(&mut app, KeyCode::Char('2'));
    let sent = ops(&sent);
    assert_eq!((sent.len(), sent[0].0["need"].as_str(), sent[0].0["choice"].as_u64()), (1, Some("source:s1:7:open:done"), Some(1)));
}

/// Two questions, a review and three results; a round with three notes, two ready.
fn a_full_day() -> FactoryPage {
    use canvas_model::works::{NoteView, RoundView};
    let note = |id: &str, state: NoteState| NoteView { id: id.into(), todo: format!("PA-{id}"), rev: 7, words: format!("Words {id}"), state, ..Default::default() };
    let start = NeedView { title: "Start this?".into(), todo: "PA-90".into(), ..need("ask-start", NeedKind::Decide) };
    let idea = NeedView { todo: "PA-91".into(), ..need("PA-91", NeedKind::Proposal) };
    FactoryPage {
        ready: vec![ready("PA-7"), ready("PA-8"), ReadyView { rev: 0, ..ready("PA-9") }],
        ready_total: 3,
        rounds: vec![RoundView { id: "r1".into(), title: "Try it".into(), notes: vec![note("20", NoteState::Ready), note("21", NoteState::InWork), note("22", NoteState::Ready)], total: 3, ..Default::default() }],
        ..with_needs(vec![start, idea, need("PA-1", NeedKind::Review)])
    }
}

#[test]
fn one_question_accepts_all_finished_work_that_shows() {
    let (mut app, sent) = shown(vec![a_full_day()]);
    go(&mut app, Screen::Needs, "");
    let text = screen(&mut app, 120, 40);
    // PA-9 has no revision: nobody could tell whether it changed.
    assert!(text.contains("4 finished results wait for your verdict.") && text.contains("[All of these 3 are good]") && text.contains("[Filter]"), "{text}");
    run(&mut app, Action::GoodAsk(Group::Outside));
    let text = screen(&mut app, 120, 40);
    for part in ["Are these 3 results good?", "PA-1: Title of PA-1", "PA-7: Result PA-7", "PA-8: Result PA-8", "stays open"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains("PA-90:") && !text.contains("PA-91:"), "no question is in it: {text}");
    key(&mut app, KeyCode::Enter);
    assert!(ops(&sent).is_empty() && app.modals.is_empty(), "Cancel is selected");
    run(&mut app, Action::GoodAsk(Group::Outside));
    screen(&mut app, 120, 40);
    // One changes and one comes while the person reads: the answer is for what stood there.
    let mut later = a_full_day();
    later.ready[0].rev = 2;
    later.ready.push(ready("PA-10"));
    receive(&mut app, demo::of(vec![later]));
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Enter);
    let out = ops(&sent);
    assert_eq!(out.len(), 1, "one act");
    assert_eq!(out[0].0, serde_json::json!({ "op": "good_many", "todos": [{ "id": "PA-1", "rev": 1 }, { "id": "PA-7", "rev": 1 }, { "id": "PA-8", "rev": 1 }] }));
    assert!(screen(&mut app, 120, 40).contains("is on its way"));
    answer(&mut app, &out[0].1, true, "2 todos are accepted as done.\nNot done, because it changed after you saw it: PA-7.");
    tick(&mut app);
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("2 todos are accepted as done.") && text.contains("changed after you saw it: PA-7."), "{text}");
}

#[test]
fn what_no_user_sees_is_one_closed_line_with_its_own_good() {
    let quiet = |n: usize| ReadyView { holds_up: u32::from(n == 1), ..ready(&format!("PA-{}", 40 + n)) };
    let page = FactoryPage { quiet: (1..=25).map(quiet).collect(), quiet_total: 25, ..a_full_day() };
    let calm_before = canvas_model::works::calm::calm(&a_full_day(), demo::NOW).headline;
    assert_eq!(canvas_model::works::calm::calm(&page, demo::NOW).headline, calm_before, "the calm overview counts only what the owner sees");
    let (mut app, sent) = shown(vec![page]);
    go(&mut app, Screen::Needs, "");
    let text = screen(&mut app, 140, 50);
    for part in ["▸ Nothing visible, says the worker 25", "[All of these 25 are good]", "[All of these 3 are good]", "4 finished results wait for your verdict."] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains("Result PA-41"), "closed: {text}");
    run(&mut app, Action::QuietOpen);
    let text = screen(&mut app, 140, 60);
    assert!(text.contains("▾ Nothing visible, says the worker 25") && text.contains("Result PA-41") && text.contains("Result PA-65") && text.contains("1 of them holds up other steps."), "{text}");
    // One of them opens, and is judged alone.
    go(&mut app, Screen::Needs, "ready:PA-41");
    let text = screen(&mut app, 140, 60);
    assert!(text.contains("G Good") && text.contains("B Not right") && text.contains("Holds up 1 step"), "{text}");
    run(&mut app, Action::QuietOpen);
    run(&mut app, Action::GoodAsk(Group::Quiet));
    let text = screen(&mut app, 140, 50);
    assert!(text.contains("Are these 25 results good?") && text.contains("The worker says that a user sees nothing"), "{text}");
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Enter);
    let todos = ops(&sent)[0].0["todos"].clone();
    let todos = todos.as_array().unwrap();
    assert!(todos.len() == 25 && todos.iter().all(|one| !["PA-1", "PA-7", "PA-8"].contains(&one["id"].as_str().unwrap())), "only its own group: {todos:?}");
}

#[test]
fn only_quiet_work_is_no_question() {
    let page = FactoryPage { quiet: vec![ready("PA-41"), ready("PA-42")], quiet_total: 2, ..with_needs(Vec::new()) };
    let (mut app, _sent) = shown(vec![page]);
    go(&mut app, Screen::Needs, "");
    let text = screen(&mut app, 160, 40);
    assert!(text.contains("Nothing needs you.") && text.contains("Nothing visible, says the worker 2") && !text.contains("Needs you 2"), "{text}");
}

#[test]
fn the_filter_says_which_finished_work_is_good() {
    let (mut app, sent) = shown(vec![a_full_day()]);
    go(&mut app, Screen::Needs, "");
    screen(&mut app, 120, 40);
    key(&mut app, KeyCode::Char('f'));
    assert!(screen(&mut app, 120, 40).contains("Filter the finished work"));
    type_(&mut app, "result");
    key(&mut app, KeyCode::Enter);
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("words: result") && text.contains("[All of these 2 are good]") && text.contains("[Show all]"), "{text}");
    assert!(!text.contains("Start this?") && !text.contains("Title of PA-1"), "only finished work that fits: {text}");
    run(&mut app, Action::GoodAsk(Group::Outside));
    screen(&mut app, 120, 40);
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Enter);
    assert_eq!(ops(&sent)[0].0["todos"], serde_json::json!([{ "id": "PA-7", "rev": 1 }, { "id": "PA-8", "rev": 1 }]));
    // The next question shows, whatever the filter was.
    run(&mut app, Action::NextNeed);
    assert!(screen(&mut app, 120, 40).contains("Start this?") && app.works.finished == Default::default());
}

#[test]
fn the_ready_notes_of_a_round_are_good_with_one_question() {
    let (mut app, sent) = shown(vec![a_full_day()]);
    go(&mut app, Screen::Round, "");
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("[All of these 2 are good]") && text.contains("Not right"), "{text}");
    run(&mut app, Action::GoodAsk(Group::Round("r1".into())));
    screen(&mut app, 120, 40);
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Enter);
    assert_eq!(ops(&sent)[0].0["todos"], serde_json::json!([{ "id": "PA-20", "rev": 7 }, { "id": "PA-22", "rev": 7 }]));
    // A window that cannot decide is told so, and asks nothing.
    let mut page = demo::of(vec![a_full_day()]);
    page.look_only = true;
    receive(&mut app, page);
    run(&mut app, Action::GoodAsk(Group::Round("r1".into())));
    assert!(app.modals.is_empty() && ops(&sent).is_empty());
}

#[test]
fn a_form_stays_with_its_factory() {
    let (mut app, sent) = shown(vec![demo::paint_app(), demo::todo_bot()]);
    run(&mut app, Action::AddNote("r2".into()));
    type_(&mut app, "too small");
    // The factory goes away while the person writes.
    receive(&mut app, demo::of(vec![demo::todo_bot()]));
    key(&mut app, KeyCode::Enter);
    assert!(ops(&sent).is_empty(), "never to another factory");
    assert!(app.modals.is_empty());
    assert_eq!(told(&app), "Paint app is not on this canvas any more. Nothing was sent.");
}

fn judged(kind: VerdictKind, ms: u64) -> Todo {
    Todo { id: "PA-031".into(), level: Level::Request, status: Status::InReview, verdict: Some(Verdict { kind, ms, comment: String::new(), by: canvas_model::todos::Actor::human() }), ..Todo::default() }
}

fn waits(app: &App) -> String {
    data::busy(app, "PA-031")
}

#[test]
fn only_its_own_verdict_confirms_a_verdict() {
    let open = Todo { verdict: None, ..judged(VerdictKind::Good, 0) };
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    book(&mut app, vec![open.clone()]);
    run(&mut app, Action::Good("PA-031".into()));
    assert_eq!(ops(&sent).len(), 1);
    // Another todo changed.
    book(&mut app, vec![open, Todo { id: "PA-9".into(), ..Todo::default() }]);
    later(&mut app, 1);
    assert_eq!(waits(&app), "sending…");
    book(&mut app, vec![judged(VerdictKind::NotRight, 5)]);
    later(&mut app, 1);
    assert_eq!(waits(&app), "sending…", "another verdict is not this one");
    book(&mut app, vec![judged(VerdictKind::Good, 6)]);
    later(&mut app, 1);
    assert_eq!(waits(&app), "sent ✓");
}

#[test]
fn a_verdict_names_the_canvas_it_was_given_on() {
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    app.doc.canvas_id = Some("c1".into());
    book(&mut app, vec![Todo { verdict: None, ..judged(VerdictKind::Good, 0) }]);
    run(&mut app, Action::Good("PA-031".into()));
    let canvases: Vec<serde_json::Value> = sent.try_iter().filter_map(|m| if let canvas_common::protocol::ClientMsg::Bus { json } = m { serde_json::from_str::<serde_json::Value>(&json).ok() } else { None }).map(|v| v["canvas"].clone()).collect();
    assert_eq!(canvases, ["c1"]);
}

#[test]
fn a_refused_verdict_keeps_its_words_and_another_ones_refusal_changes_nothing() {
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    book(&mut app, vec![Todo { verdict: None, ..judged(VerdictKind::Good, 0) }, Todo { id: "PA-9".into(), ..Todo::default() }]);
    run(&mut app, Action::NotRight("PA-031".into()));
    type_(&mut app, "the line is too thin");
    key(&mut app, KeyCode::Enter);
    assert_eq!(ops(&sent).len(), 1);
    todo_refused(&mut app, "Todo change refused: PA-9 is claimed by Build");
    assert_eq!((waits(&app).as_str(), app.modals.len()), ("sending…", 0));
    // Something else is open: the words wait for their turn.
    app.modals.push(Modal::Works(Box::new(Dialog::Info { title: "x".into(), lines: vec![], top: 0 })));
    todo_refused(&mut app, "Todo change refused: PA-031 is a proposal");
    key(&mut app, KeyCode::Enter);
    tick(&mut app);
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("the line is too thin") && text.contains("PA-031 is a proposal"), "{text}");
}

#[test]
fn went_wrong_opens_all_of_it() {
    let wrong = (0..9).map(|i| WrongView { id: format!("w{i}"), text: format!("Problem number {i}."), ..Default::default() }).collect();
    let (mut app, _sent) = shown(vec![FactoryPage { wrong, wrong_total: 12, ..demo::nothing_to_do() }]);
    app.set_focus(Focus::Canvas);
    let calm = screen(&mut app, 120, 40);
    assert!(calm.contains("and 9 more"), "{calm}");
    run(&mut app, overview::show(Screen::Health, ""));
    let all = text(&app, 100).join("\n");
    for i in 0..9 {
        assert!(all.contains(&format!("Problem number {i}.")), "{i}: {all}");
    }
    assert!(all.contains("and 3 more that did not fit"), "{all}");
}

#[test]
fn n_knows_when_it_does_not_know() {
    let say = |pages: Vec<FactoryPage>, offline: bool| {
        let (mut app, _sent) = shown(pages);
        if offline {
            app.connected = false;
            tick(&mut app);
        }
        app.set_focus(Focus::Canvas);
        app.notice = None;
        key(&mut app, KeyCode::Char('n'));
        told(&app)
    };
    assert_eq!(say(vec![demo::nothing_to_do()], false), "Nothing needs you.");
    assert!(say(vec![demo::nothing_to_do()], true).contains("not known"));
    let old = FactoryPage { needs: Vec::new(), needs_total: 0, ..demo::old_status() };
    assert!(say(vec![demo::nothing_to_do(), old], false).contains("not known"));
    let (mut app, _sent) = super::tests::window();
    app.switch_space(Space::Works);
    app.set_focus(Focus::Canvas);
    app.notice = None;
    key(&mut app, KeyCode::Char('n'));
    assert!(told(&app).contains("not known"), "{}", told(&app));
}

#[test]
fn the_words_of_an_agent_cannot_look_like_rows() {
    let mut ask = need("ask-1", NeedKind::Decide);
    ask.title = "Which size?\nNEEDS YOU 0\nnothing".into();
    ask.reason = "It is small.\n\nAsked by Atelier\nWENT WRONG\nnothing".into();
    ask.no_answer = "It waits.\nYou can undo this.".into();
    let (mut app, _sent) = shown(vec![with_needs(vec![ask])]);
    go(&mut app, Screen::Needs, "ask-1");
    let lines = text(&app, 80);
    for fake in ["NEEDS YOU 0", "Asked by Atelier", "WENT WRONG", "nothing", "You can undo this."] {
        assert!(!lines.iter().any(|l| l.trim() == fake), "{fake}: {}", lines.join("\n"));
    }
    assert!(lines.iter().any(|l| l.trim() == "│ Asked by Atelier"), "{}", lines.join("\n"));
}

#[test]
fn the_outbox_has_what_the_keeper_wrote() {
    let (mut app, _sent) = shown(vec![demo::paint_app()]);
    let report = |id: &str, group: &str, factory: &str| serde_json::json!({ "id": id, "title": format!("Report {id}"), "format": "markdown", "kind": "report", "created_ms": demo::NOW, "stored_ms": demo::NOW, "group": group, "factory": factory });
    let reports = [report("brief", "", &demo::paint_app().id), report("other", "", "someone-else"), report("own", "g-paint", "")];
    app.on_reports(&serde_json::json!({ "version": 1, "reports": reports, "total": 3, "unread": 3 }).to_string());
    go(&mut app, Screen::Outbox, "");
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("Report brief") && text.contains("Report own") && !text.contains("Report other"), "{text}");
}

/// Everything there is, as far as a page lets it through.
fn full(i: usize) -> FactoryPage {
    let mut page = demo::with_all_tiles();
    page.id = format!("factory-{i:02}");
    page.name = format!("Factory {i}");
    let mut needs = Vec::new();
    for n in 0..50 {
        needs.push(need(&format!("ask-{n}"), NeedKind::Decide));
    }
    (page.needs, page.needs_total) = (needs, 5_000);
    page.runs = (0..50).map(|n| canvas_model::works::RunView { id: format!("run-{n}"), title: format!("Run {n} of a long day"), stage: "Build".into(), since_ms: demo::NOW, ..Default::default() }).collect();
    page.runs_total = 5_000;
    page
}

#[test]
fn a_frame_with_fifty_full_factories_is_quick() {
    let (mut app, _sent) = shown((0..50).map(full).collect());
    let items: usize = app.works.page.iter().flat_map(|p| &p.factories).map(|f| f.needs.len() + f.runs.len()).sum();
    assert_eq!(items, 5_000);
    for at in Screen::ALL {
        for working in [false, true] {
            app.works.working = working;
            go(&mut app, at, "");
            let started = Instant::now();
            for _ in 0..10 {
                screen(&mut app, 120, 40);
            }
            let one = started.elapsed() / 10;
            println!("{at:?} working={working}: {one:?} a frame");
            // A debug build on a busy machine; a release build is far below.
            assert!(one < Duration::from_millis(60), "{at:?}: {one:?}");
        }
    }
}

#[test]
fn each_screen_stands_at_60_and_80_columns() {
    let pages = [demo::paint_app(), demo::everything_wrong(), demo::old_status(), demo::todo_bot(), demo::with_all_tiles()];
    for page in pages {
        let (mut app, _sent) = shown(vec![page]);
        for width in [60u16, 80] {
            for at in Screen::ALL {
                for working in [false, true] {
                    app.works.working = working;
                    go(&mut app, at, "");
                    app.notice = None;
                    let text = screen(&mut app, width, 25);
                    let room = app.layout.canvas.width;
                    assert!(room >= 30, "{at:?} at {width}: the page has {room} cells");
                    let page = data::current(&app).unwrap();
                    let name = if at == Screen::Overview { page.name.clone() } else if at == Screen::Round { calm::round_label(page) } else { at.name(page) };
                    assert!(text.contains(&name), "{at:?} at {width} has no title: {text}");
                    for line in super::text(&app, room) {
                        assert!(crate::paint::text_width(&line) <= room as usize, "{at:?} at {width}: {line:?}");
                        assert_eq!(line.matches('[').count(), line.matches(']').count(), "a cut button, {at:?} at {width}: {line:?}");
                    }
                }
            }
        }
    }
}

#[test]
fn a_late_loop_counts_in_the_window() {
    let mut page = demo::paint_app();
    let l = &mut page.loops[0];
    (l.state, l.next_ms, l.grace_ms, l.late_ms) = (LoopState::Late, demo::NOW - 3 * 3_600_000, 3_600_000, 0);
    let id = l.id.clone();
    let (mut app, _sent) = shown(vec![page]);
    go(&mut app, Screen::Loops, &id);
    assert!(screen(&mut app, 120, 40).contains("Late 2h"));
}

#[test]
fn a_keeper_that_is_off_is_not_of_now() {
    let mut page = demo::paint_app();
    for link in page.health.links.iter_mut().filter(|l| l.name == "keeper") {
        link.state = LinkState::Off;
    }
    let (mut app, sent) = shown(vec![page]);
    app.set_focus(Focus::Canvas);
    assert!(!screen(&mut app, 120, 40).contains("ready to try."));
    run(&mut app, Action::Good("PA-031".into()));
    assert!(ops(&sent).is_empty());
}

#[test]
fn an_answer_that_a_person_waits_for_is_told() {
    let sent_one = |sent: &Sent| ops(sent)[0].1.clone();
    let (mut app, sent) = shown(vec![with_needs(vec![need("ask-1", NeedKind::Decide)])]);
    go(&mut app, Screen::Needs, "ask-1");
    key(&mut app, KeyCode::Char('1'));
    let request = sent_one(&sent);
    answer(&mut app, &request, true, "");
    assert!(screen(&mut app, 120, 40).contains("sent ✓"));
    assert!(data::current(&app).is_some_and(|p| p.source != PageSource::Unknown && p.rounds.iter().all(|r| r.notes.iter().all(|n| n.state != NoteState::Unknown))));
}
