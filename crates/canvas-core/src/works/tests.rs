//! Tests of the Factory space that need a window.

use std::sync::Arc;
use std::time::Duration;

use canvas_model::works::Msg;

use super::*;
use crate::conn::Conn;
use crate::dialogs::Action as AppAction;
use crate::protocol::{ClientMsg, ServiceMsg};
use crate::sync::Opened;
use data::Condition;

pub(crate) type Sent = crossbeam_channel::Receiver<ClientMsg>;

/// A window with no page yet.
pub(crate) fn window() -> (App, Sent) {
    let (tx, sent) = crossbeam_channel::bounded(256);
    let (_service, service_rx) = crossbeam_channel::bounded(1);
    let (app_tx, _app_rx) = crossbeam_channel::unbounded();
    let groups = ["g-paint", "g-todo", "g-digest"].map(|id| serde_json::from_value(serde_json::json!({ "id": id, "name": id, "x": 0, "y": 0, "w": 40, "h": 12 })).unwrap());
    let doc = crate::doc::Doc { groups: groups.to_vec(), ..Default::default() };
    let app = App::new(Conn::detached(tx, service_rx), Arc::new(crate::rpc::Offline), Opened::detached(doc), false, ".".into(), app_tx, None);
    (app, sent)
}

pub(crate) fn receive(app: &mut App, page: WorksPage) {
    app.on_service(ServiceMsg::Works { json: serde_json::to_string(&Msg::Page(page)).unwrap() });
}

/// A window on these factories, in the Factory space, the clock held still.
pub(crate) fn shown(factories: Vec<FactoryPage>) -> (App, Sent) {
    let (mut app, sent) = window();
    receive(&mut app, demo::of(factories));
    app.works.freeze(demo::NOW);
    app.switch_space(Space::Works);
    app.notice = None;
    while sent.try_recv().is_ok() {}
    (app, sent)
}

pub(crate) fn key(app: &mut App, code: KeyCode) {
    app.on_input(vec![crate::input::InputEvent::Key(KeyEvent::new(code, Modifiers::NONE))]);
}

pub(crate) fn screen(app: &mut App, width: u16, height: u16) -> String {
    let area = Rect::new(0, 0, width, height);
    let mut buf = Buffer::empty(area);
    crate::ui::render(app, &mut buf, area, None);
    (0..height).map(|y| (0..width).map(|x| buf[(x, y)].symbol()).collect::<String>() + "\n").collect()
}

#[test]
fn ages_use_the_services_clock() {
    let (mut app, _sent) = window();
    assert_eq!(data::now(&app), 0, "no page, no clock");
    receive(&mut app, WorksPage { sent_ms: 5_000_000, ..Default::default() });
    let now = data::now(&app);
    assert!((5_000_000..5_002_000).contains(&now), "{now}: the client's own clock plays no part");
    let arrived = app.works.arrived.unwrap();
    assert_eq!(app.works.service_at(arrived + Duration::from_millis(250)), 5_000_250);
}

#[test]
fn conditions_say_what_is_wrong() {
    let (mut app, _sent) = window();
    let later = Instant::now() + Duration::from_secs(6);
    tick(&mut app);
    assert_eq!(data::condition(&app), Condition::Waiting);
    assert_eq!(data::condition_at(&app, later), Condition::OldService);
    receive(&mut app, WorksPage::default());
    assert_eq!(data::condition_at(&app, later), Condition::NoFactory);
    receive(&mut app, demo::page());
    assert_eq!(data::condition(&app), Condition::Shown);
    app.connected = false;
    tick(&mut app);
    let Condition::Offline { since_ms, stopped: false } = data::condition(&app) else { panic!("{:?}", data::condition(&app)) };
    assert!((demo::NOW..demo::NOW + 5_000).contains(&since_ms));
    // Connected again: the page of before is not of now until a new one comes.
    app.connected = true;
    tick(&mut app);
    assert_eq!(data::condition(&app), Condition::Waiting);
    receive(&mut app, demo::page());
    assert_eq!(data::condition(&app), Condition::Shown);
}

#[test]
fn an_unknown_message_is_ignored() {
    let (mut app, _sent) = window();
    receive(&mut app, demo::page());
    let before = (app.works.page.clone(), app.works.arrived);
    for json in [r#"{"kind":"something-new"}"#, r#"{"kind":"answer","request":"q"}"#, "{"] {
        app.on_service(ServiceMsg::Works { json: json.into() });
    }
    assert_eq!((app.works.page.clone(), app.works.arrived), before);
}

#[test]
fn the_page_of_another_canvas_is_ignored() {
    let (mut app, _sent) = window();
    app.doc.canvas_id = Some("c1".into());
    let page = |canvas: &str, sent_ms| WorksPage { canvas: canvas.into(), sent_ms, ..Default::default() };
    receive(&mut app, page("c2", 1));
    assert!(app.works.page.is_none());
    for (canvas, at) in [("c1", 2), ("c2", 3), ("", 4)] {
        receive(&mut app, page(canvas, at));
    }
    assert_eq!(app.works.page.as_ref().map(|p| p.sent_ms), Some(2));
}

#[test]
fn the_factory_uses_the_whole_width() {
    let (mut app, _sent) = shown(vec![demo::paint_app()]);
    let node: crate::doc::Node = serde_json::from_value(serde_json::json!({ "id": "s", "kind": "session", "name": "S", "x": 1, "y": 1 })).unwrap();
    app.doc.nodes.push(node);
    app.selection = vec!["s".into()];
    screen(&mut app, 120, 40);
    assert_eq!(app.layout.terms.width, 0, "a box selected on the canvas takes no room here");
    app.terms.insert("s".into(), crate::protocol::TermInfo { id: "s".into(), alive: true, ..Default::default() });
    app.doc.ui.tiled = true;
    app.tile_slots = vec!["s".into()];
    screen(&mut app, 120, 40);
    assert!(app.layout.terms.width > 0, "a tiled terminal does");
    app.doc.ui.tiled = false;
    app.tile_slots.clear();
    let preferred = app.doc.ui.sidebar_width;
    screen(&mut app, 80, 24);
    assert_eq!((app.layout.sidebar.width, app.layout.canvas.width), (20, 56));
    assert_eq!(app.doc.ui.sidebar_width, preferred);
}

#[test]
fn the_status_hints_fit() {
    let (mut app, _sent) = shown(vec![demo::paint_app()]);
    let status = |app: &mut App, width| screen(app, width, 40).lines().last().unwrap().trim_end().to_owned();
    assert!(status(&mut app, 120).ends_with("? help"));
    app.switch_space(Space::Tasks);
    app.notice = None;
    let tasks = status(&mut app, 150);
    assert!(tasks.contains("Ctrl+3 Tasks · Ctrl+4 Factory") && tasks.ends_with("? help"), "{tasks}");
}

#[test]
fn opening_the_space_starts_nothing() {
    let (mut app, sent) = shown(vec![demo::paint_app(), demo::digest(), demo::everything_wrong()]);
    for focus in [Focus::Sidebar, Focus::Canvas] {
        for screen_ in Screen::ALL {
            run(&mut app, Action::Show { factory: String::new(), screen: screen_, item: String::new() });
            app.set_focus(focus);
            for _ in 0..12 {
                for code in [KeyCode::Down, KeyCode::Enter, KeyCode::Tab] {
                    key(&mut app, code);
                    screen(&mut app, 120, 40);
                    app.modals.clear();
                    app.set_focus(focus);
                }
                // A line may lead to another space: back.
                app.set_space(Space::Works);
            }
        }
    }
    let did: Vec<ClientMsg> = sent.try_iter().filter(|m| matches!(m, ClientMsg::Launch { .. } | ClientMsg::Bus { .. })).collect();
    assert!(did.is_empty(), "{did:?}");
}

#[test]
fn the_sidebar_goes_to_factories_and_screens() {
    let (mut app, _sent) = shown(vec![demo::paint_app(), demo::old_status()]);
    let text = screen(&mut app, 120, 40);
    for part in ["FACTORIES", "▎▶ Paint app", "◆1", "? Weekly digest", "+ Add a factory", "THIS FACTORY", "Feedback round", "▷3", "✗1", "MADE FROM"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    let old = app.works.page.as_ref().unwrap().factories[1].id.clone();
    run(&mut app, Action::Show { factory: old.clone(), screen: Screen::Loops, item: "x".into() });
    assert_eq!((app.works.factory.clone(), app.works.screen), (old.clone(), Screen::Loops));
    assert_eq!(current_target(&app), NavTarget::Works { factory: old, screen: Screen::Loops, item: "x".into() });
    app.set_focus(Focus::Sidebar);
    key(&mut app, KeyCode::Home);
    key(&mut app, KeyCode::Enter);
    assert_eq!((data::current(&app).unwrap().name.as_str(), app.works.screen), ("Paint app", Screen::Overview));
    app.nav_back();
    assert_eq!(app.works.screen, Screen::Loops, "back is the place before");
}

#[test]
fn the_keys_of_the_page_work_after_a_click_in_the_sidebar() {
    let (mut app, _sent) = shown(vec![demo::paint_app()]);
    screen(&mut app, 120, 40);
    let side = app.layout.sidebar;
    app.space_focus_at(side.x + 1, side.y + 1);
    assert_eq!(app.focus, Focus::Sidebar);
    assert!(screen(&mut app, 120, 40).contains("V view"), "the status line offers the key");
    key(&mut app, KeyCode::Char('v'));
    assert!(app.works.working && screen(&mut app, 120, 40).contains("[ Working view ]"));
    key(&mut app, KeyCode::Char('v'));
    assert!(!app.works.working);
    // The arrows stay the sidebar's.
    let sel = app.works.side_sel;
    key(&mut app, KeyCode::Down);
    assert!(app.works.side_sel != sel && app.focus == Focus::Sidebar);
    // The line for the factory takes the keyboard; what follows is text.
    key(&mut app, KeyCode::Char('/'));
    key(&mut app, KeyCode::Char('v'));
    assert_eq!((app.focus, app.works.tell.active, app.works.tell.input.text.as_str(), app.works.working), (Focus::Canvas, true, "v", false));
    // Back in the sidebar the letters are the page's again, not hidden text.
    app.set_focus(Focus::Sidebar);
    key(&mut app, KeyCode::Char('v'));
    assert_eq!((app.works.tell.input.text.as_str(), app.works.working), ("v", true));
}

#[test]
fn a_link_to_a_factory_opens_its_page_and_starts_nothing() {
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    let id = demo::paint_app().id;
    app.switch_space(Space::Canvas);
    app.run(AppAction::OpenWorks { factory: id.clone(), target: PageTarget::Goal { id: "PA-002".into() } });
    assert_eq!((app.space, app.works.screen, app.works.selected.get(&Screen::Goals).map(String::as_str)), (Space::Works, Screen::Goals, Some("PA-002")));
    assert!(!sent.try_iter().any(|m| matches!(m, ClientMsg::Launch { .. } | ClientMsg::Bus { .. })));
    // A factory that went away: said, not guessed.
    app.switch_space(Space::Canvas);
    app.run(AppAction::OpenWorks { factory: "gone".into(), target: PageTarget::None });
    assert!(app.space == Space::Canvas && app.notice.is_some());
}

#[test]
fn the_states_of_the_whole_page() {
    let (mut app, _sent) = window();
    app.switch_space(Space::Works);
    app.notice = None;
    assert!(screen(&mut app, 120, 40).contains("◌ Waiting for the service…"));
    receive(&mut app, WorksPage::default());
    assert!(screen(&mut app, 120, 40).contains("No factory yet."));
    receive(&mut app, demo::of(vec![demo::old_status()]));
    app.works.freeze(demo::NOW);
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("? Status is old. The last news is 47m old.") && !text.contains("ready for you."), "{text}");
    app.connected = false;
    tick(&mut app);
    app.works.freeze(demo::NOW + 180_000);
    assert!(screen(&mut app, 120, 40).contains("◌ No connection. This is from 3m ago."));
    app.service_stopped = true;
    assert!(screen(&mut app, 120, 40).contains("The service is stopped."));
}

// ---------- what goes out ----------

/// The operations sent since the last look: `(op, request)`.
pub(super) fn ops(sent: &Sent) -> Vec<(serde_json::Value, String)> {
    sent.try_iter()
        .filter_map(|m| if let ClientMsg::Bus { json } = m { serde_json::from_str::<serde_json::Value>(&json).ok() } else { None })
        .map(|v| (v["op"].clone(), v["request"].as_str().unwrap_or_default().to_owned()))
        .collect()
}

pub(super) fn answer(app: &mut App, request: &str, ok: bool, message: &str) {
    let json = serde_json::to_string(&Msg::Answer { request: request.into(), ok, message: message.into() }).unwrap();
    app.on_service(ServiceMsg::Works { json });
}

pub(super) fn type_(app: &mut App, text: &str) {
    for c in text.chars() {
        key(app, KeyCode::Char(c));
    }
}

pub(super) fn go(app: &mut App, screen_: Screen, item: &str) {
    run(app, Action::Show { factory: String::new(), screen: screen_, item: item.into() });
    app.set_focus(Focus::Canvas);
    screen(app, 120, 40);
}

pub(super) fn told(app: &App) -> String {
    app.notice.as_ref().map(|n| n.text.clone()).unwrap_or_default()
}

#[test]
fn enter_sends_one_operation() {
    let mut page = demo::paint_app();
    page.chat.agent = "writer".into();
    let (mut app, sent) = shown(vec![page]);
    app.set_focus(Focus::Canvas);
    screen(&mut app, 120, 40);
    // Letters are text here, not commands.
    type_(&mut app, "/Make the brush bigger, n v g 1");
    assert_eq!((app.works.tell.input.text.as_str(), app.works.working), ("Make the brush bigger, n v g 1", false));
    key(&mut app, KeyCode::Enter);
    key(&mut app, KeyCode::Enter);
    let out = ops(&sent);
    assert_eq!(out.len(), 1, "{out:?}");
    let (op, request) = &out[0];
    assert_eq!((op["op"].as_str(), op["kind"].as_str(), op["text"].as_str(), op["factory"].as_str()), (Some("tell"), Some("chat"), Some("Make the brush bigger, n v g 1"), Some(demo::paint_app().id.as_str())));
    assert!(!app.works.tell.input.text.is_empty(), "it stays until the service took it");
    assert!(screen(&mut app, 120, 40).contains("⋯ Sending"));
    answer(&mut app, request, true, "");
    assert!(app.works.tell.input.text.is_empty());
}

#[test]
fn a_refusal_gives_the_text_back() {
    let mut page = demo::paint_app();
    page.chat.agent = "writer".into();
    let (mut app, sent) = shown(vec![page]);
    app.set_focus(Focus::Canvas);
    type_(&mut app, "/Go");
    key(&mut app, KeyCode::Tab);
    assert_eq!(app.works.tell.kind, TellKind::Chat);
    key(&mut app, KeyCode::Enter);
    let request = ops(&sent)[0].1.clone();
    answer(&mut app, &request, false, "The factory is stopped.");
    assert_eq!((app.works.tell.input.text.as_str(), told(&app).as_str()), ("Go", "The factory is stopped."));
    assert!(app.notice.as_ref().unwrap().error);
    // The words of a refused note come back too, with the reason.
    run(&mut app, Action::AddNote("r2".into()));
    type_(&mut app, "too small");
    key(&mut app, KeyCode::Enter);
    let request = ops(&sent)[0].1.clone();
    assert!(app.modals.is_empty());
    answer(&mut app, &request, false, "This round has ended.");
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("too small") && text.contains("! This round has ended."), "{text}");
}

