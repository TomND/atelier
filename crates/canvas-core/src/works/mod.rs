//! The Factory space (`Ctrl+4`): each factory of the canvas on one calm page,
//! where a person answers, judges and steers it
//! (docs/superpowers/specs/2026-12-21-factory-design.md, §10).
//!
//! - [`State`] is `App::works` (this window's page).
//! - The page itself is the service's (`ServiceMsg::Works`, [`data`]): it is
//!   drawn as it came, with its age, and never as current when it is not.
//! - Looking starts and changes nothing: clicks on lines, arrows, Tab and
//!   links only view. Only a named button, its key, or Enter in an input acts.
//! - Every state has a mark and a word; a colour is never the only sign.
//!
//! The spaces foundation calls the entry points below, as for `tasks/`; the
//! page has no panel on the right.

use std::collections::HashMap;
use std::time::Instant;

use canvas_model::works::{FactoryPage, PageTarget, WorksPage, calm};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

use crate::app::{App, Focus};
use crate::input::{KeyCode, KeyEvent, Modifiers, MouseButton, MouseEvent, MouseEventKind};
use crate::modals::Outcome;
use crate::paint::{ACCENT, ATTENTION, GRAY, TEXT, bold, fg, put, truncate};
use crate::spaces::{GoItem, NavTarget, Space};
use crate::ui_modals::Ctx;

pub mod data;
pub mod demo;
mod side;
#[cfg(test)]
pub(crate) mod tests;

/// The screens of a factory.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Screen {
    #[default]
    Overview,
    Round,
    Needs,
    Goals,
    Loops,
    Rules,
    Outbox,
    Health,
}

impl Screen {
    /// In the sidebar's order.
    pub const ALL: [Screen; 8] = [Screen::Overview, Screen::Round, Screen::Needs, Screen::Goals, Screen::Loops, Screen::Rules, Screen::Outbox, Screen::Health];

    /// Its name in the sidebar (a factory has its own word for a round).
    pub fn name(self, page: &FactoryPage) -> String {
        match self {
            Screen::Overview => "Overview".into(),
            Screen::Round => calm::round_label(page),
            Screen::Needs => "Needs you".into(),
            Screen::Goals => "Goals".into(),
            Screen::Loops => "Loops".into(),
            Screen::Rules => "Rules & skills".into(),
            Screen::Outbox => "Outbox".into(),
            Screen::Health => "Health".into(),
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Screen::Overview => "overview",
            Screen::Round => "round",
            Screen::Needs => "needs",
            Screen::Goals => "goals",
            Screen::Loops => "loops",
            Screen::Rules => "rules",
            Screen::Outbox => "outbox",
            Screen::Health => "health",
        }
    }

    pub fn parse(key: &str) -> Option<Screen> {
        Self::ALL.into_iter().find(|s| s.key() == key)
    }
}

/// This window's Factory space (`App::works`).
#[derive(Clone, Debug, Default)]
pub struct State {
    /// The last page (`None`: none yet, or a service without factories).
    pub page: Option<WorksPage>,
    /// When it arrived.
    pub arrived: Option<Instant>,
    /// The factory shown (its key; empty or gone: the first).
    pub factory: String,
    pub screen: Screen,
    /// The working view instead of the calm one (this window's, off when it opens).
    pub working: bool,
    /// The selected line of each screen (its id).
    pub selected: HashMap<Screen, String>,
    pub scroll: HashMap<Screen, usize>,
    /// The highlighted row of the sidebar, among its selectable rows.
    pub(crate) side_sel: usize,
    pub(crate) side_scroll: usize,
    pub(crate) link: data::Link,
    /// The service's clock, held still (demo mode, tests).
    pub(crate) frozen: Option<u64>,
}

impl State {
    /// A window's state: the three invented factories in demo mode.
    pub fn new(demo: bool) -> State {
        let mut state = State::default();
        if demo {
            let page = demo::page();
            state.frozen = Some(page.sent_ms);
            state.arrived = Some(Instant::now());
            state.page = Some(page);
        }
        state
    }

    /// The service's clock now (Unix ms), as far as this window can tell:
    /// ages on the page are counted from it, never from the client's clock.
    /// 0 without a page.
    pub fn service_now(&self) -> u64 {
        self.frozen.unwrap_or_else(|| self.service_at(Instant::now()))
    }

