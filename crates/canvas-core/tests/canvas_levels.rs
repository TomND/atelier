//! The canvas's levels (`canvas_core::levels`) through the public API: what
//! the tiles and frames of groups show in both clients, and what a mouse, a
//! key and thousands of runs do to them. No service, no network, no agents.

use std::sync::Arc;

use canvas_core::app::App;
use canvas_core::doc::{Doc, Group, Node, NodeKind};
use canvas_core::group_cards::{CardKind, GroupCard};
use canvas_core::levels::Level;
use canvas_core::protocol::ClientMsg;
use canvas_core::view::{CanvasModel, Motion, RenderMode};
use canvas_model::works::{FactoryPage, Fresh, GoalView, LoopState, LoopView, PageSource, RunView, StageView, WorksPage};
use crossbeam_channel::Receiver;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

/// The most that one frame's canvas may take here (a build without optimisation, a busy test machine).
const FRAME_MS: f64 = 33.0;
const AREA: Rect = Rect { x: 0, y: 0, width: 200, height: 60 };
/// The TUI's step and the GUI's scale of each level.
const LEVELS: [(Level, u8, f32); 3] = [(Level::Near, 0, 1.0), (Level::Middle, 1, 0.5), (Level::Far, 2, 0.25)];

fn node(id: &str, kind: NodeKind, parent: Option<&str>, x: i32, y: i32) -> Node {
    let mut node: Node = serde_json::from_value(serde_json::json!({ "id": id, "kind": "session", "name": id, "x": x, "y": y, "reviewed_ms": 1, "cwd": "." })).unwrap();
    node.kind = kind;
    node.parent = parent.map(str::to_owned);
    if kind == NodeKind::Agent {
        node.agent_key = Some("k".into());
    }
    node
}

/// Group "g" with sessions `p` and `o`, a subagent box, and the nested group
/// "g-in" with a subsession and its subagent box; `z` is in no group.
fn doc() -> Doc {
    let nodes = vec![
        node("p", NodeKind::Session, None, 2, 2),
        node("p:helper", NodeKind::Agent, Some("p"), 6, 8),
        node("c", NodeKind::Session, Some("p"), 40, 2),
        node("c:x", NodeKind::Agent, Some("c"), 44, 8),
        node("o", NodeKind::Session, None, 2, 16),
        node("z", NodeKind::Session, None, 130, 2),
    ];
    let groups = vec![
        Group { id: "g".into(), name: "Team".into(), x: 0, y: 0, w: 110, h: 30, ..Default::default() },
        Group { id: "g-in".into(), name: "Inner".into(), x: 38, y: 1, w: 34, h: 13, ..Default::default() },
    ];
    let mut doc = Doc { nodes, groups, subagents_shown: true, ..Doc::default() };
    (doc.view.x, doc.view.y) = (0, 0);
    doc
}

/// A factory with two goals, `runs` runs at work and two loops.
fn factory(runs: usize) -> FactoryPage {
    let looped = |id: &str, state| LoopView { id: id.into(), name: id.into(), state, ..Default::default() };
    FactoryPage {
        id: "f".into(),
        group: "g".into(),
        name: "Paint app".into(),
        source: PageSource::Engine,
        stages: vec![StageView { name: "Write".into(), running: 2, limit: 2, ..Default::default() }],
        goals: (0..2).map(|i| GoalView { id: format!("G{i}"), title: format!("Goal {i}"), ..Default::default() }).collect(),
        runs: (0..runs).map(|i| RunView { id: format!("r{i}"), title: format!("Run {i}"), goal: format!("G{}", i % 3), since_ms: 1, ..Default::default() }).collect(),
        runs_total: runs as u32,
        loops: vec![looped("a", LoopState::OnTime), looped("b", LoopState::Late)],
        finished_total: 38,
        ..Default::default()
    }
}

