//! Snapshots of the Factory space: the invented factories of
//! `works::demo` (a normal morning, an empty new factory, an old status,
//! nothing to do, everything wrong), at 120x40 and at 80x25 cells, with the
//! service's clock held still. The files are the screens as a person sees
//! them in a terminal; the window draws the same cells.
//!
//! Review and accept as `view_snapshots.rs` says.

mod snapshot;

use std::sync::Arc;

use canvas_core::app::App;
use canvas_core::dialogs::Action as AppAction;
use canvas_core::doc::Doc;
use canvas_core::protocol::ServiceMsg;
use canvas_core::spaces::Space;
use canvas_core::view::RenderMode;
use canvas_core::works::{self, Action, Bulk, Screen, demo};
use canvas_model::works::{FactoryPage, Finding, Msg, PageSource, ReadyView, Unconnected, WorksPage};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

const BIG: (u16, u16) = (120, 40);
const SMALL: (u16, u16) = (80, 25);

/// A window in the Factory space on this page.
fn window(page: Option<WorksPage>) -> App {
    let (tx, _rx) = crossbeam_channel::unbounded();
    let (_service, service_rx) = crossbeam_channel::bounded(1);
    let (app_tx, _app_rx) = crossbeam_channel::unbounded();
    let conn = canvas_core::conn::Conn::detached(tx, service_rx);
    let mut app = App::new(conn, Arc::new(canvas_core::rpc::Offline), canvas_core::sync::Opened::detached(Doc::default()), false, r"C:\work".into(), app_tx, None);
    app.tick = 0;
    app.visual.motion = Some(canvas_core::view::Motion::On);
    app.installed_agents = vec![canvas_core::agents::AgentKind::Copilot];
    app.detected_agent = canvas_core::agents::AgentKind::Copilot;
    if let Some(page) = page {
        app.on_service(ServiceMsg::Works { json: serde_json::to_string(&Msg::Page(page)).unwrap() });
    }
    app.works.freeze(demo::NOW);
    app.switch_space(Space::Works);
    app.notice = None;
    app
}

fn on(page: FactoryPage) -> App {
    // The others stay in the sidebar, as in a real morning.
    let others = [demo::paint_app(), demo::todo_bot(), demo::digest()].into_iter().filter(|f| f.id != page.id);
    let mut app = window(Some(demo::of(std::iter::once(page.clone()).chain(others).collect())));
    app.works.factory = page.id;
    app
}

fn show(app: &mut App, screen: Screen, item: &str) {
    app.run(AppAction::Works(Action::Show { factory: String::new(), screen, item: item.into() }));
}

fn cells(app: &mut App, (width, height): (u16, u16)) -> String {
    app.render_mode = RenderMode::Cells;
    let area = Rect::new(0, 0, width, height);
    let mut buf = Buffer::empty(area);
    // The second drawing has what the first one learned (where lines are).
    for _ in 0..2 {
        buf = Buffer::empty(area);
        canvas_core::ui::render(app, &mut buf, area, None);
    }
    let mut out = String::new();
    for y in 0..height {
        let mut skip = 0;
        for x in 0..width {
            let symbol = buf[(x, y)].symbol();
            if skip == 0 {
                out.push_str(symbol);
                skip = canvas_core::paint::text_width(symbol).saturating_sub(1);
            } else {
                skip -= 1;
            }
        }
        out.push('\n');
    }
    out
}

/// `works-<name>` at 120x40 and `works-<name>-80` at 80x25.
fn check(name: &str, app: &mut App) {
    check_at(name, app, BIG);
    check_at(&format!("{name}-80"), app, SMALL);
}

fn check_at(name: &str, app: &mut App, size: (u16, u16)) {
    let text = cells(app, size);
    snapshot::assert_snapshot(&format!("works-{name}"), &text);
}

#[test]
fn feedback_thread() {
    use canvas_model::works::feedback::{Entry, Item, Kind, Note, Passage, Reaction, State, Thread};
    let mut page = demo::paint_app();
    page.feedback_enabled = true;
    page.chat.agent = "writer".into();
    page.feedback.push(Thread {
        id: "feedback-1".into(), state: State::Seen,
        item: Item { kind: Kind::Report, id: "r1".into(), title: "Weekly results".into(), ..Default::default() },
        passage: Some(Passage { start: 32, quote: "The build is faster.".into() }),
        notes: vec![
            Entry { note: Note { reaction: Reaction::Comment, text: "How much faster?".into(), ..Default::default() }, ..Default::default() },
            Entry { lead: true, note: Note { text: "Two seconds. I will add the comparison.".into(), ..Default::default() }, ..Default::default() },
        ], ..Default::default()
    });
    let mut app = on(page);
    show(&mut app, Screen::Feedback, "feedback-1");
    check_at("feedback", &mut app, SMALL);
}

