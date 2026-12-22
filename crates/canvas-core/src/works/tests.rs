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