/// A window on `doc` and what it sends to the service.
fn open(doc: Doc, gpu: bool, page: Option<FactoryPage>) -> (App, Receiver<ClientMsg>) {
    let (tx, sent) = crossbeam_channel::bounded(4096);
    let (_service, service_rx) = crossbeam_channel::bounded(1);
    let (app_tx, _app_rx) = crossbeam_channel::unbounded();
    let mut app = App::new(canvas_core::conn::Conn::detached(tx, service_rx), Arc::new(canvas_core::rpc::Offline), canvas_core::sync::Opened::detached(doc), false, ".".into(), app_tx, None);
    app.layout.canvas = AREA;
    app.notice = None;
    app.selection.clear();
    app.visual.motion = Some(Motion::Reduced);
    if gpu {
        app.render_mode = RenderMode::Gpu;
        app.view_scale = 1.0;
    }
    // (No factory is an answer of the service too.)
    app.works.page = Some(WorksPage { sent_ms: 300_001, factories: page.into_iter().collect(), ..Default::default() });
    while sent.try_recv().is_ok() {}
    (app, sent)
}

fn at(app: &mut App, (_, zoom, scale): (Level, u8, f32)) {
    app.doc.view.zoom = zoom;
    app.view_scale = scale;
}

fn model(app: &mut App) -> CanvasModel {
    canvas_core::ui_canvas::canvas_model(app, AREA)
}

/// The TUI's canvas, one string for each row.
fn screen(app: &mut App) -> Vec<String> {
    let mut buf = Buffer::empty(AREA);
    canvas_core::ui_canvas::draw_canvas(app, &mut buf, AREA);
    (0..AREA.height).map(|y| (0..AREA.width).map(|x| buf[(x, y)].symbol()).collect()).collect()
}

fn texts(card: &GroupCard) -> Vec<String> {
    card.rows.iter().map(|r| r.text()).collect()
}

#[test]
fn the_same_rows_in_both_clients() {
    for level in &LEVELS[1..] {
        let (mut tui, _) = open(doc(), false, Some(factory(5)));
        let (mut gui, _) = open(doc(), true, Some(factory(5)));
        at(&mut tui, *level);
        at(&mut gui, *level);
        let cards = model(&mut gui).cards;
        assert_eq!(cards, tui.cards(tui.visual_now()));
        assert!(cards.iter().any(|c| !c.rows.is_empty()));
        let shown = screen(&mut tui).join("\n");
        for text in cards.iter().flat_map(texts) {
            assert!(shown.contains(&text), "{:?}: {text:?} is not in\n{shown}", level.0);
        }
    }
}

#[test]
fn a_group_in_a_group_is_not_covered() {
    let (mut app, _) = open(doc(), true, Some(factory(5)));
    at(&mut app, LEVELS[2]);
    let cards = model(&mut app).cards;
    let kinds: Vec<_> = cards.iter().map(|c| (c.group.as_str(), c.kind)).collect();
    assert_eq!(kinds, [("g", CardKind::Outline), ("g-in", CardKind::Tile)]);
    assert!(cards[0].rows.is_empty() && cards[0].badge.is_empty(), "its title says how many boxes; nothing needs you");
    // From the middle the factory's frame stands for the group in it too.
    at(&mut app, LEVELS[1]);
    let model = model(&mut app);
    assert_eq!(model.cards.iter().map(|c| (c.group.as_str(), c.kind)).collect::<Vec<_>>(), [("g", CardKind::Frame)]);
    assert_eq!(model.groups.iter().map(|g| g.id.as_str()).collect::<Vec<_>>(), ["g"]);
    assert_eq!(model.boxes.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["z"]);
}

/// A group with one row of boxes is a tile two cells high: it still says what needs you, and a click finds it.
#[test]
fn a_tile_of_two_rows_says_one_thing() {
    let mut doc = doc();
    doc.nodes.retain(|n| n.id == "p");
    doc.groups.truncate(1);
    doc.groups[0].h = 9;
    for needs in [false, true] {
        for gpu in [false, true] {
            let page = FactoryPage { needs_total: 2, goals: Vec::new(), stages: Vec::new(), ..factory(0) };
            let (mut app, _) = open(doc.clone(), gpu, needs.then_some(page));
            at(&mut app, LEVELS[2]);
            let cards = model(&mut app).cards;
            let says = if needs { "◆ 2 need you" } else { "○ 1 quiet" };
            assert_eq!(texts(&cards[0]), [says]);
            if !gpu {
                let rows = screen(&mut app);
                assert!(rows[0].contains("Team") && rows[1].contains(&format!(" {says} ")), "{:?}", &rows[..2]);
            }
            assert_eq!(app.card_row_at(3, 1).is_some(), needs, "gpu {gpu}");
        }
    }
}