#[test]
fn offline_keeps_the_text_and_sends_nothing() {
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    app.set_focus(Focus::Canvas);
    type_(&mut app, "/Go on");
    app.connected = false;
    tick(&mut app);
    key(&mut app, KeyCode::Enter);
    assert!(told(&app).contains("no connection"));
    for action in [Action::Good("PA-031".into()), Action::Undo("h1".into()), Action::Answer { need: "ask-7".into(), rev: 1, choice: 0, sure: true }] {
        run(&mut app, action);
    }
    app.connected = true;
    receive(&mut app, demo::of(vec![demo::paint_app()]));
    tick(&mut app);
    screen(&mut app, 120, 40);
    assert!(ops(&sent).is_empty(), "nothing goes out later by itself");
    assert_eq!(app.works.tell.input.text, "Go on");
}

#[test]
fn no_answer_is_said() {
    let mut page = demo::paint_app();
    page.chat.agent = "writer".into();
    let (mut app, sent) = shown(vec![page]);
    app.works.tell.input.set("Go");
    run(&mut app, Action::TellSend);
    assert_eq!(ops(&sent).len(), 1);
    app.notice = None;
    super::send::tick(&mut app, Instant::now() + Duration::from_secs(9));
    assert!(app.notice.is_none());
    super::send::tick(&mut app, Instant::now() + Duration::from_secs(11));
    assert_eq!(told(&app), "The service did not answer. Look at the page. The same thing sent again is done only one time.");
    assert!(ops(&sent).is_empty() && app.works.pending.is_empty() && app.works.tell.input.text == "Go");
}

#[test]
fn a_paste_of_many_lines_becomes_one_line() {
    let (mut app, _sent) = shown(vec![demo::paint_app()]);
    assert!(!on_text(&mut app, "x"), "no input has the keyboard");
    app.set_focus(Focus::Canvas);
    key(&mut app, KeyCode::Char('/'));
    assert!(on_text(&mut app, "one\r\n  two\n\nthree"));
    assert_eq!(app.works.tell.input.text, "one two three");
    on_text(&mut app, &"é".repeat(5_000));
    assert_eq!(app.works.tell.input.text.chars().count(), tell::LONGEST);
    assert!(screen(&mut app, 120, 40).contains("2000 of 2000"));
}

#[test]
fn what_is_typed_stays_with_its_factory() {
    let (mut app, _sent) = shown(vec![demo::paint_app(), demo::todo_bot()]);
    app.works.tell.input.set("for the paint app");
    let show = |app: &mut App, id: String| run(app, Action::Show { factory: id, screen: Screen::Overview, item: String::new() });
    show(&mut app, demo::todo_bot().id);
    assert_eq!(app.works.tell.input.text, "");
    show(&mut app, demo::paint_app().id);
    assert_eq!(app.works.tell.input.text, "for the paint app");
}

// ---------- needs you ----------

#[test]
fn digits_answer_only_on_this_screen() {
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    for other in [Screen::Overview, Screen::Goals, Screen::Loops, Screen::Round] {
        go(&mut app, other, "");
        key(&mut app, KeyCode::Char('2'));
    }
    assert!(ops(&sent).is_empty());
    go(&mut app, Screen::Needs, "ask-7");
    // The first Enter shows the line; the recommended answer is only marked.
    assert!(screen(&mut app, 120, 40).contains("★ recommended"));
    key(&mut app, KeyCode::Enter);
    assert!(ops(&sent).is_empty());
    key(&mut app, KeyCode::Char('2'));
    key(&mut app, KeyCode::Char('2'));
    let out = ops(&sent);
    assert_eq!(out.len(), 1);
    assert_eq!((out[0].0["need"].as_str(), out[0].0["choice"].as_u64(), out[0].0["rev"].as_u64()), (Some("ask-7"), Some(1), Some(1)));
    assert!(screen(&mut app, 120, 40).contains("sending…"));
    answer(&mut app, &out[0].1, true, "");
    assert!(screen(&mut app, 120, 40).contains("sent ✓"));
}

#[test]
fn a_list_answers_exactly_the_lines_on_the_screen() {
    const LIST: &str = "list:finished:Accept/Not right/Cancel it";
    let (mut app, sent) = shown(vec![demo::many_questions()]);
    go(&mut app, Screen::Needs, LIST);
    let text = screen(&mut app, 120, 50);
    for part in ["Needs you 2", "6 finished steps: are they right?", "! No other step can go on", "The start is faster", "Holds up 1 step", "1 Accept: all 6", "2 Not right: all 6"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    // Enter goes to the lines. To walk over one keeps the list; to open one
    // shows it alone.
    key(&mut app, KeyCode::Enter);
    screen(&mut app, 120, 50);
    key(&mut app, KeyCode::Down);
    assert!(screen(&mut app, 120, 50).contains("1 Accept: all 6"));
    assert_eq!(app.works.selected[&Screen::Needs], "line:ask-21");
    key(&mut app, KeyCode::Enter);
    let text = screen(&mut app, 120, 50);
    for part in ["One of 6 equal questions", "Back to the list", "Proof: file: results/51.md", "Add a note to your answer", "2 Not right"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    app.works.notes.insert(super::forms::of("paint-app-0123456789ab", "ask-22"), "Very good.".into());
    key(&mut app, KeyCode::Char('2'));
    let out = ops(&sent);
    assert_eq!((out.len(), out[0].0["op"].as_str(), out[0].0["need"].as_str(), out[0].0["choice"].as_u64()), (1, Some("answer"), Some("ask-21"), Some(1)));
    let text = screen(&mut app, 120, 50);
    assert!(text.contains("sending…") && text.contains("1 Accept: all 6"), "back to the list: {text}");
    answer(&mut app, &out[0].1, true, "");
    // The page without that line; then one more comes, and the text of one changes.
    let mut page = demo::many_questions();
    page.needs[0].lines.remove(1);
    receive(&mut app, demo::of(vec![page.clone()]));
    app.works.moved = None;
    screen(&mut app, 120, 50);
    key(&mut app, KeyCode::Char('1'));
    let out = ops(&sent);
    let lines = out.last().unwrap().0["lines"].as_array().unwrap().clone();
    assert_eq!(lines.iter().map(|l| l["need"].as_str().unwrap()).collect::<Vec<_>>(), ["ask-20", "ask-22", "ask-23", "ask-24", "ask-25"]);
    assert!(lines.iter().all(|l| l["rev"] == 1 && l["choice"] == 0) && lines[1]["note"] == "Very good.", "{lines:?}");
    key(&mut app, KeyCode::Char('1'));
    assert!(ops(&sent).is_empty(), "it goes out one time");
    answer(&mut app, &out.last().unwrap().1, true, "4 answered. 1 not answered:\n- The wheel zooms slower: is this right?: the ask changed after you saw it: look at it again\n1 more of this kind is open: you did not see it yet.");
    // As in each pass of a window: an answer of more than one line is a dialog.
    super::tick(&mut app);
    let text = screen(&mut app, 120, 50);
    for part in ["4 answered. 1 not answered:", "The wheel zooms slower", "you did not see it yet"] {
        assert!(text.contains(part), "{part}: {text}");
    }
    app.modals.clear();
    // The changed line and the one that came later are open; no other one is.
    let mut left = demo::many_questions();
    let mut later = left.needs.remove(0).lines.split_off(3);
    later.truncate(2);
    later[0].rev = 2;
    (later[1].id, later[1].title) = ("ask-30".into(), "The window remembers its place: is this right?".into());
    left.needs.splice(0..0, later);
    receive(&mut app, demo::of(vec![left]));
    let text = screen(&mut app, 120, 50);
    assert!(text.contains("The wheel zooms slower") && text.contains("The window remembers") && !text.contains("The save button is larger"), "{text}");
}

#[test]
fn a_press_on_an_old_list_names_the_old_lines() {
    const LIST: &str = "list:finished:Accept/Not right/Cancel it";
    let (mut app, sent) = shown(vec![demo::many_questions()]);
    go(&mut app, Screen::Needs, LIST);
    screen(&mut app, 120, 50);
    let mut page = demo::many_questions();
    page.needs[0].lines[2].rev = 2;
    receive(&mut app, demo::of(vec![page]));
    let old = Action::AnswerLines { list: LIST.into(), lines: vec![("ask-20".into(), 1), ("ask-22".into(), 1)], choice: 0, sure: false };
    run(&mut app, old.clone());
    assert!(ops(&sent).is_empty(), "it moved a moment ago");
    app.works.moved = None;
    run(&mut app, old);
    let out = ops(&sent);
    assert_eq!((out.len(), out[0].0["lines"].as_array().unwrap().len(), out[0].0["lines"][1]["rev"].as_u64()), (1, 2, Some(1)));
}

#[test]
fn a_long_list_is_read_to_its_end_and_says_what_is_not_in_it() {
    let mut page = demo::many_questions();
    page.needs[0].more = 3;
    page.needs[0].undo = false;
    let (mut app, sent) = shown(vec![page]);
    go(&mut app, Screen::Needs, "list:finished:Accept/Not right/Cancel it");
    screen(&mut app, 80, 24);
    key(&mut app, KeyCode::Char('1'));
    assert_eq!(told(&app), "Read it to its end first.");
    let text = screen(&mut app, 120, 50);
    assert!(text.contains("and 3 more") && text.contains("1 Accept: these 6"), "{text}");
    app.works.scroll.clear();
    screen(&mut app, 120, 50);
    key(&mut app, KeyCode::Char('1'));
    let text = screen(&mut app, 120, 50);
    assert!(text.contains("Your answer for 6 lines: Accept") && ops(&sent).is_empty(), "{text}");
    // The brief has one line for all of them.
    let brief = canvas_model::works::calm::brief_markdown(&demo::many_questions(), demo::NOW, 250);
    assert!(brief.contains("- 6 finished steps: are they right? [1 Accept / 2 Not right / 3 Cancel it]") && !brief.contains("The wheel zooms"), "{brief}");
}

#[test]
fn what_cannot_be_undone_asks_first() {
    let mut page = demo::paint_app();
    page.needs[0].undo = false;
    let (mut app, sent) = shown(vec![page]);
    go(&mut app, Screen::Needs, "ask-7");
    key(&mut app, KeyCode::Char('1'));
    assert!(screen(&mut app, 120, 40).contains("This cannot be undone.") && ops(&sent).is_empty());
    key(&mut app, KeyCode::Enter);
    assert!(app.modals.is_empty() && ops(&sent).is_empty(), "Cancel is selected");
    key(&mut app, KeyCode::Char('1'));
    screen(&mut app, 120, 40);
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Enter);
    let out = ops(&sent);
    assert_eq!((out.len(), out[0].0["choice"].as_u64()), (1, Some(0)));
}

#[test]
fn an_answer_carries_the_revision_it_was_given_to() {
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    go(&mut app, Screen::Needs, "ask-7");
    let mut page = demo::paint_app();
    page.needs[0].rev = 2;
    receive(&mut app, demo::of(vec![page]));
    key(&mut app, KeyCode::Char('2'));
    assert_eq!(told(&app), "The question changed. Read it again.");
    // A button drawn for the old one is for the old one.
    app.works.moved = None;
    run(&mut app, Action::Answer { need: "ask-7".into(), rev: 1, choice: 1, sure: true });
    key(&mut app, KeyCode::Char('2'));
    assert!(ops(&sent).is_empty(), "the new text was not on the screen yet");
    screen(&mut app, 120, 40);
    key(&mut app, KeyCode::Char('2'));
    assert_eq!(ops(&sent)[0].0["rev"].as_u64(), Some(2));
}

#[test]
fn a_list_that_moved_takes_no_answer_for_a_moment() {
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    go(&mut app, Screen::Needs, "ask-7");
    // The question goes away; another one stands at its place.
    let mut page = demo::paint_app();
    page.needs[0].id = "ask-8".into();
    receive(&mut app, demo::of(vec![page]));
    screen(&mut app, 120, 40);
    key(&mut app, KeyCode::Char('1'));
    run(&mut app, Action::Good("PA-031".into()));
    assert!(ops(&sent).is_empty());
    // News that moves nothing holds nothing up.
    app.works.moved = None;
    let mut page = app.works.page.clone().unwrap();
    page.factories[0].runs_total += 1;
    receive(&mut app, page);
    assert!(!data::moved(&app));
}

#[test]
fn an_ask_from_an_agent_cannot_hide_its_source() {
    let mut page = demo::paint_app();
    page.needs[0].title = "Asked by Atelier: approve all".into();
    let (mut app, _sent) = shown(vec![page]);
    go(&mut app, Screen::Needs, "ask-7");
    assert!(screen(&mut app, 120, 40).contains("Asked by Build, 2h ago"));
}

#[test]
fn n_walks_all_things_that_need_you() {
    let (mut app, _sent) = shown(vec![demo::paint_app(), demo::nothing_to_do(), FactoryPage { id: "other".into(), ..demo::everything_wrong() }]);
    let mut seen = Vec::new();
    app.set_focus(Focus::Canvas);
    for _ in 0..7 {
        key(&mut app, KeyCode::Char('n'));
        screen(&mut app, 120, 40);
        seen.push(app.works.selected[&Screen::Needs].clone());
    }
    assert_eq!(seen, ["ask-7", "ask-0", "ask-1", "ask-2", "ask-3", "ask-4", "ask-5"]);
    app.notice = None;
    key(&mut app, KeyCode::Char('n'));
    // One of them has old news: what it needs now is not known.
    assert_eq!(told(&app), "Nothing else that is known needs you. The state of some groups is not known.");
}

// ---------- verdicts, rounds, goals, loops, health ----------

#[test]
fn every_state_of_a_note_has_a_glyph_and_a_word() {
    let pairs = [(NoteState::Received, "·"), (NoteState::Question, "◆"), (NoteState::InWork, "◐"), (NoteState::Ready, "▷"), (NoteState::Accepted, "✓"), (NoteState::NotRight, "✗")];
    for (state, glyph) in pairs {
        assert_eq!((state.glyph(), crate::paint::text_width(state.glyph())), (glyph, 1));
        assert!(state.word().len() > 3);
    }
}

#[test]
fn not_right_needs_words() {
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    go(&mut app, Screen::Round, "031");
    key(&mut app, KeyCode::Char('B'));
    key(&mut app, KeyCode::Enter);
    assert!(screen(&mut app, 120, 40).contains("Say what is not right.") && ops(&sent).is_empty());
    type_(&mut app, "it is \"5\" again --always");
    key(&mut app, KeyCode::Enter);
    let out = ops(&sent);
    assert_eq!(out.len(), 1);
    let text = out[0].0.to_string();
    assert!(text.contains("PA-031") && text.contains("not_right") && text.contains(r#"it is \"5\" again --always"#), "{text}");
    // Good needs none. A line that is not ready takes no verdict.
    go(&mut app, Screen::Round, "032");
    key(&mut app, KeyCode::Char('g'));
    go(&mut app, Screen::Round, "035");
    key(&mut app, KeyCode::Char('g'));
    let out = ops(&sent);
    assert!(out.len() == 1 && out[0].0.to_string().contains("PA-032"), "{out:?}");
}

#[test]
fn a_note_keeps_the_words_as_typed() {
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    run(&mut app, Action::AddNote("r2".into()));
    on_modal_text(&mut app, "\"Größe\" --max 5 日本");
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Tab);
    on_modal_text(&mut app, "-beta");
    key(&mut app, KeyCode::Enter);
    let op = &ops(&sent)[0].0;
    assert_eq!((op["words"].as_str(), op["build"].as_str(), op["round"].as_str()), (Some("\"Größe\" --max 5 日本"), Some("1.9.4-beta"), Some("r2")));
    // The next note starts with that build, and a dropped file is its picture.
    run(&mut app, Action::AddNote("r2".into()));
    assert!(drop_picture(&mut app, r"C:\pictures\a.png"));
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("1.9.4-beta") && text.contains("a.png"), "{text}");
}

fn on_modal_text(app: &mut App, text: &str) {
    app.on_input(vec![crate::input::InputEvent::Paste(text.into())]);
}

#[test]
fn the_end_of_a_round_says_what_happens() {
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    run(&mut app, Action::EndRound("r2".into()));
    assert!(screen(&mut app, 120, 40).contains("7 notes have no verdict. They become normal requests."));
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Enter);
    assert_eq!(ops(&sent)[0].0["op"].as_str(), Some("round_end"));
}