    pub(crate) fn service_at(&self, now: Instant) -> u64 {
        match (&self.page, self.arrived) {
            (Some(page), Some(arrived)) => page.sent_ms.saturating_add(now.saturating_duration_since(arrived).as_millis() as u64),
            (Some(page), None) => page.sent_ms,
            _ => 0,
        }
    }

    /// Holds the service's clock still at `now_ms` (tests, screenshots).
    pub fn freeze(&mut self, now_ms: u64) {
        self.frozen = Some(now_ms);
    }

    /// A factory by its key.
    pub fn factory(&self, key: &str) -> Option<&FactoryPage> {
        self.page.as_ref()?.factories.iter().find(|f| f.id == key)
    }
}

/// The page's commands (`dialogs::Action::Works`).
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Views a screen of a factory (empty: the one shown), at a line. A jump
    /// (back returns).
    Show { factory: String, screen: Screen, item: String },
    /// How to make a factory.
    Add,
    /// The calm or the working view.
    View { working: bool },
}

/// Click targets the module registers (`dialogs::Hit::Works`).
#[derive(Clone, Debug, PartialEq)]
pub enum Hit {
    /// A button, link or row that runs a command (left button).
    Do(Action),
}

/// The module's dialogs (`Modal::Works`).
#[derive(Clone, Debug)]
pub enum Dialog {
    /// A message with an OK button.
    Info { title: String, lines: Vec<String> },
}

/// Runs a command.
pub fn run(app: &mut App, action: Action) {
    match action {
        Action::Show { factory, screen, item } => {
            let factory = if factory.is_empty() { data::current(app).map(|f| f.id.clone()).unwrap_or_default() } else { factory };
            app.navigate(Space::Works, NavTarget::Works { factory, screen, item });
        }
        Action::Add => {
            let lines = [
                "A factory is a group whose agents work without you.",
                "",
                "1. Make a group on the canvas and give it a folder.",
                "2. Tell an agent in that group: \"Make this group a factory.\"",
                "3. The agent writes factory.yaml in the folder. This page then shows",
                "   what may run, and asks you before anything starts.",
            ];
            app.modals.push(crate::dialogs::Modal::Works(Box::new(Dialog::Info { title: "Add a factory".into(), lines: lines.map(str::to_owned).to_vec() })));
        }
        Action::View { working } => app.works.working = working,
    }
    app.needs_draw = true;
}

/// Views a factory at a place that something leads to (a link on the page,
/// the canvas's box of a group, the inbox). Starts nothing.
pub fn open_target(app: &mut App, factory: &str, target: &PageTarget) {
    if app.works.factory(factory).is_none() {
        return app.notify("That factory is not on this canvas any more.", false);
    }
    let (screen, item) = match target {
        PageTarget::Todo { id } => return app.navigate(Space::Tasks, NavTarget::Todo(id.clone())),
        PageTarget::Loop { id } => (Screen::Loops, id.clone()),
        PageTarget::Goal { id } => (Screen::Goals, id.clone()),
        PageTarget::Report { id } => (Screen::Outbox, id.clone()),
        PageTarget::Run { id } => (Screen::Health, id.clone()),
        PageTarget::Health => (Screen::Health, String::new()),
        PageTarget::None | PageTarget::Unknown => (Screen::Overview, String::new()),
    };
    app.navigate(Space::Works, NavTarget::Works { factory: factory.to_owned(), screen, item });
}

/// A press on one of the module's hits.
pub fn click(app: &mut App, hit: Hit, mouse: MouseEvent) {
    if mouse.kind == MouseEventKind::Down(MouseButton::Left) {
        match hit {
            Hit::Do(action) => run(app, action),
        }
    }
    app.needs_draw = true;
}

