//! What the window knows of the factories: the page the service sent last,
//! the service's clock, and whether the page is of now.

use std::time::{Duration, Instant};

use canvas_model::works::{FactoryPage, Msg, calm};

use crate::app::App;
use crate::paths::format_age;
use crate::spaces::Space;

pub use super::send::{busy, moved, off, send, send_todo};
pub(crate) use super::send::subject;

/// A service that has a factory page sends it by then.
const SILENT: Duration = Duration::from_secs(5);

/// The connection as the page sees it.
#[derive(Clone, Copy, Debug, Default)]
pub struct Link {
    /// Connected, with no page of this connection yet, since then.
    waiting: Option<Instant>,
    /// The connection went away: the service's clock then.
    lost: Option<u64>,
    /// The page is of an earlier connection: it can be old.
    before: bool,
    /// The service sends the page of another canvas, since then (its clock):
    /// this window's page is not of now any more.
    elsewhere: Option<u64>,
    /// What was shown last (a change draws).
    shown: Option<Condition>,
}

/// Whether there is a page of now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Condition {
    /// Connected; the page is on its way.
    Waiting,
    /// Connected; this service does not send one.
    OldService,
    NoFactory,
    /// The page, if there is one, is of the service's time `since_ms`.
    Offline { since_ms: u64, stopped: bool },
    /// The service works with another canvas since then.
    Elsewhere { since_ms: u64 },
    Shown,
}

/// A message of the service; one this version cannot read changes nothing.
pub fn on_works(app: &mut App, json: &str) {
    if app.demo {
        return;
    }
    match serde_json::from_str(json) {
        // The page of another canvas says nothing about this window's: only
        // that the one shown gets no news.
        Ok(Msg::Page(page)) if page.canvas != app.doc.canvas_id.as_deref().unwrap_or_default() => {
            let now = now(app);
            app.works.link.elsewhere.get_or_insert(now);
        }
        Ok(Msg::Page(page)) => {
            if let Some((factory, full)) = &app.works.feedback_full
                && !page.factories.iter().any(|p| p.feedback_enabled && &p.id == factory && p.feedback.iter().any(|t| t.abridged && t.id == full.id && t.rev == full.rev)) {
                app.works.feedback_full = None;
            }
            let had_lead = super::tell::available(app);
            if !page.look_only {
                for factory in &page.factories { lead_box(app, factory); }
            }
            super::send::note_move(app, &page);
            super::send::settled(app);
            if app.works.page.as_ref().is_none_or(|old| old.factories != page.factories) {
                // The buttons may stand somewhere else now.
                app.works.button = None;
            }
            let name = current(app).map(|f| super::rows::clean(&f.name));
            app.works.page = Some(page);
            super::pages::forget(app);
            app.works.arrived = Some(Instant::now());
            app.works.link = Link { shown: app.works.link.shown, ..Link::default() };
            bind(app, name);
            if had_lead != super::tell::available(app) {
                super::tell::default_kind(app);
            }
        }
        Ok(Msg::Answer { request, ok, message }) => super::send::on_answer(app, &request, ok, &message),
        Ok(Msg::Unknown) | Err(_) => return,
    }
    // The Reports view shows the questions too.
    app.side_rows_key = 0;
    app.needs_draw = true;
}

/// Use the provider's identity so a second window finds the same session.
fn lead_box(app: &mut App, page: &FactoryPage) {
    use canvas_model::doc::{Node, NodeKind};
    let id = &page.chat.session;
    let Some(agent) = canvas_model::agent::AgentKind::parse(&page.chat.program) else { return };
    let native = agent.is_session_id(id);
    if !(native || page.chat.terminal && canvas_model::agent::is_session_id(id)) || app.doc.group(&page.group).is_none() || app.doc.nodes.iter().any(|n| n.id == *id || n.agent_session.as_ref() == Some(id)) { return; }
    let (_, (x, y)) = app.slot_or_overflow(&page.group);
    app.doc.nodes.push(Node {
        id: id.clone(), kind: NodeKind::Session, name: format!("Factory lead · {}", page.name), x, y,
        cwd: Some(page.folder.clone()), parent: None, agent_key: None, source: Some("factory-lead".into()),
        command: None, fresh: !native, automation: None, synced_name: None, reviewed_ms: None, mcp_off: None,
        passive: None, no_messages: true, agent: Some(agent.id().into()), agent_session: native.then(|| id.clone()),
        last_used_ms: None, accessed_ms: None, stacked: false, model: Some(page.chat.model.clone()).filter(|s| !s.is_empty()), subagents_shown: None,
        unplaced: false, hidden: false, placement: None,
    });
    app.mark_dirty();
}

/// The service's clock now (Unix ms).
pub fn now(app: &App) -> u64 {
    app.works.service_now()
}

pub fn condition(app: &App) -> Condition {
    condition_at(app, Instant::now())
}

