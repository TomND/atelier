//! How far the canvas is from its boxes: near (the boxes), middle (a factory
//! as one frame) or far (each group as one tile). The TUI's zoom steps are the
//! levels; the GUI's level follows its scale and changes only past the limit
//! of the side it comes from, so a zoom that rests on a limit never flickers.
//! A window can lock its level (`UiPrefs::level_lock`). A level only changes
//! what is drawn and clicked: it never writes to the document.

use crate::app::{App, Drag};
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
    use crate::input::{KeyCode, Modifiers};
    use crate::undo::fixture::{app, app_on, doc, key};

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
}
