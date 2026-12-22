//! What the window knows of the factories: the page the service sent last,
//! the service's clock, and whether the page is of now.

use std::time::{Duration, Instant};

use canvas_model::works::{FactoryPage, Msg};

use crate::app::App;
use crate::spaces::Space;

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
    match serde_json::from_str(json) {
        // The page of another canvas says nothing about this window's.
        Ok(Msg::Page(page)) if page.canvas != app.doc.canvas_id.as_deref().unwrap_or_default() => return,
        Ok(Msg::Page(page)) => {
            app.works.page = Some(page);
            app.works.arrived = Some(Instant::now());
            app.works.link = Link { shown: app.works.link.shown, ..Link::default() };
        }
        // Answers are for requests, and this window sends none yet.
        Ok(Msg::Answer { .. } | Msg::Unknown) | Err(_) => return,
    }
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