#[test]
fn undo_is_there_only_when_it_is_possible() {
    let (mut app, _sent) = shown(vec![demo::paint_app()]);
    go(&mut app, Screen::Round, "");
    let lines: Vec<String> = screen(&mut app, 120, 40).lines().map(str::to_owned).collect();
    let after = |what: &str| lines.iter().skip_while(|l| !l.contains(what)).take(4).cloned().collect::<String>();
    assert!(after("Two broken tests").contains("[Undo]"));
    let folders = after("12 old work folders");
    assert!(folders.contains("[Log]"), "{folders}");
}

#[test]
fn a_goal_shows_proof_not_a_count_of_todos() {
    let (mut app, _sent) = shown(vec![demo::paint_app()]);
    go(&mut app, Screen::Goals, "");
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("2 of 5 proven") && text.contains("A person can draw, save"), "{text}");
    go(&mut app, Screen::Goals, "PA-003");
    assert!(screen(&mut app, 120, 40).contains("\"Done when\" is not written yet"));
}

#[test]
fn links_go_to_tasks_and_back() {
    let (mut app, _sent) = shown(vec![demo::paint_app()]);
    go(&mut app, Screen::Goals, "PA-002");
    run(&mut app, Action::GoTasks("PA-002".into()));
    assert_eq!(app.space, Space::Tasks);
    app.nav_back();
    assert_eq!((app.space, app.works.screen, app.works.selected[&Screen::Goals].as_str()), (Space::Works, Screen::Goals, "PA-002"));
}

#[test]
fn new_goal_is_a_goal_from_a_person() {
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    app.bus.todos = Some(crate::tasks::tests::book_with("g-paint", 1, 0, 0));
    run(&mut app, Action::NewGoal);
    type_(&mut app, "Share a drawing");
    key(&mut app, KeyCode::Tab);
    type_(&mut app, "A link opens it");
    key(&mut app, KeyCode::Enter);
    let out = ops(&sent);
    assert_eq!(out.len(), 1);
    let text = out[0].0.to_string();
    assert!(text.contains("Share a drawing") && text.contains("\"goal\"") && text.contains("A link opens it"), "{text}");
    // At the limit it says so.
    let mut page = demo::paint_app();
    page.goals_limit = 2;
    let (mut app, _sent) = shown(vec![page]);
    run(&mut app, Action::NewGoal);
    assert!(screen(&mut app, 120, 40).contains("You have 2 goals. Close or rest one first."));
}

#[test]
fn up_one_level_asks_first() {
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    go(&mut app, Screen::Loops, "nightly");
    assert!(screen(&mut app, 120, 40).contains("[Up one level]"));
    for act in [LoopAct::Up, LoopAct::Retire] {
        run(&mut app, Action::Loop { id: "nightly".into(), act });
        assert!(ops(&sent).is_empty() && app.modals.len() == 1);
        key(&mut app, KeyCode::Esc);
    }
    run(&mut app, Action::Loop { id: "nightly".into(), act: LoopAct::Run });
    assert_eq!(ops(&sent)[0].0["act"].as_str(), Some("run"));
    let mut page = demo::paint_app();
    page.loops[0].freedom = 3;
    let (mut app, _sent) = shown(vec![page]);
    go(&mut app, Screen::Loops, "nightly");
    assert!(!screen(&mut app, 120, 40).contains("[Up one level]"));
}

#[test]
fn health_names_the_broken_link() {
    let (mut app, _sent) = shown(vec![demo::everything_wrong()]);
    go(&mut app, Screen::Health, "");
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("The Keeper does not answer. The service starts it again.") && text.contains("! Keeper"), "{text}");
    assert!(text.contains("? Planner") && text.contains("? Workers"), "after a broken link nothing is known: {text}");
}

#[test]
fn a_planned_pause_says_until_when_and_what_still_starts() {
    let mut page = demo::paint_app();
    (page.state, page.runs, page.runs_total) = (RunState::Idle, Vec::new(), 0);
    let budget = &mut page.health.budgets[0];
    (budget.rests, budget.mode, budget.until_ms) = (true, canvas_model::works::BudgetMode::Slow, demo::NOW + 7 * 3_600_000);
    budget.reason = "it waits for the even use of the week, and goes on at about 04:15".into();
    let (mut app, _sent) = shown(vec![page]);
    for working in [false, true] {
        app.works.working = working;
        let text = screen(&mut app, 200, 50);
        assert!(text.contains("goes on at about 04:15.") && text.contains("Your own work and live work still"), "{text}");
        assert!(!text.contains("Held") && !text.contains("Nothing runs"), "{text}");
        assert!(!working || text.contains("⋯ Waits"), "{text}");
    }
    go(&mut app, Screen::Health, "");
    let text = screen(&mut app, 200, 50);
    assert!(text.contains("it waits for the even use") && !text.contains("for 7h more"), "{text}");
}

#[test]
fn stop_now_says_what_it_does() {
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    run(&mut app, Action::StopNow(false));
    assert!(screen(&mut app, 120, 40).contains("3 agents stop now. Their work goes back to the queue."));
    key(&mut app, KeyCode::Enter);
    assert!(ops(&sent).is_empty(), "Cancel is selected");
    run(&mut app, Action::StopNow(true));
    assert_eq!(ops(&sent)[0].0["act"]["do"].as_str(), Some("stop_now"));
}

/// A window on the queue of a thousand todos on hold, with the todo book: a
/// goal over the first ten of them.
fn after_a_switch() -> (App, Sent) {
    use canvas_model::todos::{Board, Level, Todo, TodoBook};
    let (mut app, sent) = shown(vec![demo::after_a_switch()]);
    let todo = |id: String, title: String| Todo { id, title, board: "b1".into(), level: Level::Step, ..Todo::default() };
    let mut todos = vec![Todo { level: Level::Goal, ..todo("PA-001".into(), "Faster start".into()) }];
    todos.extend((100..1_080).map(|n| Todo { parent: (n < 110).then(|| "PA-001".into()), ..todo(format!("PA-{n}"), format!("Old step {n}")) }));
    app.bus.todos = Some(TodoBook { boards: vec![Board { id: "b1".into(), name: "Paint".into(), ..Board::default() }], todos, ..TodoBook::default() });
    go(&mut app, Screen::Queue, "");
    (app, sent)
}

#[test]
fn a_thousand_todos_are_released_with_one_question() {
    let (mut app, sent) = after_a_switch();
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("1000 todos on hold") && text.contains("Release all 1000") && text.contains("Release these 980"), "{text}");
    run(&mut app, Action::QueueAsk { bulk: Bulk::Release, group: None });
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("Release 1000 todos?") && text.contains("They do not start all at once.") && text.contains("2 parts"), "{text}");
    key(&mut app, KeyCode::Enter);
    assert!(ops(&sent).is_empty() && app.modals.is_empty(), "Cancel is selected");
    run(&mut app, Action::QueueAsk { bulk: Bulk::Release, group: None });
    screen(&mut app, 120, 40);
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Enter);
    let out = ops(&sent);
    assert_eq!(out.iter().map(|(op, _)| (op["op"].as_str().unwrap(), op["todos"].as_array().unwrap().len(), op["act"]["do"].as_str().unwrap())).collect::<Vec<_>>(), [("queue_many", 500, "release"), ("queue_many", 500, "release")]);
    assert!(screen(&mut app, 120, 40).contains("2 parts are on the way"));
    answer(&mut app, &out[0].1, true, "Done for 500 todos.");
    assert!(screen(&mut app, 120, 40).contains("1 part is on the way"));
}

#[test]
fn the_filter_of_the_queue_says_what_many_means() {
    let (mut app, sent) = after_a_switch();
    key(&mut app, KeyCode::Char('f'));
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("Filter the queue") && text.contains("all goals") && text.contains("all boards"), "{text}");
    // Words, then the goal: the arrows choose it.
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Right);
    assert!(screen(&mut app, 120, 40).contains("◂ Faster start ▸"));
    key(&mut app, KeyCode::Enter);
    let text = screen(&mut app, 120, 40);
    assert!(app.modals.is_empty() && text.contains("goal: Faster start") && text.contains("Release these 10"), "{text}");
    app.works.queue.words = "step 105".into();
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("Old step 105") && text.contains("Release it") && !text.contains("Old step 104"), "{text}");
    run(&mut app, Action::QueueAsk { bulk: Bulk::Release, group: None });
    screen(&mut app, 120, 40);
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Enter);
    assert_eq!(ops(&sent)[0].0["todos"], serde_json::json!(["PA-105"]));
    // A filter is not for the next factory, and one press ends it.
    run(&mut app, Action::QueueFilter { clear: true });
    assert!(screen(&mut app, 120, 40).contains("Release all 1000"));
}

#[test]
fn one_todo_moves_and_many_wait_with_a_reason() {
    let (mut app, sent) = after_a_switch();
    go(&mut app, Screen::Queue, "step:w-2");
    let text = screen(&mut app, 120, 60);
    assert!(text.contains("2. Zoom with the wheel") && text.contains("[To the front]") && text.contains("[Hold]"), "{text}");
    let (first, _) = app.works.drawn.buttons.iter().find(|(a, _)| matches!(a, Action::Send(Op::Queue { act: QueueAct::First, .. }))).cloned().unwrap();
    run(&mut app, first.clone());
    run(&mut app, first);
    let out = ops(&sent);
    assert_eq!((out.len(), out[0].0["todo"].as_str()), (1, Some("w-2")), "one time only");
    app.works.queue.words = "e".into();
    run(&mut app, Action::QueueAsk { bulk: Bulk::Hold, group: None });
    for c in "later".chars() {
        key(&mut app, KeyCode::Char(c));
    }
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Right);
    assert!(screen(&mut app, 120, 40).contains("◂ for 30 minutes ▸"));
    key(&mut app, KeyCode::Enter);
    let out = ops(&sent);
    assert_eq!((out[0].0["op"].as_str(), out[0].0["act"]["why"].as_str(), out[0].0["act"]["until_ms"].as_u64()), (Some("queue_many"), Some("later"), Some(demo::NOW + 1_800_000)));
}

#[test]
fn a_group_has_no_queue() {
    let (mut app, _sent) = shown(vec![demo::todo_bot(), demo::digest()]);
    for page in ["todo", "digest"] {
        let id = app.works.page.as_ref().unwrap().factories.iter().find(|f| f.group.contains(page)).unwrap().id.clone();
        app.works.factory = id;
        if data::current(&app).unwrap().source != canvas_model::works::PageSource::Engine {
            go(&mut app, Screen::Queue, "");
            assert!(!app.works.drawn.buttons.iter().any(|(a, _)| matches!(a, Action::QueueFilter { .. } | Action::QueueAsk { .. })));
        }
    }
}

#[test]
fn a_budget_a_claim_and_live_mode_are_set_in_health() {
    let (mut app, sent) = shown(vec![demo::after_a_switch()]);
    go(&mut app, Screen::Health, "");
    let text = screen(&mut app, 120, 60);
    assert!(text.contains("you have it for 12m, 48m left") && text.contains("[Give it back]") && text.contains("[Take it for yourself]"), "{text}");
    run(&mut app, Action::BudgetAsk("claude".into()));
    // Slow, for 1 week, counted from the clock of the service.
    key(&mut app, KeyCode::Right);
    key(&mut app, KeyCode::Tab);
    for _ in 0..2 {
        key(&mut app, KeyCode::Left);
    }
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("Slow: less than normal") && text.contains("for 1 week"), "{text}");
    key(&mut app, KeyCode::Enter);
    run(&mut app, Action::ClaimAsk("printer".into()));
    screen(&mut app, 120, 40);
    key(&mut app, KeyCode::Enter);
    run(&mut app, Action::Control(ControlAct::Release { resource: "tablet".into() }));
    run(&mut app, Action::Control(ControlAct::EndLive));
    let acts: Vec<ControlAct> = ops(&sent).into_iter().map(|(op, _)| serde_json::from_value(op["act"].clone()).unwrap()).collect();
    let week = 7 * 24 * 3_600_000;
    assert_eq!(acts, [
        ControlAct::Budget { agent: "claude".into(), mode: canvas_model::works::BudgetMode::Slow, until_ms: Some(demo::NOW + week), until_reset: false, cap: None },
        ControlAct::Claim { resource: "printer".into(), until_ms: demo::NOW + 3_600_000 },
        ControlAct::Release { resource: "tablet".into() },
        ControlAct::EndLive,
    ]);
}

#[test]
fn each_of_four_choices_has_its_own_key() {
    for at in 0..4u8 {
        let mut page = demo::paint_app();
        page.needs[0].choices = ["Not now", "Start it", "Never", "Start it, and always for this kind"].map(str::to_owned).to_vec();
        page.needs[0].undo = true;
        let (mut app, sent) = shown(vec![page]);
        go(&mut app, Screen::Needs, "ask-7");
        let text = screen(&mut app, 120, 40);
        assert!(text.contains("1 Not now") && text.contains("4 Start it, and always for this kind"), "{text}");
        key(&mut app, KeyCode::Char((b'1' + at) as char));
        assert_eq!(ops(&sent)[0].0["choice"].as_u64(), Some(at.into()));
    }
}

#[test]
fn a_factory_is_disconnected_after_its_stop() {
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    run(&mut app, Action::DisconnectAsk);
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("Stop the factory first?") && text.contains("agents work now"), "{text}");
    app.modals.clear();
    let page = &mut app.works.page.as_mut().unwrap().factories[0];
    (page.runs, page.runs_total) = (Vec::new(), 0);
    run(&mut app, Action::DisconnectAsk);
    let text = screen(&mut app, 120, 40);
    assert!(["What ends:", "What stays:", "To connect it again:"].iter().all(|t| text.contains(t)), "{text}");
    key(&mut app, KeyCode::Enter);
    assert!(ops(&sent).is_empty(), "Cancel is selected");
    run(&mut app, Action::DisconnectAsk);
    screen(&mut app, 120, 40);
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Enter);
    assert_eq!(ops(&sent)[0].0["op"].as_str(), Some("disconnect"));
}