/// Shows a place of the page (the space is already switched; no history).
pub fn open(app: &mut App, target: NavTarget) {
    match target {
        NavTarget::Works { factory, screen, item } => {
            if !factory.is_empty() && app.works.page.is_some() && app.works.factory(&factory).is_none() {
                return app.notify("That factory is not on this canvas any more.", false);
            }
            if !factory.is_empty() && factory != app.works.factory {
                // Lines and scrolling of another factory mean nothing here.
                app.works.selected.clear();
                app.works.scroll.clear();
                app.works.factory = factory;
            }
            app.works.screen = screen;
            if !item.is_empty() {
                app.works.selected.insert(screen, item);
            }
        }
        NavTarget::Group(group) => {
            if let Some(key) = app.works.page.as_ref().and_then(|p| p.factories.iter().find(|f| f.group == group)).map(|f| f.id.clone()) {
                return open(app, NavTarget::Works { factory: key, screen: Screen::Overview, item: String::new() });
            }
        }
        _ => {}
    }
    side::follow(app);
    app.needs_draw = true;
}

/// The sidebar (slot 1 of the activity bar: ▤ FACTORIES).
pub fn draw_side(app: &mut App, buf: &mut Buffer, area: Rect) -> Option<(u16, u16)> {
    side::draw(app, buf, area);
    None
}

/// The main area: the page.
pub fn draw_main(app: &mut App, buf: &mut Buffer, area: Rect) -> Option<(u16, u16)> {
    let mut y = area.y as i32;
    for (text, style) in whole_page(app) {
        let width = area.width.saturating_sub(2) as usize;
        for line in crate::ui_side::wrap(&text, width) {
            put(buf, area.x as i32 + 1, y, &truncate(&line, width), style, area);
            y += 1;
        }
    }
    None
}

/// What the page says as a whole: the state of the page itself, or the
/// factory's one sentence.
fn whole_page(app: &App) -> Vec<(String, ratatui::style::Style)> {
    use data::Condition;
    let now = data::now(app);
    let page = data::current(app);
    let name = page.map(|p| canvas_model::reports::clean_line(&p.name, 80)).unwrap_or_else(|| "Factory".into());
    let mut lines = vec![(name, bold(TEXT)), (String::new(), fg(TEXT))];
    let mut say = |head: String, more: &str| {
        lines.push((head, bold(TEXT)));
        if !more.is_empty() {
            lines.push((more.to_owned(), fg(GRAY)));
        }
    };
    match (data::condition(app), page) {
        (Condition::Offline { stopped: true, .. }, _) => say("◌ The service is stopped.".into(), "▶ Start service is in the toolbar."),
        (Condition::Offline { since_ms, .. }, Some(_)) => say(format!("◌ No connection. This is from {} ago.", crate::paths::format_age(since_ms, now)), ""),
        (Condition::Offline { .. }, None) => say("◌ No connection.".into(), "The page comes when the service answers."),
        (Condition::Waiting, _) => say("◌ Waiting for the service…".into(), ""),
        (Condition::OldService, _) => say("This service has no factory page.".into(), "Update it: toolbar, ⟳ Update service."),
        (Condition::Shown, Some(page)) => {
            let calm = calm::calm(page, now);
            say(calm.headline, &calm.sub);
        }
        (Condition::NoFactory | Condition::Shown, _) => {
            say("No factory yet.".into(), "A factory is a group whose agents work without you.");
        }
    }
    if lines[2].0.starts_with(['!', '?', '◌']) {
        lines[2].1 = bold(ATTENTION);
    }
    lines
}

/// Draws a dialog; registers its hits with `ctx.hit`. Returns its rectangle
/// and text cursor.
pub fn draw_dialog(_app: &mut App, buf: &mut Buffer, screen: Rect, dialog: &Dialog, ctx: &mut Ctx) -> (Rect, Option<(u16, u16)>) {
    match dialog {
        Dialog::Info { title, lines } => {
            let width = 76u16.min(screen.width.saturating_sub(4));
            let text: Vec<String> = lines.iter().flat_map(|l| crate::ui_side::wrap(l, width as usize - 6)).collect();
            let rect = crate::ui_modals::centered(screen, width, text.len() as u16 + 6);
            crate::ui_modals::panel(buf, rect, title);
            for (i, line) in text.iter().enumerate().take(rect.height.saturating_sub(5) as usize) {
                put(buf, rect.x as i32 + 3, rect.y as i32 + 2 + i as i32, line, fg(TEXT).bg(crate::paint::MODAL), rect);
            }
            crate::ui_modals::button(buf, ctx, rect.x as i32 + 3, rect.bottom() as i32 - 2, "OK", true, true, 0, rect);
            (rect, None)
        }
    }
}