#[test]
fn a_normal_morning() {
    check("calm", &mut on(demo::paint_app()));
}

#[test]
fn an_empty_new_factory() {
    check("calm-empty", &mut on(demo::todo_bot()));
}

#[test]
fn an_old_status() {
    check("calm-old", &mut on(demo::old_status()));
}

#[test]
fn nothing_to_do() {
    check("calm-nothing", &mut on(demo::nothing_to_do()));
}

#[test]
fn everything_wrong() {
    check("calm-wrong", &mut on(demo::everything_wrong()));
}

#[test]
fn no_connection() {
    let mut app = on(demo::paint_app());
    app.connected = false;
    canvas_core::works::tick(&mut app);
    app.works.freeze(demo::NOW + 3 * 60_000);
    check_at("calm-offline", &mut app, BIG);
}

#[test]
fn no_factory() {
    check_at("no-factory", &mut window(Some(WorksPage { sent_ms: demo::NOW, ..Default::default() })), BIG);
}

#[test]
fn a_group_that_is_no_factory() {
    let page = FactoryPage { id: "plain-0123456789ab".into(), group: "g-plain".into(), name: "Experiments".into(), source: PageSource::Group, runs: demo::digest().runs, runs_total: 1, state: demo::digest().state, ..Default::default() };
    check_at("group-only", &mut on(page), BIG);
}

#[test]
fn the_working_view() {
    let mut app = on(demo::paint_app());
    app.works.working = true;
    check("working", &mut app);
    check_at("working-wide", &mut app, (190, 46));
}

#[test]
fn decision_card_with_source_counts() {
    let mut page = demo::paint_app();
    page.work_sources = page.needs.iter().map(|n| (n.id.clone(), "owner".into())).collect();
    let mut app = on(page);
    show(&mut app, Screen::Needs, "");
    check_at("decision-card", &mut app, BIG);
}

#[test]
fn needs_you() {
    let mut app = on(demo::paint_app());
    show(&mut app, Screen::Needs, "");
    check("needs", &mut app);
    let mut app = on(demo::everything_wrong());
    // The Keeper is alive here: the queue as it can be answered.
    let page = app.works.page.as_mut().unwrap();
    page.factories[0].health = demo::paint_app().health;
    show(&mut app, Screen::Needs, "ask-2");
    check_at("needs-many", &mut app, BIG);
    let mut app = on(demo::nothing_to_do());
    show(&mut app, Screen::Needs, "");
    check_at("needs-empty", &mut app, BIG);
    // What no user sees, says the worker: closed, then open.
    let quiet = |n: usize| ReadyView { id: format!("PA-{}", 60 + n), rev: 1, title: format!("Tidy part {n} of the file reader"), holds_up: u32::from(n == 2), ..ReadyView::default() };
    let mut app = on(FactoryPage { quiet: (1..=4).map(quiet).collect(), quiet_total: 4, ..demo::paint_app() });
    show(&mut app, Screen::Needs, "");
    check_at("needs-quiet", &mut app, BIG);
    works::run(&mut app, Action::QuietOpen);
    check_at("needs-quiet-open", &mut app, BIG);
}

#[test]
fn the_round() {
    let mut app = on(demo::paint_app());
    show(&mut app, Screen::Round, "");
    check("round", &mut app);
    app.run(AppAction::Works(Action::AddNote("r2".into())));
    check_at("note-dialog", &mut app, BIG);
    let mut app = on(demo::nothing_to_do());
    show(&mut app, Screen::Round, "");
    check_at("round-none", &mut app, BIG);
}

#[test]
fn goals_and_loops() {
    let mut app = on(demo::paint_app());
    show(&mut app, Screen::Goals, "");
    check("goals", &mut app);
    show(&mut app, Screen::Loops, "");
    check("loops", &mut app);
    let mut app = on(demo::todo_bot());
    show(&mut app, Screen::Loops, "");
    check_at("loops-none", &mut app, BIG);
}

#[test]
fn rules_outbox_and_health() {
    let mut app = on(demo::paint_app());
    show(&mut app, Screen::Rules, "");
    check("rules", &mut app);
    show(&mut app, Screen::Outbox, "");
    check("outbox", &mut app);
    show(&mut app, Screen::Health, "");
    check("health", &mut app);
    let mut app = on(demo::everything_wrong());
    show(&mut app, Screen::Health, "");
    check_at("health-wrong", &mut app, BIG);
}