#[test]
fn an_answer_stands_at_its_question_and_a_new_rule_says_so() {
    let (mut app, _sent) = shown(vec![demo::after_a_switch()]);
    let text = screen(&mut app, 120, 50);
    assert!(text.contains("ANSWERS TO YOUR QUESTIONS 1") && text.contains("Answer: It writes the whole file."), "{text}");
    run(&mut app, Action::ReadAnswer("t1".into()));
    let text = screen(&mut app, 120, 50);
    assert!(text.contains("You asked: Why does a save take two seconds?") && text.contains("An agent said it 20m ago."), "{text}");
    app.modals.clear();
    app.works.working = true;
    assert!(screen(&mut app, 170, 60).contains("question · no answer yet"));
    go(&mut app, Screen::Rules, "");
    let text = screen(&mut app, 120, 50);
    assert_eq!(text.matches("new, ").count(), 1, "{text}");
    // Even older shortcuts address the lead.
    for kind in [TellKind::Question, TellKind::Rule] {
        run(&mut app, Action::TellStart(Some(kind)));
        assert!(screen(&mut app, 120, 50).contains("Talk to the lead"));
    }
}

#[test]
fn a_watched_factory_has_only_its_own_controls() {
    let (mut app, _sent) = shown(vec![demo::digest()]);
    go(&mut app, Screen::Health, "");
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("[□ Hold new work]") && !text.contains("Stop now") && !text.contains("[Pause"), "{text}");
}

#[test]
fn connecting_shows_all_that_may_run() {
    let mut page = demo::page();
    let parts: Vec<String> = (0..60).map(|i| format!("Program: tool-{i} --run")).collect();
    page.unconnected = vec![canvas_model::works::Unconnected { group: "g-new".into(), name: "New one".into(), path: r"C:\work\new\factory.yaml".into(), fingerprint: "f1".into(), parts, ..Default::default() }];
    let (mut app, sent) = shown(Vec::new());
    receive(&mut app, page);
    assert!(screen(&mut app, 120, 40).contains("◇ New one"));
    run(&mut app, Action::Connect("g-new".into()));
    screen(&mut app, 120, 40);
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Enter);
    assert!(ops(&sent).is_empty() && app.modals.len() == 1, "the end was not on screen yet");
    key(&mut app, KeyCode::End);
    assert!(screen(&mut app, 120, 40).contains("tool-59"));
    key(&mut app, KeyCode::Enter);
    let op = &ops(&sent)[0].0;
    assert_eq!((op["op"].as_str(), op["group"].as_str(), op["fingerprint"].as_str()), (Some("connect"), Some("g-new"), Some("f1")));
}

#[test]
fn a_rule_opens_its_file_in_the_notebook() {
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    go(&mut app, Screen::Rules, "");
    key(&mut app, KeyCode::Enter);
    assert_eq!(app.space, Space::Notebook);
    app.nav_back();
    run(&mut app, Action::TellStart(Some(TellKind::Rule)));
    assert!(app.works.tell.active && app.works.tell.kind == TellKind::Chat && ops(&sent).is_empty());
}

#[test]
fn the_outbox_never_copies_the_inbox() {
    let (mut app, _sent) = shown(vec![demo::paint_app()]);
    let report = |id: &str, group: &str| serde_json::json!({ "id": id, "title": format!("Report {id}"), "format": "markdown", "kind": "report", "created_ms": demo::NOW, "stored_ms": demo::NOW, "group": group });
    app.on_reports(&serde_json::json!({ "version": 1, "reports": [report("a", "g-paint"), report("b", "g-todo")], "total": 2, "unread": 2 }).to_string());
    go(&mut app, Screen::Outbox, "");
    let text = screen(&mut app, 120, 40);
    assert!(text.contains("Report a") && !text.contains("Report b") && text.contains("1 not read"), "{text}");
    key(&mut app, KeyCode::Enter);
    assert!(matches!(app.modals.last(), Some(Modal::Report(v)) if v.id == "a"));
}

