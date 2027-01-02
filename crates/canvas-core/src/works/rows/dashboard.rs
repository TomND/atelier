//! The window's version of the Factory rows. Only application markup goes in
//! this document. A link indexes the exact actions of one frame; its text,
//! the URL and the documents of tiles never supply commands.

use std::fmt::Write;
use std::ops::Range;
use std::sync::Arc;

use canvas_model::works::{FactoryPage, TileBody};
use super::{Action, Rows, Span, clean};
use crate::app::{App, Focus};
use crate::paint::{ACCENT, ATTENTION, GRAY, MUTED, NEGATIVE, POSITIVE, TEXT};
use crate::spaces::Space;
use crate::view::{HtmlOrigin, HtmlPane, HtmlSource};
use crate::works::{Screen, data, health, loops, main_rows, overview, pages, tell};

const URL: &str = "https://factory.canvas.invalid/";
mod inputs;
mod composition;
mod reading;
pub(in crate::works) use reading::load_reading_report;

#[derive(Clone, Debug, PartialEq)]
struct Frame {
    factory: String,
    screen: Screen,
    body: String,
    actions: Vec<Action>,
}

#[derive(Clone, Debug)]
pub(in crate::works) struct Dashboard {
    token: String,
    frame: Frame,
    html: Arc<String>,
    inputs: Option<inputs::Stamp>,
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Offline, deliberately without active links.
pub fn preview_html(app: &App) -> String {
    render(app, None).document()
}

fn available(app: &App) -> bool {
    app.space == Space::Works && !crate::works::lead::full(app) && pages::web(app) && app.modals.is_empty() && !app.works.native
        && app.layout.factory_page.unwrap_or(app.layout.canvas).height >= 8 && app.layout.factory_page.unwrap_or(app.layout.canvas).width >= 32 && app.layout.html_pane.is_none()
}

/// Called by the GUI after the cell fallback is ready. Keep the same document
/// (including its scroll position) across repaints and unchanged service ticks.
pub fn dashboard_pane(app: &mut App) -> Option<HtmlPane> {
    if !available(app) {
        app.works.dashboard = None;
        return None;
    }
    let mut rect = app.layout.factory_page.unwrap_or(app.layout.canvas);
    if crate::works::lead::panel(app).is_none() { rect.height -= tell::height(app, rect); }
    let inputs = inputs::stamp(app);
    if inputs.is_some() && let Some(d) = &app.works.dashboard && inputs == d.inputs {
        return Some(HtmlPane { rect, id: format!("dashboard/{}", d.token), origin: HtmlOrigin::Dashboard, source: HtmlSource::Document(d.html.clone()) });
    }
    let mut token = app.works.dashboard.as_ref().map(|d| d.token.clone()).unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let mut frame = render(app, Some(&token));
    if app.works.dashboard.as_ref().is_none_or(|d| d.frame != frame) {
        if app.works.dashboard.is_some() {
            let next = uuid::Uuid::new_v4().to_string();
            frame.body = frame.body.replace(&format!("href='{URL}{token}/"), &format!("href='{URL}{next}/"))
                .replacen(&format!("data-frame='{token}'"), &format!("data-frame='{next}'"), 1);
            token = next;
        }
        let html = Arc::new(frame.document());
        if html.len() > 960_000 {
            app.works.dashboard = None;
            return None;
        }
        app.works.dashboard = Some(Dashboard { token, frame, html, inputs });
    } else if let Some(d) = &mut app.works.dashboard {
        d.inputs = inputs;
    }
    let d = app.works.dashboard.as_ref()?;
    Some(HtmlPane { rect, id: format!("dashboard/{}", d.token), origin: HtmlOrigin::Dashboard, source: HtmlSource::Document(d.html.clone()) })
}

/// Consume a frame before dispatch. A delayed second click cannot act on a
/// replacement question, even between a service update and the next paint.
pub fn dashboard_link(app: &mut App, url: &str) {
    if !available(app) { return; }
    let Some(d) = app.works.dashboard.as_ref() else { return };
    let Some((token, index)) = url.strip_prefix(URL).and_then(|s| s.split_once('/')) else { return };
    if token != d.token || render(app, Some(token)) != d.frame { return; }
    let (index, range) = index.split_once("?range=").map_or((index,None),|(i,r)|(i,Some(r)));
    let (index, quote) = index.split_once("?quote=").map_or((index, None), |(i, q)| (i, Some(q)));
    let Some(mut action) = index.parse::<usize>().ok().and_then(|i| d.frame.actions.get(i)).cloned() else { return };
    if let Some(range) = range {
        let Action::Discuss { context:prefix, .. } = &mut action else { return };
        let Some(context) = reading::passage(app,range) else { return };
        prefix.push_str(&context);
    }
    if quote.is_some() && action != Action::AskLead { return; }
    app.works.dashboard = None;
    app.works.button = None;
    app.works.tell.active = false;
    app.set_focus(Focus::Canvas);
    let tile = matches!(&action, Action::Show { screen: Screen::Overview, item, .. } if item.starts_with("tile:"));
    crate::works::run(app, action);
    if let Some(encoded) = quote.filter(|s| s.len() <= 12_000) {
        let words = canvas_model::reports::clean_line(&percent_encoding::percent_decode_str(encoded).decode_utf8_lossy(), 850);
        if !words.is_empty() { tell::text(app, &format!("\nQuote (data): “{words}”\n")); }
    }
    if tile {
        app.works.native = true;
        app.works.working = true;
    }
}

struct Writer<'a> {
    app: &'a App,
    page: Option<&'a FactoryPage>,
    token: Option<&'a str>,
    frame: Frame,
}