/// The canvas with only the group "g" and its box `p`, as *Group selection* makes them: 7 units high.
fn one_row() -> Doc {
    let mut doc = doc();
    doc.nodes.retain(|n| n.id == "p");
    doc.groups.clear();
    (doc.nodes[0].x, doc.nodes[0].y) = (2, 2);
    doc.group_around(&["p".to_owned()], "Team").unwrap();
    doc.groups[0].id = "g".into();
    assert_eq!((doc.groups[0].x, doc.groups[0].y, doc.groups[0].h), (0, 0, 7));
    doc
}

/// The window's tile of [`one_row`] is lower than two cells: no row is painted, so none takes a click.
#[test]
fn a_row_that_is_not_painted_takes_no_click() {
    for scale in [0.0625, 0.15, 0.25, 0.28] {
        let (mut app, _) = open(one_row(), true, Some(FactoryPage { needs_total: 2, ..factory(0) }));
        at(&mut app, (Level::Far, 2, scale));
        let cards = model(&mut app).cards;
        assert!(cards[0].rows.is_empty(), "{scale}: {:?}", texts(&cards[0]));
        for (x, y) in (0..40).flat_map(|x| (0..4).map(move |y| (x, y))) {
            assert_eq!(app.card_row_at(x, y), None, "{x} {y} at {scale}");
        }
    }
}

/// What the person must see, wherever it stands on the canvas.
fn says(app: &mut App, gpu: bool, wanted: &[&str]) {
    let shown = if gpu {
        let model = model(app);
        let mut buf = Buffer::empty(AREA);
        canvas_core::ui_canvas::paint_model(&model, &mut buf);
        (0..AREA.height).map(|y| (0..AREA.width).map(|x| buf[(x, y)].symbol()).collect::<String>()).collect::<Vec<_>>()
    } else {
        screen(app)
    };
    for text in wanted {
        assert!(shown.iter().any(|row| row.contains(text)), "gpu {gpu}: no {text:?} in\n{}", shown[..12].join("\n"));
    }
}

fn inner_factory() -> FactoryPage {
    FactoryPage { id: "in".into(), group: "g-in".into(), needs_total: 2, failed_total: 1, emergency: true, ..factory(0) }
}

/// From the middle the outer factory's frame replaces the inner one: it says what the inner one says.
#[test]
fn a_frame_speaks_for_the_factory_in_it() {
    for gpu in [false, true] {
        let (mut app, _) = open(doc(), gpu, Some(factory(5)));
        app.works.page.as_mut().unwrap().factories.push(inner_factory());
        at(&mut app, LEVELS[1]);
        says(&mut app, gpu, &["◆ 2 need you", "■ emergency stop", "✗ 1 failed"]);
        let page = app.works.page.as_mut().unwrap();
        page.factories[1] = FactoryPage { fresh: Fresh::Unknown, needs_total: 0, failed_total: 0, emergency: false, ..inner_factory() };
        says(&mut app, gpu, &["? status is not known", "Goal 0"]);
    }
}

/// A group around groups, and a tile with one row: the emergency stop and an unknown status are there too.
#[test]
fn from_far_nothing_that_matters_is_dropped() {
    let bad = |page: FactoryPage| FactoryPage { needs_total: 2, emergency: true, fresh: Fresh::Unknown, ..page };
    for gpu in [false, true] {
        for level in [LEVELS[2], (Level::Far, 2, 0.28)] {
            for doc in [doc(), one_row()] {
                let (mut app, _) = open(doc, gpu, Some(bad(factory(5))));
                at(&mut app, level);
                says(&mut app, gpu, &["◆", "■", "?"]);
            }
        }
    }
}