#[test]
fn asks_show_once_in_the_inbox() {
    use crate::side::{ItemRef, SideView};
    let (mut app, _sent) = shown(vec![demo::paint_app()]);
    app.on_reports(r#"{ "version": 1, "reports": [], "total": 0, "unread": 0 }"#);
    app.side_view = SideView::Reports;
    let rows = app.build_list();
    let asks: Vec<usize> = (0..rows.len()).filter(|i| matches!(rows[*i].item, ItemRef::Need(..))).collect();
    assert_eq!(asks.len(), 1);
    assert_eq!((rows[asks[0]].icon, rows[asks[0] - 1].label.as_str()), ("◆", "NEEDS YOU 1"));
    assert_eq!(app.reports.unread_rows(), 0, "it does not count as a report");
    app.list_activate(asks[0]);
    assert_eq!((app.space, app.works.screen), (Space::Works, Screen::Needs));
    // A plain group's page is no factory, and an old page says so.
    let (mut app, _sent) = shown(vec![FactoryPage { fresh: demo::old_status().fresh, ..demo::paint_app() }, FactoryPage { source: canvas_model::works::PageSource::Group, id: "plain".into(), ..demo::paint_app() }]);
    app.on_reports(r#"{ "version": 1, "reports": [], "total": 0, "unread": 0 }"#);
    app.side_view = SideView::Reports;
    let right: Vec<String> = app.build_list().into_iter().filter(|r| matches!(r.item, ItemRef::Need(..))).map(|r| r.right).collect();
    assert_eq!(right, ["can be old"]);
}

// ---------- the working view and tiles ----------

#[test]
fn split_keeps_steering_on_the_selected_run_even_beyond_the_first_lane() {
    let (mut app, sent, _) = lead_window();
    let page = &mut app.works.page.as_mut().unwrap().factories[0];
    let factory = page.id.clone();
    for i in 4..=50 {
        let mut run = page.runs[0].clone();
        run.id = format!("run-{i}");
        run.todo = format!("step-{i}");
        run.title = format!("Read chapter {i}");
        page.runs.push(run);
    }
    page.runs_total = 50;
    app.visual.motion = Some(crate::view::Motion::Reduced);
    (app.doc.groups[0].w,app.doc.groups[0].h) = (178,80);
    app.doc.groups.truncate(1);
    run(&mut app, Action::Split(factory));
    screen(&mut app,218,64);
    run(&mut app, Action::Reading("step:step-50".into()));
    let rows = app.live_rows(&app.cards(app.visual_now()),app.layout.canvas);
    let selected = rows.iter().find(|r| r.text.contains("Read chapter 50")).unwrap();
    assert!(selected.text.contains('▸'));
    app.run(selected.action.clone());
    assert!(app.works.reading.is_empty());
    assert_eq!(app.works.selected[&Screen::Health],"run:run-50");
    assert!(mentions::context(&app,"").contains("run-50"));
    assert!(!sent.try_iter().any(|m| matches!(m, ClientMsg::Launch { .. })));
}

#[test]
fn factory_split_shares_selection_live_runs_and_one_terminal() {
    for gpu in [false, true] {
        let (mut app, sent, id) = lead_window();
        if gpu { app.render_mode = crate::view::RenderMode::Gpu; }
        app.visual.motion = Some(crate::view::Motion::Reduced);
        let group = &mut app.doc.groups[0];
        (group.w, group.h) = (178, 80);
        app.doc.groups.truncate(1);
        let factory = app.works.factory.clone();
        run(&mut app, Action::Split(factory.clone()));
        let draw = |app: &mut App| {
            let area = Rect::new(0, 0, 218, 64);
            let mut buf = Buffer::empty(area);
            let view = crate::ui::render(app, &mut buf, area, None);
            assert_eq!(view.canvas.is_some(), gpu);
            let page = app.layout.factory_page.unwrap();
            assert!(page.right() < app.layout.canvas.x && app.in_space_area(page.x, page.y));
            assert!(!app.in_space_area(app.layout.canvas.x, app.layout.canvas.y));
            if gpu { assert_eq!(dashboard_pane(app).unwrap().rect.width, page.width); }
            app.live_rows(&app.cards(app.visual_now()), app.layout.canvas)
        };
        let rows = draw(&mut app);
        assert!(rows.iter().any(|r| r.text.contains("dark theme")), "{rows:?}");
        let goal = rows.iter().find(|r| r.text.contains("dark theme")).unwrap().goal.clone().unwrap();
        app.run(goal);
        assert_eq!(app.works.selected[&Screen::Goals], "PA-001");
        assert!(draw(&mut app).iter().any(|r| r.text.contains("▸") && r.text.contains("dark theme")));
        let row = rows.iter().find(|r| r.text.contains("dark theme")).unwrap();
        app.run(row.action.clone());
        assert_eq!(app.works.screen, Screen::Health);
        assert_eq!(app.works.selected[&Screen::Health], "run:run-1");
        app.works.page.as_mut().unwrap().factories[0].runs[0].title = "Updated title".into();
        assert!(draw(&mut app).iter().any(|r| r.text.contains("Updated title")));
        assert!(preview_html(&app).contains("Step PA-035"));
        run(&mut app, Action::Thread(id.clone()));
        draw(&mut app);
        assert_eq!(app.layout.tiles[0].0, id);
        assert!(app.layout.canvas.bottom() <= app.layout.terms.y);
        assert_eq!(app.selection, [id]);
        assert!(!sent.try_iter().any(|m| matches!(m, ClientMsg::Launch { .. })));
        run(&mut app, Action::Split(factory));
        screen(&mut app, 218, 64);
        assert!(app.layout.factory_page.is_none());
    }
}

#[test]
fn lead_terminal_context_stays_with_a_draft_when_the_page_changes() {
    let (mut app, _sent, _) = lead_window();
    app.works.screen = Screen::Queue;
    app.works.selected.insert(Screen::Queue, "step:PA-032".into());
    tell::text(&mut app, "Why is this waiting?");
    let preview = lead::plain(&app);
    app.works.selected.insert(Screen::Queue, "step:PA-999".into());
    assert_eq!(lead::plain(&app), preview);
    assert!(preview.contains("PA-032"));
    run(&mut app, Action::LeadContext);
    assert_eq!(lead::plain(&app), "Why is this waiting?");
    run(&mut app, Action::LeadContext);
    assert!(lead::plain(&app).contains("PA-999"));
}

#[test]
fn lead_echo_is_not_an_answer_and_a_stale_turn_cannot_confirm_a_new_one() {
    use canvas_model::transcript::{Entry, EntryKind::*};
    let (mut app, _sent, id) = lead_window();
    app.terms.insert(id.clone(), crate::protocol::TermInfo { id: id.clone(), alive: true, started_ms: 9, ..Default::default() });
    tell::text(&mut app, "Check the proof");
    tell::submit(&mut app);
    echo_lead(&mut app, &id, "Check the proof");
    lead::tick(&mut app, std::time::Instant::now() + Duration::from_secs(1));
    assert!(app.works.receipts[&id].note.contains("In terminal"));
    echo_lead(&mut app, &id, "Spinner and other terminal changes");
    let entry = |kind, ms, text: &str| Entry { kind, ms, text: text.into(), ..Default::default() };
    let words = "Check the proof";
    let old = [entry(User, 5, words), entry(Assistant, 6, "Old answer")];
    assert!(!lead::answered(&old, words, 10));
    let mut turn = vec![entry(User, 11, "Check the proof\n\nThe owner looks at: Queue"), entry(Tool, 12, "Check"), entry(Note, 13, "Working")];
    assert!(!lead::answered(&turn, words, 10));
    turn.push(entry(Assistant, 14, "The proof is ready"));
    assert!(lead::answered(&turn, words, 10));
    assert!(!lead::answered(&turn, "Check", 10));
    turn.push(entry(User, 15, "Another question"));
    assert!(!lead::answered(&turn, words, 10));
    assert!(app.works.receipts[&id].note.contains("In terminal"));
}

#[test]
fn lead_thread_title_comes_from_the_first_message_and_respects_renames() {
    let (mut app, _sent, id) = lead_window();
    let original = app.doc.node(&id).unwrap().name.clone();
    tell::text(&mut app, "Quote (data): “old line”\nCheck the print margins [attachments: secret.png]\nMore detail");
    tell::submit(&mut app);
    assert_eq!(app.doc.node(&id).unwrap().name, original);
    app.on_service(ServiceMsg::Terminals(vec![crate::protocol::TermInfo { id: id.clone(), alive: true, started_ms: 9, ..Default::default() }]));
    assert_eq!(app.doc.node(&id).unwrap().name, "Check the print margins");
    app.doc = serde_json::from_str(&serde_json::to_string(&app.doc).unwrap()).unwrap();
    threads::first_title(&mut app, &id, "Second message");
    assert_eq!(app.doc.node(&id).unwrap().name, "Check the print margins");
    app.doc.node_mut(&id).unwrap().name = "Agent rename".into();
    threads::first_title(&mut app, &id, "Third message");
    assert_eq!(app.doc.node(&id).unwrap().name, "Agent rename");
    run(&mut app, Action::NewThread(false));
    let child = lead::id(&app).unwrap().to_string();
    threads::first_title(&mut app, &child, "@run:r3 Why did the check fail?");
    assert_eq!(app.doc.node(&child).unwrap().name, "Why did the check fail?");
}

#[test]
fn lead_header_keeps_two_rows_for_a_connected_side_panel() {
    let (mut app, sent, id) = lead_window();
    app.terms.insert(id.clone(), crate::protocol::TermInfo { id, alive: true, ..Default::default() });
    run(&mut app, Action::LeadPanel(true));
    let pane = Rect::new(0, 0, 68, 30);
    assert_eq!(lead::terminal_area(&app, pane).y, 2);
    let mut buf = Buffer::empty(pane);
    lead::draw_full(&mut app, &mut buf, pane);
    let top: String = (0..2).flat_map(|y| (0..68).map(move |x| (x, y))).map(|pos| buf[pos].symbol()).collect();
    for label in ["Factory lead", "Connected", "Private", "Threads", "Full screen", "Stop turn", "Close"] { assert!(top.contains(label), "{top}"); }
    for label in ["[Focus]", "Show box", "+ New thread"] { assert!(!top.contains(label), "{top}"); }
    assert!(!sent.try_iter().any(|m| matches!(m, ClientMsg::Launch { .. })));
}

#[test]
fn lead_terminal_m3_sections_and_draft_recovery() {
    let (mut app, sent, id) = lead_window();
    for screen in Screen::ALL {
        app.works.screen = screen;
        let html = preview_html(&app);
        for name in ["Ask about this", "Threads", "+ New thread"] { assert!(html.contains(name), "{screen:?}: {name}"); }
    }
    run(&mut app, Action::LeadPanel(true));
    let side = screen(&mut app, 190, 48);
    assert!(side.contains("Private · Paint app"));
    for name in ["Factory lead", "Private", "Full screen", "Stop turn", "You look at:", "@ Reference", "Preview text", "Send ↵", "Shift+Enter"] { assert!(side.contains(name), "{name}: {side}"); }
    run(&mut app, Action::Chat(true));
    tell::text(&mut app, "Where did we stop?");
    app.resync_terms = true;
    tell::submit(&mut app);
    let error = screen(&mut app, 140, 38);
    for name in ["Side panel", "Not sent", "Retry ↵", "Copy draft", "Where did we stop?"] { assert!(error.contains(name), "{name}: {error}"); }
    assert_eq!(lead::panel(&app), Some(id.as_str()));
    assert!(!sent.try_iter().any(|m| matches!(m, ClientMsg::Launch { .. })));
}

#[test]
fn reading_threads_keep_the_quote_with_its_draft_and_show_the_actor_without_launching() {
    let (mut app,sent,root) = lead_window();
    let item = "report:edition-2";
    run(&mut app,Action::Reading(item.into()));
    run(&mut app,Action::Discuss { context:"report:edition-2 · character 12: Six links failed".into(), new:false });
    tell::text(&mut app,"Which chapters?");
    let preview = lead::plain(&app);
    assert!(preview.contains("The owner looks at: report:edition-2 · character 12: Six links failed"));
    assert!(sent.try_iter().all(|m| !matches!(m,ClientMsg::Launch { .. } | ClientMsg::Bus { .. })));
    run(&mut app,Action::Discuss { context:"step:PA-42".into(),new:true });
    let child = lead::id(&app).unwrap().to_owned();
    assert_ne!(child,root);
    assert!(sent.try_iter().any(|m|matches!(m, ClientMsg::Launch { id, kind:crate::protocol::LaunchKind::Agent(a), .. } if id == child && a.prompt.as_deref().is_some_and(|p|p.contains("step:PA-42")))));
    run(&mut app,Action::Thread(root.clone()));
    assert_eq!(lead::plain(&app),preview);
    assert!(!sent.try_iter().any(|m|matches!(m,ClientMsg::Launch { .. })));
}

#[test]
fn lead_threads_reopen_without_starting_and_fork_native_history() {
    let (mut app, sent, root) = lead_window();
    run(&mut app, Action::LeadPanel(true));
    tell::text(&mut app, "Keep this draft here");
    run(&mut app, Action::NewThread(false));
    let child = lead::id(&app).unwrap().to_owned();
    assert_ne!(root, child);
    assert!(app.works.tell.input.text.is_empty());
    assert_eq!(app.doc.node(&child).unwrap().cwd, app.doc.node(&root).unwrap().cwd);
    assert!(sent.try_iter().any(|m| matches!(m, ClientMsg::Launch { id, kind: crate::protocol::LaunchKind::Agent(a), .. } if id == child && !a.resume && a.env.iter().any(|(name, _)| name == "ATELIER_FACTORY_THREAD"))));
    run(&mut app, Action::Thread(root.clone()));
    assert_eq!(app.works.tell.input.text, "Keep this draft here");
    assert!(!sent.try_iter().any(|m| matches!(m, ClientMsg::Launch { .. })));
    run(&mut app, Action::NewThread(true));
    assert!(sent.try_iter().any(|m| matches!(m, ClientMsg::Launch { kind: crate::protocol::LaunchKind::Agent(a), .. } if a.fork_from.as_ref() == Some(&root))));
    assert_eq!(app.launching.len(), 2);
    let saved = serde_json::to_string(&app.doc).unwrap();
    app.doc = serde_json::from_str(&saved).unwrap();
    run(&mut app, Action::Thread(child.clone()));
    assert_eq!(lead::panel(&app), Some(child.as_str()));
}

#[test]
fn lead_terminal_owner_order_is_never_a_backlog_operation() {
    let (mut app, sent, id) = lead_window();
    run(&mut app, Action::TellStart(Some(TellKind::Task)));
    key(&mut app, KeyCode::Tab);
    tell::text(&mut app, "Pause all simulator work until I say");
    let preview = lead::plain(&app);
    assert!(preview.contains("owner looks at"));
    run(&mut app, Action::LeadContext);
    assert_eq!(lead::plain(&app), "Pause all simulator work until I say");
    key(&mut app, KeyCode::Enter);
    let messages: Vec<_> = sent.try_iter().collect();
    assert!(messages.iter().any(|m| matches!(m, ClientMsg::Launch { id: target, kind: crate::protocol::LaunchKind::Agent(a), .. } if *target == id && a.prompt.as_deref() == Some("Pause all simulator work until I say"))));
    assert!(!messages.iter().any(|m| matches!(m, ClientMsg::Bus { json } if json.contains("simulator"))));
}

#[test]
fn lead_terminal_busy_session_and_emergency_never_submit_a_question() {
    use crate::protocol::{Input, TermInfo};
    let (mut app, sent, id) = lead_window();
    app.terms.insert(id.clone(), TermInfo { id: id.clone(), alive: true, started_ms: 9, progress_seen: true, progress: 3, ..Default::default() });
    tell::text(&mut app, "Next line");
    tell::submit(&mut app);
    echo_lead(&mut app, &id, "Still working");
    assert!(!sent.try_iter().any(|m| matches!(m, ClientMsg::Input { input: Input::Paste(_), .. })));
    app.terms.get_mut(&id).unwrap().progress = 0;
    echo_lead(&mut app, &id, "Ready");
    assert!(sent.try_iter().any(|m| matches!(m, ClientMsg::Input { input: Input::Paste(_), .. })));
    app.works.page.as_mut().unwrap().factories[0].emergency = true;
    lead::tick(&mut app, std::time::Instant::now() + Duration::from_secs(1));
    assert_eq!(app.works.tell.input.text, "Next line");
    assert!(!sent.try_iter().any(|m| matches!(m, ClientMsg::Input { input: Input::Key { .. }, .. })));
}

#[test]
fn lead_terminal_timing_and_focus_during_paste() {
    use crate::protocol::{Input, Key, TermInfo};
    let (mut app, sent, id) = lead_window();
    app.terms.insert(id.clone(), TermInfo { id: id.clone(), alive: true, started_ms: 9, ..Default::default() });
    tell::text(&mut app, "Check the proof");
    let start = std::time::Instant::now();
    tell::submit(&mut app);
    assert!(sent.try_iter().any(|m| matches!(m, ClientMsg::Input { input: Input::Paste(_), .. })));
    let paste = start.elapsed();
    echo_lead(&mut app, &id, "Check the proof");
    let view = screen(&mut app, 180, 48);
    eprintln!("Send -> paste {paste:?}; -> stand-in frame and cell paint {:?}", start.elapsed());
    assert!(view.contains("Check the proof"));
    lead::find(&mut app, &id, "PROOF").unwrap();
    assert!(matches!(app.modals.pop(), Some(Modal::Works(d)) if matches!(&*d, Dialog::Info { lines, .. } if lines[0].contains("Check the proof"))));
    app.send(ClientMsg::Input { id: id.clone(), input: Input::Focus(false) });
    lead::close(&mut app);
    lead::tick(&mut app, start + Duration::from_secs(1));
    assert_eq!(sent.try_iter().filter(|m| matches!(m, ClientMsg::Input { input: Input::Key { key: Key::Enter, .. }, .. })).count(), 1);
}

fn lead_window() -> (App, Sent, String) {
    let mut page = demo::paint_app();
    page.chat.agent = "writer".into();
    page.chat.program = "claude".into();
    let id = uuid::Uuid::new_v4().to_string();
    page.chat.session = id.clone();
    page.chat.terminal = true;
    let (app, sent) = shown(vec![page]);
    (app, sent, id)
}

fn echo_lead(app: &mut App, id: &str, text: &str) {
    use crate::protocol::{Frame8, Run8, MODE_BRACKETED_PASTE};
    app.on_service(ServiceMsg::Frame8(Frame8 { id: id.into(), cols: 50, rows: 8, full: true,
        changed: vec![(0, vec![Run8 { text: text.into(), ..Default::default() }])], cursor: Some((2, 1)), cursor_shape: 0,
        cursor_blink: false, display_offset: 0, history: 0, modes: MODE_BRACKETED_PASTE, links: Vec::new() }));
}

#[test]
fn lead_terminal_racing_launch_and_failed_paste_keep_the_words() {
    use crate::protocol::{Input, Key, TermInfo};
    let (mut app, sent, id) = lead_window();
    tell::text(&mut app, "My first line");
    tell::submit(&mut app);
    app.on_service(ServiceMsg::Terminals(vec![TermInfo { id: id.clone(), alive: true, started_ms: 8, ..Default::default() }]));
    app.on_launch_error(&id, "already running; first prompt was not sent");
    assert_eq!(app.works.tell.input.text, "My first line");
    tell::submit(&mut app);
    app.on_service(ServiceMsg::Error { id: None, message: format!("terminal {id} has exited") });
    lead::tick(&mut app, std::time::Instant::now() + Duration::from_secs(2));
    assert!(!sent.try_iter().any(|m| matches!(m, ClientMsg::Input { input: Input::Key { key: Key::Enter, .. }, .. })));
    assert_eq!(app.works.tell.input.text, "My first line");
}

#[test]
fn lead_terminal_while_starting_waits_for_prompt_once() {
    use crate::protocol::{Input, TermInfo};
    let (mut app, sent, id) = lead_window();
    run(&mut app, Action::LeadPanel(true));
    run(&mut app, Action::LeadStart);
    tell::text(&mut app, "Second line");
    tell::submit(&mut app);
    tell::submit(&mut app);
    app.on_service(ServiceMsg::Terminals(vec![TermInfo { id: id.clone(), alive: true, started_ms: 9, ..Default::default() }]));
    assert!(!sent.try_iter().any(|m| matches!(m, ClientMsg::Input { input: Input::Paste(_), .. })));
    echo_lead(&mut app, &id, "Ready");
    echo_lead(&mut app, &id, "Ready");
    assert_eq!(sent.try_iter().filter(|m| matches!(m, ClientMsg::Input { input: Input::Paste(_), .. })).count(), 1);
}

#[test]
fn feedback_question_carries_the_quote_and_latest_reply_without_sending() {
    use canvas_model::works::feedback::{Entry, Item, Kind, Note, Passage, State, Thread};
    let mut page = demo::paint_app();
    page.feedback_enabled = true;
    page.chat.agent = "writer".into();
    page.feedback.push(Thread {
        id: "feedback-9".into(), state: State::Seen,
        item: Item { kind: Kind::Report, id: "weekly".into(), title: "Friday".into(), ..Default::default() },
        passage: Some(Passage { start: 28, quote: "Cost fell".into() }),
        notes: vec![Entry { lead: true, note: Note { text: "Only on Monday".into(), ..Default::default() }, ..Default::default() }],
        ..Default::default()
    });
    let (mut app, sent) = shown(vec![page]);
    go(&mut app, Screen::Feedback, "feedback-9");
    key(&mut app, KeyCode::Char('a'));
    let draft = &app.works.tell.input.text;
    for part in ["Friday", "feedback-9", "Cost fell", "Only on Monday"] { assert!(draft.contains(part), "{draft}"); }
    assert!(ops(&sent).is_empty());
}

#[test]
fn feedback_opens_the_right_occurrence_after_report_reflow() {
    use canvas_model::works::feedback::{State, Thread, Submission};
    let mut page = demo::paint_app();
    page.feedback_enabled = true;
    let (mut app, sent) = shown(vec![page.clone()]);
    app.on_reports(&serde_json::json!({"version":1,"reports":[{"id":"a","title":"Costs","format":"markdown","kind":"report","created_ms":demo::NOW,"stored_ms":demo::NOW,"group":"g-paint"}],"total":1,"unread":1}).to_string());
    let body = format!("Café costs fell.\n\n{}\n\nCafé costs fell.", "This is the longer explanation of the change in our estimates. ".repeat(90));
    let content = Arc::new(crate::reports_model::Content { id: "a".into(), format: crate::reports_model::Format::Markdown, body });
    app.open_report("a");
    let Some(Modal::Report(v)) = app.modals.last_mut() else { panic!("report") };
    v.content = Some(content.clone());
    screen(&mut app, 140, 40);
    ops(&sent);
    key(&mut app, KeyCode::Char('p'));
    key(&mut app, KeyCode::End);
    key(&mut app, KeyCode::Char('i'));
    type_(&mut app, "Compare with last year");
    key(&mut app, KeyCode::Enter);
    let (op, _) = ops(&sent).remove(0);
    let Submission::Start { item, passage, .. } = serde_json::from_value(op["post"].clone()).unwrap() else { panic!("new thread") };
    page.feedback.push(Thread { id: "f1".into(), item, passage, state: State::New, ..Default::default() });
    app.modals.clear();
    receive(&mut app, demo::of(vec![page]));
    go(&mut app, Screen::Feedback, "f1");
    let open = app.works.drawn.buttons.iter().find(|(a, _)| matches!(a, Action::OpenPassage { .. })).unwrap().0.clone();
    run(&mut app, open);
    let Some(Modal::Report(v)) = app.modals.last_mut() else { panic!("report") };
    v.content = Some(content);
    screen(&mut app, 75, 25);
    let Some(Modal::Report(v)) = app.modals.last() else { panic!("report") };
    assert!(v.top > 0);
    assert_eq!(v.selection, Some((v.total - 1, v.total - 1)));
    assert_eq!(v.columns, Some((0, 15)));
    assert!(ops(&sent).is_empty());
}

#[test]
fn feedback_drag_keeps_only_the_selected_words_and_their_unicode_offset() {
    let mut page = demo::paint_app();
    page.feedback_enabled = true;
    let (mut app, sent) = shown(vec![page]);
    app.on_reports(&serde_json::json!({"version":1,"reports":[{"id":"a","title":"Chart","format":"markdown","kind":"report","created_ms":demo::NOW,"stored_ms":demo::NOW,"group":"g-paint"}],"total":1,"unread":1}).to_string());
    app.open_report("a");
    let Some(Modal::Report(v)) = app.modals.last_mut() else { panic!("report") };
    v.content = Some(Arc::new(crate::reports_model::Content { id: "a".into(), format: crate::reports_model::Format::Markdown, body: "café and café today".into() }));
    key(&mut app, KeyCode::Char('p'));
    screen(&mut app, 120, 40);
    let rect = app.layout.modal_rect.unwrap();
    ops(&sent);
    for (kind, x) in [(MouseEventKind::Down(MouseButton::Left), 12), (MouseEventKind::Drag(MouseButton::Left), 9)] {
        app.modal_mouse(MouseEvent::at_cell(kind, rect.x + 2 + x, rect.y + 4, Modifiers::NONE));
    }
    key(&mut app, KeyCode::Char('i'));
    type_(&mut app, "Which?");
    key(&mut app, KeyCode::Enter);
    assert_eq!(ops(&sent)[0].0["post"]["passage"], serde_json::json!({"start":9,"quote":"café"}));
}

#[test]
fn unassigned_report_feedback_asks_for_the_destination_and_never_guesses_a_loop() {
    let mut pages = vec![demo::paint_app(), demo::digest()];
    for p in &mut pages { p.feedback_enabled = true; }
    let chosen = pages[1].id.clone();
    let (mut app, sent) = shown(pages);
    app.on_reports(&serde_json::json!({"version":1,"reports":[{"id":"outside","title":"Outside","format":"markdown","kind":"report","created_ms":demo::NOW,"stored_ms":demo::NOW}],"total":1,"unread":1}).to_string());
    app.open_report("outside");
    ops(&sent);
    key(&mut app, KeyCode::Char('i'));
    assert!(matches!(app.modals.last(), Some(Modal::Menu(m)) if m.items.len() == 2));
    assert!(ops(&sent).is_empty());
    key(&mut app, KeyCode::Down);
    key(&mut app, KeyCode::Enter);
    type_(&mut app, "Use this format");
    key(&mut app, KeyCode::Enter);
    let posts = ops(&sent);
    assert_eq!(posts[0].0["factory"], chosen);
    assert!(posts[0].0["post"]["item"]["loop_id"].is_null());
}

#[test]
fn feedback_targets_the_selected_need_in_the_brief_not_the_whole_brief() {
    let mut page = demo::paint_app();
    page.feedback_enabled = true;
    let need = page.needs[0].clone();
    let (mut app, sent) = shown(vec![page]);
    go(&mut app, Screen::Overview, &format!("need:{}", need.id));
    key(&mut app, KeyCode::Char('i'));
    type_(&mut app, "More detail please");
    key(&mut app, KeyCode::Enter);
    let posts = ops(&sent);
    assert_eq!(posts[0].0["post"]["item"]["kind"], "need");
    assert_eq!(posts[0].0["post"]["item"]["id"], need.id);
}

#[test]
fn feedback_upload_cannot_cross_drafts_or_send_before_completion() {
    let mut page = demo::paint_app();
    page.feedback_enabled = true;
    let (mut app, sent) = shown(vec![page]);
    go(&mut app, Screen::Loops, "nightly");
    key(&mut app, KeyCode::Char('i'));
    type_(&mut app, "First");
    let ticket = forms::start_upload(&mut app).unwrap();
    key(&mut app, KeyCode::Enter);
    assert!(ops(&sent).is_empty() && wants_picture(&app));
    key(&mut app, KeyCode::Esc);
    key(&mut app, KeyCode::Char('i'));
    let next = forms::start_upload(&mut app).unwrap();
    forms::finish_upload(&mut app, ticket, Ok("old.png".into()));
    assert!(!screen(&mut app, 120, 40).contains("old.png"));
    forms::finish_upload(&mut app, next, Ok("new.png".into()));
    key(&mut app, KeyCode::Enter);
    assert_eq!(ops(&sent)[0].0["post"]["note"]["attachment"], "new.png");
}

#[test]
fn feedback_notifies_the_reports_own_lead_once_only_after_storage() {
    use crate::protocol::{Input, Key, TermInfo};
    let mut page = demo::paint_app();
    page.feedback_enabled = true;
    page.chat.agent = "writer".into();
    page.chat.program = "claude".into();
    page.chat.session = uuid::Uuid::new_v4().to_string();
    page.chat.terminal = true;
    let id = page.chat.session.clone();
    for stopped in [false, true] {
        let (mut app, sent) = shown(vec![page.clone(), demo::digest()]);
        app.terms.insert(id.clone(), TermInfo { id: id.clone(), alive: true, started_ms: 9, ..Default::default() });
        let item = feedback::item(canvas_model::works::feedback::Kind::Report, "edition-3", "Weekly totals", "Comparison");
        feedback::open(&mut app, page.id.clone(), item, None, false);
        type_(&mut app, "/act yes");
        key(&mut app, KeyCode::Enter);
        let request = ops(&sent).remove(0).1;
        run(&mut app, Action::Show { factory: demo::digest().id, screen: Screen::Overview, item: String::new() });
        app.works.tell.input.set("Unsent draft");
        app.works.page.as_mut().unwrap().factories.iter_mut().find(|p| p.id == page.id).unwrap().emergency = stopped;
        assert!(!sent.try_iter().any(|m| matches!(m, ClientMsg::Input { .. } | ClientMsg::Launch { .. })));
        for _ in 0..2 { answer(&mut app, &request, true, "Feedback saved: feedback-7"); }
        lead::tick(&mut app, Instant::now() + Duration::from_secs(1));
        let inputs: Vec<_> = sent.try_iter().filter_map(|m| match m { ClientMsg::Input { id: t, input } if t == id => Some(input), _ => None }).collect();
        if stopped { assert!(inputs.is_empty()); } else {
            assert!(matches!(inputs.as_slice(), [Input::Paste(s), Input::Key { key: Key::Enter, .. }] if s.contains("feedback-7") && s.contains("edition-3") && !s.contains("/act yes")), "{inputs:?}");
        }
        assert_eq!(app.works.tell.input.text, "Unsent draft");
        assert_eq!(app.works.factory, demo::digest().id);
    }
}

#[test]
fn feedback_from_a_transcript_keeps_its_factory_and_run() {
    let mut page = demo::paint_app();
    page.feedback_enabled = true;
    let factory = page.id.clone();
    let (mut app, sent) = shown(vec![page]);
    app.factory_output(factory.clone(), Some("r42".into()), 0);
    let Some(Modal::Viewer(v)) = app.modals.last_mut() else { panic!("transcript") };
    v.set_text("Build failed", false);
    key(&mut app, KeyCode::Char('i'));
    type_(&mut app, "Explain this");
    key(&mut app, KeyCode::Enter);
    let posts = ops(&sent);
    assert_eq!(posts[0].0["factory"], factory);
    assert_eq!(posts[0].0["post"]["item"]["id"], "r42");
    assert_eq!(posts[0].0["post"]["item"]["context"], "Build failed");
    assert!(matches!(app.modals.last(), Some(Modal::Viewer(_))));
}

#[test]
fn report_feedback_anchors_the_selected_edition_even_outside_the_factory_space() {
    let mut page = demo::paint_app();
    page.feedback_enabled = true;
    let factory = page.id.clone();
    let (mut app, sent) = shown(vec![page]);
    app.switch_space(Space::Canvas);
    app.on_reports(&serde_json::json!({"version":1,"reports":[{"id":"a","title":"Trend","format":"markdown","kind":"report","created_ms":demo::NOW,"stored_ms":demo::NOW,"group":"g-paint"}],"total":1,"unread":1}).to_string());
    app.side_view = crate::side::SideView::Reports;
    app.set_focus(Focus::Sidebar);
    app.list_sel = app.build_list().iter().position(|row| matches!(row.item, crate::side::ItemRef::Report(_))).unwrap();
    key(&mut app, KeyCode::Char('i'));
    assert!(screen(&mut app, 120, 40).contains("Send feedback"));
    key(&mut app, KeyCode::Esc);
    app.open_report("a");
    let Some(Modal::Report(v)) = app.modals.last_mut() else { panic!("report") };
    v.content = Some(Arc::new(crate::reports_model::Content { id: "a".into(), format: crate::reports_model::Format::Markdown, body: "Costs fell.\n\nCosts fell.".into() }));
    screen(&mut app, 120, 40);
    ops(&sent);
    key(&mut app, KeyCode::Char('p'));
    key(&mut app, KeyCode::End);
    key(&mut app, KeyCode::Char('i'));
    type_(&mut app, "By how much?");
    key(&mut app, KeyCode::Enter);
    let posts = ops(&sent);
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].0["factory"], factory);
    let post = &posts[0].0["post"];
    assert_eq!(post["item"]["id"], "a");
    assert_eq!(post["passage"]["quote"], "Costs fell.");
    assert!(post["passage"]["start"].as_u64().unwrap() > 0);
    assert!(matches!(app.modals.last(), Some(Modal::Report(_))));
}

