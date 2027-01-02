//! Live workers occupy free screen cells, never document nodes. One layout
//! supplies both painters and the hit rectangles, even at fractional zoom.

use super::*;
use crate::app::AppEvent;
use crate::dialogs::{Hit, MenuItem, Modal};
use crate::rpc::{Request, Response};

#[derive(Clone, Debug, PartialEq)]
pub struct LiveRow {
    pub rect: Rect,
    pub text: String,
    pub action: Action,
    pub attention: bool,
}

impl LiveRow {
    pub fn draw(&self, buf: &mut Buffer, clip: Rect) {
        let color = if self.attention { ATTENTION } else { TEXT };
        paint::put(buf, self.rect.x.into(), self.rect.y.into(), &self.text, bold(color).bg(PANEL), clip);
    }

    pub(crate) fn hit(&self) -> (Rect, Hit) {
        (self.rect, Hit::Toolbar(self.action.clone()))
    }
}

fn target(factory: &str, run: &RunView) -> Action {
    if !run.node.is_empty() { return Action::Open(run.node.clone()); }
    Action::FactoryLog { factory: factory.into(), run: run.id.clone() }
}

fn label(run: &RunView, now: u64, cols: usize) -> String {
    let state = run.live_state();
    let age = if run.since_ms == 0 || run.since_ms > now { "?".into() } else { format_age(run.since_ms, now) };
    let step = if run.todo.is_empty() { &run.id } else { &run.todo };
    let fields = [clean(&run.stage), clean(step), clean(&run.agent), clean(&run.title), clean(&run.goal)];
    let details = fields.iter().filter(|s| !s.is_empty()).cloned().collect::<Vec<_>>().join(" ");
    let full = format!("{} {} {age} {details}", state.glyph(), state.word());
    if text_width(&full) <= cols { return full; }
    let compact = format!("{} {age} {details}", state.glyph());
    paint::truncate(&compact, cols)
}

impl App {
    pub(crate) fn live_count(&self, factory: &FactoryPage) -> usize {
        let Some(page) = self.works.page.as_ref() else { return 0 };
        let facts = Facts { now: self.works.service_now(), sent_ms: page.sent_ms, connected: self.connected && (self.demo || crate::works::data::is_now(self)), ..Facts::default() };
        if facts.news_of(factory) == News::Fresh { factory.runs.len().max(factory.runs_total as usize) } else { 0 }
    }

    pub(crate) fn live_rows(&self, cards: &[GroupCard], area: Rect) -> Vec<LiveRow> {
        let Some(page) = self.works.page.as_ref() else { return Vec::new() };
        let level = self.canvas_level();
        let now = self.works.service_now();
        let mut out = Vec::new();
        for factory in &page.factories {
            if !matches!(factory.source, canvas_model::works::PageSource::Engine | canvas_model::works::PageSource::Watched) { continue; }
            let total = self.live_count(factory);
            if total == 0 { continue; }
            let Some(group) = self.doc.group(&factory.group) else { continue };
            let frame = if level == Level::Middle { self.factory_around(group).unwrap_or(group) } else { group };
            let (x, y, w, h) = self.group_screen(frame);
            let left = (x + pad(w)).max(area.x.into());
            let right = (x + w - pad(w)).min(area.right().into());
            let used = cards.iter().find(|c| c.group == frame.id).map_or(0, |c| c.rows.len() as i32);
            let top = (y + 1 + used).max(area.y.into());
            let bottom = (y + h - 1).min(area.bottom().into());
            if top >= bottom || right <= left { continue; }
            let mut occupied: Vec<_> = self.doc.groups.iter().filter(|g| g.id != frame.id && !g.rect().contains_rect(&frame.rect()) && level != Level::Middle).map(|g| self.group_screen(g)).collect();
            if level == Level::Near {
                occupied.extend(self.doc.nodes.iter().map(|n| self.node_screen(n)));
            }
            occupied.extend(out.iter().map(|r: &LiveRow| (i32::from(r.rect.x), i32::from(r.rect.y), i32::from(r.rect.width), 1)));
            occupied.sort_unstable();
            let mut slots = Vec::new();
            for cy in top..bottom {
                let mut start = left;
                let mut best = (0, left);
                for &(ox, oy, ow, oh) in &occupied {
                    if cy < oy || cy >= oy + oh || ox >= right || ox + ow <= start { continue; }
                    best = best.max((ox - start, start));
                    start = start.max(ox + ow);
                }
                best = best.max((right - start, start));
                if best.0 >= 4 { slots.push((best.1, cy, best.0 as usize)); }
                if slots.len() >= total.min(factory.runs.len() + 1) { break; }
            }
            let count = slots.len();
            for (i, (cx, cy, cols)) in slots.into_iter().enumerate() {
                let (text, action, attention) = match factory.runs.get(i) {
                    Some(run) if i + 1 < count || total == count => (label(run, now, cols), target(&factory.id, run), !run.error.is_empty() || run.state.is_some_and(|s| s != RunState::Running)),
                    _ => (paint::truncate(&format!("▶ +{} live runs", total - i), cols), Action::FactoryRuns { factory: factory.id.clone(), offset: 0 }, false),
                };
                let rect = Rect::new(cx as u16, cy as u16, text_width(&text) as u16, 1);
                out.push(LiveRow { rect, text, action, attention });
            }
        }
        out
    }