/// The queue after a switch, its filter and its question, the answers to
/// questions, a claim, and the dialogs of Health.
#[test]
fn the_queue_and_the_controls() {
    let mut app = on(demo::after_a_switch());
    check_at("calm-answers", &mut app, BIG);
    show(&mut app, Screen::Queue, "step:w-2");
    check("queue", &mut app);
    app.run(AppAction::Works(Action::QueueFilter { clear: false }));
    check("queue-filter-dialog", &mut app);
    app.modals.clear();
    app.run(AppAction::Works(Action::QueueAsk { bulk: Bulk::Release, group: None }));
    check("queue-release-dialog", &mut app);
    app.modals.clear();
    show(&mut app, Screen::Rules, "");
    check_at("rules-new", &mut app, BIG);
    show(&mut app, Screen::Health, "");
    check_at("health-controls", &mut app, (120, 60));
    app.run(AppAction::Works(Action::BudgetAsk("claude".into())));
    check("budget-dialog", &mut app);
    app.modals.clear();
    app.run(AppAction::Works(Action::DisconnectAsk));
    check_at("disconnect-busy-dialog", &mut app, BIG);
    app.modals.clear();
    let page = &mut app.works.page.as_mut().unwrap().factories[0];
    (page.runs, page.runs_total) = (Vec::new(), 0);
    app.run(AppAction::Works(Action::DisconnectAsk));
    check_at("disconnect-dialog", &mut app, BIG);
}

/// The narrowest window that still shows a page.
#[test]
fn each_screen_at_60_columns() {
    for screen in Screen::ALL {
        let mut app = on(demo::paint_app());
        show(&mut app, screen, "");
        check_at(&format!("{}-60", screen.key()), &mut app, (60, 40));
    }
}

/// A group whose todo book cannot be read, and a line that went away: said,
/// never "nothing", and nothing stands in for it.
#[test]
fn what_is_not_known() {
    let gaps = vec!["The todo book cannot be read.".into(), "The result of one automation is not known.".into()];
    let page = FactoryPage { gaps, todos_unknown: true, needs: Vec::new(), needs_total: 0, wrong: Vec::new(), wrong_total: 0, ..demo::nothing_to_do() };
    check_at("calm-unread", &mut on(page), BIG);
    let mut app = on(demo::paint_app());
    show(&mut app, Screen::Needs, "ask-99");
    check_at("needs-gone", &mut app, BIG);
}

#[test]
fn a_file_that_waits_for_approval() {
    let mut page = demo::of(vec![demo::paint_app()]);
    page.unconnected = vec![Unconnected {
        group: "g-digest".into(),
        name: "Weekly digest".into(),
        path: r"C:\work\digest\.canvas\factory.yaml".into(),
        fingerprint: "f1".into(),
        parts: vec!["Program: python digest.py --week".into(), r"Folder: C:\work\digest".into(), "Control: Hold new work (creates HOLD)".into()],
        findings: vec![Finding { line: 9, text: "write why this loop exists".into(), ..Default::default() }],
        ..Default::default()
    }];
    let mut app = window(Some(page));
    app.run(AppAction::Works(Action::Connect("g-digest".into())));
    check_at("connect-dialog", &mut app, BIG);
}

#[test]
fn every_kind_of_tile() {
    let mut app = on(demo::with_all_tiles());
    app.works.working = true;
    check_at("tiles", &mut app, (120, 110));
    check_at("tiles-80", &mut app, (80, 150));
}

/// The inbox with a factory's question over it, and what a factory filed.
#[test]
fn the_inbox_of_a_factory() {
    let mut app = on(demo::paint_app());
    let factory = demo::paint_app();
    let report = |id: &str, title: &str, kind: &str, filed: bool| {
        serde_json::json!({ "id": id, "title": title, "format": "markdown", "kind": kind, "created_ms": demo::NOW - 7_200_000, "stored_ms": demo::NOW - 7_200_000, "group": factory.group, "factory": factory.id,
            "filed": filed, "read_ms": u64::from(filed), "goal": if filed { "PA-1" } else { "" }, "preview": title })
    };
    let reports = [report("3", "Paint app: Monday", "info", false), report("2", "Disk 97 % full", "alert", false), report("1", "What the frame time test measured", "info", true)];
    app.on_reports(&serde_json::json!({ "version": 1, "reports": reports, "total": 3, "unread": 2, "rules": { format!("{}/loop:ideas", factory.id): "less" } }).to_string());
    app.notice = None;
    show(&mut app, Screen::Outbox, "");
    check_at("outbox-filed", &mut app, BIG);
    app.switch_space(Space::Canvas);
    // The inbox has the real clock.
    if let Some(inbox) = app.reports.inbox.as_mut() {
        let at = canvas_core::paths::now_ms() - 7_200_000;
        inbox.reports.iter_mut().for_each(|r| (r.created_ms, r.stored_ms) = (at, at));
    }
    app.doc.ui.sidebar_visible = true;
    app.side_view = canvas_core::side::SideView::Reports;
    check_at("reports-inbox-factory", &mut app, BIG);
}
