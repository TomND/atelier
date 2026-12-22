//! How far the canvas is from its boxes: near (the boxes), middle (a factory
//! as one frame) or far (each group as one tile). The TUI's zoom steps are the
//! levels; the GUI's level follows its scale and changes only past the limit
//! of the side it comes from, so a zoom that rests on a limit never flickers.
//! A window can lock its level (`UiPrefs::level_lock`). A level only changes
//! what is drawn and clicked: it never writes to the document.

use std::collections::{HashMap, HashSet};

use canvas_model::works::{FactoryPage, PageSource};

use crate::app::{App, Drag};
use crate::doc::Group;
use crate::status::Status;
use crate::view::RenderMode;

/// A distance of the canvas.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    /// The boxes.
    Near,
    /// A factory as one frame, other groups as compact boxes.
    Middle,
    /// Each group as one tile.
    Far,
}

impl Level {
    /// The toolbar's letter.
    pub fn letter(self) -> char {
        match self {
            Level::Near => 'N',
            Level::Middle => 'M',
            Level::Far => 'F',
        }
    }

    /// The word in the preferences and in texts.
    pub fn word(self) -> &'static str {
        match self {
            Level::Near => "near",
            Level::Middle => "middle",
            Level::Far => "far",
        }
    }

    /// The level of a word (`None`: a word of a later version, or a typo).
    pub fn from_word(word: &str) -> Option<Level> {
        [Level::Near, Level::Middle, Level::Far].into_iter().find(|l| l.word() == word)
    }
}

/// The GUI's rule: the level at `scale` when `shown` shows now.
pub fn next_level(shown: Option<Level>, scale: f32) -> Level {
    // Below these the canvas is no longer near, and no longer middle.
    let (near, middle) = match shown {
        Some(Level::Near) => (0.55, 0.28),
        Some(Level::Middle) => (0.65, 0.28),
        Some(Level::Far) => (0.65, 0.34),
        None => (0.60, 0.31),
    };
    if scale >= near {
        Level::Near
    } else if scale >= middle {
        Level::Middle
    } else {
        Level::Far
    }
}

/// What the canvas remembers of its level (this window's, never saved).
#[derive(Default)]
pub struct State {
    /// The level of the last frame (`None`: nothing drawn yet).
    pub shown: Option<Level>,
}

impl App {
    /// The level the canvas shows: the lock, else (while something is dragged)
    /// the level it had when the drag began, else the zoom's.
    pub fn canvas_level(&self) -> Level {
        if let Some(lock) = self.level_lock() {
            return lock;
        }
        let dragging = matches!(self.drag, Some(Drag::Nodes { .. } | Drag::Group { .. } | Drag::Resize { .. } | Drag::Rubber { .. }));
        if let Some(shown) = self.levels.shown.filter(|_| dragging) {
            return shown;
        }
        match self.render_mode {
            RenderMode::Cells => match self.doc.view.zoom {
                0 => Level::Near,
                1 => Level::Middle,
                _ => Level::Far,
            },
            RenderMode::Gpu => next_level(self.levels.shown, self.scale_f()),
        }
    }

    /// The level this window is locked to (its own preference).
    pub fn level_lock(&self) -> Option<Level> {
        self.doc.ui.level_lock.as_deref().and_then(Level::from_word)
    }

    /// Keeps the level that shows now, for the next frame's limits: called as
    /// a frame is drawn and as a press on the canvas may begin a drag.
    pub fn settle_level(&mut self) -> Level {
        let level = self.canvas_level();
        self.levels.shown = Some(level);
        level
    }

    /// The page of the factory that a group is (`None`: a plain group, or a
    /// service that knows no factories).
    pub fn factory_of(&self, group: &str) -> Option<&FactoryPage> {
        let page = self.works.page.as_ref()?;
        page.factories.iter().find(|f| f.group == group && matches!(f.source, PageSource::Engine | PageSource::Watched))
    }

    /// The group is a factory: a frame shows it from the middle distance.
    pub fn is_factory(&self, group: &str) -> bool {
        self.factory_of(group).is_some()
    }