pub(crate) fn condition_at(app: &App, at: Instant) -> Condition {
    let works = &app.works;
    if app.demo {
        return Condition::Shown;
    }
    if !app.connected {
        return Condition::Offline { since_ms: works.link.lost.unwrap_or_else(|| now(app)), stopped: app.service_stopped };
    }
    match &works.page {
        Some(page) if !works.link.before && works.link.elsewhere.is_none() => {
            if page.factories.is_empty() { Condition::NoFactory } else { Condition::Shown }
        }
        _ if let Some(since_ms) = works.link.elsewhere.filter(|_| !works.link.before && (works.page.is_some() || works.link.waiting.is_none_or(|since| at.saturating_duration_since(since) >= SILENT))) => {
            Condition::Elsewhere { since_ms }
        }
        _ if works.link.waiting.is_some_and(|since| at.saturating_duration_since(since) >= SILENT) => Condition::OldService,
        _ => Condition::Waiting,
    }
}

/// Follows the connection: when it went away, and since when a new one is
/// silent.
pub(crate) fn tick(app: &mut App) {
    if app.demo && app.works.page.is_none() {
        // The demo canvas has its own factories, with a clock that stands.
        app.works.page = Some(super::demo::page());
        app.works.freeze(super::demo::NOW);
        app.side_rows_key = 0;
        app.needs_draw = true;
    }
    if !app.connected {
        if app.works.link.lost.is_none() {
            app.works.link.lost = Some(now(app));
            app.works.link.before = true;
        }
        app.works.link.waiting = None;
    } else {
        app.works.link.lost = None;
        if (app.works.page.is_none() || app.works.link.before) && app.works.link.waiting.is_none() {
            app.works.link.waiting = Some(Instant::now());
        }
    }
    super::send::tick(app, Instant::now());
    let condition = condition(app);
    if app.works.link.shown.replace(condition) != Some(condition) && app.space == Space::Works {
        app.needs_draw = true;
    }
}

/// The page is the service's word of now (each factory's own news aside).
pub(crate) fn is_now(app: &App) -> bool {
    matches!(condition(app), Condition::Shown | Condition::NoFactory)
}

/// The factory shown: the one chosen; the first only while none was. One
/// that went away is never another one's page ([`bind`]).
pub fn current(app: &App) -> Option<&FactoryPage> {
    let page = app.works.page.as_ref()?;
    if app.works.factory.is_empty() { page.factories.first() } else { page.factories.iter().find(|f| f.id == app.works.factory) }
}

/// After a new page: the factory shown stays the one shown, wherever it
/// stands now. When it went away, that is said, what was written for it goes
/// nowhere else, and the first one shows. `name`: of the one shown before.
fn bind(app: &mut App, name: Option<String>) {
    let ids: Vec<String> = app.works.page.iter().flat_map(|p| &p.factories).map(|f| f.id.clone()).collect();
    let open = app.modals.len();
    app.modals.retain(|m| !matches!(m, crate::dialogs::Modal::Works(d) if d.factory().is_some_and(|f| !ids.iter().any(|i| i == f))));
    let closed = app.modals.len() < open;
    let gone = !app.works.factory.is_empty() && !ids.contains(&app.works.factory);
    if gone && (closed || app.space == Space::Works) && name.is_some() {
        let what = name.unwrap_or_default();
        app.notify(format!("{what} is not on this canvas any more.{}", if closed { " Nothing was sent." } else { "" }), true);
    }
    let Some(first) = ids.first().cloned() else { return };
    if gone {
        super::open(app, crate::spaces::NavTarget::Works { factory: first, screen: super::Screen::Overview, item: String::new() });
    } else if app.works.factory.is_empty() {
        app.works.factory = first;
    }
}

/// Why the page as a whole is not of now, and what to do (`None`: the
/// factory's own words say how new it is).
pub(crate) fn trouble(app: &App, _page: &FactoryPage) -> Option<(String, String)> {
    let age = |since: u64| format_age(since, now(app));
    Some(match condition(app) {
        Condition::Offline { since_ms, stopped: true } => ("◌ The service is stopped.".into(), format!("▶ Start service is in the toolbar. This is from {} ago.", age(since_ms))),
        Condition::Offline { since_ms, .. } => (format!("◌ No connection. This is from {} ago.", age(since_ms)), String::new()),
        Condition::Elsewhere { since_ms } => ("◌ The service shows another canvas.".into(), format!("Another window opened it. This is from {} ago.", age(since_ms))),
        Condition::Waiting => ("◌ Waiting for the service…".into(), "This is from before the connection.".into()),
        Condition::OldService => ("This service has no factory page.".into(), "Update it: toolbar, ⟳ Update service.".into()),
        Condition::NoFactory | Condition::Shown => return None,
    })
}

/// The heading over what is not of now.
pub(crate) fn said(app: &App, page: &FactoryPage) -> String {
    let since = match (condition(app), calm::news(page, now(app))) {
        (_, calm::News::Old { since_ms } | calm::News::Late { since_ms }) => since_ms,
        (Condition::Offline { since_ms, .. } | Condition::Elsewhere { since_ms }, calm::News::Fresh) => now(app).saturating_sub(since_ms),
        _ => return "WHAT IT SAID LAST".into(),
    };
    format!("WHAT IT SAID {} AGO", format_age(0, since))
}