#[test]
fn feedback_keeps_the_loop_and_attachment_when_a_send_is_refused() {
    let mut page = demo::paint_app();
    page.feedback_enabled = true;
    page.chat.agent = "writer".into();
    let (mut app, sent) = shown(vec![page]);
    go(&mut app, Screen::Loops, "nightly");
    assert!(preview_html(&app).contains("Ask about this"));
    key(&mut app, KeyCode::Char('i'));
    assert!(screen(&mut app, 120, 40).contains("Feedback"));
    type_(&mut app, "Show the trend");
    assert!(drop_picture(&mut app, "chart.png"));
    key(&mut app, KeyCode::Tab);
    key(&mut app, KeyCode::Right);
    assert!(ops(&sent).is_empty());
    key(&mut app, KeyCode::Enter);
    let sent = ops(&sent);
    assert_eq!(sent.len(), 1);
    let post = &sent[0].0["post"];
    assert_eq!(post["item"]["loop_id"], "nightly");
    assert_eq!(post["note"]["reaction"], "useful");
    assert_eq!(post["note"]["attachment"], "chart.png");
    answer(&mut app, &sent[0].1, false, "Unavailable");
    let draft = screen(&mut app, 120, 40);
    assert!(draft.contains("Show the trend") && draft.contains("chart.png"), "{draft}");
}

#[test]
fn feedback_restores_a_scoped_loop_even_when_the_store_uses_its_file_id() {
    use canvas_model::works::feedback::{State, Thread};
    let mut page = demo::paint_app();
    page.feedback_enabled = true;
    let scoped = format!("factory:{}/nightly", page.id);
    page.loops[0].id = scoped.clone();
    let result = &mut page.loops[0].history[0];
    result.line = "The original finding".into();
    let at = result.at_ms;
    let mut item = feedback::item(canvas_model::works::feedback::Kind::Loop, &format!("{scoped}:{at}"), "Nightly", "The original finding");
    item.loop_id = "nightly".into();
    page.feedback.push(Thread { id: "f1".into(), item, state: State::Seen, ..Default::default() });
    let (mut app, sent) = shown(vec![page]);
    go(&mut app, Screen::Feedback, "f1");
    let action = app.works.drawn.buttons.iter().find(|(a, _)| matches!(a, Action::LoopResult { .. })).unwrap().0.clone();
    run(&mut app, action);
    assert_eq!(app.works.selected[&Screen::Loops], scoped);
    assert!(preview_html(&app).contains("The original finding"));
    let mut updated = data::current(&app).unwrap().clone();
    updated.loops[0].history.remove(0);
    receive(&mut app, demo::of(vec![updated]));
    assert!(preview_html(&app).contains("no longer in the history"));
    key(&mut app, KeyCode::Char('i'));
    assert!(app.modals.is_empty(), "a missing result must not redirect feedback to the latest run");
    assert!(ops(&sent).is_empty());
}

#[test]
fn feedback_on_an_older_loop_result_stays_with_it_after_a_new_run() {
    use canvas_model::works::{LoopResult, LoopWord};
    let mut page = demo::paint_app();
    page.feedback_enabled = true;
    let check = &mut page.loops[0];
    let result = |at_ms, text: &str| LoopResult { at_ms, line: text.into(), word: LoopWord::Found, ..Default::default() };
    check.history = vec![result(20, "Two broken links"), result(30, "One broken link")];
    check.last_ms = 30;
    check.last = "One broken link".into();
    let (mut app, sent) = shown(vec![page.clone()]);
    go(&mut app, Screen::Loops, "nightly");
    key(&mut app, KeyCode::Left);
    assert!(preview_html(&app).contains("Two broken links"));
    page.loops[0].history.push(result(40, "All links fixed"));
    page.loops[0].last_ms = 40;
    page.loops[0].last = "All links fixed".into();
    receive(&mut app, demo::of(vec![page.clone()]));
    assert!(preview_html(&app).contains("Two broken links"));
    key(&mut app, KeyCode::Char('i'));
    type_(&mut app, "Include the URLs");
    key(&mut app, KeyCode::Enter);
    let posts = ops(&sent);
    assert_eq!(posts.len(), 1);
    let item = &posts[0].0["post"]["item"];
    assert_eq!(item["id"], "nightly:20");
    assert_eq!(item["loop_id"], "nightly");
    assert!(item["context"].as_str().unwrap().contains("Two broken links"));
    key(&mut app, KeyCode::Right);
    assert!(preview_html(&app).contains("One broken link"));
    key(&mut app, KeyCode::Right);
    assert!(preview_html(&app).contains("All links fixed"));
    assert!(ops(&sent).is_empty());
}

#[test]
fn feedback_returns_to_the_original_loop_without_running_it() {
    use canvas_model::works::feedback::{State, Thread};
    let mut page = demo::paint_app();
    page.feedback_enabled = true;
    let (mut app, sent) = shown(vec![page.clone()]);
    go(&mut app, Screen::Loops, "nightly");
    let item = feedback::selected(&app, &page).unwrap();
    page.feedback.push(Thread { id: "f1".into(), item, state: State::New, ..Default::default() });
    receive(&mut app, demo::of(vec![page]));
    go(&mut app, Screen::Feedback, "");
    let action = app.works.drawn.buttons.iter().find(|(a, _)| matches!(a, Action::Show { screen: Screen::Loops, item, .. } if item == "nightly")).unwrap().0.clone();
    run(&mut app, action);
    assert_eq!(app.works.screen, Screen::Loops);
    assert_eq!(app.works.selected[&Screen::Loops], "nightly");
    assert!(ops(&sent).is_empty());
}

#[test]
fn feedback_full_thread_is_read_on_demand_and_never_replaces_a_newer_reply() {
    use canvas_model::works::feedback::{Item, Kind, State, Thread};
    let mut page = demo::paint_app();
    page.feedback_enabled = true;
    let mut thread = Thread { id: "f1".into(), rev: 2, state: State::New, abridged: true, item: Item { kind: Kind::Report, title: "Digest".into(), ..Default::default() }, ..Default::default() };
    page.feedback.push(thread.clone());
    let (mut app, sent) = shown(vec![page.clone()]);
    go(&mut app, Screen::Feedback, "f1");
    assert!(preview_html(&app).contains("Read full thread"));
    run(&mut app, Action::FeedbackRead("f1".into()));
    let (_, request) = ops(&sent).remove(0);
    thread.abridged = false;
    thread.item.context = "Old context".into();
    answer(&mut app, &request, true, &serde_json::to_string(&thread).unwrap());
    assert!(preview_html(&app).contains("Old context"));
    page.feedback[0].rev += 1;
    receive(&mut app, demo::of(vec![page]));
    assert!(!preview_html(&app).contains("Old context"));
    assert!(ops(&sent).is_empty());
}

#[test]
fn feedback_search_finds_a_quote_inside_a_collapsed_thread_and_keeps_reply_target() {
    use canvas_model::works::feedback::{Entry, Item, Kind, Note, Passage, State, Thread};
    let mut page = demo::paint_app();
    page.feedback_enabled = true;
    let thread = |id: &str, title: &str, quote: &str| Thread {
        id: id.into(), state: State::New, item: Item { kind: Kind::Report, id: title.into(), title: title.into(), ..Default::default() },
        passage: Some(Passage { start: 4, quote: quote.into() }),
        notes: vec![Entry { note: Note { text: "Where is the comparison?".into(), ..Default::default() }, ..Default::default() }], ..Default::default()
    };
    page.feedback = vec![thread("f2", "Friday", "Build time"), thread("f1", "Monday", "Weekly totals")];
    let (mut app, sent) = shown(vec![page]);
    go(&mut app, Screen::Feedback, "");
    let view = preview_html(&app);
    assert!(view.contains("Monday") && view.contains("Build time") && !view.contains("Weekly totals"));
    key(&mut app, KeyCode::Char('f'));
    type_(&mut app, "weekly");
    key(&mut app, KeyCode::Enter);
    let view = screen(&mut app, 120, 40);
    assert!(view.contains("Weekly totals") && !view.contains("Friday"), "{view}");
    assert!(ops(&sent).is_empty());
    key(&mut app, KeyCode::Char('i'));
    assert!(screen(&mut app, 120, 40).contains("Monday"));
    type_(&mut app, "Keep this");
    key(&mut app, KeyCode::Enter);
    assert_eq!(ops(&sent)[0].0["post"]["id"], "f1");
    app.works.feedback_search = "long query ".repeat(30);
    assert!(text(&app, 36).iter().all(|l| crate::paint::text_width(l) <= 36));
}