    /// The factory that shows a group's boxes in its frame: the outermost one
    /// among the group and the groups around it, so no frame covers another.
    pub(crate) fn factory_around<'a>(&'a self, group: &'a Group) -> Option<&'a Group> {
        self.works.page.as_ref()?;
        let mut found = None;
        let mut at = Some(group);
        while let Some(group) = at {
            if self.is_factory(&group.id) {
                found = Some(group);
            }
            at = self.doc.parent_group(group);
        }
        found
    }

    /// The groups inside a factory's frame: from the middle the frame stands
    /// for them too, so they are neither drawn nor clicked.
    pub(crate) fn framed_groups(&self) -> HashSet<String> {
        if self.canvas_level() != Level::Middle {
            return HashSet::new();
        }
        self.doc.groups.iter().filter(|g| self.factory_around(g).is_some_and(|f| f.id != g.id)).map(|g| g.id.clone()).collect()
    }

    /// A group's name on its title row, with how many selected boxes its
    /// tile or frame stands for ("Team (3 selected)").
    pub(crate) fn group_title(&self, group: &Group, concealed: &HashMap<String, crate::visual::Conceal>) -> String {
        let inside = |id: &String| matches!(concealed.get(id), Some(crate::visual::Conceal::Group(g)) if *g == group.id);
        match self.selection.iter().filter(|id| inside(id)).count() {
            0 => group.name.clone(),
            n => format!("{} ({n} selected)", group.name),
        }
    }

    /// The boxes a tile or frame stands for at this level, each with its
    /// group: from far every box in a group (the innermost one), from the
    /// middle a factory's boxes and those of a group that rests, but there not
    /// a box that needs you or is selected. Boxes being dragged stay in the hand, also
    /// over a tile. The document is never changed.
    pub fn level_conceals(&self) -> HashMap<String, String> {
        let level = self.canvas_level();
        let resting = if level == Level::Middle { self.resting_groups(self.visual_now()) } else { HashMap::new() };
        let shown_by: HashMap<&str, &str> = match level {
            Level::Near => return HashMap::new(),
            Level::Middle => {
                let frame = |g| self.factory_around(g).or_else(|| resting.contains_key(&g.id).then_some(g));
                self.doc.groups.iter().filter_map(|g| Some((g.id.as_str(), frame(g)?.id.as_str()))).collect()
            }
            Level::Far => self.doc.groups.iter().map(|g| (g.id.as_str(), g.id.as_str())).collect(),
        };
        if shown_by.is_empty() {
            return HashMap::new();
        }
        let dragged: HashSet<String> = match &self.drag {
            Some(Drag::Nodes { ids, .. }) => self.doc.nodes_moving_with(ids).into_iter().collect(),
            _ => HashSet::new(),
        };
        self.doc
            .groups_by_node()
            .into_iter()
            .filter(|(id, _)| !dragged.contains(*id))
            .filter_map(|(id, group)| Some((id.to_owned(), (*shown_by.get(group.id.as_str())?).to_owned())))
            .filter(|(id, group)| {
                let shows = || self.selection.contains(id) || self.doc.node(id).is_some_and(|n| self.node_status(n) == Status::Waiting);
                !(resting.contains_key(group) && shows())
            })
            .collect()
    }

    /// Locks the canvas to a level, or lets it follow the zoom again (`None`).
    pub fn lock_level(&mut self, lock: Option<Level>) {
        self.doc.ui.level_lock = lock.map(|l| l.word().to_owned());
        match lock {
            Some(level) => self.notify(format!("Level locked to {}. Press l to follow the zoom again.", level.word()), false),
            None => self.notify("The level follows the zoom.", false),
        }
        self.mark_dirty();
        self.needs_draw = true;
    }

    /// What `l` and the toolbar's button do: lock the level that shows, or unlock.
    pub fn level_toggle(&self) -> Option<Level> {
        if self.level_lock().is_some() { None } else { Some(self.canvas_level()) }
    }

