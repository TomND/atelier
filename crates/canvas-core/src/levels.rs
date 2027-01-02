//! How far the canvas is from its boxes: near (the boxes), middle (a factory
//! as one frame) or far (each group as one tile). The TUI's zoom steps are the
//! levels; the GUI's level follows its scale and changes only past the limit
//! of the side it comes from, so a zoom that rests on a limit never flickers.
//! A window can lock its level (`UiPrefs::level_lock`). A level only changes
//! what is drawn and clicked: it never writes to the document.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::time::Instant;

use canvas_model::works::{FactoryPage, PageSource};

use crate::app::{App, Drag};
use crate::doc::{Group, Node};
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
    /// The GUI's scale of the last run (`None`: none is known).
    scale: Option<f32>,
    /// The groups that rest, while a frame is made (`None`: between frames).
    pub(crate) resting: Option<HashMap<String, u64>>,
    /// The group of each box (`Doc::group_places`), while a frame is made.
    pub(crate) places: Option<Vec<Option<usize>>>,
    pub(crate) lanes: std::cell::RefCell<crate::group_cards::LaneCache>,
}

/// Where the GUI opens a canvas from far whose exact scale nobody kept: just
/// above the limit under which tiles stand for the boxes.
const UNKNOWN_FAR_SCALE: f32 = 0.34;

impl State {
    /// The level and the scale that this client's last run left.
    pub fn saved(prefs: &crate::sync::ClientPrefs, doc: &mut crate::doc::Doc) -> State {
        let shown = prefs.level.as_deref().and_then(Level::from_word);
        let scale = prefs.scale.filter(|s| s.is_finite() && *s > 0.0);
        // The GUI showed boxes at less than the TUI's half: the TUI, which has
        // no step between, shows them at a half and not a tile.
        if scale.is_some() && shown == Some(Level::Middle) && doc.ui.level_lock.is_none() {
            doc.view.zoom = doc.view.zoom.min(1);
        }
        State { shown, scale, ..State::default() }
    }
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

    /// The GUI's canvas as its last run left it: the same scale and the same
    /// level, so no box that showed is behind a tile after a restart. Without
    /// a kept scale, the nearest step's.
    pub fn open_gpu(&mut self) {
        self.render_mode = RenderMode::Gpu;
        let zoom = (self.doc.view.zoom as usize).min(crate::app::ZOOMS.len() - 1);
        let (n, d) = crate::app::ZOOMS[zoom];
        let scale = match self.levels.scale.take() {
            Some(scale) => scale,
            None if zoom == 2 && self.levels.shown.is_none() => UNKNOWN_FAR_SCALE,
            None => n as f32 / d as f32,
        };
        self.set_scale(scale);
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

    /// The place in the document's groups of each box's group. One look serves a whole frame.
    fn places(&self) -> Cow<'_, [Option<usize>]> {
        match &self.levels.places {
            Some(known) => Cow::Borrowed(known.as_slice()),
            None => Cow::Owned(self.doc.group_places()),
        }
    }

    /// Every box in a group, with that group.
    pub(crate) fn boxes_in_groups(&self) -> impl Iterator<Item = (&Node, &Group)> {
        let places = self.places();
        self.doc.nodes.iter().enumerate().filter_map(move |(i, node)| Some((node, self.doc.groups.get((*places.get(i)?)?)?)))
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
        let name = self.factory_of(&group.id).filter(|p| (p.chat.terminal || self.layout.factory_page.is_some()) && !p.name.is_empty())
            .map_or(group.name.as_str(), |p| p.name.as_str());
        let inside = |id: &String| matches!(concealed.get(id), Some(crate::visual::Conceal::Group(g)) if *g == group.id);
        match self.selection.iter().filter(|id| inside(id)).count() {
            0 => name.to_owned(),
            n => format!("{name} ({n} selected)"),
        }
    }

    /// The boxes a tile or frame stands for at this level, each with its
    /// group: from far every box in a group (the innermost one), from the
    /// middle a factory's boxes and those of a group that rests, but there not
    /// a box that needs you or is selected. Boxes being dragged stay in the hand, also
    /// over a tile. The document is never changed.
    pub fn level_conceals(&self) -> HashMap<&str, &str> {
        self.doc.nodes.iter().zip(self.shown_by()).filter_map(|(node, group)| Some((node.id.as_str(), group?))).collect()
    }