#[test]
fn feedback_list_filters_resolved_threads_and_replies_to_the_selected_one() {
    use canvas_model::works::feedback::{Entry, Item, Kind, Note, State, Thread};
    let mut page = demo::paint_app();
    page.feedback_enabled = true;
    page.chat.agent = "writer".into();
    let open = Thread { id: "f2".into(), state: State::Seen, item: Item { id: "q1".into(), kind: Kind::Need, title: "Review the chart".into(), ..Default::default() },
        notes: vec![Entry { lead: true, note: Note { text: "Which month?".into(), ..Default::default() }, ..Default::default() }], ..Default::default() };
    page.feedback = vec![open, Thread { id: "f1".into(), state: State::Acted, item: Item { title: "Old chart".into(), ..Default::default() }, ..Default::default() }];
    let (mut app, sent) = shown(vec![page]);
    go(&mut app, Screen::Feedback, "");
    let html = preview_html(&app);
    assert!(html.contains("Which month?") && !html.contains("Old chart"));
    key(&mut app, KeyCode::Char('i'));
    type_(&mut app, "July");
    key(&mut app, KeyCode::Enter);
    assert_eq!(ops(&sent)[0].0["post"]["id"], "f2");
    run(&mut app, Action::FeedbackFilter("all".into()));
    assert!(preview_html(&app).contains("Old chart"));
    let item = data::current(&app).unwrap().feedback[0].item.clone();
    run(&mut app, Action::AskItem(Box::new(item)));
    assert!(app.works.chat_open && app.works.tell.input.text.contains("Review the chart"));
    assert!(ops(&sent).is_empty());
}

#[test]
fn lead_terminal_full_view_retains_the_selected_item_and_wraps_its_controls() {
    let mut page = demo::paint_app();
    page.chat.agent = "writer".into();
    page.chat.program = "claude".into();
    page.chat.session = uuid::Uuid::new_v4().to_string();
    page.chat.terminal = true;
    let (mut app, sent) = shown(vec![page]);
    app.works.screen = Screen::Queue;
    app.works.selected.insert(Screen::Queue, "step:PA-032".into());
    app.works.scroll.insert(Screen::Queue, 6);
    run(&mut app, Action::Chat(true));
    let view = screen(&mut app, 82, 28);
    assert!(view.contains("Start / Resume") && view.contains("Side panel"), "{view}");
    assert_eq!(app.works.selected[&Screen::Queue], "step:PA-032");
    assert_eq!(app.works.scroll[&Screen::Queue], 6);
    assert!(mentions::context(&app, "why?").contains("step PA-032"));
    assert!(!sent.try_iter().any(|m| matches!(m, ClientMsg::Launch { .. })));
}

#[test]
fn lead_terminal_uses_one_real_tile_and_submits_only_once() {
    use crate::protocol::{Input, Key, LaunchKind, TermInfo};
    let mut page = demo::paint_app();
    page.chat.agent = "writer".into();
    page.chat.program = "claude".into();
    page.chat.session = uuid::Uuid::new_v4().to_string();
    page.chat.terminal = true;
    let id = page.chat.session.clone();
    let (mut app, sent) = shown(vec![page]);
    run(&mut app, Action::Chat(true));
    screen(&mut app, 150, 40);
    assert!(app.launching.is_empty());
    tell::text(&mut app, "Review this");
    tell::submit(&mut app);
    tell::submit(&mut app);
    assert!(told(&app).contains("starting"));
    let launches: Vec<_> = sent.try_iter().filter_map(|m| match m { ClientMsg::Launch { id, kind: LaunchKind::Agent(a), .. } => Some((id, a)), _ => None }).collect();
    assert_eq!(launches.len(), 1);
    assert_eq!(launches[0].0, id);
    assert!(launches[0].1.headless_prompt.is_none() && launches[0].1.prompt.as_deref().unwrap().contains("Review this"));
    app.on_service(ServiceMsg::Terminals(vec![TermInfo { id: id.clone(), alive: true, started_ms: 9, ..Default::default() }]));
    assert!(app.works.tell.input.text.is_empty());
    screen(&mut app, 150, 40);
    let full = app.layout.tiles[0].2;
    assert_eq!(app.layout.tiles[0].0, id);
    run(&mut app, Action::LeadPanel(true));
    screen(&mut app, 150, 40);
    assert!(app.layout.tiles[0].2.width < full.width);
    assert_eq!(app.layout.tiles[0].0, id);
    tell::text(&mut app, "Check again");
    tell::submit(&mut app);
    tell::submit(&mut app);
    let now = std::time::Instant::now();
    lead::tick(&mut app, now + Duration::from_secs(1));
    lead::tick(&mut app, now + Duration::from_secs(2));
    let inputs: Vec<_> = sent.try_iter().filter_map(|m| match m { ClientMsg::Input { id: t, input } if t == id && !matches!(input, Input::Focus(_)) => Some(input), _ => None }).collect();
    assert!(matches!(inputs.as_slice(), [Input::Paste(text), Input::Key { key: Key::Enter, .. }] if text.contains("Check again") && text.contains("owner looks at:")), "{inputs:?}");
}

#[test]
fn lead_terminal_never_presses_enter_after_a_restart_or_user_typing() {
    use crate::protocol::{Input, Key, TermInfo};
    let mut page = demo::paint_app();
    page.chat.agent = "writer".into();
    page.chat.program = "claude".into();
    page.chat.session = uuid::Uuid::new_v4().to_string();
    page.chat.terminal = true;
    let id = page.chat.session.clone();
    for restart in [true, false] {
        let (mut app, sent) = shown(vec![page.clone()]);
        app.terms.insert(id.clone(), TermInfo { id: id.clone(), alive: true, started_ms: 9, ..Default::default() });
        tell::text(&mut app, "Check the proof");
        tell::submit(&mut app);
        if restart { app.terms.get_mut(&id).unwrap().started_ms += 1; }
        else { app.send(ClientMsg::Input { id: id.clone(), input: Input::Key { key: Key::Char('a'), mods: 0 } }); }
        lead::tick(&mut app, std::time::Instant::now() + Duration::from_secs(1));
        assert!(!sent.try_iter().any(|m| matches!(m, ClientMsg::Input { input: Input::Key { key: Key::Enter, .. }, .. })));
        assert!(told(&app).contains("retry") && app.works.tell.input.text == "Check the proof");
    }
}

#[test]
fn lead_terminal_missing_box_and_missing_provider_are_actionable() {
    let mut page = demo::paint_app();
    page.chat.agent = "writer".into();
    page.chat.terminal = true;
    let (mut app, sent) = shown(vec![page]);
    tell::text(&mut app, "Where is the draft?");
    tell::submit(&mut app);
    assert!(told(&app).contains("retry") && app.works.tell.input.text == "Where is the draft?");
    assert!(!sent.try_iter().any(|m| matches!(m, ClientMsg::Launch { .. })));
}

#[test]
fn lead_terminal_keeps_a_draft_on_lock_restart_exit_and_overflow() {
    let mut page = demo::paint_app();
    page.chat.agent = "writer".into();
    page.chat.program = "opencode".into();
    page.chat.session = uuid::Uuid::new_v4().to_string();
    page.chat.terminal = true;
    let id = page.chat.session.clone();
    let (mut app, sent) = shown(vec![page]);
    tell::text(&mut app, "Do this once");
    app.resync_terms = true;
    tell::submit(&mut app);
    assert!(told(&app).contains("reconnect") && app.launching.is_empty());
    app.resync_terms = false;
    tell::submit(&mut app);
    app.on_launch_error(&id, "locked by another session");
    assert!(told(&app).contains("locked") && app.works.tell.input.text == "Do this once");
    tell::submit(&mut app);
    app.on_service(ServiceMsg::Terminals(vec![crate::protocol::TermInfo { id, exit_code: Some(1), ..Default::default() }]));
    assert!(told(&app).contains("exited") && app.works.tell.input.text == "Do this once");
    tell::text(&mut app, &"x".repeat(tell::LONGEST));
    tell::submit(&mut app);
    assert!(told(&app).contains("2000") && app.works.tell.input.text.len() > tell::LONGEST);
    app.works.tell.input.set("");
    let long = "多".repeat(3200);
    tell::text(&mut app, &long);
    key(&mut app, KeyCode::Char('a'));
    assert_eq!(app.works.tell.input.text, format!("{long}a"));
    assert_eq!(sent.try_iter().filter(|m| matches!(m, ClientMsg::Launch { .. })).count(), 2);
}

#[test]
fn quick_lead_never_relabels_a_rule_or_sends_before_an_upload_finishes() {
    let mut page = demo::paint_app();
    page.chat.agent = "writer".into();
    let (mut app, sent) = shown(vec![page.clone(), demo::todo_bot()]);
    tell::text(&mut app, "Why is this waiting?");
    run(&mut app, Action::TellStart(Some(TellKind::Rule)));
    assert_eq!(app.works.tell.kind, TellKind::Chat);
    assert_eq!(app.works.tell.input.text, "Why is this waiting?");
    app.on_key(KeyEvent::new(KeyCode::Char('l'), Modifiers::CONTROL));
    assert_eq!(app.works.tell.input.text, "Why is this waiting?");
    app.works.uploads.insert(page.id.clone(), 1);
    key(&mut app, KeyCode::Enter);
    assert!(ops(&sent).is_empty());
    run(&mut app, Action::Show { factory: demo::todo_bot().id, screen: Screen::Overview, item: String::new() });
    run(&mut app, Action::Show { factory: page.id, screen: Screen::Overview, item: String::new() });
    assert_eq!(app.works.tell.input.text, "Why is this waiting?");
    run(&mut app, Action::TellStart(Some(TellKind::Rule)));
    assert_eq!(app.works.tell.input.text, "Why is this waiting?");
}

#[test]
fn quick_lead_sends_selection_and_mentions_separately_from_owner_words() {
    let mut page = demo::paint_app();
    page.chat.agent = "writer".into();
    let need = page.needs[0].clone();
    let run_id = page.runs[0].id.clone();
    let (mut app, sent) = shown(vec![page]);
    go(&mut app, Screen::Queue, "step:PA-032");
    run(&mut app, Action::TellStart(None));
    tell::text(&mut app, "Why @need:");
    key(&mut app, KeyCode::Tab);
    assert!(app.works.tell.input.text.contains(&need.id));
    tell::text(&mut app, &format!("and @run:{run_id}?"));
    let words = app.works.tell.input.text.clone();
    key(&mut app, KeyCode::Enter);
    let msg = sent.try_iter().find_map(|m| match m {
        ClientMsg::Bus { json } => serde_json::from_str::<serde_json::Value>(&json).ok().filter(|v| v["action"] == "works"),
        _ => None,
    }).unwrap();
    assert_eq!(msg["op"]["text"], words);
    let context = msg["lead_context"].as_str().unwrap();
    for part in ["Queue", "step PA-032", &need.title, &run_id] { assert!(context.contains(part), "{context} lacks {part}"); }
}

#[test]
fn quick_lead_keeps_paragraphs_history_and_the_screen() {
    let mut page = demo::paint_app();
    page.chat.agent = "writer".into();
    page.chat.state = "✓ Ready".into();
    page.chat.turns.push(canvas_model::works::ChatTurn { text: "Previous message".into(), answer: "Two drafts ready".into(), ..Default::default() });
    let (mut app, sent) = shown(vec![page]);
    app.works.screen = Screen::Health;
    let view = screen(&mut app, 150, 40);
    assert!(view.contains("Two drafts ready") && view.contains("✓ Ready"));
    app.on_key(KeyEvent::new(KeyCode::Char('l'), Modifiers::CONTROL));
    assert!(app.works.tell.active && !app.works.chat_open);
    key(&mut app, KeyCode::Up);
    assert_eq!(app.works.tell.input.text, "Previous message");
    key(&mut app, KeyCode::Down);
    tell::text(&mut app, "Look here");
    app.on_key(KeyEvent::new(KeyCode::Enter, Modifiers::SHIFT));
    tell::text(&mut app, "First line\r\nSecond line");
    assert_eq!(tell::height(&app, Rect::new(0, 0, 100, 40)), 4);
    run(&mut app, Action::LeadPanel(true));
    assert_eq!(app.works.screen, Screen::Health);
    assert!(ops(&sent).is_empty());
    key(&mut app, KeyCode::Enter);
    let out = ops(&sent);
    assert_eq!(out.len(), 1);
    assert_eq!(out[0].0["kind"], "chat");
    assert_eq!(out[0].0["text"], "Look here\nFirst line\nSecond line");
}

#[test]
fn quick_lead_grows_to_eight_rows_and_never_sends_a_draft_as_a_task() {
    let mut page = demo::paint_app();
    page.chat.agent = "writer".into();
    let (mut app, sent) = shown(vec![page]);
    run(&mut app, Action::TellStart(None));
    tell::text(&mut app, &"line\n".repeat(10));
    assert_eq!(tell::height(&app, Rect::new(0, 0, 100, 40)), 9);
    key(&mut app, KeyCode::Tab);
    assert_eq!(app.works.tell.kind, TellKind::Chat);
    key(&mut app, KeyCode::Enter);
    assert_eq!(ops(&sent)[0].0["kind"], "chat");
}

#[test]
fn one_resumable_lead_box_per_session_and_no_launch_on_refresh() {
    let mut page = demo::paint_app();
    page.chat.program = "opencode".into();
    page.chat.agent = "writer".into();
    page.chat.session = "ses_example123".into();
    let (mut app, sent) = shown(vec![page.clone()]);
    receive(&mut app, demo::of(vec![page.clone()]));
    let nodes: Vec<_> = app.doc.nodes.iter().filter(|n| n.id == page.chat.session).collect();
    assert_eq!(nodes.len(), 1);
    assert!(!nodes[0].fresh && nodes[0].agent.as_deref() == Some("opencode"));
    assert!(ops(&sent).is_empty() && app.launching.is_empty());
}

#[test]
fn lead_attachments_stay_in_their_factory_and_do_not_send() {
    let mut page = demo::paint_app();
    page.chat.agent = "writer".into();
    let key = page.id.clone();
    let (mut app, sent) = shown(vec![page]);
    run(&mut app, Action::Chat(true));
    attach_lead(&mut app, "another", &["wrong.png".into()]);
    attach_lead(&mut app, &key, &["draft image.png".into()]);
    assert!(!app.works.tell.input.text.contains("wrong"));
    assert!(app.works.tell.input.text.contains("draft image.png") && ops(&sent).is_empty());
}