/// `group_around` gives a group the edges of the group in it: both still say what they have to.
#[test]
fn a_tile_on_the_edges_of_its_outer_group_hides_nothing() {
    for (y, h) in [(1, 29), (0, 13), (0, 30)] {
        for gpu in [false, true] {
            let mut doc = doc();
            (doc.groups[1].x, doc.groups[1].y, doc.groups[1].w, doc.groups[1].h) = (0, y, 100, h);
            let (mut app, _) = open(doc, gpu, Some(FactoryPage { needs_total: 7, ..factory(5) }));
            app.works.page.as_mut().unwrap().factories.push(FactoryPage { needs_total: 3, ..inner_factory() });
            at(&mut app, LEVELS[2]);
            says(&mut app, gpu, &["◆7", "3"]);
        }
    }
}

/// Offline, and before the first page, nobody knows that nothing needs you.
#[test]
fn without_knowledge_nothing_is_calm() {
    for gpu in [false, true] {
        for offline in [false, true] {
            let (mut app, _) = open(doc(), gpu, None);
            at(&mut app, LEVELS[2]);
            if offline { app.connected = false } else { app.works.page = None }
            says(&mut app, gpu, &["?"]);
            let calm = model(&mut app).cards.iter().flat_map(texts).any(|t| t.contains("nothing needs you"));
            assert!(!calm, "gpu {gpu}, offline {offline}");
        }
    }
}

#[test]
fn factory_threads_and_worker_cards_use_real_stages_and_never_expose_private_text() {
    let mut canvas = doc();
    canvas.groups.truncate(1);
    canvas.nodes.truncate(1);
    canvas.nodes[0].name = "Factory lead".into();
    (canvas.groups[0].w, canvas.groups[0].h) = (320, 96);
    let mut page = factory(2);
    page.chat.terminal = true;
    page.chat.session = "p".into();
    page.chat.partial = "PRIVATE WORDS".into();
    for (i, run) in page.runs.iter_mut().enumerate() {
        run.stage = "Write".into();
        run.todo = format!("T-{i}");
        run.agent = format!("Editor {i}");
    }
    for gpu in [false, true] {
        let (mut app, sent) = open(canvas.clone(), gpu, Some(page.clone()));
        at(&mut app, LEVELS[2]);
        says(&mut app, gpu, &["Live · 2", "Editor 0", "Editor 1", "Lead"]);
        at(&mut app, LEVELS[1]);
        says(&mut app, gpu, &["Factory lead", "Private", "Goal 0", "Goal 1", "Write / Step T-1", "▶ Running"]);
        let middle = model(&mut app);
        assert_ne!(middle.live_runs[0].rect.x, middle.live_runs[1].rect.x);
        at(&mut app, LEVELS[0]);
        let near = model(&mut app);
        assert!(near.live_runs.iter().all(|r| r.rect.height >= 3 && !r.text.contains("PRIVATE WORDS")));
        assert_eq!(near.boxes.iter().filter(|b| b.id == "p").count(), 1);
        assert!(sent.try_recv().is_err());
    }
}