    /// As [`App::level_conceals`], in the order of the document's boxes
    /// (empty: every box shows itself).
    pub(crate) fn shown_by(&self) -> Vec<Option<&str>> {
        let level = self.canvas_level();
        let resting = if level == Level::Middle { self.resting_groups(self.visual_now()) } else { HashMap::new() };
        // For each group: what stands for its boxes, and whether that is a group that rests.
        let by_group: Vec<Option<(&str, bool)>> = match level {
            Level::Near => return Vec::new(),
            Level::Middle => {
                let frame = |g| self.factory_around(g).or_else(|| resting.contains_key(&g.id).then_some(g));
                self.doc.groups.iter().map(|g| frame(g).map(|f| (f.id.as_str(), resting.contains_key(&f.id)))).collect()
            }
            Level::Far => self.doc.groups.iter().map(|g| Some((g.id.as_str(), false))).collect(),
        };
        if by_group.iter().all(Option::is_none) {
            return Vec::new();
        }
        let dragged: HashSet<String> = match &self.drag {
            Some(Drag::Nodes { ids, .. }) => self.doc.nodes_moving_with(ids).into_iter().collect(),
            _ => HashSet::new(),
        };
        let shown = |(node, place): (&Node, &Option<usize>)| {
            let (group, rests) = (*by_group.get((*place)?)?)?;
            let shows = || self.selection.contains(&node.id) || self.node_status(node) == Status::Waiting;
            (!dragged.contains(&node.id) && !(rests && shows())).then_some(group)
        };
        self.doc.nodes.iter().zip(self.places().iter()).map(shown).collect()
    }

    /// A group whose boxes are not drawn at this level: its tile, frame or
    /// quiet row stands for them.
    pub(crate) fn stands_for_boxes(&self, group: &str) -> bool {
        match self.canvas_level() {
            Level::Near => false,
            Level::Middle => self.is_factory(group) || self.doc.group(group).is_some_and(|g| self.resting(g, self.visual_now()).is_some()),
            Level::Far => true,
        }
    }

    /// Those of `ids` that a tile or frame stands for: selected, but not drawn.
    pub fn unseen(&self, ids: &[String]) -> Vec<String> {
        if ids.is_empty() || self.canvas_level() == Level::Near {
            return Vec::new();
        }
        let concealed = self.concealed_now();
        ids.iter().filter(|id| matches!(concealed.get(*id), Some(crate::visual::Conceal::Group(_)))).cloned().collect()
    }

    /// Shows a group at a level. A lock stays: then the view only moves there.
    pub fn zoom_to_group(&mut self, id: &str, level: Level) {
        let Some(rect) = self.doc.group(id).map(|g| g.rect()) else { return };
        if self.level_lock().is_some() {
            self.reveal_group(id);
            return self.notify("Level is locked (l).", false);
        }
        self.zoom_to_rect(rect, level, Instant::now());
        self.flash = Some((id.to_owned(), Instant::now()));
    }