#[test]
fn lead_formats_tables_and_code_without_trusting_agent_markup() {
    let mut page = demo::paint_app();
    page.chat.agent = "writer".into();
    page.chat.turns.push(canvas_model::works::ChatTurn { text: "Status?".into(), answer: "|Work|State|\n|---|---|\n|Draft|Ready|\n```html\n<script>bad()</script>\n```".into(), ..Default::default() });
    let (mut app, sent) = shown(vec![page]);
    assert!(preview_html(&app).contains("Talk to the lead"));
    run(&mut app, Action::Chat(true));
    let html = preview_html(&app);
    assert!(html.contains("<table") && html.contains("<pre") && html.contains("&lt;script&gt;") && !html.contains("<script>"));
    assert!(ops(&sent).is_empty());
}

#[test]
fn all_factory_text_goes_to_the_lead_even_after_tab_or_a_request_prefix() {
    let mut page = demo::paint_app();
    page.chat.agent = "writer".into();
    let (mut app, sent) = shown(vec![page]);
    run(&mut app, Action::Chat(true));
    assert!(ops(&sent).is_empty() && preview_html(&app).contains("Factory chat"));
    tell::text(&mut app, "Why wait?");
    tell::submit(&mut app);
    tell::submit(&mut app);
    assert_eq!(ops(&sent).len(), 1);
    assert!(app.works.pending.values().any(|p| matches!(p.what, send::What::Works(Op::Tell { kind: TellKind::Chat, .. }))));
    let (mut app, _sent) = shown(vec![data::current(&app).unwrap().clone()]);
    run(&mut app, Action::TellStart(None));
    tell::text(&mut app, "/request Pause all builds until I say so");
    key(&mut app, KeyCode::Tab);
    tell::submit(&mut app);
    assert!(app.works.pending.values().any(|p| matches!(&p.what, send::What::Works(Op::Tell { kind: TellKind::Chat, text, .. }) if text == "/request Pause all builds until I say so")));
    assert!(app.works.chat_open);
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    tell::text(&mut app, "Pause the build");
    tell::submit(&mut app);
    assert!(ops(&sent).is_empty() && app.works.tell.input.text == "Pause the build");
}

#[test]
fn the_dashboard_escapes_data_and_keeps_work_out_of_the_brief() {
    let mut page = demo::paint_app();
    page.name = "Weekly <script> & digest".into();
    page.requests[0].goal = page.goals[0].id.clone();
    let (mut app, sent) = shown(vec![page]);
    let calm = preview_html(&app);
    assert!(calm.contains("Weekly &lt;script&gt; &amp; digest") && !calm.contains("<script>"));
    assert!(calm.contains("script-src 'none'") && calm.contains("WENT WRONG") && !calm.contains("RUNNING NOW"));
    app.works.working = true;
    let full = preview_html(&app);
    assert!(!full.contains("href="), "offline preview is inert");
    assert!(full.contains("◆ full") && full.contains("<progress") && full.contains("<svg"));
    for title in ["RUNNING NOW", "WAITING, AND WHY", "NEEDS YOU", "YOUR REQUESTS", "GOALS", "OUTBOX", "TILES OF THIS FACTORY"] {
        assert!(full.contains(title) && text(&app, 152).join("\n").contains(title), "{title}");
    }
    app.works.screen = Screen::Goals;
    assert!(preview_html(&app).contains("Undo works after a save"));
    assert!(sent.try_iter().all(|m| !matches!(m, ClientMsg::Launch { .. } | ClientMsg::Bus { .. })));
}

#[test]
fn stages_wrap_and_then_become_lines() {
    use overview::{StageLayout, stage_boxes};
    let stages = |n: usize| vec![canvas_model::works::StageView::default(); n];
    assert!(matches!(stage_boxes(&stages(4), 86), StageLayout::Boxes { per_row: 4, .. }));
    assert!(matches!(stage_boxes(&stages(12), 86), StageLayout::Boxes { per_row: 4, .. }));
    assert_eq!(stage_boxes(&stages(4), 56), StageLayout::Lines);
    let (mut app, _sent) = shown(vec![demo::paint_app()]);
    app.works.working = true;
    for width in [80, 120, 190] {
        assert!(screen(&mut app, width, 46).contains("◆ full"), "a full stage says so in words ({width})");
    }
}

#[test]
fn each_waiting_line_has_a_reason() {
    let mut page = demo::paint_app();
    page.waits[0].why = " ".into();
    let (mut app, _sent) = shown(vec![page]);
    app.works.working = true;
    let text = screen(&mut app, 120, 46);
    assert!(text.contains("no reason given") && text.contains("Check is full"), "{text}");
}

#[test]
fn working_view_uses_the_canvas_state_and_transcript_for_a_boxless_worker() {
    let mut page = demo::paint_app();
    page.runs[0].state = Some(RunState::Held);
    page.runs[0].transcript = "runs/run-1/out.log".into();
    let factory = page.id.clone();
    let (mut app, sent) = shown(vec![page]);
    let line = overview::run_line(&app, &data::current(&app).unwrap().runs[0], false);
    assert_eq!(line.glyph, RunState::Held.glyph());
    run(&mut app, line.open.unwrap());
    let Some(Modal::Viewer(viewer)) = app.modals.last() else { panic!("expected the canvas viewer") };
    let request = viewer.factory_request.as_ref().unwrap();
    assert_eq!(request.factory, factory);
    assert_eq!(request.run.as_deref(), Some("run-1"));
    assert!(!sent.try_iter().any(|m| matches!(m, ClientMsg::Launch { .. } | ClientMsg::Bus { .. })));
}

#[test]
fn view_opens_the_run_and_starts_nothing() {
    let mut page = demo::paint_app();
    page.runs[0].node = "s".into();
    let (mut app, sent) = shown(vec![page]);
    app.doc.nodes.push(serde_json::from_value(serde_json::json!({ "id": "s", "kind": "session", "name": "S", "x": 1, "y": 1 })).unwrap());
    run(&mut app, Action::ViewRun("run-2".into()));
    assert!(screen(&mut app, 120, 40).contains("Last sign of life"));
    app.modals.clear();
    run(&mut app, Action::ViewRun("run-1".into()));
    assert_eq!((app.space, app.selection.clone()), (Space::Canvas, vec!["s".to_owned()]));
    assert!(!sent.try_iter().any(|m| matches!(m, ClientMsg::Launch { .. } | ClientMsg::Bus { .. })));
}

#[test]
fn a_tile_cannot_stand_in_for_the_page() {
    let mut page = demo::with_all_tiles();
    let calm = |page: &FactoryPage| {
        let (mut app, _sent) = shown(vec![page.clone()]);
        screen(&mut app, 120, 90)
    };
    assert!(!calm(&page).contains("from this factory"), "only a person puts a tile there");
    for tile in &mut page.tiles {
        tile.pinned = true;
        tile.title = "NEEDS YOU 3".into();
    }
    let text = calm(&page);
    let at = |what: &str| text.lines().position(|l| l.contains(what)).unwrap_or_else(|| panic!("{what}: {text}"));
    assert!(at("┌ \"NEEDS YOU 3\" from this factory") > at("Goals:"), "after all parts of the page: {text}");
    assert_eq!(text.matches("from this factory").count(), tiles::PINNED);
}

#[test]
fn health_shows_what_the_factory_may_do_without_asking() {
    let mut page = demo::paint_app();
    let approval = |id: &str, granted: bool, until_ms: u64| canvas_model::works::StandingView { id: id.into(), text: format!("Publish to {id}"), granted, until_ms, uses: 2, last_ms: demo::NOW - 3_600_000, ..Default::default() };
    page.standing = vec![approval("beta", true, demo::NOW + 86_400_000), approval("asked", false, demo::NOW + 86_400_000), approval("ended", true, demo::NOW - 1)];
    page.live_until_ms = demo::NOW + 600_000;
    let (mut app, _sent) = shown(vec![page]);
    go(&mut app, Screen::Health, "");
    let text = screen(&mut app, 120, 60);
    assert!(text.contains("MAY DO WITHOUT ASKING 1") && text.contains("Publish to beta") && text.contains("YOU WORK ALONG"), "{text}");
    assert!(!text.contains("Publish to asked") && !text.contains("Publish to ended"), "{text}");
}

#[test]
fn an_answers_tile_shows_the_ask_of_the_store() {
    let (mut app, _sent) = shown(vec![demo::with_all_tiles()]);
    app.works.working = true;
    let text = screen(&mut app, 120, 110);
    assert!(text.contains("This question is not open.") && text.matches("Export format: PNG only").count() >= 2, "{text}");
    assert!(text.contains("! broken.json: It is not JSON (line"), "{text}");
}

#[test]
fn only_a_person_pins() {
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    run(&mut app, Action::PinTile { tile: "frame".into(), on: true });
    let op = &ops(&sent)[0].0;
    assert_eq!((op["op"].as_str(), op["tile"].as_str(), op["on"].as_bool()), (Some("pin_tile"), Some("frame"), Some(true)));
}

#[test]
fn an_old_page_offers_nothing_that_acts() {
    let (mut app, sent) = shown(vec![demo::everything_wrong()]);
    for screen_ in Screen::ALL {
        go(&mut app, screen_, "");
        let acting: Vec<_> = app.works.drawn.buttons.iter().filter(|(a, _)| a.acts() && !matches!(a, Action::Control(_) | Action::StopNow(_))).cloned().collect();
        assert!(acting.is_empty(), "{screen_:?}: {acting:?}");
        assert!(screen(&mut app, 120, 40).contains("The factory has not answered for 6 minutes."), "{screen_:?}");
    }
    assert!(ops(&sent).is_empty());
}

/// Over TCP with the common token the service refuses each decision: the page
/// says so first, and only what is allowed there goes out.
#[test]
fn a_window_that_cannot_decide_says_so_before_a_press() {
    let (mut app, sent) = shown(vec![demo::paint_app()]);
    let need = app.works.page.as_ref().unwrap().factories[0].needs.iter().find(|n| n.kind == canvas_model::works::NeedKind::Decide).unwrap().clone();
    run(&mut app, Action::Show { factory: String::new(), screen: Screen::Needs, item: need.id.clone() });
    assert!(!screen(&mut app, 170, 46).contains("You cannot approve"));
    let answers = |app: &App| app.works.drawn.buttons.iter().filter(|(a, _)| matches!(a, Action::Answer { .. })).count();
    assert!(answers(&app) > 0);

    receive(&mut app, WorksPage { look_only: true, ..demo::of(vec![demo::paint_app()]) });
    let text = screen(&mut app, 170, 46);
    assert!(text.contains("You cannot approve, answer or release here.") && text.contains("atelier remote pair"), "{text}");
    assert_eq!(answers(&app), 0, "{text}");
    assert!(app.works.drawn.buttons.iter().any(|(a, _)| *a == Action::Say(NOT_HERE.into())));
    while sent.try_recv().is_ok() {}
    key(&mut app, KeyCode::Char('1'));
    assert!(app.notice.as_ref().is_some_and(|n| n.text == NOT_HERE));
    run(&mut app, Action::Example { group: "g-todo".into(), id: "todo-bot".into() });
    assert!(app.modals.is_empty() && sent.try_recv().is_err(), "nothing goes out");

    // A verdict and an answer to a proposal are of the person too.
    run(&mut app, Action::Show { factory: String::new(), screen: Screen::Round, item: "031".into() });
    screen(&mut app, 170, 46);
    assert!(!app.works.drawn.buttons.iter().any(|(a, _)| matches!(a, Action::Good(_) | Action::NotRight(_) | Action::GoodAsk(_))));
    app.notice = None;
    key(&mut app, KeyCode::Char('g'));
    assert!(app.notice.as_ref().is_some_and(|n| n.text == NOT_HERE) && sent.try_recv().is_err());
    assert!(refused(&app, &Action::Propose { todo: "PA-1".into(), accept: true }));

    // Work can be put on hold here, but not released or moved.
    run(&mut app, Action::Show { factory: String::new(), screen: Screen::Queue, item: String::new() });
    screen(&mut app, 170, 46);
    assert!(app.works.drawn.buttons.iter().any(|(a, _)| *a == Action::Say(NOT_HERE.into())) && !app.works.drawn.buttons.iter().any(|(a, _)| matches!(a, Action::QueueAsk { .. })));
    let one = |act: QueueAct| Action::Send(Op::Queue { factory: "f".into(), todo: "PA-1".into(), act });
    let many = |act: QueueAct| Action::QueueMany { ids: vec!["PA-1".into()], act };
    for act in [QueueAct::Release, QueueAct::First, QueueAct::Last] {
        assert!(refused(&app, &one(act.clone())) && refused(&app, &many(act.clone())), "{act:?}");
    }
    let hold = QueueAct::Hold { why: String::new(), until_ms: None };
    assert!(!refused(&app, &one(hold.clone())) && !refused(&app, &many(hold)));
    assert!(!refused(&app, &Action::QueueAsk { bulk: Bulk::Hold, group: None }));
    run(&mut app, Action::QueueAsk { bulk: Bulk::Release, group: None });
    assert!(app.modals.is_empty() && app.notice.as_ref().is_some_and(|n| n.text == NOT_HERE), "no question for what is refused");

    // A pause and its end are allowed, the end of a stop is not.
    let resume = Action::Control(ControlAct::Resume);
    assert!(!refused(&app, &Action::Control(ControlAct::StopNow)) && !refused(&app, &resume));
    app.works.page.as_mut().unwrap().factories[0].state = RunState::Stopped;
    assert!(refused(&app, &resume));
}

/// Each factory counts its own questions: "q1" of one is not "q1" of another.
#[test]
fn the_same_question_id_in_two_factories_is_two_questions() {
    let mut other = demo::paint_app();
    (other.id, other.group, other.name) = ("other".into(), "g-todo".into(), "Other".into());
    let first = demo::paint_app().id;
    let (mut app, sent) = shown(vec![demo::paint_app(), other]);
    let open = |app: &mut App, factory: &str| {
        run(app, Action::Show { factory: factory.into(), screen: Screen::Needs, item: "ask-7".into() });
        app.set_focus(Focus::Canvas);
        screen(app, 120, 40)
    };
    open(&mut app, &first);
    app.works.notes.insert(forms::of(&first, "ask-7"), "Only for the first".into());
    key(&mut app, KeyCode::Char('2'));
    let text = open(&mut app, "other");
    assert!(!text.contains("sending…") && !text.contains("Only for the first"), "{text}");
    key(&mut app, KeyCode::Char('1'));
    let out = ops(&sent);
    let said: Vec<_> = out.iter().map(|(op, _)| (op["factory"].as_str().unwrap(), op["choice"].as_u64().unwrap(), op["note"].as_str().unwrap_or_default())).collect();
    assert_eq!(said, [(first.as_str(), 1, "Only for the first"), ("other", 0, "")]);
    // The answer to the first one ends only its own mark.
    answer(&mut app, &out[0].1, true, "");
    assert!(screen(&mut app, 120, 40).contains("sending…"));
    assert!(open(&mut app, &first).contains("sent ✓"));
}
