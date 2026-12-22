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
use canvas_model::works::{FactoryPage, GoalView, LoopState, LoopView, PageSource, RunView, StageView, WorksPage};
use crossbeam_channel::Receiver;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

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
    app.works.page = page.map(|p| WorksPage { sent_ms: 300_001, factories: vec![p], ..Default::default() });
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
    assert_eq!(texts(&cards[0]), ["3 boxes"]);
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