#[test]
fn worker_review_loop_and_session_have_independent_live_targets_at_every_level() {
    use canvas_core::dialogs::{Action, Modal};
    for gpu in [false, true] {
        for level in LEVELS {
            let mut canvas = doc();
            canvas.groups.truncate(1);
            (canvas.groups[0].w, canvas.groups[0].h) = (360, 100);
            canvas.nodes.truncate(1);
            let mut page = factory(4);
            for (run, stage) in page.runs.iter_mut().zip(["Write", "Review", "Loop", "Chat"]) {
                run.stage = stage.into();
                run.agent = "helper".into();
            }
            page.runs[0].todo = "P-12".into();
            page.runs[3].node = "p".into();
            let (mut app, sent) = open(canvas, gpu, Some(page));
            at(&mut app, level);
            let before = serde_json::to_string(&app.doc).unwrap();
            says(&mut app, gpu, &["▶ Running", "P-12", "Write", "Review", "Loop", "Chat", "helper", "Run 0", "Run 3"]);
            let rows = model(&mut app).live_runs;
            assert_eq!(rows.len(), 4);
            for (i, row) in rows.iter().enumerate() {
                let action = app.layout.hits.iter().find(|(r, _)| *r == row.rect).unwrap();
                let canvas_core::dialogs::Hit::Toolbar(action) = &action.1 else { panic!() };
                if i == 3 {
                    assert_eq!(action, &Action::Open("p".into()));
                } else {
                    assert_eq!(action, &Action::FactoryLog { factory: "f".into(), run: format!("r{i}") });
                }
            }
            app.run(rows[1].action.clone());
            assert!(matches!(app.modals.last(), Some(Modal::Viewer(v)) if v.path.contains("r1")));
            let Some(Modal::Viewer(v)) = app.modals.last() else { unreachable!() };
            assert_eq!(v.buttons(), ["Refresh", "Close"]);
            app.modals.clear();
            let page = &mut app.works.page.as_mut().unwrap().factories[0];
            page.runs.remove(1);
            page.runs_total -= 1;
            assert_eq!(model(&mut app).live_runs.len(), 3);
            app.works.page.as_mut().unwrap().factories[0].fresh = Fresh::Unknown;
            assert!(model(&mut app).live_runs.is_empty());
            assert_eq!(before, serde_json::to_string(&app.doc).unwrap());
            assert!(sent.try_recv().is_err());
        }
    }
}

#[test]
fn a_low_factory_with_no_free_row_keeps_a_live_run_target_in_its_title() {
    use canvas_core::dialogs::{Action, Hit};
    for gpu in [false, true] {
        let mut canvas = doc();
        canvas.groups.truncate(1);
        canvas.groups[0].h = 9;
        let (mut app, _) = open(canvas, gpu, Some(factory(12)));
        at(&mut app, LEVELS[2]);
        says(&mut app, gpu, &["▶12"]);
        assert!(app.layout.hits.iter().any(|(r, hit)| r.y == 0 && matches!(hit, Hit::Toolbar(Action::FactoryRuns { factory, offset: 0 }) if factory == "f")));
        app.works.page.as_mut().unwrap().factories[0].fresh = Fresh::Unknown;
        assert!(!app.group_chips(&app.doc.groups[0], true).iter().any(|c| matches!(c.action, Action::FactoryRuns { .. })));
    }
}

#[test]
fn a_short_group_opens_the_roster_and_nested_workers_keep_their_own_factory() {
    use canvas_core::dialogs::Action;
    for gpu in [false, true] {
        let (mut app, _) = open(doc(), gpu, Some(factory(1)));
        app.works.page.as_mut().unwrap().factories.push(FactoryPage { id: "nested".into(), group: "g-in".into(), ..factory(1) });
        for level in LEVELS {
            at(&mut app, level);
            let rows = model(&mut app).live_runs;
            for id in ["f", "nested"] {
                let group = if id == "f" { "g" } else { "g-in" };
                assert!(app.group_menu(group).1.iter().any(|i| i.action == Action::FactoryRuns { factory: id.into(), offset: 0 }));
                if level.0 != Level::Far {
                    assert!(rows.iter().any(|r| r.action == Action::FactoryLog { factory: id.into(), run: "r0".into() }));
                }
            }
            if level.0 == Level::Middle {
                assert_eq!(rows.len(), 2);
                assert!(!rows[0].rect.intersects(rows[1].rect));
            }
        }
        let (mut app, _) = open(doc(), gpu, Some(factory(5_000)));
        at(&mut app, LEVELS[1]);
        let rows = model(&mut app).live_runs;
        assert!(matches!(&rows.last().unwrap().action, Action::FactoryRuns { factory, offset: 0 } if factory == "f"));
    }
}

#[test]
fn near_has_no_cards() {
    for gpu in [false, true] {
        for level in LEVELS {
            let (mut app, _) = open(doc(), gpu, Some(factory(5)));
            app.doc.ui.level_lock = Some("near".into());
            at(&mut app, level);
            let model = model(&mut app);
            assert!(model.cards.is_empty() && !model.dump().lines().any(|l| l.starts_with("card")));
            assert_eq!((model.boxes.len(), model.groups.len()), (6, 2), "as without levels");
        }
    }
}

