//! One document and one camera. Factory owns the left pane; the existing canvas
//! keeps its coordinate system, hit tests and terminal identities on the right.
use super::{Action, App, Focus, NavTarget, Screen, Space, data, lead, threads};
use crate::levels::Level;
use ratatui::layout::Rect;

pub(super) fn selection(app: &App, page: &super::FactoryPage, head: &mut super::rows::Rows) {
    if !app.works.split { return; }
    let selected = app.works.selected.get(&app.works.screen).map(String::as_str).unwrap_or_default();
    if let Some(id) = selected.strip_prefix("run:") && let Some(run) = page.runs.iter().chain(&page.failed).find(|r| r.id == id) {
        let state = run.live_state();
        let now = data::now(app);
        let age = if run.since_ms > 0 && run.since_ms <= now { crate::paths::format_age(run.since_ms, now) } else { "Time unknown".into() };
        let step = if run.todo.is_empty() { format!("Run {id}") } else { format!("Step {}", run.todo) };
        head.text(&format!("▸ {} / {step} · {} · {} {} · {age}", run.stage, run.agent, state.glyph(), state.word()), crate::paint::bold(crate::paint::ACCENT));
        head.text(&run.title, crate::paint::fg(crate::paint::TEXT));
    }
    if let Some(node) = lead::panel(app).and_then(|id| app.doc.node(id)) {
        head.text(&format!(">_ {} · Private", node.name), crate::paint::bold(crate::paint::ACCENT));
    }
}

pub(super) fn toggle(app: &mut App, factory: String) {
    let open = app.space != Space::Works || !app.works.split || app.works.factory != factory;
    if open && (app.space != Space::Works || app.works.factory != factory) {
        app.navigate(Space::Works, NavTarget::Works { factory, screen: Screen::Overview, item: String::new() });
    }
    if open && lead::full(app) { super::run(app, Action::LeadPanel(true)); }
    app.works.split = open;
    app.works.split_group.clear();
    app.set_focus(Focus::Canvas);
    app.needs_draw = true;
}

pub(crate) fn arrange(app: &mut App, area: Rect, terminal: bool) -> Option<(Rect, Rect, Rect)> {
    if app.space != Space::Works || !app.works.split || lead::full(app) || area.width < 74 || terminal && area.height < 24 { return None; }
    let group = data::current(app)?.group.clone();
    let page = Rect { width: (u32::from(area.width) * 48 / 100) as u16, ..area };
    let x = page.right() + 1;
    let canvas = Rect::new(x, area.y, area.right() - x, if terminal { (u32::from(area.height) * 2 / 5) as u16 } else { area.height });
    let pane = Rect::new(x, canvas.bottom(), if terminal { canvas.width } else { 0 }, area.bottom() - canvas.bottom());
    app.layout.canvas = canvas;
    if group != app.works.split_group || app.works.split_terminal != terminal {
        app.works.split_group.clone_from(&group);
        app.works.split_terminal = terminal;
        app.zoom_to_group(&group, Level::Middle);
    }
    Some((page, canvas, pane))
}

pub(super) fn locate(app: &mut App, factory: String, id: String) {
    let Some(run) = app.works.factory(&factory).and_then(|p| p.runs.iter().chain(&p.failed).find(|r| r.id == id)) else { return };
    let node = run.node.clone();
    let item = format!("run:{id}");
    if !app.works.reading.is_empty() || app.works.screen != Screen::Health || app.works.selected.get(&Screen::Health) != Some(&item) || app.works.factory != factory {
        super::run(app, Action::Show { factory, screen: Screen::Health, item });
    }
    if app.doc.node(&node).is_some() { app.select_node(&node, false); }
}

pub(crate) fn select_node(app: &mut App, id: &str) -> bool {
    if app.layout.factory_page.is_none() { return false; }
    let Some(node) = app.doc.node(id) else { return false };
    let Some(page) = app.works.page.as_ref().and_then(|p| p.factories.iter().find(|f| threads::belongs(node, f) || f.runs.iter().any(|r| r.node == id))) else { return false };
    let factory = page.id.clone();
    if threads::belongs(node, page) {
        if factory != app.works.factory { super::run(app, Action::Show { factory, screen: Screen::Overview, item: String::new() }); }
        threads::select(app, id.into());
    } else if let Some(run) = page.runs.iter().find(|r| r.node == id) {
        let run = run.id.clone();
        locate(app, factory, run);
        if lead::panel(app).is_some() { lead::close(app); }
        app.view_node(id);
    }
    true
}