    /// The toolbar's button: ` M `, locked ` M= `.
    pub fn level_label(&self) -> String {
        let locked = if self.level_lock().is_some() { "=" } else { "" };
        format!(" {}{locked} ", self.canvas_level().letter())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::CanvasHit;
    use crate::doc::{Doc, Node, NodeKind};
    use crate::effects::Effect;
    use crate::input::{KeyCode, Modifiers, MouseButton, MouseEventKind};
    use crate::undo::fixture::{app, app_on, doc, folded_doc, key, mouse, node};
    use crate::view::WRect;

    #[test]
    fn the_steps_of_the_tui_are_the_levels() {
        let (mut app, _sent) = app(false);
        for shown in [None, Some(Level::Near), Some(Level::Middle), Some(Level::Far)] {
            for (zoom, level) in [(0, Level::Near), (1, Level::Middle), (2, Level::Far)] {
                app.levels.shown = shown;
                app.doc.view.zoom = zoom;
                assert_eq!(app.canvas_level(), level, "zoom {zoom} after {shown:?}");
            }
        }
    }

    #[test]
    fn the_limits_have_two_sides() {
        assert_eq!(next_level(Some(Level::Near), 0.55), Level::Near);
        assert_eq!(next_level(Some(Level::Near), 0.549), Level::Middle);
        assert_eq!(next_level(Some(Level::Middle), 0.649), Level::Middle);
        assert_eq!(next_level(Some(Level::Middle), 0.65), Level::Near);
        assert_eq!(next_level(Some(Level::Middle), 0.28), Level::Middle);
        assert_eq!(next_level(Some(Level::Middle), 0.279), Level::Far);
        assert_eq!(next_level(Some(Level::Far), 0.339), Level::Far);
        assert_eq!(next_level(Some(Level::Far), 0.34), Level::Middle);
        assert_eq!(next_level(Some(Level::Far), 1.0), Level::Near);
        assert_eq!(next_level(Some(Level::Near), 0.25), Level::Far);
        assert_eq!([1.0, 0.5, 0.25].map(|s| next_level(None, s)), [Level::Near, Level::Middle, Level::Far]);
    }

    #[test]
    fn a_trembling_pinch_changes_once() {
        let (mut app, _sent) = app(true);
        assert_eq!(app.settle_level(), Level::Near);
        let shown = [0.56, 0.54, 0.56, 0.54, 0.60].map(|scale| {
            app.view_scale = scale;
            app.settle_level()
        });
        assert_eq!(shown, [Level::Near, Level::Middle, Level::Middle, Level::Middle, Level::Middle]);
    }

    #[test]
    fn the_level_waits_for_the_end_of_a_drag() {
        let drags = [
            ("boxes", || Drag::Nodes { ids: vec!["o".into()], start: (5, 5), applied: (0, 0), moved: true, click: None }),
            ("a group", || Drag::Group { id: "g".into(), nodes: Vec::new(), groups: vec!["g".into()], start: (5, 5), applied: (0, 0), moved: true }),
            ("a corner", || Drag::Resize { id: "g".into(), start: (5, 5), orig: (110, 30) }),
            ("a band", || Drag::Rubber { start: (5, 5), now: (5, 5), additive: true, right: false, click: None }),
        ] as [(&str, fn() -> Drag); 4];
        for gpu in [false, true] {
            for (what, drag) in drags {
                let (mut app, _sent) = app(gpu);
                app.settle_level();
                app.drag = Some(drag());
                (app.view_scale, app.doc.view.zoom) = (0.25, 2);
                assert_eq!(app.settle_level(), Level::Near, "{what}");
                app.drag = None;
                assert_eq!(app.settle_level(), Level::Far, "{what}");
            }
            // Panning changes nothing under the pointer.
            let (mut app, _sent) = app(gpu);
            app.settle_level();
            app.drag = Some(Drag::Pan { last: (5, 5), moved: true, group: None });
            (app.view_scale, app.doc.view.zoom) = (0.25, 2);
            assert_eq!(app.settle_level(), Level::Far);
        }
    }

    #[test]
    fn a_lock_holds_at_every_zoom() {
        let mut doc = doc();
        doc.ui.level_lock = Some("near".into());
        // As the preferences file keeps it.
        let text = serde_json::to_string(&doc.ui).unwrap();
        doc.ui = serde_json::from_str(&text).unwrap();
        for gpu in [false, true] {
            let (mut app, _sent) = app_on(doc.clone(), gpu);
            for (scale, zoom) in [(1.0, 0), (0.5, 1), (0.25, 2)] {
                (app.view_scale, app.doc.view.zoom) = (scale, zoom);
                assert_eq!(app.settle_level(), Level::Near);
            }
            // A word of a later version: no lock.
            app.doc.ui = serde_json::from_str(&text.replace("near", "sideways")).unwrap();
            assert_eq!((app.level_lock(), app.canvas_level()), (None, Level::Far));
        }
    }

    /// The toolbar row on a wide screen.
    fn toolbar(app: &mut App) -> String {
        let area = ratatui::layout::Rect::new(0, 0, 220, 50);
        let mut buf = ratatui::buffer::Buffer::empty(area);
        crate::ui::render(app, &mut buf, area, None);
        (0..area.width).map(|x| buf[(x, 0)].symbol()).collect()
    }

    #[test]
    fn l_locks_what_shows() {
        let (mut app, _sent) = app(false);
        app.doc.view.zoom = 1;
        assert!(toolbar(&mut app).contains(" M "));
        key(&mut app, KeyCode::Char('l'), Modifiers::NONE);
        assert_eq!((app.level_lock(), app.level_label().as_str()), (Some(Level::Middle), " M= "));
        assert!(toolbar(&mut app).contains(" M= "));
        app.doc.view.zoom = 0;
        assert_eq!(app.canvas_level(), Level::Middle);
        app.doc.view.zoom = 1;
        key(&mut app, KeyCode::Char('l'), Modifiers::NONE);
        assert_eq!((app.level_lock(), app.level_label().as_str()), (None, " M "));
        // Ctrl+L repaints the screen, as before.
        app.repaint_requested = false;
        key(&mut app, KeyCode::Char('l'), Modifiers::CONTROL);
        assert!(app.repaint_requested && app.level_lock().is_none());
    }

    #[test]
    fn the_canvas_menu_locks_each_level() {
        let (mut app, _sent) = app(false);
        for level in [Level::Near, Level::Middle, Level::Far] {
            let label = format!("Lock {}", level.word());
            let item = app.canvas_menu(0, 0).1.into_iter().find(|i| i.label == label).unwrap();
            assert!(item.enabled);
            app.run(item.action);
            assert_eq!(app.canvas_level(), level);
            assert!(!app.canvas_menu(0, 0).1.iter().any(|i| i.label == label && i.enabled), "locked there already");
        }
        let follow = app.canvas_menu(0, 0).1.into_iter().find(|i| i.label == "Level follows zoom").unwrap();
        app.run(follow.action);
        assert_eq!((app.level_lock(), app.canvas_level()), (None, Level::Near));
        assert!(!app.canvas_menu(0, 0).1.iter().any(|i| i.label == "Level follows zoom" && i.enabled));
    }

    /// A window at a level (`zoom` 0, 1, 2), in the TUI or the GUI.
    fn at_level(doc: Doc, gpu: bool, zoom: u8) -> App {
        let (mut app, _sent) = app_on(doc, gpu);
        app.doc.view.zoom = zoom;
        app.view_scale = [1.0, 0.5, 0.25][zoom as usize];
        app
    }

    /// The boxes the canvas model draws.
    fn boxes(app: &mut App) -> Vec<String> {
        let area = app.layout.canvas;
        let mut ids: Vec<String> = crate::ui_canvas::canvas_model(app, area).boxes.into_iter().map(|b| b.id).collect();
        ids.sort();
        ids
    }

    /// The groups that are factories.
    fn factories(app: &mut App, groups: &[&str]) {
        let factories = groups.iter().map(|g| FactoryPage { id: format!("f-{g}"), group: g.to_string(), source: PageSource::Engine, ..Default::default() }).collect();
        app.works.page = Some(canvas_model::works::WorksPage { factories, ..Default::default() });
    }

    fn sorted(map: HashMap<String, String>) -> Vec<(String, String)> {
        let mut out: Vec<_> = map.into_iter().collect();
        out.sort();
        out
    }

    fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    #[test]
    fn far_hides_what_is_in_a_group() {
        for gpu in [false, true] {
            assert!(at_level(doc(), gpu, 0).level_conceals().is_empty());
            let mut app = at_level(doc(), gpu, 2);
            assert_eq!(sorted(app.level_conceals()), pairs(&[("c", "g-in"), ("c:x", "g-in"), ("o", "g"), ("p", "g"), ("p:helper", "g")]));
            assert_eq!(boxes(&mut app), ["z"]);
        }
    }

    #[test]
    fn middle_hides_only_a_factorys_boxes() {
        for gpu in [false, true] {
            let mut app = at_level(doc(), gpu, 1);
            assert!(app.level_conceals().is_empty(), "no factory");
            // A page of a plain group changes nothing.
            factories(&mut app, &["g"]);
            app.works.page.as_mut().unwrap().factories[0].source = PageSource::Group;
            assert!(app.level_conceals().is_empty(), "a plain group's page");
            factories(&mut app, &["g"]);
            assert_eq!(sorted(app.level_conceals()), pairs(&[("c", "g"), ("c:x", "g"), ("o", "g"), ("p", "g"), ("p:helper", "g")]));
            factories(&mut app, &["g-in"]);
            assert_eq!(sorted(app.level_conceals()), pairs(&[("c", "g-in"), ("c:x", "g-in")]), "a factory in a plain group");
            factories(&mut app, &["g", "g-in"]);
            app.doc.view.zoom = 0;
            app.view_scale = 1.0;
            assert!(app.level_conceals().is_empty(), "near shows a factory's boxes");
        }
    }

    #[test]
    fn drawing_clicks_and_bands_agree() {
        let views = [(false, 1.0, 0u8), (false, 0.5, 1), (false, 0.25, 2), (true, 1.0, 0), (true, 0.5, 1), (true, 0.25, 2), (true, 0.7, 0)];
        for doc in [doc(), folded_doc()] {
            for factory in [false, true] {
                for (gpu, scale, zoom) in views {
                    let (mut app, _sent) = app_on(doc.clone(), gpu);
                    (app.view_scale, app.doc.view.zoom) = (scale, zoom);
                    if factory {
                        factories(&mut app, &["g"]);
                    }
                    let drawn = boxes(&mut app);
                    let (end_x, end_y) = (app.layout.canvas.right() - 1, app.layout.canvas.bottom() - 1);
                    app.drag_origin = (0.0, 0.0);
                    app.pointer = (end_x as f32 + 0.9, end_y as f32 + 0.9);
                    let band = app.area_hits((0, 0), (end_x, end_y));
                    app.pointer = (0.0, 0.0);
                    for node in &app.doc.nodes {
                        let what = format!("{} at {scale} (gpu {gpu}, factory {factory})", node.id);
                        let (x, y, w, h) = app.node_screen(node);
                        let hit = app.canvas_hit((x + w / 2) as u16, (y + h / 2) as u16) == CanvasHit::Node(node.id.clone());
                        // A deck is drawn with its top card's id, but its boxes are not hit or taken.
                        let shown = drawn.contains(&node.id) && !app.concealed_now().contains_key(&node.id);
                        assert_eq!(hit, shown, "a hit on {what}");
                        assert_eq!(band.contains(&node.id), shown, "a band over {what}");
                    }
                }
            }
        }
    }

    #[test]
    fn links_need_two_drawn_ends() {
        let mut doc = doc();
        doc.nodes.push(node("z2", NodeKind::Session, Some("z"), 130, 12));
        for gpu in [false, true] {
            for (zoom, links) in [(0, 4), (2, 1)] {
                let mut app = at_level(doc.clone(), gpu, zoom);
                let area = app.layout.canvas;
                let edges = crate::ui_canvas::canvas_model(&mut app, area).edges;
                assert_eq!(edges.len(), links, "zoom {zoom}");
                if zoom == 2 {
                    assert_eq!(edges[0].from, WRect::from(app.doc.node("z").unwrap().rect()));
                }
            }
        }
    }

    #[test]
    fn a_deck_in_a_tile_is_not_drawn() {
        for gpu in [false, true] {
            assert_eq!(at_level(folded_doc(), gpu, 0).visual_frame().decks.len(), 2);
            let mut far = at_level(folded_doc(), gpu, 2);
            let frame = far.visual_frame();
            assert!(frame.decks.is_empty() && frame.hidden_badges.is_empty());
            assert_eq!(frame.concealed.get("p:helper"), Some(&crate::visual::Conceal::Group("g".into())), "the level wins over a deck");
            // Hidden boxes: their markers go with the boxes that carry them.
            let mut hidden = doc();
            hidden.ui.hide_subagents = true;
            assert_eq!(at_level(hidden.clone(), gpu, 0).visual_frame().hidden_badges.len(), 2);
            let frame = at_level(hidden, gpu, 2).visual_frame();
            assert!(frame.hidden_badges.is_empty() && frame.hidden.is_empty());
        }
    }

    #[test]
    fn a_deck_outside_the_tiles_keeps_its_boxes() {
        // z is in no group; its stacked subsession's own place is in "g".
        let mut doc = folded_doc();
        doc.nodes.push(node("zs", NodeKind::Session, Some("z"), 40, 20));
        doc.node_mut("z").unwrap().stacked = true;
        for gpu in [false, true] {
            let mut app = at_level(doc.clone(), gpu, 2);
            let frame = app.visual_frame();
            assert_eq!(frame.decks.iter().map(|d| d.root.as_str()).collect::<Vec<_>>(), ["z"]);
            assert_eq!(frame.concealed.get("zs"), Some(&crate::visual::Conceal::Stack("z".into())));
        }
    }

    #[test]
    fn a_level_switches_without_a_transition() {
        let mut app = at_level(doc(), true, 2);
        app.visual.motion = Some(crate::view::Motion::On);
        app.visual_frame();
        app.toggle_hide_subagents();
        let frame = app.visual_frame();
        assert!(frame.moving.is_empty() && frame.skip("p:helper"));
    }

    #[test]
    fn an_effect_on_a_box_shows_on_its_tile() {
        for gpu in [false, true] {
            let mut app = at_level(doc(), gpu, 2);
            app.bus.effects.push(Effect { id: "e1".into(), kind: "sparkle".into(), group: "g".into(), target: "o".into(), ms: 1, until_ms: u64::MAX, ..Default::default() });
            let frame = app.visual_frame();
            let anchor = app.effect_anchor(&app.bus.effects[0], &frame, &|n: &Node| WRect::from(n.rect()));
            assert_eq!(anchor, Some((WRect::from(app.doc.group("g").unwrap().rect()), true)));
        }
    }

    #[test]
    fn show_all_does_not_depend_on_the_level() {
        for gpu in [false, true] {
            let views = ["near", "middle", "far"].map(|lock| {
                let mut app = at_level(doc(), gpu, 0);
                app.doc.ui.level_lock = Some(lock.into());
                factories(&mut app, &["g"]);
                app.fit_all();
                (app.origin_f(), app.scale_f())
            });
            assert!(views[0] == views[1] && views[1] == views[2], "{views:?}");
        }
    }

    #[test]
    fn finding_a_box_flashes_its_group() {
        for gpu in [false, true] {
            let mut app = at_level(doc(), gpu, 2);
            app.selection = vec!["z".into()];
            app.reveal_node("o");
            assert_eq!(app.flash.as_ref().map(|(id, _)| id.as_str()), Some("g"));
            assert_eq!((app.selection.as_slice(), app.canvas_level()), (&["z".to_owned()][..], Level::Far));
            app.reveal_node("z");
            assert_eq!(app.flash.as_ref().map(|(id, _)| id.as_str()), Some("z"), "it shows itself");
        }
    }

    #[test]
    fn a_box_dragged_over_a_tile_stays_in_the_hand() {
        for gpu in [false, true] {
            let mut app = at_level(doc(), gpu, 2);
            mouse(&mut app, MouseEventKind::Down(MouseButton::Left), (35.5, 0.7), Modifiers::NONE);
            for x in [25.5, 15.5, 2.5] {
                mouse(&mut app, MouseEventKind::Drag(MouseButton::Left), (x, 5.7), Modifiers::NONE);
            }
            assert_eq!(app.doc.group_of(app.doc.node("z").unwrap()).map(|g| g.id.as_str()), Some("g"));
            assert_eq!(boxes(&mut app), ["z"], "drawn while it is dragged");
            mouse(&mut app, MouseEventKind::Up(MouseButton::Left), (2.5, 5.7), Modifiers::NONE);
            assert!(boxes(&mut app).is_empty(), "dropped: the tile shows it");
        }
    }

    #[test]
    fn unused_sessions_are_the_same_at_each_level() {
        let mut doc = doc();
        doc.dust_after_days = 7;
        doc.node_mut("o").unwrap().last_used_ms = Some(1);
        for zoom in 0..3 {
            assert_eq!(at_level(doc.clone(), false, zoom).dusty_sessions(), ["o"], "zoom {zoom}");
        }
    }
}