#[test]
fn a_title_counts_the_selected_boxes_inside() {
    let (mut app, _) = open(doc(), true, None);
    app.selection = vec!["p".into(), "o".into(), "c".into(), "z".into()];
    let names = |app: &mut App| model(app).groups.into_iter().map(|g| g.name).collect::<Vec<_>>();
    assert_eq!(names(&mut app), ["Team", "Inner"]);
    at(&mut app, LEVELS[2]);
    assert_eq!(names(&mut app), ["Team (2 selected)", "Inner (1 selected)"]);
}

/// One frame of a client on its canvas.
fn frame(app: &mut App, gpu: bool) {
    if gpu {
        model(app);
    } else {
        screen(app);
    }
}

#[test]
fn five_thousand_runs_add_no_node() {
    for gpu in [false, true] {
        let (mut app, sent) = open(doc(), gpu, Some(factory(5_000)));
        for level in LEVELS {
            at(&mut app, level);
            let (nodes, text) = (app.doc.nodes.len(), serde_json::to_string(&app.doc).unwrap());
            for _ in 0..20 {
                frame(&mut app, gpu);
            }
            assert_eq!((app.doc.nodes.len(), serde_json::to_string(&app.doc).unwrap()), (nodes, text), "{:?}", level.0);
        }
        assert!(sent.try_recv().is_err(), "nothing is sent");
    }
}