    /// Use a viewer as the loading indicator. Esc before the answer cancels the view.
    pub(crate) fn factory_output(&mut self, factory: String, run: Option<String>, offset: u32) {
        let title = match &run {
            Some(id) => format!("Transcript · {} · {}", clean(&factory), clean(id)),
            None => format!("Live runs · {} · {}", clean(&factory), offset.saturating_add(1)),
        };
        let mut viewer = crate::viewer::Viewer::new(title, false, None, None);
        if let Some(page) = self.works.factory(&factory).filter(|p| p.feedback_enabled && run.is_some()) {
            viewer.feedback = true;
            viewer.ask_lead = !page.chat.agent.is_empty();
        }
        let token = std::sync::Arc::new(crate::viewer::FactoryRequest { factory: factory.clone(), run: run.clone(), offset });
        viewer.factory_request = Some(token.clone());
        self.modals.push(Modal::Viewer(Box::new(viewer)));
        let request = Request::FactoryRuns { factory: factory.clone(), run, offset };
        self.in_background(move |backend| backend.call(request), move |answer| AppEvent::Run(Box::new(move |app| {
            let Some(Modal::Viewer(viewer)) = app.modals.last_mut() else { return };
            if !viewer.factory_request.as_ref().is_some_and(|current| std::sync::Arc::ptr_eq(current, &token)) { return; }
            match answer {
                Ok(Response::Text(text)) => {
                    viewer.set_text(&text, false);
                    viewer.top = viewer.lines.as_ref().map_or(0, |lines| lines.len().saturating_sub(viewer.rows.max(1)));
                }
                Ok(Response::FactoryRuns { runs, total }) if !runs.is_empty() => {
                    let now = app.works.service_now();
                    let cols = usize::from(app.layout.canvas.width.saturating_sub(6)).clamp(12, 120);
                    let mut items: Vec<_> = runs.iter().map(|r| MenuItem { label: label(r, now, cols), hint: String::new(), action: target(&factory, r), enabled: true }).collect();
                    let next = offset.saturating_add(runs.len() as u32);
                    if next < total {
                        items.push(MenuItem { label: format!("Next runs ({next} of {total})"), hint: String::new(), action: Action::FactoryRuns { factory, offset: next }, enabled: true });
                    }
                    app.modals.pop();
                    app.open_menu(app.layout.canvas.x, app.layout.canvas.y, (format!("Live runs · {total}"), items));
                }
                Ok(Response::FactoryRuns { .. }) => viewer.set_text("No live runs here now.", false),
                Ok(Response::Error(why)) => viewer.error = Some(why),
                Err(why) => viewer.error = Some(why.to_string()),
                _ => viewer.error = Some("Update the service to view live runs.".into()),
            }
        })));
    }
}