impl Frame {
    fn document(&self) -> String {
        format!(r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="{}"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Factory</title><style>{}</style></head><body>{}</body></html>"#,
            canvas_model::report_html::CSP, include_str!("dashboard.css"), self.body)
    }
}

fn render(app: &App, token: Option<&str>) -> Frame {
    let page = data::current(app).filter(|_| data::condition(app) != data::Condition::NoFactory);
    let screen = app.works.screen;
    let calm = screen == Screen::Overview && !app.works.working;
    let legacy = app.works.chat_open && crate::works::lead::id(app).is_none();
    let class = if legacy && app.works.chat_side { "with-lead" } else if legacy { "chat" } else if calm { "brief" } else if screen == Screen::Overview { "working" } else { "detail" };
    let frame = Frame { factory: page.map(|p| p.id.clone()).unwrap_or_default(), screen, body: format!("<main class='{class}' data-screen='{}' data-frame='{}'>", screen.key(), token.unwrap_or_default()), actions: Vec::new() };
    let mut w = Writer { app, page, token, frame };
    let reading = page.filter(|_|token.is_some() && !app.works.reading.is_empty() && (!app.works.chat_open || app.works.chat_side) && data::condition(app) == data::Condition::Shown);
    if reading.is_some() {
        w.frame.body.push_str("<div id='reading'></div>");
    } else if token.is_some() && page.is_some() && data::condition(app) == data::Condition::Shown {
        let activity = w.link(&Action::Reading("activity".into()));
        let split = w.link(&Action::Split(w.frame.factory.clone()));
        let label = if app.works.split { "Close split" } else { "Beside canvas" };
        let _ = write!(w.frame.body, "<nav class='factory-links'><a{activity}>Activity →</a><a{split}>{label}</a></nav>");
    }
    if let Some(p) = page.filter(|p| p.layout.version == 1 && !p.layout.accent.is_empty()) {
        let css = format!(":root {{ --accent: {}; }}", p.layout.accent);
        if let Ok(color) = canvas_model::works::layout::accent(&css) {
            let _ = write!(w.frame.body, "<style>main{{--blue:{color}}}</style>");
        }
    }
    if token.is_none() { w.frame.body.push_str("<small>Preview: no live data</small>"); }
    if let Some(page) = page && screen != Screen::Overview && reading.is_none() {
        let href = w.link(&overview::show(Screen::Overview, ""));
        let title = if screen == Screen::Outbox { "Reports".into() } else { screen.name(page) };
        let _ = write!(w.frame.body, "<nav><a{href}>← {}</a> / {}</nav>", escape(&clean(&page.name)), escape(&clean(&title)));
    }
    // Width is a typesetting budget. CSS stacks the columns on small screens.
    if legacy && let Some(page) = page {
        let start = w.frame.body.len();
        w.frame.body.push_str("<aside class='chat' aria-label='Factory lead'>");
        let (head, _) = tell::conversation(app, page, 100);
        for i in 0..head.len() { w.line(&head, i, 0..head.width); }
        if page.chat.turns.is_empty() { w.frame.body.push_str("<p>Ask about a goal, a wait or the next decision. Sending starts a metered turn.</p>"); }
        for (i, turn) in page.chat.turns.iter().rev().enumerate() {
            if !tell::matches(turn, &app.works.chat_search) { continue; }
            let _ = write!(w.frame.body, "<h2>You · {}</h2><p>{}</p><h3>Factory lead</h3>", escape(&turn.topic), escape(&turn.text));
            for action in &turn.actions { let _ = write!(w.frame.body, "<p class='receipt'>{}</p>", escape(action)); }
            let answer = if i == 0 && turn.answer.is_empty() { &page.chat.partial } else { &turn.answer };
            w.markdown(answer);
        }
        w.frame.body.push_str("</aside>");
        w.end_part(start);
        if !app.works.chat_side {
            w.frame.body.push_str("</main>");
            return w.frame;
        }
    }
    if let Some(page) = reading {
        w.reading(page, &app.works.reading);
        return w.frame;
    }
    if token.is_some() && let Some(p) = page {
        let key = if screen == Screen::Overview && !calm { "working" } else { screen.key() };
        w.composition(p, key);
    }
    if calm && token.is_some() && let Some(page) = page.filter(|p| p.source != canvas_model::works::PageSource::Group) {
        inputs::write(&mut w, page);
        w.frame.body.push_str("</main>");
        return w.frame;
    }
    let rows = main_rows(app, if calm { 120 } else { 216 });
    let mut y = 0;
    while y < rows.len() {
        let part = w.frame.body.len();
        if token.is_some() && screen == Screen::Queue && rows.headings.iter().any(|(at, title)| *at == y && title.starts_with("ON HOLD"))
            && let Some((waiting, _)) = rows.headings.iter().find(|(at, title)| *at > y && title.starts_with("WAITING,"))
        {
            w.queue_columns(&rows, y, *waiting);
            w.end_part(part);
            break;
        }
        if let Some((range, index)) = rows.panels.iter().find(|(r, _)| r.start == y)
            && let Some(page) = page && let Some(panel) = page.layout.panels.get(*index)
        {
            let body = if panel.error.is_empty() {
                canvas_model::works::layout::panel_body(&panel.content, page, true).unwrap_or_else(|why| escape(&why))
            } else { format!("! {}", escape(&panel.error)) };
            let _ = write!(w.frame.body, "<article><small>FROM THIS FACTORY</small><h3>{}</h3>{body}</article>", escape(&clean(&panel.title)));
            y = range.end;
            w.end_part(part);
            continue;
        }
        if let Some(strip) = rows.strip.as_ref().filter(|r| r.start == y) {
            if screen == Screen::Health && token.is_some() {
                let end = rows.rule_at.iter().map(|(_, start, _)| *start).filter(|start| *start >= strip.end).min().unwrap_or(strip.end);
                for i in strip.end..end { w.line(&rows, i, 0..rows.width); }
                if let Some(page) = page && page.wrong_total == 0 && page.gaps.is_empty() && canvas_model::works::calm::went_wrong(page).is_empty() {
                    w.frame.body.push_str("<div class='row empty'>Went wrong: nothing reported.</div>");
                }
                w.strip();
                y = end;
                w.end_part(part);
                continue;
            }
            w.strip();
            y = strip.end;
            w.end_part(part);
            continue;
        }
        let mut edges: Vec<_> = rows.rule_at.iter().filter(|(_, start, end)| *start == y && *end > y).collect();
        if !edges.is_empty() {
            edges.sort_by_key(|r| r.0);
            let end = edges.iter().map(|r| r.2).max().unwrap_or(y + 1);
            w.frame.body.push_str("<div class='grid'>");
            let mut x = 0;
            for edge in edges.iter().map(|r| r.0).chain([rows.width]) {
                w.frame.body.push_str("<section>");
                if screen == Screen::Rules && x == 0 {
                    w.frame.body.push_str("<p class='guidance'>The service checks permissions. Agents read guidance from the listed files.</p>");
                }
                for i in y..end { w.line(&rows, i, x..edge); }
                w.frame.body.push_str("</section>");
                x = edge;
            }
            w.frame.body.push_str("</div>");
            y = end;
            w.end_part(part);
            continue;
        }
        if screen == Screen::Overview && rows.places.iter().any(|p| p.top == y && p.id.starts_with("tile:")) {
            let mut end = y;
            w.frame.body.push_str("<div class='tiles'>");
            for p in rows.places.iter().filter(|p| p.top >= y && p.id.starts_with("tile:")) {
                if p.top > end { break; }
                w.tile(&rows, p);
                end = end.max(p.bottom);
            }
            w.frame.body.push_str("</div>");
            y = end.max(y + 1);
            w.end_part(part);
            continue;
        }
        w.line(&rows, y, 0..rows.width);
        w.end_part(part);
        y += 1;
    }
    if screen == Screen::Queue && token.is_some() && let Some(page) = page {
        let entries = crate::works::queue::windowed(app, page);
        if !entries.is_empty() {
            let start = w.frame.body.len();
            let first = w.frame.actions.len();
            let mut names = Vec::with_capacity(entries.len());
            for (id, title) in entries {
                w.frame.actions.push(overview::show(Screen::Queue, &format!("step:{id}")));
                names.push(title);
            }
            let names = serde_json::to_string(&names).unwrap_or_default();
            let _ = write!(w.frame.body, "<section data-window='{first}'><h2>Browse the full list</h2><div class='viewport' role='list' aria-label='Queue items' tabindex='0'></div><template>{}</template></section>", escape(&names));
            w.end_part(start);
        }
    }
    w.frame.body.push_str("</main>");
    w.frame
}

