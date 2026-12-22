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
    Shown,
}

/// A message of the service; one this version cannot read changes nothing.
pub fn on_works(app: &mut App, json: &str) {
    if app.demo {
        return;
    }
    match serde_json::from_str(json) {
        // The page of another canvas says nothing about this window's.
        Ok(Msg::Page(page)) if page.canvas != app.doc.canvas_id.as_deref().unwrap_or_default() => return,
        Ok(Msg::Page(page)) => {
            super::send::note_move(app, &page);
            super::send::settled(app);
            if app.works.page.as_ref().is_none_or(|old| old.factories != page.factories) {
                // The buttons may stand somewhere else now.
                app.works.button = None;
            }
            app.works.page = Some(page);
            super::pages::forget(app);
            app.works.arrived = Some(Instant::now());
            app.works.link = Link { shown: app.works.link.shown, ..Link::default() };
        }
        Ok(Msg::Answer { request, ok, message }) => super::send::on_answer(app, &request, ok, &message),
        Ok(Msg::Unknown) | Err(_) => return,
    }
    // The Reports view shows the questions too.
    app.side_rows_key = 0;
    app.needs_draw = true;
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
        Some(page) if !works.link.before => {
            if page.factories.is_empty() { Condition::NoFactory } else { Condition::Shown }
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

/// The factory shown: the one chosen, else the first.
pub fn current(app: &App) -> Option<&FactoryPage> {
    let page = app.works.page.as_ref()?;
    page.factories.iter().find(|f| f.id == app.works.factory).or_else(|| page.factories.first())
}

/// Why the page as a whole is not of now, and what to do (`None`: the
/// factory's own words say how new it is).
pub(crate) fn trouble(app: &App, _page: &FactoryPage) -> Option<(String, String)> {
    let age = |since: u64| format_age(since, now(app));
    Some(match condition(app) {
        Condition::Offline { since_ms, stopped: true } => ("◌ The service is stopped.".into(), format!("▶ Start service is in the toolbar. This is from {} ago.", age(since_ms))),
        Condition::Offline { since_ms, .. } => (format!("◌ No connection. This is from {} ago.", age(since_ms)), String::new()),
        Condition::Waiting => ("◌ Waiting for the service…".into(), "This is from before the connection.".into()),
        Condition::OldService => ("This service has no factory page.".into(), "Update it: toolbar, ⟳ Update service.".into()),
        Condition::NoFactory | Condition::Shown => return None,
    })
}

/// The heading over what is not of now.
pub(crate) fn said(app: &App, page: &FactoryPage) -> String {
    let since = match (condition(app), calm::news(page, now(app))) {
        (_, calm::News::Old { since_ms } | calm::News::Late { since_ms }) => since_ms,
        (Condition::Offline { since_ms, .. }, calm::News::Fresh) => now(app).saturating_sub(since_ms),
        _ => return "WHAT IT SAID LAST".into(),
    };
    format!("WHAT IT SAID {} AGO", format_age(0, since))
}
