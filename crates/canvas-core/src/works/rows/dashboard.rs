//! The window's version of the Factory rows. Only application markup goes in
//! this document. A link indexes the exact actions of one frame; its text,
//! the URL and the documents of tiles never supply commands.

use std::fmt::Write;
use std::ops::Range;
use std::sync::Arc;

use canvas_model::works::{FactoryPage, TileBody};
use canvas_model::works::reading::{Reading, markdown, plain};
use canvas_model::todos::{Level, LogKind, Status, Todo};
use super::{Action, Rows, Span, clean};
use crate::app::{App, Focus};
use crate::paint::{ACCENT, ATTENTION, GRAY, MUTED, NEGATIVE, POSITIVE, TEXT};
use crate::spaces::Space;
use crate::view::{HtmlOrigin, HtmlPane, HtmlSource};
use crate::works::{Screen, data, health, loops, overview, page_rows, pages};

const URL: &str = "https://factory.canvas.invalid/";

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
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Offline, deliberately without active links.
pub fn preview_html(app: &App) -> String {
    render(app, None).document()
}

fn available(app: &App) -> bool {
    app.space == Space::Works && pages::web(app) && app.modals.is_empty() && !app.works.native
        && app.layout.canvas.height >= 8 && app.layout.canvas.width >= 32 && app.layout.html_pane.is_none()
}