impl Writer<'_> {
    fn queue_columns(&mut self, rows: &Rows, held: usize, waiting: usize) {
        self.frame.body.push_str("<div class='grid queue-order'>");
        for (range, label) in [(waiting..rows.len(), "Waiting"), (held..waiting, "On hold")] {
            let _ = write!(self.frame.body, "<section aria-label='{label}'>");
            for i in range {
                if rows.lines[i].spans.iter().any(|s| s.text == "Select a todo to move it or to hold it.") {
                    if self.page.is_some_and(|p| p.chat.terminal) { self.frame.body.push_str("<div class='row'><span class='muted'>Select a step to discuss its place with the lead.</span></div>"); }
                    continue;
                }
                self.line(rows, i, 0..rows.width);
            }
            self.frame.body.push_str("</section>");
        }
        self.frame.body.push_str("</div>");
    }

    /// Only app-created destinations can enter the dashboard bridge.
    fn markdown(&mut self, text: &str) {
        use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd, html};
        let mut link = false;
        let mut body = String::new();
        let events = Parser::new_ext(text, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH).filter_map(|event| Some(match event {
            Event::Html(s) | Event::InlineHtml(s) => Event::Text(s),
            Event::Start(Tag::Image { .. }) | Event::End(TagEnd::Image) => return None,
            Event::Start(Tag::Link { dest_url, .. }) => {
                link = false;
                let (kind, id) = dest_url.split_once(':')?;
                if id.is_empty() || id.len() > 160 { return None; }
                let action = match kind {
                    "todo" => Action::GoTasks(id.into()),
                    "run" => Action::ViewRun(id.into()),
                    "need" if self.page?.need(id).is_some() => overview::show(Screen::Needs, id),
                    _ => return None,
                };
                link = true;
                Event::InlineHtml(format!("<a{}>", self.link(&action)).into())
            }
            Event::End(TagEnd::Link) if link => Event::InlineHtml("</a>".into()),
            Event::End(TagEnd::Link) => return None,
            other => other,
        }));
        html::push_html(&mut body, events);
        self.frame.body.push_str(&body);
    }

    fn end_part(&mut self, start: usize) {
        if self.token.is_some() && self.frame.body.len() > start {
            // The overview replaces the ordinary header. Keep thread links beside
            // its host, outside the content it redraws on filter and tab changes.
            if self.frame.screen == Screen::Overview && self.page.is_some_and(|p| p.chat.terminal)
                && self.frame.body[start..].contains("<template data-overview>")
            {
                let ask = self.link(&Action::AskLead);
                let threads = self.link(&Action::Threads);
                let new = self.link(&Action::NewThread(false));
                self.frame.body.insert_str(start, &format!("<div class='row lead-entry overview-threads'><span class='actions'><a class='btn primary ask-lead'{ask}>Talk about this</a><a class='btn'{threads}>Threads</a><a class='btn'{new}>+ New thread</a></span></div>"));
            }
            self.frame.body.insert_str(start, "<!--part--><div class='part'>");
            self.frame.body.push_str("</div>");
        }
    }

    fn line(&mut self, rows: &Rows, y: usize, range: Range<u16>) {
        let line = &rows.lines[y];
        let mut spans: Vec<_> = line.spans.iter().filter(|s| range.contains(&s.x) && !s.text.trim().is_empty()).collect();
        if spans.is_empty() { return; }
        spans.sort_by_key(|s| s.x);
        let heading = line.labels.iter().any(|x| range.contains(x));
        let place = rows.places.iter().find(|p| p.top == y && range.contains(&p.x));
        let selected = self.app.works.selected.get(&self.frame.screen);
        let current = place.is_some_and(|p| Some(&p.id) == selected || (selected.is_none() && self.page.is_some_and(|page| match self.frame.screen {
            Screen::Needs => crate::works::needs::selected(self.app, page) == p.id,
            Screen::Goals => crate::works::goals::selected(self.app, page).is_some_and(|goal| goal.id == p.id),
            Screen::Loops => loops::selected(self.app, page).is_some_and(|one| one.id == p.id),
            _ => false,
        })));
        let class = if y == 0 { "top" } else if heading { "label" }
            else if self.frame.screen == Screen::Needs && spans.iter().any(|s| s.text.starts_with("Why you:") || s.text.starts_with("If you do nothing:")) { "row context" }
            else if current { "item chosen" }
            else if place.is_some() { "item" }
            else if y == 2 && self.frame.screen == Screen::Overview && !self.app.works.working && !self.app.works.chat_open { "headline" }
            else { "row" };
        let tag = if heading { "h2" } else if y == 0 { "header" } else { "div" };
        let reading = self.token.is_some() && self.page.is_some_and(|p| p.chat.terminal);
        let lead = reading && line.targets.iter().any(|t| range.contains(&t.x) && t.action == Action::AskLead);
        let extra = if lead { " lead-entry" } else { "" };
        let _ = write!(self.frame.body, "<{tag} class='{class}{extra}'>");
        let mut end = range.start;
        let mut group = false;
        for s in spans {
            let target = line.targets.iter().find(|t| s.x >= t.x && s.x - t.x < t.w);
            // Keep the options as evidence, without registering a decision in the frame.
            if reading && let Some(t) = target {
                match &t.action {
                    Action::Answer { .. } | Action::AnswerLines { .. } | Action::Propose { .. } => {
                        let _ = write!(self.frame.body, "<span class='choice'>{}</span>", escape(s.text.trim_matches(['[', ']']).trim()));
                        continue;
                    }
                    Action::AskBack(_) | Action::NeedNote(_) | Action::Reopen(_) | Action::Good(_) | Action::NotRight(_)
                    | Action::GoodAsk(_) | Action::GoodMany { .. } | Action::StartRound | Action::AddNote(_) | Action::EndRound(_)
                    | Action::Undo(_) | Action::Loop { .. } | Action::LoopFeedback(_) | Action::NewGoal | Action::PinTile { .. }
                    | Action::Control(_) | Action::Send(_) | Action::Grant { .. } | Action::TakeOver | Action::EndStanding(_)
                    | Action::QueueAsk { .. } | Action::QueueMany { .. } | Action::BudgetAsk(_) | Action::ClaimAsk(_)
                    | Action::DisconnectAsk | Action::MarkRead(_) | Action::TellStart(_) => continue,
                    _ => {}
                }
            }
            let button = target.is_some_and(|t| t.button || matches!(t.action, Action::View { .. }));
            let href = target.map(|t| match &t.action {
                Action::OpenReport(id) => self.link(&Action::Reading(format!("report:{id}"))),
                a => self.link(a),
            }).unwrap_or_default();
            if button && !group {
                self.frame.body.push_str("<span class='actions'>");
                group = true;
            }
            let node = if target.is_some() { "a" } else if y == 0 && end == range.start { "h1" } else { "span" };
            let right = if s.x > end + 4 && end > range.start { " right" } else { "" };
            let style = if target.is_some_and(|t| t.action == Action::AskLead) { "btn primary ask-lead" }
                else if button { if s.style.fg == Some(ACCENT) { "btn primary" } else { "btn" } } else { tone(s) };
            let text = if button { s.text.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(&s.text).trim() } else { &s.text };
            let text = if lead && target.is_some_and(|t| t.action == Action::AskLead) { "Talk about this" } else { text };
            let reports;
            let text = match (self.frame.screen, y, heading, text) {
                (Screen::Outbox, 0, _, "Outbox") => "Reports",
                (Screen::Overview, _, true, _) if self.token.is_some() && text.starts_with("OUTBOX") => {
                    reports = text.replacen("OUTBOX", "REPORTS", 1);
                    &reports
                }
                _ => text,
            };
            let _ = write!(self.frame.body, "<{node} class='{style}{right}'{href}>{}</{node}>", escape(text));
            end = s.x + super::text_width(&s.text) as u16;
        }
        if group { self.frame.body.push_str("</span>"); }
        if y == 0 && self.frame.screen == Screen::Round && let Some(page) = self.page
            && let Some(round) = page.rounds.iter().max_by_key(|r| r.started_ms)
        {
            let build = clean(&round.build);
            let _ = write!(self.frame.body, "<small>Original build: {}</small>", if build.is_empty() { "not recorded".into() } else { escape(&build) });
        }
        if reading && self.frame.screen == Screen::Round && let (Some(p), Some(page)) = (place, self.page)
            && page.rounds.iter().flat_map(|round| &round.notes).any(|n| n.id == p.id && n.state == canvas_model::works::NoteState::Ready && n.try_it.trim().is_empty())
        {
            self.frame.body.push_str("<span class='attention'>? No test instructions yet.</span>");
        }
        if let Some(p) = place && let Some(page) = self.page && let Some(key) = reading::key_for(page, &p.id) {
            let href = self.link(&Action::Reading(key));
            let _ = write!(self.frame.body, "<a{href}>Details →</a>");
        }
        let _ = write!(self.frame.body, "</{tag}>");
        if let (Some(id), Some(page)) = (place.and_then(|p| p.id.strip_prefix("request:")), self.page)
            && let Some(r) = page.requests.iter().find(|r| r.id == id && r.of > 0)
        {
            let _ = write!(self.frame.body, "<progress aria-label='Steps completed' value='{}' max='{}'></progress>", r.done, r.of);
        }
        if heading && self.frame.screen == Screen::Loops && line.spans.iter().any(|s| range.contains(&s.x) && s.text == "MEASURES")
            && let Some(l) = self.page.and_then(|p| loops::selected(self.app, p))
        {
            chart(&mut self.frame.body, &l.numbers, l.limit);
        }
    }

    fn tile(&mut self, rows: &Rows, p: &super::Place) {
        let Some(tile) = self.page.and_then(|page| page.tiles.iter().find(|t| p.id.strip_prefix("tile:") == Some(&t.id))) else { return };
        let _ = write!(self.frame.body, "<article><small>FROM THIS FACTORY</small><h3>{}</h3>", escape(&clean(&tile.title)));
        if tile.error.is_empty() {
            match &tile.body {
                TileBody::Graph { values, limit, .. } => chart(&mut self.frame.body, values, *limit),
                TileBody::Progress { done, of, .. } if of.is_finite() && *of > 0.0 && done.is_finite() => {
                    let _ = write!(self.frame.body, "<progress aria-label='Progress' value='{done}' max='{of}'></progress>");
                }
                TileBody::Page | TileBody::Pictures { .. } => {
                    let href = self.link(&crate::works::overview::show(Screen::Overview, &p.id));
                    let _ = write!(self.frame.body, "<a class='btn'{href}>Open in its frame</a>");
                }
                _ => {}
            }
        }
        for y in p.top + 1..p.bottom - 1 {
            self.line(rows, y, p.x + 2..p.x + p.w - 2);
        }
        if let Some(foot) = rows.lines[p.bottom - 1].spans.iter().find(|s| s.x == p.x + 1) {
            let _ = write!(self.frame.body, "<small>{}</small>", escape(foot.text.trim_matches(['└', '┘', '─', ' '])));
        }
        self.frame.body.push_str("</article>");
    }

    fn link(&mut self, action: &Action) -> String {
        let Some(token) = self.token else { return String::new() };
        let i = self.frame.actions.len();
        self.frame.actions.push(action.clone());
        format!(" href='{URL}{token}/{i}'")
    }

    fn strip(&mut self) {
        let Some(page) = self.page else { return };
        self.frame.body.push_str("<div class='strip'>");
        if self.frame.screen == Screen::Health {
            for (name, state, note) in health::chain(page, data::now(self.app)) {
                let (glyph, word) = health::mark(state);
                let _ = write!(self.frame.body, "<div><b>{}</b><strong>{glyph} {word}</strong><small>{}</small></div>", escape(&name), escape(&note));
            }
        } else {
            for (index, s) in page.stages.iter().enumerate() {
                let (run, rest) = overview::stage_counts(s);
                let (class, mark) = if s.full { ("hot", " ◆ full") } else { ("", "") };
                let _ = write!(self.frame.body, "<details class='{class}'><summary><b>{}{mark}</b><strong>{}</strong><small>{rest}</small></summary>", escape(&clean(&s.name)), if run.is_empty() { "0 run" } else { &run });
                let here = |stage: &str| !stage.is_empty() && (stage == s.name || stage == s.id);
                let mut found = false;
                for r in page.runs.iter().filter(|r| here(&r.stage)) {
                    let href = self.link(&Action::ViewRun(r.id.clone()));
                    let _ = write!(self.frame.body, "<p>{} <a{href}>{}</a> · {}</p>", r.live_state().glyph(), escape(&clean(&r.title)), escape(&clean(&r.agent)));
                    found = true;
                }
                for request in page.requests.iter().filter(|r| here(&r.stage)) {
                    let _ = write!(self.frame.body, "<p>{} {}</p>", request.state.glyph(), escape(&clean(&request.title)));
                    found = true;
                }
                if !found { self.frame.body.push_str("<p>No individual runs or requests listed.</p>"); }
                let href = self.link(&Action::Stage(index));
                let _ = write!(self.frame.body, "<a{href}>Open details</a></details>");
            }
        }
        self.frame.body.push_str("</div>");
    }
}

