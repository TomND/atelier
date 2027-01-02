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
    pub goal: Option<Action>,
}

impl LiveRow {
    pub fn draw(&self, buf: &mut Buffer, clip: Rect) {
        let color = if self.attention { ATTENTION } else { TEXT };
        for (i, line) in self.text.lines().enumerate() {
            let style = if i == 0 { bold(color).bg(PANEL) } else { fg(if i == 1 { ACCENT } else { TEXT }).bg(PANEL) };
            paint::put(buf, self.rect.x.into(), i32::from(self.rect.y) + i as i32, line, style, clip.intersection(self.rect));
        }
    }

    pub(crate) fn hits(&self) -> impl Iterator<Item = (Rect, Hit)> + '_ {
        self.goal.iter().map(|action| (Rect { height: 1, ..self.rect }, Hit::Toolbar(action.clone())))
            .chain(std::iter::once((self.rect, Hit::Toolbar(self.action.clone()))))
    }
}

pub(super) fn band(app: &App, facts: &Facts, kind: CardKind, cols: u16, budget: u16) -> Vec<CardRow> {
    let Some(page) = facts.page else { return Vec::new() };
    let mut rows = Vec::new();
    let width = cols as usize;
    let line = |s: String, color, action| CardRow { parts: vec![(paint::truncate(&s, width), bold(color))], action };
    rows.extend(facts.marks_row(cols));
    let state_line = crate::works::factory_state(page, true);
    let health = if page.emergency { "■ Emergency stop".to_owned() }
        else if let Some(wrong) = page.wrong.iter().max_by_key(|w|w.at_ms) { format!("! {}",clean(&wrong.text)) }
        else if page.wrong_total > 0 { format!("! {} failures",page.wrong_total) }
        else { crate::works::health_sentence(page, facts.now) };
    let open = |screen| Some(Action::Works(crate::works::Action::Show { factory: page.id.clone(), screen, item: String::new() }));
    use crate::works::Screen;
    let total = facts.runs();
    let roster = Some(Action::FactoryRuns { factory: page.id.clone(), offset: 0 });
    let roles = page.runs.iter().map(|r| clean(if r.agent.is_empty() { &r.stage } else { &r.agent })).filter(|s| !s.trim().is_empty()).take(6).collect::<Vec<_>>().join(" · ");
    let selected = (app.works.factory == page.id && app.layout.factory_page.is_some()).then(|| crate::works::lead::id(app)).flatten();
    let lead = facts.boxes.iter().find(|b| b.id == selected.unwrap_or(&page.chat.session));
    let state = lead.map_or("Not open", |b| match b.status {
        Status::Running | Status::Idle | Status::JustFinished => "Ready",
        status => box_state(status).1,
    });
    let age = if facts.sent_ms == 0 { "unknown".into() } else { format!("{} ago", format_age(facts.sent_ms, facts.now)) };
    if kind == CardKind::Tile {
        rows.push(line(format!("Live · {total} → Updated {age}"), ACCENT, roster));
        let roles = if roles.is_empty() { String::new() } else { format!(" · {roles}") };
        rows.push(line(format!("Lead · {state}{roles}"), TEXT, facts.open(PageTarget::None)));
        rows.push(line(format!("{} {} · {health}",page.state.glyph(),page.state.word()), TEXT, open(Screen::Health)));
        if let Some(wait) = page.waits.first() { rows.push(line(format!("Ⅱ Waiting · {} · {}", clean(&wait.title), clean(&wait.why)), ATTENTION, facts.open(PageTarget::Health))); }
        rows.push(line(format!("{} goals · {}", page.goals.len(), page.goals.iter().take(4).map(|g| clean(&g.title)).collect::<Vec<_>>().join(" · ")), TEXT, open(Screen::Goals)));
    } else {
        if page.chat.terminal {
            let title = lead.map_or_else(|| "Factory lead".into(), |b| clean(&b.name));
            rows.push(line(format!(">_ {title} · {state} · Private    Open lead ↗"), ACCENT, lead.map(|b| Action::Open(b.id.clone())).or_else(|| facts.open(PageTarget::None))));
        }
        rows.push(line(format!("Live · {total} workers · {} failed runs · Updated {age}", page.failed_total.max(page.failed.len() as u32)), TEXT, roster));
        rows.push(line(format!("Health · {health}"), TEXT, open(Screen::Health)));
    }
    if !page.loops.is_empty() {
        let names = page.loops.iter().take(4).map(|l| format!("↻ {} · {} {}", clean(&l.name), l.state.word(), clean(&l.last))).collect::<Vec<_>>().join("  ");
        rows.push(line(format!("{} loops  {names}", page.loops.len()), LOOP, open(Screen::Loops)));
    }
    if kind == CardKind::Frame {
        rows.push(line(state_line, TEXT, open(Screen::Overview)));
        let ready = page.ready_total.max(page.ready.len() as u32) as usize + page.rounds.iter().flat_map(|r| &r.notes).filter(|n|n.state == canvas_model::works::NoteState::Ready).count();
        let decisions = page.decisions_total.map_or_else(||page.needs_total.to_string(),|n|n.to_string());
        rows.push(line(format!("◆ Decisions · {decisions}   Ready · {ready}   Queue · {}", page.queue_total), ATTENTION, open(Screen::Needs)));
        if let Some(input) = page.requests.iter().max_by_key(|r|r.at_ms) {
            rows.push(line(format!("Latest input · {}",clean(&input.title)), TEXT, open(Screen::Overview)));
        }
        if let Some(report) = app.reports.inbox.iter().flat_map(|i|&i.reports)
            .filter(|r|r.factory==page.id || r.factory.is_empty() && r.group==page.group).max_by_key(|r|r.stored_ms) {
            rows.push(line(format!("Latest output · {}",clean(&report.title)), TEXT, open(Screen::Outbox)));
        } else if let Some(result) = page.ready.first() {
            rows.push(line(format!("Latest output · {}",clean(&result.title)), TEXT, open(Screen::Needs)));
        }
        rows.extend(facts.stages_line().and_then(|l| l.row(cols)));
        let chosen = app.works.selected.get(&Screen::Goals).filter(|_| app.works.screen == Screen::Goals && app.works.factory == page.id);
        rows.extend(page.goals.iter().filter(|g| !g.rests || chosen == Some(&g.id)).take(budget as usize).map(|g| {
            let mark = if chosen == Some(&g.id) { "▸ " } else { "" };
            line(format!("{mark}Goal · {} · {}", clean(&g.title), crate::works::goal_state(g)), TEXT, facts.open(PageTarget::Goal { id: g.id.clone() }))
        }));
        rows.extend(facts.boxes.iter().filter(|b| Some(*b) != lead && app.doc.node(&b.id).is_some_and(|n| n.source.as_deref().is_some_and(|s| s.starts_with("factory-thread:") || s == "factory-lead"))).take(budget as usize).map(|b| {
            line(format!(">_ {} · {} · Private", clean(&b.name), b.status.label()), ACCENT, Some(Action::Open(b.id.clone())))
        }));
    }
    rows.truncate(budget as usize);
    rows
}