#[test]
fn five_thousand_runs_make_the_same_model() {
    let words = |text: &str| -> String { text.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ") };
    for level in &LEVELS[1..] {
        let [few, many] = [50, 5_000].map(|runs| {
            let (mut app, _) = open(doc(), true, Some(factory(runs)));
            at(&mut app, *level);
            model(&mut app)
        });
        let rows = |m: &CanvasModel| m.cards.iter().map(|c| c.rows.len()).collect::<Vec<_>>();
        assert_eq!(rows(&few), rows(&many), "{:?}", level.0);
        // What differs is a number.
        let dump = |m: &CanvasModel| m.dump().lines().filter(|l| l.starts_with("  row")).map(words).collect::<Vec<_>>();
        assert_eq!(dump(&few), dump(&many), "{:?}", level.0);
    }
}

#[test]
fn middle_recounts_a_replacement_roster_even_at_the_same_size_and_service_time() {
    for gpu in [false, true] {
        // Leave all three goal lanes visible beside the live roster.
        let mut canvas = doc();
        canvas.nodes.clear();
        let mut page = factory(5_000);
        page.loops.clear();
        page.finished_total = 0;
        let (mut app, _) = open(canvas, gpu, Some(page));
        at(&mut app, LEVELS[1]);
        let counts = |app: &mut App| texts(&model(app).cards[0]).join("\n");
        let first = counts(&mut app);
        assert!(first.contains("Goal 0  ▶ 1667 runs"), "{first}");
        assert_eq!(counts(&mut app), first);
        let mut page = app.works.page.clone().unwrap();
        page.factories[0].runs[4_998].goal = "G1".into();
        app.works.page = Some(page);
        app.works.arrived = Some(std::time::Instant::now());
        let next = counts(&mut app);
        assert!(next.contains("Goal 0  ▶ 1666 runs") && next.contains("Goal 1  ▶ 1668 runs"), "{next}");
    }
}

#[test]
fn five_thousand_runs_keep_the_frame_time() {
    for gpu in [false, true] {
        for level in &LEVELS[1..] {
            let mut apps = [50, 5_000].map(|runs| {
                let (mut app, _) = open(doc(), gpu, Some(factory(runs)));
                at(&mut app, *level);
                app
            });
            let mut times = [Vec::new(), Vec::new()];
            for _ in 0..41 {
                for (app, times) in apps.iter_mut().zip(&mut times) {
                    let start = std::time::Instant::now();
                    frame(app, gpu);
                    times.push(start.elapsed());
                }
            }
            let [few, many] = times.map(|mut t| {
                t.sort();
                t[t.len() / 2].as_secs_f64() * 1000.0
            });
            assert!(many <= few * 1.5 + 2.0, "{:?} (gpu {gpu}): {many:.2} ms with 5,000 runs, {few:.2} ms with 50", level.0);
        }
    }
}

/// 500 boxes in 50 groups of ten (every other one a factory) and 5,000 runs.
fn crowd(gpu: bool) -> App {
    let mut doc = Doc { subagents_shown: true, ..Doc::default() };
    for g in 0..50 {
        let (x, y) = (g % 10 * 180, g / 10 * 24);
        for i in 0..10 {
            doc.nodes.push(node(&format!("n{g}-{i}"), NodeKind::Session, None, x + 2 + i % 5 * 34, y + 2 + i / 5 * 8));
        }
        doc.groups.push(Group { id: format!("g{g}"), name: format!("Team {g}"), x, y, w: 174, h: 18, ..Default::default() });
    }
    (doc.view.x, doc.view.y) = (0, 0);
    let (mut app, _) = open(doc, gpu, None);
    app.works.page.as_mut().unwrap().factories = (0..25).map(|i| FactoryPage { id: format!("f{i}"), group: format!("g{}", i * 2), ..factory(200) }).collect();
    app
}

/// Tiles and frames cost no more than the boxes they stand for.
#[test]
fn five_hundred_boxes_and_five_thousand_runs_keep_the_frame_time() {
    let mut report = Vec::new();
    for gpu in [false, true] {
        let mut app = crowd(gpu);
        assert_eq!(app.doc.nodes.len(), 500);
        for level in LEVELS {
            at(&mut app, level);
            let mut times: Vec<_> = (0..21)
                .map(|_| {
                    let start = std::time::Instant::now();
                    frame(&mut app, gpu);
                    start.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            times.sort_by(f64::total_cmp);
            report.push((gpu, level.0, times[10]));
        }
    }
    println!("{report:.2?}");
    for (gpu, level, ms) in &report {
        assert!(*ms <= FRAME_MS, "{level:?} (gpu {gpu}): {report:.2?}");
    }
}

/// 100 sessions with 12 subagents each, of which nobody knows the history (as `bench --client gui`):
/// all in tiles costs about what drawing all the boxes does, not a search through them for each.
#[test]
fn tiles_of_many_subagents_cost_no_more_than_their_boxes() {
    let mut doc = Doc { subagents_shown: true, ..Doc::default() };
    for i in 0..100 {
        let (id, x, y) = (format!("s{i}"), i % 10 * 38, i / 10 * 56);
        doc.nodes.extend((0..12).map(|a| node(&format!("{id}:a{a}"), NodeKind::Agent, Some(&id), x + 4, y + 5 + a * 4)));
        doc.nodes.push(node(&id, NodeKind::Session, None, x, y));
    }
    doc.groups = (0..10).map(|g| Group { id: format!("g{g}"), name: format!("Team {g}"), x: -2, y: g * 56 - 2, w: 382, h: 55, ..Default::default() }).collect();
    let mut frames = ["near", "far"].map(|level| {
        let (mut app, _) = open(doc.clone(), true, None);
        app.doc.ui.level_lock = Some(level.into());
        app.view_scale = 0.11;
        (app, Vec::new())
    });
    assert!(model(&mut frames[0].0).boxes.len() > 1_000 && model(&mut frames[1].0).boxes.is_empty());
    for _ in 0..21 {
        for (app, times) in &mut frames {
            let start = std::time::Instant::now();
            frame(app, true);
            times.push(start.elapsed().as_secs_f64() * 1000.0);
        }
    }
    let [boxes, tiles] = frames.map(|(_, mut t)| {
        t.sort_by(f64::total_cmp);
        t[10]
    });
    println!("boxes {boxes:.2} ms, tiles {tiles:.2} ms");
    assert!(tiles <= boxes * 2.0 + 2.0, "{tiles:.2} ms as tiles, {boxes:.2} ms as boxes");
}