fn tone(span: &Span) -> &'static str {
    match span.style.fg {
        Some(ATTENTION) => "attention",
        Some(NEGATIVE) => "bad",
        Some(POSITIVE) => "good",
        Some(ACCENT) => "accent",
        Some(GRAY | MUTED) => "muted",
        Some(TEXT) if span.style.add_modifier.contains(super::Modifier::BOLD) => "strong",
        _ => "plain",
    }
}

fn chart(out: &mut String, values: &[f64], limit: Option<f64>) {
    let values: Vec<_> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if values.is_empty() { return; }
    let limit = limit.filter(|l| l.is_finite());
    let (lo, hi) = values.iter().copied().chain(limit).fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(v), b.max(v)));
    let y = |v: f64| if hi > lo && (hi - lo).is_finite() { 74.0 - (v - lo) / (hi - lo) * 68.0 } else { 40.0 };
    out.push_str("<svg viewBox='0 0 320 80' role='img' aria-label='Measurements, newest at right'>");
    if let Some(limit) = limit {
        let _ = write!(out, "<path d='M0 {:.2}h320' stroke='#ffb000' stroke-dasharray='5 4'/>", y(limit));
    }
    out.push_str("<polyline fill='none' stroke='#56b4e9' stroke-width='2.5' points='");
    for (i, v) in values.iter().enumerate() {
        let _ = write!(out, "{:.2},{:.2} ", 4.0 + 312.0 * i as f64 / (values.len() - 1).max(1) as f64, y(*v));
    }
    let _ = write!(out, "'/></svg><small>Range {} – {}</small>", loops::number(lo), loops::number(hi));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::{demo, tests::{screen, shown}};

    #[test]
    fn the_overview_keeps_thread_links_outside_the_redrawn_host() {
        let mut page = demo::paint_app();
        page.chat.terminal = true;
        let (app, _) = shown(vec![page]);
        let frame = Frame { factory: String::new(), screen: Screen::Overview, body: "<div class='factory-overview'></div><template data-overview></template>".into(), actions: Vec::new() };
        let mut w = Writer { app: &app, page: data::current(&app), token: Some("test"), frame };
        w.end_part(0);
        assert!(w.frame.body.find("Talk about this").unwrap() < w.frame.body.find("factory-overview").unwrap());
        assert_eq!(w.frame.actions, [Action::AskLead, Action::Threads, Action::NewThread(false)]);
    }

    #[test]
    fn factory_reading_keeps_choices_and_stop_but_has_no_order_links() {
        let mut page = demo::paint_app();
        page.chat.terminal = true;
        page.rounds[0].notes[0].try_it.clear();
        let (mut app, _) = shown(vec![page]);
        for view in Screen::ALL {
            app.works.screen = view;
            app.works.working = true;
            let frame = render(&app, Some("test"));
            assert!(frame.actions.contains(&Action::AskLead), "{view:?}");
            assert!(!frame.actions.iter().any(|a| matches!(a, Action::Answer { .. } | Action::Control(_) | Action::Good(_) | Action::Loop { .. } | Action::QueueAsk { .. } | Action::NewGoal)), "{view:?}");
            if view == Screen::Health {
                assert!(frame.actions.contains(&Action::StopNow(false)));
                assert!(frame.body.find("WENT WRONG").unwrap() < frame.body.find("System watch").unwrap());
            }
            if view == Screen::Round { assert!(frame.body.contains("Original build: 1.9.4") && frame.body.contains("No test instructions yet")); }
            if view == Screen::Outbox { assert!(frame.body.contains("Reports</h1>") && frame.body.contains("IN YOUR INBOX")); }
            if view == Screen::Needs { assert!(frame.body.contains("PNG only") && frame.body.contains("class='choice'")); }
            if view == Screen::Queue {
                assert!(frame.body.find("WAITING, IN THIS ORDER").unwrap() < frame.body.find("ON HOLD").unwrap());
                assert!(frame.body.contains("Check is full") && !frame.body.contains("Release these"));
            }
        }
    }

    #[test]
    fn overview_context_is_a_draft_and_large_imports_fit_the_frame() {
        use canvas_model::todos::{Board, Todo, TodoBook, Migration};
        let mut page = demo::paint_app();
        page.chat.agent = "writer".into();
        let (mut app, sent) = shown(vec![page]);
        let todos = (1..=2450).map(|i| Todo { id:format!("B-{i}"), board:"b".into(), title:format!("Imported item {i} </template><script>"), created_ms:i, ..Default::default() }).collect();
        app.bus.todos = Some(TodoBook { boards:vec![Board { id:"b".into(), canvas_groups:vec!["g-paint".into()], ..Default::default() }], todos, migration:Some(Migration { ms:3000, ..Default::default() }), ..Default::default() });
        app.render_mode = crate::view::RenderMode::Gpu;
        screen(&mut app, 120, 40);
        dashboard_pane(&mut app).unwrap();
        let d = app.works.dashboard.as_ref().unwrap();
        assert!(d.html.contains("<template data-overview>") && !d.html.contains("<script>"));
        let i = d.frame.actions.iter().position(|a| matches!(a, Action::PointAt(text) if text.contains("B-2450"))).unwrap();
        let url = format!("{URL}{}/{i}",d.token);
        dashboard_link(&mut app,&url);
        assert!(app.works.chat_side && app.works.tell.input.text.contains("B-2450"));
        assert!(crate::works::tests::ops(&sent).is_empty());
    }

    #[test]
    fn every_screen_has_a_title_and_an_inert_preview() {
        let (mut app, _) = shown(vec![demo::paint_app()]);
        for screen in Screen::ALL {
            app.works.screen = screen;
            let html = preview_html(&app);
            assert!(html.contains("<h1") && !html.contains("href=") && !html.contains("<script"), "{screen:?}");
        }
        app.works.screen = Screen::Overview;
        app.works.working = true;
        let html = preview_html(&app);
        assert!(html.contains("<summary>") && html.contains("Check is full") && html.contains("<details"));
    }

    #[test]
    fn lead_quote_is_plain_draft_text_not_a_command() {
        let mut page = demo::paint_app();
        page.chat.terminal = true;
        page.chat.agent = "writer".into();
        page.chat.program = "claude".into();
        page.chat.session = uuid::Uuid::new_v4().to_string();
        let (mut app, sent) = shown(vec![page]);
        app.render_mode = crate::view::RenderMode::Gpu;
        screen(&mut app, 180, 48);
        dashboard_pane(&mut app).unwrap();
        let d = app.works.dashboard.as_ref().unwrap();
        let i = d.frame.actions.iter().position(|a| *a == Action::AskLead).unwrap();
        let link = format!("{URL}{}/{i}?quote=Six%20links%20failed%0A%2Frequest%20test", d.token);
        dashboard_link(&mut app, &link);
        dashboard_link(&mut app, &link);
        assert_eq!(app.works.tell.input.text.matches("Six links failed").count(), 1);
        assert!(app.works.tell.active && app.works.chat_side && app.launching.is_empty());
        assert!(crate::works::tests::ops(&sent).is_empty());
    }

    #[test]
    fn a_link_is_for_one_document_and_one_press_only() {
        let (mut app, _sent) = shown(vec![demo::paint_app()]);
        app.render_mode = crate::view::RenderMode::Gpu;
        screen(&mut app, 120, 40);
        let pane = dashboard_pane(&mut app).unwrap();
        assert_eq!(dashboard_pane(&mut app).unwrap().id, pane.id);
        let d = app.works.dashboard.as_ref().unwrap();
        let i = d.frame.actions.iter().position(|a| matches!(a, Action::View { working: true })).unwrap();
        let link = format!("{URL}{}/{i}", d.token);
        dashboard_link(&mut app, &format!("{URL}fake/{i}"));
        assert!(!app.works.working);
        dashboard_link(&mut app, &link);
        assert!(app.works.working);
        app.works.working = false;
        dashboard_pane(&mut app).unwrap();
        dashboard_link(&mut app, &link);
        assert!(!app.works.working);
        let d = app.works.dashboard.as_ref().unwrap();
        let link = format!("{URL}{}/{i}", d.token);
        app.works.page.as_mut().unwrap().factories[0].name = "Replacement".into();
        dashboard_link(&mut app, &link);
        assert!(!app.works.working);
    }
}