    /// Before a key acts on a box: one that a tile or frame stands for comes
    /// into view instead (true), and the next press acts on it.
    pub(crate) fn look_first(&mut self, id: &str) -> bool {
        if self.unseen(std::slice::from_ref(&id.to_owned())).is_empty() {
            return false;
        }
        if self.level_lock().is_some() {
            self.reveal_node(id);
            self.notify("Level is locked (l): this box is not drawn.", false);
            return true;
        }
        if let Some(rect) = self.doc.node(id).map(|n| n.rect()) {
            self.zoom_to_rect(rect, Level::Near, Instant::now());
            self.flash = Some((id.to_owned(), Instant::now()));
        }
        true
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
mod input_tests {
    use canvas_model::works::{PageTarget, RunView, WorksPage};
    use crossbeam_channel::Receiver;

    use super::*;
    use crate::app::CanvasHit;
    use crate::dialogs::{Action, Modal};
    use crate::input::{KeyCode, Modifiers, MouseButton, MouseEventKind};
    use crate::protocol::ClientMsg;
    use crate::undo::fixture::{self, at, click, drag, key, mouse};

    const NONE: Modifiers = Modifiers::NONE;

    /// The fixture's canvas from far, in the TUI or the GUI (no motion).
    fn far(gpu: bool) -> (App, Receiver<ClientMsg>) {
        let (mut app, sent) = fixture::app(gpu);
        app.demo = false;
        app.visual.motion = Some(crate::view::Motion::Reduced);
        (app.view_scale, app.doc.view.zoom) = (0.25, 2);
        (app, sent)
    }

    fn select(app: &mut App, ids: &[&str]) {
        app.selection = ids.iter().map(|id| id.to_string()).collect();
    }

    fn launched(sent: &Receiver<ClientMsg>) -> usize {
        sent.try_iter().filter(|m| matches!(m, ClientMsg::Launch { .. })).count()
    }

    /// A person who had boxes finds them again after a restart, a reattach or
    /// in the other client.
    #[test]
    fn a_restart_keeps_the_scale_and_the_level() {
        let home = std::env::temp_dir().join(format!("cc-levels-{}", uuid::Uuid::new_v4()));
        let path = crate::prefs::PrefsFile::path(&home, "default", "k");
        let start = |gpu: bool| {
            let (tx, _sent) = crossbeam_channel::bounded(64);
            let (_service, service_rx) = crossbeam_channel::bounded(1);
            let (app_tx, _app_rx) = crossbeam_channel::unbounded();
            let mut app = App::new(crate::conn::Conn::detached(tx, service_rx), std::sync::Arc::new(crate::rpc::Offline), crate::sync::Opened::detached(fixture::doc()), false, ".".into(), app_tx, Some(path.clone()));
            if gpu {
                app.open_gpu();
            }
            app
        };
        // Each scale with the level it is reached from: (first scale, scale, level).
        for (from, scale, level) in [(1.0, 1.0, Level::Near), (1.0, 0.56, Level::Near), (1.0, 0.7, Level::Near), (0.5, 0.36, Level::Middle), (0.5, 0.29, Level::Middle), (0.25, 0.33, Level::Far), (0.25, 0.2, Level::Far)] {
            let mut app = start(true);
            app.levels.shown = None;
            for s in [from, scale] {
                app.set_scale(s);
                app.settle_level();
            }
            app.save_prefs();
            let mut again = start(true);
            assert_eq!((again.view_scale, again.settle_level()), (scale, level), "{from} → {scale}");
            // The TUI has three steps: it never opens with tiles where boxes were.
            let tui = start(false);
            assert_eq!(tui.canvas_level() == Level::Far, level == Level::Far, "{from} → {scale}: {}", tui.doc.view.zoom);
        }
        // The TUI's own choice stays; a file of an older version opens with boxes.
        let mut tui = start(false);
        tui.doc.view.zoom = 2;
        tui.save_prefs();
        assert_eq!((start(false).canvas_level(), start(true).canvas_level()), (Level::Far, Level::Far));
        let mut old: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        old.as_object_mut().unwrap().remove("level");
        std::fs::write(&path, old.to_string()).unwrap();
        assert_eq!(start(true).canvas_level(), Level::Middle);
        let _ = std::fs::remove_dir_all(home);
    }

    /// The middle of the screen cell at a world point.
    fn cell(app: &App, x: i32, y: i32) -> (f32, f32) {
        let (x, y) = app.to_screen(x, y);
        (x as f32 + 0.5, y as f32 + 0.5)
    }

    #[test]
    fn a_double_click_on_a_tile_goes_in() {
        for gpu in [false, true] {
            let (mut app, sent) = far(gpu);
            let free = cell(&app, 8, 18);
            assert_eq!(app.canvas_hit(free.0 as u16, free.1 as u16), CanvasHit::GroupBody("g".into()));
            click(&mut app, MouseButton::Left, free, NONE);
            click(&mut app, MouseButton::Left, free, NONE);
            assert_eq!((app.canvas_level(), app.modals.len(), launched(&sent)), (Level::Middle, 0, 0), "gpu {gpu}");
            let (x, y, w, h) = app.group_screen(app.doc.group("g").unwrap());
            assert!(x >= 0 && y >= 0 && x + w <= 200 && y + h <= 60, "in view: {x} {y} {w} {h}");
            // A lock stays; the view only moves.
            let (mut app, _sent) = far(gpu);
            app.doc.ui.level_lock = Some("far".into());
            app.zoom_to_group("g", Level::Near);
            assert_eq!(app.canvas_level(), Level::Far);
            assert!(app.notice.is_some());
            // Near, an empty place in a group still asks for a new session.
            let (mut app, _sent) = far(gpu);
            (app.view_scale, app.doc.view.zoom) = (1.0, 0);
            click(&mut app, MouseButton::Left, (90.5, 25.5), NONE);
            click(&mut app, MouseButton::Left, (90.5, 25.5), NONE);
            assert!(matches!(app.modals.last(), Some(Modal::NewSession(_))));
        }
    }

    #[test]
    fn a_tile_moves_with_all_it_holds() {
        for gpu in [false, true] {
            let (mut app, _sent) = far(gpu);
            let before = app.doc.clone();
            drag(&mut app, MouseButton::Left, (3.5, 0.5), (11.5, 0.5), NONE);
            for node in &before.nodes {
                let by = if node.id == "z" { 0 } else { 32 };
                assert_eq!(at(&app, &node.id), (node.x + by, node.y), "{} (gpu {gpu})", node.id);
            }
            assert_eq!(app.doc.groups.iter().map(|g| (g.x, g.y)).collect::<Vec<_>>(), [(32, 0), (70, 1)]);
            app.run(Action::Undo);
            for node in &before.nodes {
                assert_eq!(at(&app, &node.id), (node.x, node.y));
            }
            assert_eq!(app.doc.groups.iter().map(|g| (g.x, g.y)).collect::<Vec<_>>(), [(0, 0), (38, 1)]);
        }
    }

    #[test]
    fn the_corner_of_a_tile_does_not_resize() {
        for gpu in [false, true] {
            let (mut app, _sent) = far(gpu);
            let (x, y, w, h) = app.group_screen(app.doc.group("g").unwrap());
            let corner = ((x + w - 1) as f32 + 0.2, (y + h - 1) as f32 + 0.2);
            let view = (app.doc.view.x, app.doc.view.y);
            drag(&mut app, MouseButton::Left, corner, (corner.0 + 6.0, corner.1 + 3.0), NONE);
            let group = app.doc.group("g").unwrap();
            assert_eq!((group.x, group.y, group.w, group.h), (0, 0, 110, 30));
            assert_ne!((app.doc.view.x, app.doc.view.y), view, "it pans (gpu {gpu})");
        }
    }

    /// The screen point of the first row of `g`'s card with this action.
    fn row_at(app: &App, wanted: impl Fn(&Action) -> bool) -> (f32, f32) {
        let card = app.cards(0).into_iter().find(|c| c.group == "g").unwrap();
        let row = card.rows.iter().position(|r| r.action.as_ref().is_some_and(&wanted)).unwrap();
        let (x, y, w, _) = app.group_screen(app.doc.group("g").unwrap());
        ((x + crate::group_cards::pad(w)) as f32 + 0.5, (y + 1 + row as i32) as f32 + 0.5)
    }

    #[test]
    fn a_row_only_views() {
        for gpu in [false, true] {
            let open = || {
                let (mut app, sent) = far(gpu);
                (app.view_scale, app.doc.view.zoom) = (0.5, 1);
                let run = RunView { id: "r".into(), title: "Run".into(), ..Default::default() };
                let page = FactoryPage { id: "f".into(), group: "g".into(), source: PageSource::Engine, runs: vec![run], runs_total: 1, ..Default::default() };
                app.works.page = Some(WorksPage { factories: vec![page], ..Default::default() });
                (app, sent)
            };
            let (mut app, sent) = open();
            let point = row_at(&app, |a| matches!(a, Action::Open(_)));
            let Some(Action::Open(id)) = app.card_row_at(point.0 as u16, point.1 as u16) else { panic!("a session's row") };
            let view = (app.doc.view.x, app.doc.view.y);
            click(&mut app, MouseButton::Left, point, NONE);
            assert_eq!((app.selection.clone(), app.right_detail.clone()), (vec![id.clone()], Some(crate::side::RightDetail::Session(id))));
            assert_eq!(((app.doc.view.x, app.doc.view.y), launched(&sent)), (view, 0));
            let work = |a: &Action| matches!(a, Action::OpenWorks { target: PageTarget::None, .. });
            let point = row_at(&app, work);
            assert!(app.card_row_at(point.0 as u16, point.1 as u16).is_some_and(|a| work(&a)));
            // Beside the text is the frame; a press that moves pans.
            let (mut app, _sent) = open();
            let point = row_at(&app, |a| matches!(a, Action::Open(_)));
            assert_eq!(app.card_row_at(50, point.1 as u16), None);
            drag(&mut app, MouseButton::Left, point, (point.0 + 5.0, point.1), NONE);
            assert!(app.selection.is_empty() && app.right_detail.is_none());
            assert_eq!(app.doc.view.x, -10, "gpu {gpu}");
        }
    }

    #[test]
    fn a_band_over_a_tile_takes_nothing() {
        for gpu in [false, true] {
            let (mut app, _sent) = far(gpu);
            drag(&mut app, MouseButton::Left, (0.5, 0.5), (120.5, 40.5), Modifiers::SHIFT);
            assert_eq!(app.selection, ["z"], "gpu {gpu}");
        }
    }

    #[test]
    fn keys_never_act_on_what_you_cannot_see() {
        for gpu in [false, true] {
            let (mut app, sent) = far(gpu);
            select(&mut app, &["p", "c", "o"]);
            let nodes = app.doc.nodes.len();
            key(&mut app, KeyCode::Delete, NONE);
            let Some(Modal::Confirm(confirm)) = app.modals.pop() else { panic!("asks first") };
            assert!(confirm.title.contains('3') && confirm.body.iter().any(|l| l.ends_with("p, c, o.")), "{:?}", confirm.body);
            // One box too: near it goes without a question.
            select(&mut app, &["o"]);
            key(&mut app, KeyCode::Delete, NONE);
            assert!(matches!(app.modals.pop(), Some(Modal::Confirm(c)) if c.body.iter().any(|l| l.ends_with(" o."))));
            assert_eq!(app.doc.nodes.len(), nodes);
            // Enter shows the box, the next one starts it.
            key(&mut app, KeyCode::Enter, NONE);
            assert_eq!((app.canvas_level(), launched(&sent)), (Level::Near, 0), "gpu {gpu}");
            assert!(app.unseen(&app.selection).is_empty());
            let (x, y, w, h) = app.node_screen(app.doc.node("o").unwrap());
            assert!(x >= 0 && y >= 0 && x + w <= 200 && y + h <= 60);
            key(&mut app, KeyCode::Enter, NONE);
            assert_eq!(launched(&sent), 1);
        }
    }

    /// `G` names the boxes that are not drawn and asks, as Delete does.
    #[test]
    fn g_asks_before_it_groups_what_you_cannot_see() {
        for gpu in [false, true] {
            let (mut app, _sent) = far(gpu);
            select(&mut app, &["z", "o"]);
            let groups = app.doc.groups.len();
            key(&mut app, KeyCode::Char('g'), NONE);
            assert_eq!(app.doc.groups.len(), groups, "gpu {gpu}");
            let Some(Modal::Confirm(confirm)) = app.modals.pop() else { panic!("asks first") };
            assert!(confirm.body.iter().any(|l| l.contains("Not drawn at this distance: o.")), "{:?}", confirm.body);
            app.run(confirm.buttons[0].1.clone());
            assert_eq!(app.doc.groups.len(), groups + 1);
            // Boxes that are drawn need no question.
            let (mut app, _sent) = far(gpu);
            select(&mut app, &["z"]);
            key(&mut app, KeyCode::Char('g'), NONE);
            assert_eq!(app.doc.groups.len(), groups + 1);
        }
    }

    #[test]
    fn a_lock_keeps_enter_from_starting_what_is_not_drawn() {
        let (mut app, sent) = far(false);
        app.doc.ui.level_lock = Some("far".into());
        select(&mut app, &["o"]);
        for _ in 0..2 {
            key(&mut app, KeyCode::Enter, NONE);
            assert_eq!((app.canvas_level(), launched(&sent)), (Level::Far, 0));
        }
        assert!(app.notice.is_some());
    }

    #[test]
    fn a_drag_leaves_unseen_boxes() {
        for gpu in [false, true] {
            let (mut app, _sent) = far(gpu);
            select(&mut app, &["z", "o"]);
            let (o, z) = (at(&app, "o"), at(&app, "z"));
            // On the box's top edge: the one row it has in the TUI.
            let from = app.to_screen_f(z.0 as f32 + 6.5, z.1 as f32 + 1.5);
            drag(&mut app, MouseButton::Left, from, (from.0 + 5.0, from.1), NONE);
            assert_eq!((at(&app, "o"), at(&app, "z")), (o, (z.0 + 20, z.1)), "gpu {gpu}");
        }
    }

    #[test]
    fn a_right_click_on_a_tile_is_the_groups_menu() {
        for gpu in [false, true] {
            for point in [(3.5, 0.5), (2.5, 4.5)] {
                let (mut app, _sent) = far(gpu);
                mouse(&mut app, MouseEventKind::Down(MouseButton::Right), point, NONE);
                mouse(&mut app, MouseEventKind::Up(MouseButton::Right), point, NONE);
                assert!(matches!(app.modals.last(), Some(Modal::Menu(m)) if m.title == "Team"), "{point:?} (gpu {gpu})");
            }
        }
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

    fn sorted(map: HashMap<&str, &str>) -> Vec<(String, String)> {
        let mut out: Vec<_> = map.into_iter().map(|(id, group)| (id.to_owned(), group.to_owned())).collect();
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
                        // Its middle: a cell in the TUI, the precise point in the GUI.
                        let (x, y, w, h) = app.node_screen(node);
                        let r = node.rect();
                        let (px, py) = if gpu { app.to_screen_f(r.x as f32 + r.w as f32 / 2.0, r.y as f32 + r.h as f32 / 2.0) } else { ((x + w / 2) as f32, (y + h / 2) as f32) };
                        let hit = if gpu { app.canvas_hit_f((px, py)) } else { app.canvas_hit(px as u16, py as u16) } == CanvasHit::Node(node.id.clone());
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