/// Called by the GUI after the cell fallback is ready. Keep the same document
/// (including its scroll position) across repaints and unchanged service ticks.
pub fn dashboard_pane(app: &mut App) -> Option<HtmlPane> {
    if !available(app) {
        app.works.dashboard = None;
        return None;
    }
    let mut rect = app.layout.canvas;
    rect.height -= 2; // native composer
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
        app.works.dashboard = Some(Dashboard { token, frame, html });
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
    let Some(action) = index.parse::<usize>().ok().and_then(|i| d.frame.actions.get(i)).cloned() else { return };
    app.works.dashboard = None;
    app.works.button = None;
    app.works.tell.active = false;
    app.set_focus(Focus::Canvas);
    let tile = matches!(&action, Action::Show { screen: Screen::Overview, item, .. } if item.starts_with("tile:"));
    crate::works::run(app, action);
    if tile {
        app.works.native = true;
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
    let class = if app.works.chat_open { "chat" } else if calm { "brief" } else if screen == Screen::Overview { "working" } else { "detail" };
    let frame = Frame { factory: page.map(|p| p.id.clone()).unwrap_or_default(), screen, body: format!("<main class='{class}' data-screen='{}' data-frame='{}'>", screen.key(), token.unwrap_or_default()), actions: Vec::new() };
    let mut w = Writer { app, page, token, frame };
    if let Some(p) = page.filter(|p| p.layout.version == 1 && !p.layout.accent.is_empty()) {
        let css = format!(":root {{ --accent: {}; }}", p.layout.accent);
        if let Ok(color) = canvas_model::works::layout::accent(&css) {
            let _ = write!(w.frame.body, "<style>main{{--blue:{color}}}</style>");
        }
    }
    if token.is_none() { w.frame.body.push_str("<small>Preview: no live data</small>"); }
    if let Some(page) = page && screen != Screen::Overview {
        let href = w.link(&overview::show(Screen::Overview, ""));
        let _ = write!(w.frame.body, "<nav><a{href}>← {}</a> / {}</nav>", escape(&clean(&page.name)), escape(&clean(&screen.name(page))));
    }
    // Width is a typesetting budget. CSS stacks the columns on small screens.
    let rows = page_rows(app, if calm { 120 } else { 216 });
    let mut y = 0;
    while y < rows.len() {
        let part = w.frame.body.len();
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
    fn end_part(&mut self, start: usize) {
        if self.token.is_some() && self.frame.body.len() > start {
            self.frame.body.insert_str(start, "<!--part--><div class='part'>");
            self.frame.body.push_str("</div>");
        }
    }

    fn line(&mut self, rows: &Rows, y: usize, range: Range<u16>) {
        let line = &rows.lines[y];
        if let Some((_, first)) = line.reading.iter().find(|(x, _)| range.contains(x)) {
            if *first { self.selected_detail(); }
            return;
        }
        let mut spans: Vec<_> = line.spans.iter().filter(|s| range.contains(&s.x) && !s.text.trim().is_empty()).collect();
        if spans.is_empty() { return; }
        spans.sort_by_key(|s| s.x);
        let heading = line.labels.iter().any(|x| range.contains(x));
        let place = rows.places.iter().find(|p| p.top == y && range.contains(&p.x));
        let selected = self.app.works.selected.get(&self.frame.screen);
        let class = if y == 0 { "top" } else if heading { "label" }
            else if place.is_some_and(|p| Some(&p.id) == selected) { "item chosen" }
            else if place.is_some() { "item" }
            else if y == 2 && self.frame.screen == Screen::Overview && !self.app.works.working && !self.app.works.chat_open { "headline" }
            else { "row" };
        let tag = if heading { "h2" } else if y == 0 { "header" } else { "div" };
        let _ = write!(self.frame.body, "<{tag} class='{class}'>");
        let mut end = range.start;
        let mut group = false;
        for s in spans {
            let target = line.targets.iter().find(|t| s.x >= t.x && s.x - t.x < t.w);
            let button = target.is_some_and(|t| t.button || matches!(t.action, Action::View { .. }));
            let href = target.map(|t| self.link(&t.action)).unwrap_or_default();
            if button && !group {
                self.frame.body.push_str("<span class='actions'>");
                group = true;
            }
            let node = if target.is_some() { "a" } else if y == 0 && end == range.start { "h1" } else { "span" };
            let right = if s.x > end + 4 && end > range.start { " right" } else { "" };
            let style = if button { if s.style.fg == Some(ACCENT) { "btn primary" } else { "btn" } } else { tone(s) };
            let text = if button { s.text.strip_prefix('[').and_then(|s| s.strip_suffix(']')).unwrap_or(&s.text).trim() } else { &s.text };
            let _ = write!(self.frame.body, "<{node} class='{style}{right}'{href}>{}</{node}>", escape(text));
            end = s.x + super::text_width(&s.text) as u16;
        }
        if group { self.frame.body.push_str("</span>"); }
        let _ = write!(self.frame.body, "</{tag}>");
        if let (Some(id), Some(page)) = (place.and_then(|p| p.id.strip_prefix("request:")), self.page)
            && let Some(r) = page.requests.iter().find(|r| !r.question && r.id == id)
        {
            if r.of > 0 { let _ = write!(self.frame.body, "<progress aria-label='Steps completed' value='{}' max='{}'></progress>", r.done, r.of); }
            if page.reading.is_some() {
                self.frame.body.push_str("<details class='read'><summary>Request and steps</summary>");
                let book = crate::tasks::book(self.app);
                let todo = book.and_then(|b| b.todos.iter().find(|t| t.id == id));
                let body = todo.filter(|t| !t.body.is_empty()).map_or(r.words.as_str(), |t| t.body.as_str());
                let done = page.ready.iter().find(|item| item.id == id).map_or("", |item| item.said.as_str());
                self.card(Reading::request(r), body, done, &r.stage, Some(("Request record", Action::GoTasks(id.into()))));
                let mut steps: Vec<_> = book.into_iter().flat_map(|b| &b.todos).filter(|t| t.level == Level::Step && t.parent.as_deref() == Some(id) && t.archived_ms.is_none() && t.status != Status::Canceled)
                    .filter(|t| self.app.works.show_history || t.origin.is_none() && !page.held.iter().any(|h| h.aside && h.ids.contains(&t.id))).collect();
                steps.sort_by_key(|t| (t.status != Status::InProgress, t.status.closed(), std::cmp::Reverse(t.updated_ms)));
                let count = steps.len();
                for step in steps.into_iter().take(6) {
                    let _ = write!(self.frame.body, "<details><summary>{} · {}</summary>", escape(&Reading::todo(step).summary), step.status.label());
                    self.todo_card(step, "");
                    self.frame.body.push_str("</details>");
                }
                if count > 6 {
                    let href = self.link(&Action::GoTasks(id.into()));
                    let _ = write!(self.frame.body, "<a{href}>Show all {count} steps in Tasks</a>");
                }
                self.frame.body.push_str("</details>");
            }
        }
        if let (Some(id), Some(page)) = (place.and_then(|p| p.id.strip_prefix("run:")), self.page)
            && let Some(digest) = &page.reading && let Some(run) = page.runs.iter().chain(&page.failed).find(|r| r.id == id)
        {
            let why = page.goals.iter().find(|g| g.id == run.goal).map_or("", |g| g.title.as_str());
            self.frame.body.push_str("<details class='read'><summary>Run details</summary>");
            let mut reading = digest.live.get(id).cloned().unwrap_or_else(|| Reading::run(run));
            if run.live_state() != canvas_model::works::RunState::Running { reading.status = Reading::run(run).status; }
            self.card(reading, why, &run.error, "", Some(("View worker", Action::ViewRun(id.into()))));
            self.frame.body.push_str("</details>");
        }
        if heading && self.frame.screen == Screen::Loops && line.spans.iter().any(|s| range.contains(&s.x) && s.text == "MEASURES")
            && let Some(l) = self.page.and_then(|p| loops::selected(self.app, p))
        {
            chart(&mut self.frame.body, &l.numbers, l.limit);
        }
    }

    fn selected_detail(&mut self) {
        let Some(page) = self.page else { return };
        match self.frame.screen {
            Screen::Goals => if let Some(goal) = crate::works::goals::selected(self.app, page) {
                let body = crate::tasks::book(self.app).and_then(|b| b.todos.iter().find(|t| t.id == goal.id && !t.body.is_empty())).map_or(&goal.text, |t| &t.body);
                let next = goal.done_when.iter().find(|l| l.state != canvas_model::works::DoneState::Proven).map_or("", |l| l.text.as_str());
                self.card(Reading::goal(goal), body, &crate::works::goals::proven(goal), next, Some(("Goal record", Action::GoTasks(goal.id.clone()))));
            },
            Screen::Loops => if let Some(l) = loops::selected(self.app, page) {
                let report = (!l.report.is_empty()).then(|| ("Latest report", Action::OpenReport(l.report.clone())));
                let mut reading = Reading::recurring(l);
                reading.status = l.state.word().into();
                self.card(reading, &l.why, &l.last, &l.schedule, report);
            },
            Screen::Queue => if let Some(id) = self.app.works.selected.get(&Screen::Queue).and_then(|s| s.strip_prefix("step:"))
                && let Some(t) = crate::tasks::book(self.app).and_then(|b| b.todos.iter().find(|t| t.id == id))
            {
                let state = page.held.iter().find(|h| h.ids.iter().any(|s| s == id)).map(|h| format!("On hold: {}", h.why))
                    .or_else(|| page.waits.iter().find(|w| w.id == id).map(|w| w.why.clone())).unwrap_or_else(|| "Queued".into());
                self.todo_card(t, &state);
            },
            _ => {}
        }
    }

    fn todo_card(&mut self, t: &Todo, state: &str) {
        let mut reading = Reading::todo(t);
        if !state.is_empty() { reading.status = plain(state, "Waiting"); }
        let done = t.log.iter().rev().find(|l| l.kind == LogKind::Note).map_or("", |l| l.text.strip_prefix("submitted: ").unwrap_or(&l.text));
        self.card(reading, &t.body, done, t.try_it.as_deref().unwrap_or_default(), Some(("Task record and proof", Action::GoTasks(t.id.clone()))));
    }

    fn card(&mut self, reading: Reading, body: &str, done: &str, next: &str, evidence: Option<(&str, Action)>) {
        let mut links = Vec::new();
        if let Some((name, action)) = evidence {
            if let Action::GoTasks(id) = &action && let Some(page) = self.page {
                let ready = page.ready.iter().filter(|item| item.id == *id).flat_map(|item| &item.proof);
                let reviews = page.needs.iter().filter(|n| n.todo == *id).flat_map(|n| &n.proof);
                for (i, proof) in ready.chain(reviews).filter(|p| !p.open.is_empty()).take(5).enumerate() {
                    let kind = match proof.text.split_once(": ").map(|p| p.0) {
                        Some("file") => "file", Some("picture") => "picture", Some("test") => "test result", Some("link") => "link", _ => "proof",
                    };
                    let href = self.link(&Action::OpenProof(proof.open.clone()));
                    links.push(format!("<a{href}>Open {kind} {}</a>", i + 1));
                }
            }
            links.push(format!("<a{}>{}</a>", self.link(&action), escape(name)));
        }
        let evidence = if links.is_empty() { "None recorded".into() } else { links.join(" · ") };
        let limit = if self.frame.body.len() < 480_000 { 4000 } else { 240 };
        let source = |text: &str| {
            let mut s: String = text.chars().take(limit).collect();
            if s.len() < text.len() { s.push_str("… (excerpt)"); }
            canvas_model::reports::show_hidden(&s)
        };
        let (body, done) = (source(body), source(done));
        let mut parts = [String::new(), String::new(), String::new(), String::new()];
        let mut index = 0;
        for line in body.lines() {
            let heading = line.trim().trim_start_matches('#').trim().trim_end_matches(':').to_ascii_lowercase();
            if let Some(i) = ["why", "what was done", "evidence", "next"].iter().position(|name| *name == heading) {
                index = i;
            } else {
                parts[index].push_str(line);
                parts[index].push('\n');
            }
        }
        let prose = |text: &str, fallback: &str| {
            if text.trim().is_empty() { return escape(fallback); }
            let html = markdown(text);
            if text.chars().count() <= 320 && text.lines().count() <= 5 { return html; }
            format!("{}<details><summary>Read more</summary>{html}</details>", escape(&plain(text, "Long brief")))
        };
        let out = &mut self.frame.body;
        let _ = write!(out, "<div class='record'><dl><dt>Summary</dt><dd>{}</dd><dt>Status</dt><dd>{}</dd><dt>Why</dt><dd>{}</dd><dt>What was done</dt><dd>{}</dd><dt>Evidence</dt><dd>{evidence}{}</dd><dt>Next</dt><dd>{}</dd></dl>",
            escape(&clean(&reading.summary)), escape(&clean(&reading.status)), prose(&parts[0], "No reason recorded"), prose(if done.is_empty() { &parts[1] } else { &done }, "No result yet"), prose(&parts[2], ""), prose(&parts[3], &plain(next, "Not specified")));
        let _ = write!(out, "<details><summary>Raw text</summary><pre>{}\n{}</pre>", escape(&body), escape(&done));
        if !reading.warning.is_empty() { let _ = write!(out, "<small>Writing: {}</small>", escape(&reading.warning)); }
        out.push_str("</details></div>");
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
                for request in page.requests.iter().filter(|r| here(&r.stage) && (self.app.works.show_history || !crate::works::reading::background(page, &r.id))) {
                    let _ = write!(self.frame.body, "<p>{} {}</p>", request.state.glyph(), escape(&clean(&Reading::request(request).summary)));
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
    fn a_request_opens_only_validated_proof_and_folds_machine_text() {
        use canvas_model::works::{ProofView, ReadyView};
        let mut page = demo::handover();
        let r = &mut page.requests[0];
        r.words = "## Why\nA moved page broke the guide.\n## Evidence\nlogs/archive/check.json\n## Next\nCheck the new address.".into();
        let proof = vec![ProofView { text: "file: logs/archive/check.json".into(), open: "https://example.org/results".into() }, ProofView { text: "file: missing".into(), open: String::new() }];
        page.ready.push(ReadyView { id: r.id.clone(), proof, said: "Fixed two links".into(), ..Default::default() });
        let (mut app, _) = shown(vec![page]);
        app.works.working = true;
        let frame = render(&app, Some("view"));
        let card = frame.body.split("Request and steps</summary>").nth(1).unwrap().split("<summary>Raw text").next().unwrap();
        assert!(card.contains("Fixed two links") && card.contains("Open file") && card.contains("Check the new address."), "{card}");
        assert!(!card.contains("logs/archive") && !card.contains("https://example.org"));
        assert_eq!(frame.actions.iter().filter(|a| matches!(a, Action::OpenProof(_))).count(), 1);
        assert!(frame.body.contains("logs/archive/check.json"));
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