/// A key in one of the module's dialogs.
pub fn dialog_key(_app: &mut App, dialog: &mut Dialog, key: KeyEvent) -> Outcome {
    match dialog {
        Dialog::Info { .. } if matches!(key.code, KeyCode::Enter | KeyCode::Esc) => Outcome::Close,
        Dialog::Info { .. } => Outcome::Keep,
    }
}

/// A mouse event while one of the module's dialogs is on top.
pub fn dialog_mouse(_app: &mut App, dialog: &mut Dialog, mouse: MouseEvent, hit: Option<crate::dialogs::Hit>) -> Outcome {
    let press = mouse.kind == MouseEventKind::Down(MouseButton::Left);
    match dialog {
        Dialog::Info { .. } if press && hit == Some(crate::dialogs::Hit::Button(0)) => Outcome::Close,
        Dialog::Info { .. } => Outcome::Keep,
    }
}

/// Pasted or IME text while one of the module's dialogs is on top.
pub fn dialog_text(_app: &mut App, dialog: &mut Dialog, _text: &str) {
    match dialog {
        Dialog::Info { .. } => {}
    }
}

/// A key while the module has the keyboard; false leaves it to the global keys.
pub fn on_key(app: &mut App, key: KeyEvent) -> bool {
    if key.kind == crate::input::KeyEventKind::Release {
        return false;
    }
    let handled = if app.focus == Focus::Sidebar { side::key(app, &key) } else { main_key(app, &key) };
    if handled {
        app.needs_draw = true;
    }
    handled
}

/// A key on the page.
fn main_key(app: &mut App, key: &KeyEvent) -> bool {
    if key.modifiers.intersects(Modifiers::CONTROL | Modifiers::ALT) {
        return false;
    }
    match key.code {
        KeyCode::Char('v' | 'V') => app.works.working = !app.works.working,
        KeyCode::Esc if app.works.screen != Screen::Overview => run(app, Action::Show { factory: String::new(), screen: Screen::Overview, item: String::new() }),
        _ => return false,
    }
    true
}

/// A mouse event in the main area or the sidebar.
pub fn on_mouse(app: &mut App, mouse: MouseEvent) {
    let rows = match mouse.kind {
        MouseEventKind::ScrollUp => -3,
        MouseEventKind::ScrollDown => 3,
        _ => return,
    };
    scroll(app, mouse.column, mouse.row, rows);
}

/// Scrolls the sidebar or the page at `(x, y)` by whole `rows` (positive: down).
pub(crate) fn scroll(app: &mut App, x: u16, y: u16, rows: i32) {
    let by = |at: usize| at.saturating_add_signed(rows as isize);
    if crate::paint::rect_contains(app.layout.sidebar, x, y) {
        app.works.side_scroll = by(app.works.side_scroll);
    } else if crate::paint::rect_contains(app.layout.canvas, x, y) {
        let at = app.works.scroll.entry(app.works.screen).or_default();
        *at = by(*at);
    }
    app.needs_draw = true;
}

/// IME text or a paste while the module has the keyboard; false: not taken.
pub fn on_text(_app: &mut App, _text: &str) -> bool {
    false
}

/// Every UI pass, in every space: follows the connection.
pub fn tick(app: &mut App) {
    data::tick(app);
}

/// Go to's factories.
pub fn goto_items(app: &App) -> Vec<GoItem> {
    let Some(page) = &app.works.page else { return Vec::new() };
    let mut items = Vec::new();
    for factory in &page.factories {
        let target = NavTarget::Works { factory: factory.id.clone(), screen: Screen::Overview, item: String::new() };
        items.push(GoItem { label: canvas_model::reports::clean_line(&factory.name, 80), detail: "factory".into(), glyph: Space::Works.glyph(), space: Space::Works, target });
    }
    items
}

/// Where the page is (the navigation history records it when you leave).
pub fn current_target(app: &App) -> NavTarget {
    match data::current(app) {
        Some(factory) => NavTarget::Works { factory: factory.id.clone(), screen: app.works.screen, item: app.works.selected.get(&app.works.screen).cloned().unwrap_or_default() },
        None => NavTarget::None,
    }
}

/// The heading's style of the sidebar's title.
fn title_style(focused: bool) -> ratatui::style::Style {
    bold(if focused { ACCENT } else { GRAY })
}