fn worker(run: &RunView, now: u64, width: usize, goal: Option<&str>) -> String {
    let state = run.live_state();
    let age = if run.since_ms == 0 || run.since_ms > now { "Time unknown".into() } else { format_age(run.since_ms, now) };
    let agent = if run.agent.is_empty() { "Agent unknown".into() } else { clean(&run.agent) };
    let step = if run.todo.is_empty() { format!("Run {}", clean(&run.id)) } else { format!("Step {}", clean(&run.todo)) };
    let mut lines = Vec::new();
    if let Some(name) = goal { lines.push(format!("Goal · {name}")); }
    lines.push(format!(">_ {}   {} {} · {age}", paint::truncate(&agent, width.saturating_sub(23).max(5)), state.glyph(), state.word()));
    let stage = clean(&run.stage);
    lines.push(if stage.trim().is_empty() { step } else { format!("{stage} / {step}") });
    lines.push(format!("{}  Open ↗", clean(&run.title)));
    if goal.is_none() {
        lines.push(if !run.error.is_empty() { format!("! {}", clean(&run.error)) } else if run.seen_ms > 0 && run.seen_ms <= now { format!("Last update {} ago", format_age(run.seen_ms, now)) } else { "Last update unknown".into() });
    }
    lines.iter().map(|s| paint::truncate(s, width)).collect::<Vec<_>>().join("\n")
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
    fn selected_worker(&self, factory: &FactoryPage, run: &RunView) -> bool {
        if self.layout.factory_page.is_none() || self.works.factory != factory.id { return false; }
        if !self.works.reading.is_empty() {
            return self.works.reading.strip_prefix("step:") == Some(run.todo.as_str()) || self.works.reading.strip_prefix("run:") == Some(run.id.as_str());
        }
        let screen = self.works.screen;
        self.works.selected.get(&screen).is_some_and(|s| match screen {
            crate::works::Screen::Goals => *s == run.goal,
            crate::works::Screen::Queue => s.strip_prefix("step:") == Some(&run.todo),
            _ => s.strip_prefix("run:") == Some(&run.id),
        })
    }

    fn linked_run(&self, factory: &FactoryPage, run: &RunView, mut text: String) -> (String, Action) {
        if self.layout.factory_page.is_none() { return (text, target(&factory.id, run)); }
        if self.selected_worker(factory,run) && let Some(first) = text.chars().next() {
            if text.starts_with("Goal · ") { text.replace_range(.."Goal · ".len(), "▸ Goal "); }
            else if text.starts_with(">_") { text.replace_range(..first.len_utf8(), "▸"); }
            else { text = format!("▸ {}", paint::truncate(&text, text_width(&text).saturating_sub(2))); }
        }
        (text, Action::Works(crate::works::Action::LocateRun(factory.id.clone(), run.id.clone())))
    }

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
            occupied.extend(out.iter().map(|r: &LiveRow| (i32::from(r.rect.x), i32::from(r.rect.y), i32::from(r.rect.width), i32::from(r.rect.height))));
            occupied.sort_unstable();
            if level != Level::Far && (factory.chat.terminal || self.layout.factory_page.is_some()) && right - left >= 36 && bottom - top >= 4 {
                let columns = if right - left >= 78 { 2 } else { 1 };
                let width = (right - left - (columns - 1) * 2) / columns;
                let mut slots = Vec::new();
                for cy in (top..=bottom - 4).step_by(5) {
                    for col in 0..columns {
                        let cx = left + col * (width + 2);
                        if occupied.iter().all(|&(x, y, w, h)| cx + width <= x || x + w <= cx || cy + 4 <= y || y + h <= cy) {
                            slots.push((cx, cy));
                        }
                    }
                }
                if !slots.is_empty() {
                    let available = slots.len();
                    let mut order = Vec::new();
                    if level == Level::Middle {
                        let mut cache = self.levels.lanes.borrow_mut();
                        let lanes = cache.for_page(factory, self.works.arrived);
                        'lanes: for i in 0..LANE_RUNS {
                            for (index, lane) in lanes.iter().enumerate() {
                                if order.len() >= available { break 'lanes; }
                                if let Some(&run) = lane.first.get(i) {
                                    let name = factory.goals.get(index).map_or_else(|| "Other work".into(), |g| clean(&g.title));
                                    order.push((run, Some(name)));
                                }
                            }
                        }
                    } else { order.extend((0..factory.runs.len().min(available)).map(|i| (i, None))); }
                    if self.layout.factory_page.is_some() && let Some(i) = factory.runs.iter().position(|run|self.selected_worker(factory,run)) {
                        let goal = (level == Level::Middle).then(|| factory.goals.iter().find(|g|g.id == factory.runs[i].goal).map_or_else(||"Other work".into(),|g|clean(&g.title)));
                        order.retain(|(index,_)| *index != i);
                        order.insert(0,(i,goal));
                    }
                    let cap = if total > available { available - 1 } else { available };
                    let shown = order.len().min(cap);
                    for ((index, goal), &(cx, cy)) in order.into_iter().zip(&slots).take(shown) {
                        let run = &factory.runs[index];
                        let rect = Rect::new(cx as u16, cy as u16, width as u16, 4);
                        let text = worker(run, now, width as usize, goal.as_deref());
                        let (text, action) = self.linked_run(factory, run, text);
                        let goal = (goal.is_some() && !run.goal.is_empty()).then(|| Action::OpenWorks { factory: factory.id.clone(), target: PageTarget::Goal { id: run.goal.clone() } });
                        out.push(LiveRow { rect, text, action, goal, attention: !run.error.is_empty() || run.live_state() != RunState::Running });
                    }
                    if shown < total && let Some(&(cx, cy)) = slots.get(shown) {
                        out.push(LiveRow { rect: Rect::new(cx as u16, cy as u16, width as u16, 1), text: format!("▶ +{} live runs · Open ↗", total - shown), action: Action::FactoryRuns { factory: factory.id.clone(), offset: 0 }, goal: None, attention: false });
                    }
                    continue;
                }
            }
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
                    Some(run) if i + 1 < count || total == count => {
                        let (text, action) = self.linked_run(factory, run, label(run, now, cols));
                        (text, action, !run.error.is_empty() || run.state.is_some_and(|s| s != RunState::Running))
                    }
                    _ => (paint::truncate(&format!("▶ +{} live runs", total - i), cols), Action::FactoryRuns { factory: factory.id.clone(), offset: 0 }, false),
                };
                let rect = Rect::new(cx as u16, cy as u16, text_width(&text) as u16, 1);
                out.push(LiveRow { rect, text, action, goal: None, attention });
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
