//! Overview: the calm view (one sentence, the round, what needs you, what
//! went wrong) and the working view (stages, runs, waits, loops, tiles).

use canvas_model::works::{BudgetMode, ControlAct, FactoryPage, LoopState, NoteState, Op, PageSource, RunState, StageView, calm};

use super::data;
use super::rows::{Button, Item, Rows, Tone, clean, columns};
use super::{Action, Screen, tiles};
use crate::app::App;
use crate::paint::{ACCENT, ATTENTION, GRAY, MUTED, TEXT, bold, fg, text_width, truncate};
use crate::paths::format_age;

/// A main area this wide has two columns; a wider one three.
pub(crate) const NORMAL: u16 = 84;
pub(crate) const WIDE: u16 = 130;

pub(crate) fn show(screen: Screen, item: &str) -> Action {
    Action::Show { factory: String::new(), screen, item: item.to_owned() }
}

fn tabs(rows: &mut Rows, app: &App, title: &str) {
    rows.tabs(title, &[("Calm", !app.works.working, Action::View { working: false }), ("Working view", app.works.working, Action::View { working: true })]);
}

/// The factory's name, its two views and its one sentence.
pub(crate) fn calm_head(app: &App, page: &FactoryPage, width: u16) -> Rows {
    let calm = calm::calm(page, data::now(app));
    let mut rows = Rows::new(width);
    tabs(&mut rows, app, &page.name);
    space(&mut rows);
    let (headline, mut sub) = data::trouble(app, page).unwrap_or((calm.headline, calm.sub));
    let plain = !headline.starts_with(['!', '?', '◌']);
    let pause = if plain { calm::untold(page, &headline, &sub) } else { None };
    rows.text(&headline, bold(if plain { TEXT } else { ATTENTION }));
    if sub.is_empty() && plain && page.goals.is_empty() && page.requests.is_empty() && page.runs.is_empty() && page.rounds.is_empty() && page.waits.is_empty() && !page.todos_unknown {
        sub = "Write a task below, or make a goal.".into();
    }
    if !sub.is_empty() {
        rows.text(&sub, fg(GRAY));
    }
    if let Some(pause) = pause {
        rows.text(&pause, fg(GRAY));
    }
    rows
}

/// An empty line where there is room for one.
fn space(rows: &mut Rows) {
    rows.air();
}

fn more(rows: &mut Rows, n: u32, screen: Screen) {
    if n > 0 {
        rows.link(&format!("and {n} more"), show(screen, ""));
    }
}

/// The calm view below its sentence. The words are [`calm::calm`]'s.
pub fn calm(app: &App, page: &FactoryPage, width: u16) -> Rows {
    let calm = calm::calm(page, data::now(app));
    let narrow = width < NORMAL;
    let mut rows = Rows::new(width);
    if page.source == PageSource::Group {
        rows.text("This is a group of the canvas, not a factory yet.", fg(GRAY));
        rows.buttons(vec![Button::new("Make it a factory", Action::Add)]);
        rows.gap();
    }
    super::examples::rows(app, page, &mut rows);
    super::queue::owner_waits(page, &mut rows, None);
    for round in &calm.rounds {
        rows.heading(&round.title.to_uppercase(), None, Some((&format!("open all {}", round.total), show(Screen::Round, ""))));
        for note in &round.ready {
            rows.item(Item {
                id: format!("note:{}", note.id),
                glyph: note.state.glyph(),
                tone: Tone::Good,
                text: note.words.clone(),
                right: if narrow { String::new() } else { note.state.word().to_owned() },
                open: Some(show(Screen::Round, &note.id)),
                buttons: if page.feedback_enabled { super::feedback::buttons(page, super::feedback::round_item(note)) } else { Vec::new() },
                ..Item::default()
            });
        }
        more(&mut rows, round.ready_more, Screen::Round);
        let ready = round.ready.len() as u32 + round.ready_more;
        // Where a line has no room for its state, the count says it.
        let counts = if narrow && ready > 0 { [format!("▷ {ready} ready"), round.counts.clone()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ") } else { round.counts.clone() };
        if !counts.is_empty() {
            rows.text(&counts, fg(GRAY));
        } else if ready == 0 {
            rows.text("No notes yet.", fg(GRAY));
        }
        space(&mut rows);
    }
    if !calm.ready.is_empty() {
        let count = calm.ready.len() as u32 + calm.ready_more;
        if count > 1 && !page.work_sources.is_empty() {
            rows.heading(&format!("READY FOR YOU: {count} changes to look at"), None, Some(("open", show(Screen::Needs, &format!("ready:{}", calm.ready[0].id)))));
        } else {
            rows.heading("READY FOR YOU", Some(count), Some(("open", show(Screen::Needs, ""))));
        }
        for ready in &calm.ready {
            let buttons = if page.feedback_enabled { super::feedback::buttons(page, super::feedback::item(canvas_model::works::feedback::Kind::Step, &ready.id, &ready.title, &ready.said)) } else { Vec::new() };
            rows.item(Item { id: format!("ready:{}", ready.id), glyph: "▷", tone: Tone::Good, text: ready.title.clone(), buttons, open: Some(show(Screen::Needs, &format!("ready:{}", ready.id))), ..Item::default() });
        }
        more(&mut rows, calm.ready_more, Screen::Needs);
        space(&mut rows);
    }
    let needs = calm.needs.len() as u32 + calm.needs_more;
    if needs == 0 {
        rows.heading("NEEDS YOU", None, None);
        if calm.needs_unknown {
            rows.text("? not known", bold(ATTENTION));
        } else {
            rows.text("nothing", fg(MUTED));
        }
    } else {
        rows.heading_in(Tone::Needs, "NEEDS YOU", Some(needs), None);
        let shown = if needs > 5 && !page.work_sources.is_empty() { 1 } else { calm.needs.len() };
        for need in calm.needs.iter().take(shown) {
            rows.item(super::needs::line(app, need, width));
        }
        more(&mut rows, needs - shown as u32, Screen::Needs);
    }
    let answers: Vec<_> = page.requests.iter().filter(|r| r.question && r.answer.is_some()).collect();
    if !answers.is_empty() {
        space(&mut rows);
        rows.heading("ANSWERS TO YOUR QUESTIONS", Some(answers.len() as u32), None);
        for request in answers.iter().take(calm::LINES) {
            rows.item(question(request, data::now(app)));
        }
        if answers.len() > calm::LINES {
            rows.text(&format!("and {} more: see the working view", answers.len() - calm::LINES), fg(MUTED));
        }
    }
    space(&mut rows);
    let wrong = calm.wrong.len() as u32 + calm.wrong_more;
    if wrong == 0 {
        rows.heading("WENT WRONG", None, None);
        if calm.gaps.is_empty() {
            rows.text("nothing", fg(MUTED));
        }
    } else {
        rows.heading_in(Tone::Wrong, "WENT WRONG", Some(wrong), None);
        for wrong in &calm.wrong {
            rows.item(Item {
                id: format!("wrong:{}", wrong.id),
                glyph: "✗",
                tone: Tone::Wrong,
                text: wrong.text.clone(),
                right: wrong.right.clone(),
                open: Some(Action::Link(wrong.target.clone())),
                ..Item::default()
            });
        }
        more(&mut rows, calm.wrong_more, Screen::Health);
    }
    for gap in &calm.gaps {
        rows.text(&format!("? {gap}"), bold(ATTENTION));
    }
    space(&mut rows);
    if calm.handled == "nothing" {
        rows.heading("HANDLED WITHOUT YOU", None, None);
        rows.text("nothing", fg(MUTED));
    } else {
        rows.heading("HANDLED WITHOUT YOU", None, Some(("see the list", show(Screen::Round, ""))));
        rows.text(&format!("✓ {}", calm.handled), fg(TEXT));
    }
    space(&mut rows);
    rows.links(&format!("Goals: {}", calm.goals), vec![("Goals", show(Screen::Goals, "")), ("Health", show(Screen::Health, ""))]);
    // What a person put here, last: a tile never stands before the page's own parts.
    for tile in page.tiles.iter().filter(|t| t.pinned).take(tiles::PINNED) {
        rows.gap();
        rows.append(tiles::draw_tile(app, page, tile, width));
    }
    rows
}

/// How the stages are drawn.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageLayout {
    Boxes { per_row: usize, w: u16 },
    /// One line for each.
    Lines,
}

/// Narrowest box of a stage, and its arrow.
const BOX: usize = 17;

pub fn stage_boxes(stages: &[StageView], width: u16) -> StageLayout {
    if width < NORMAL {
        return StageLayout::Lines;
    }
    let room = width as usize - 2;
    let per_row = ((room + 1) / (BOX + 1)).min(stages.len()).max(1);
    let w = ((room + 1) / per_row - 1).min(30);
    StageLayout::Boxes { per_row, w: w as u16 }
}

pub(super) fn stage_counts(stage: &StageView) -> (String, String) {
    let run = if stage.limit > 0 {
        format!("{} of {} run", stage.running, stage.limit)
    } else if stage.running > 0 {
        format!("{} run", stage.running)
    } else if stage.today > 0 {
        format!("{} today", stage.today)
    } else {
        String::new()
    };
    let mut rest = Vec::new();
    if stage.waiting > 0 {
        rest.push(format!("{} wait", stage.waiting));
    }
    if stage.failed > 0 {
        rest.push(format!("{} failed", stage.failed));
    }
    if stage.today > 0 && (stage.limit > 0 || stage.running > 0) {
        rest.push(format!("{} today", stage.today));
    }
    (run, rest.join(", "))
}

fn stages(rows: &mut Rows, page: &FactoryPage) {
    match stage_boxes(&page.stages, rows.width) {
        StageLayout::Lines => {
            for stage in &page.stages {
                let (run, rest) = stage_counts(stage);
                let right = [run, rest].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                let glyph = if stage.running > 0 { "▶" } else { "○" };
                let name = clean(&stage.name);
                let mut spans = vec![(format!("{glyph} {name}"), fg(TEXT)), (format!("  {right}"), fg(GRAY))];
                if stage.full {
                    spans.insert(1, ("  ◆ full".into(), bold(ATTENTION)));
                }
                rows.line(spans);
            }
        }
        StageLayout::Boxes { per_row, w } => {
            let w = w as usize;
            for (n, row) in page.stages.chunks(per_row).enumerate() {
                let mut lines: Vec<Vec<(String, ratatui::style::Style)>> = vec![Vec::new(); 4];
                for (i, stage) in row.iter().enumerate() {
                    let (set, style) = if stage.full { (&crate::paint::HEAVY, bold(ATTENTION)) } else { (&crate::paint::LIGHT, fg(GRAY)) };
                    let mark = if stage.full { " ◆ full" } else { "" };
                    let title = format!(" {}{mark} ", truncate(&clean(&stage.name), w - 4 - text_width(mark)));
                    let (run, rest) = stage_counts(stage);
                    let cell = |text: &str| {
                        let text = truncate(text, w - 4);
                        format!(" {text}{} ", " ".repeat(w - 4 - text_width(&text)))
                    };
                    lines[0].push((format!("{}{title}{}{}", set.tl, set.h.repeat(w - 2 - text_width(&title)), set.tr), style));
                    for (line, text) in [(1, &run), (2, &rest)] {
                        lines[line].extend([(set.v.to_owned(), style), (cell(text), fg(TEXT)), (set.v.to_owned(), style)]);
                    }
                    lines[3].push((format!("{}{}{}", set.bl, set.h.repeat(w - 2), set.br), style));
                    let last = n * per_row + i + 1 == page.stages.len();
                    for (l, line) in lines.iter_mut().enumerate() {
                        line.push(((if l == 1 && !last { "→" } else { " " }).to_owned(), fg(GRAY)));
                    }
                }
                for line in lines {
                    rows.line(line);
                }
            }
        }
    }
}

/// The state as a line: "▶ Running · 3 agents · budget 55 %".
pub(crate) fn state_line(page: &FactoryPage, known: bool) -> String {
    if !known {
        return format!("{} {}", RunState::Unknown.glyph(), RunState::Unknown.word());
    }
    let mut parts = vec![{
        let (glyph, word) = calm::state(page);
        format!("{glyph} {word}")
    }];
    let runs = (page.runs_total as usize).max(page.runs.len());
    if runs > 0 {
        parts.push(if runs == 1 { "1 agent".into() } else { format!("{runs} agents") });
    }
    if let Some(budget) = page.health.budgets.iter().max_by(|a, b| a.used.unwrap_or(0.0).total_cmp(&b.used.unwrap_or(0.0))) {
        match budget.used {
            Some(used) => parts.push(format!("budget {:.0} %", used * 100.0)),
            None => parts.push("budget not known".into()),
        }
        if budget.mode == BudgetMode::Turbo {
            parts.push("turbo".into());
        }
    }
    parts.join(" · ")
}

/// The factory's own switches: a factory that Atelier runs can be paused,
/// another one has only what its file names, a group has none.
pub(crate) fn controls(app: &App, page: &FactoryPage) -> Vec<Button> {
    let control = |label: &str, act: ControlAct| {
        let subject = data::subject(&Op::Control { factory: String::new(), act: act.clone() });
        Button::new(label, Action::Control(act)).off_when(!data::busy(app, &subject).is_empty(), "It is on its way.")
    };
    match page.source {
        PageSource::Engine => match page.state {
            _ if page.emergency => vec![control("End the emergency stop", ControlAct::EndEmergency)],
            RunState::Paused | RunState::Stopped => vec![control("Start new work again", ControlAct::Resume)],
            _ => vec![control("Pause new work", ControlAct::Pause)],
        },
        PageSource::Watched => page.controls.iter().map(|c| control(&format!("{} {}", if c.on { "■" } else { "□" }, c.name), ControlAct::Named { id: c.id.clone() })).collect(),
        PageSource::Group | PageSource::Unknown => Vec::new(),
    }
}

pub(crate) fn working_head(app: &App, page: &FactoryPage, width: u16) -> Rows {
    let now = data::now(app);
    let known = data::off(app, page).is_none();
    let mut rows = Rows::new(width);
    tabs(&mut rows, app, &page.name);
    if page.layout.version == 1 {
        if !page.layout.views.is_empty() {
            let mut views = vec![Button::new("All work", Action::CustomView(String::new()))];
            for v in &page.layout.views {
                let label = if v.id == app.works.custom_view { format!("▸ {}", v.title) } else { v.title.clone() };
                views.push(Button::new(&label, Action::CustomView(v.id.clone())));
            }
            rows.buttons(views);
        }
        if !page.layout.error.is_empty() { rows.text(&format!("! Theme: {}", page.layout.error), bold(ATTENTION)); }
    }
    rows.text(&state_line(page, known), bold(if known { ACCENT } else { ATTENTION }));
    rows.buttons(controls(app, page));
    if !known {
        let (headline, sub) = data::trouble(app, page).unwrap_or_else(|| (calm::calm(page, now).headline, String::new()));
        rows.text(&headline, bold(ATTENTION));
        rows.text(&sub, fg(GRAY));
    } else if let Some(full) = page.stages.iter().find(|s| s.full).filter(|_| calm::state(page).1 != "Waits") {
        let name = clean(&full.name);
        rows.text(&format!("{name} is full: {} wait and the limit is {}. New work waits for it.", full.waiting, full.limit), fg(TEXT));
    } else {
        let calm = calm::calm(page, now);
        rows.text(&calm.headline, fg(TEXT));
    }
    if let Some(pause) = calm::pause(page).filter(|_| known) {
        if calm::calm(page, now).headline != pause.line {
            rows.text(&pause.line, fg(TEXT));
        }
        rows.text(calm::STILL_STARTS, fg(GRAY));
    }
    rows
}

/// A question to the factory: that it is one, and what an agent said.
fn question(request: &canvas_model::works::RequestView, now: u64) -> Item {
    let (right, detail) = match &request.answer {
        Some(answer) => (format!("answered {} ago", format_age(answer.at_ms, now)), format!("Answer: {}", answer.text)),
        None if request.state == NoteState::Question => ("question · it needs you".into(), String::new()),
        None => ("question · no answer yet".into(), String::new()),
    };
    // It is no todo: there is nothing to open in Tasks.
    let open = if request.answer.is_some() { Some(Action::ReadAnswer(request.id.clone())) } else { (request.state == NoteState::Question).then(|| show(Screen::Needs, "")) };
    Item { id: format!("request:{}", request.id), glyph: request.state.glyph(), text: request.title.clone(), right, detail, said: true, open, ..Item::default() }
}

pub(crate) fn run_line(app: &App, run: &canvas_model::works::RunView, narrow: bool) -> Item {
    let age = format_age(run.since_ms, data::now(app));
    let stage = clean(&run.stage);
    let state = run.live_state();
    Item {
        id: format!("run:{}", run.id),
        glyph: state.glyph(),
        tone: if state == RunState::Running { Tone::Good } else { Tone::Needs },
        text: run.title.clone(),
        right: format!("{stage} · {age}"),
        link: if narrow { "" } else { "view" },
        open: Some(Action::ViewRun(run.id.clone())),
        buttons: data::current(app).filter(|p| p.feedback_enabled).map(|p| super::feedback::buttons(p, super::feedback::run_item(run))).unwrap_or_default(),
        ..Item::default()
    }
}

/// "✓ 4 on time", "△ 1 late", "✗ 1 missed": only what is there.
pub(crate) fn loop_counts(page: &FactoryPage) -> Vec<String> {
    let states = [LoopState::OnTime, LoopState::Late, LoopState::Missed, LoopState::Failed, LoopState::Paused, LoopState::New, LoopState::Unknown];
    let parts: Vec<String> = states
        .into_iter()
        .filter_map(|s| match page.loops.iter().filter(|l| l.state == s).count() {
            0 => None,
            n => Some(format!("{} {n} {}", s.glyph(), s.word())),
        })
        .collect();
    if parts.is_empty() { vec!["no loops yet".into()] } else { parts }
}

pub(super) fn request_line(page: &FactoryPage, request: &canvas_model::works::RequestView, now: u64) -> Item {
    if request.question {
        return question(request, now);
    }
    let place = if request.state == NoteState::InWork && request.stage.starts_with("? ") { clean(&request.stage) }
        else if request.state == NoteState::InWork && !request.stage.is_empty() { format!("in {}", clean(&request.stage)) } else { request.state.word().to_owned() };
    let steps = if request.of > 0 { format!(" · {} of {}", request.done, request.of) } else { String::new() };
    Item {
        id: format!("request:{}", request.id), glyph: request.state.glyph(), text: request.title.clone(), right: format!("{place}{steps}"),
        buttons: if page.feedback_enabled { super::feedback::buttons(page, super::feedback::item(canvas_model::works::feedback::Kind::Step, &request.id, &request.title, &request.words)) } else { Vec::new() },
        open: Some(Action::GoTasks(request.id.clone())), ..Item::default()
    }
}

/// Compact data cards for the text view, the dashboard and named workflows.
type Component = (String, Screen, Vec<(String,String)>);

pub(super) fn component(page: &FactoryPage, key: &str, limit: usize) -> Option<Component> {
    let (title, screen, items): (_,_,Vec<_>) = match key {
        "round" => (calm::round_label(page), Screen::Round, page.rounds.iter().flat_map(|r| &r.notes).take(limit).map(|n| (n.id.clone(),format!("{} {} · {}",n.state.glyph(),n.state.word(),n.words))).collect()),
        "ready" | "outputs" | "outbox" => ("Ready for you".into(), Screen::Needs, page.ready.iter().take(limit).map(|r|(format!("ready:{}",r.id),r.title.clone())).collect()),
        "goals" => ("Goals".into(), Screen::Goals, page.goals.iter().take(limit).map(|g|(g.id.clone(),format!("{} · {}",g.title,super::goals::state(g)))).collect()),
        "needs" => ("Needs you".into(), Screen::Needs, page.needs.iter().take(limit).map(|n|(n.id.clone(),format!("◆ {}",n.title))).collect()),
        "loops" => ("Loops".into(), Screen::Loops, page.loops.iter().take(limit).map(|l|(l.id.clone(),format!("{} {} · {}",l.state.glyph(),l.name,l.state.word()))).collect()),
        "requests" => ("Requests".into(), Screen::Overview, page.requests.iter().take(limit).map(|r|(format!("request:{}",r.id),format!("{} {} · {}",r.state.glyph(),r.title,r.state.word()))).collect()),
        "runs" => ("Now".into(), Screen::Health, page.runs.iter().take(limit).map(|r|(format!("run:{}",r.id),format!("{} {} · {} · {}",r.live_state().glyph(),r.agent,r.stage,r.title))).collect()),
        "waits" => ("Waiting".into(), Screen::Queue, page.waits.iter().take(limit).map(|w|(format!("step:{}",w.id),format!("{} · {}",w.title,w.why))).collect()),
        "queue" | "priorities" => ("Priorities".into(), Screen::Queue, page.queue.iter().take(limit).enumerate().map(|(i,id)| (format!("step:{id}"),format!("{}. {} · {}",i+1,id,page.plan_reasons.get(id).map_or("Queue order",String::as_str)))).collect()),
        "resources" => ("Resources".into(),Screen::Health,page.resources.iter().take(limit).map(|r|(format!("resource:{}",r.id),format!("{} · {}",r.name,if r.ready {"Ready"} else {"Waiting"}))).collect()),
        "stages" => ("Stages".into(),Screen::Overview,page.stages.iter().take(limit).map(|s| (String::new(),format!("{} · {} running",s.name,s.running))).collect()),
        _ => return None,
    };
    let label = if key == "needs" { title } else { page.layout.labels.get(key).cloned().unwrap_or(title) };
    Some((label,screen,items))
}

/// The working view below its first lines.
pub fn working(app: &App, page: &FactoryPage, width: u16) -> Rows {
    const LINES: usize = 6;
    let now = data::now(app);
    let mut rows = Rows::new(width);
    let layout = &page.layout;
    let label = |key: &str, fallback: &'static str| layout.labels.get(key).filter(|_| layout.version == 1).map_or(fallback, String::as_str);
    let running = |w: u16| {
        let mut out = Rows::new(w);
        let total = page.runs_total.max(page.runs.len() as u32);
        out.heading(label("runs", "RUNNING NOW"), Some(total), None);
        for run in page.runs.iter().take(LINES) {
            out.item(run_line(app, run, w < 60));
        }
        more(&mut out, total - page.runs.len().min(LINES) as u32, Screen::Health);
        if total == 0 {
            out.text("nothing", fg(MUTED));
        }
        out
    };
    let waiting = |w: u16| {
        let mut out = Rows::new(w);
        let total = page.waits_total.max(page.waits.len() as u32);
        out.heading(label("waits", "WAITING, AND WHY"), Some(total), (page.source == PageSource::Engine).then(|| ("open", show(Screen::Queue, ""))));
        for wait in page.waits.iter().take(LINES) {
            let why = clean(&wait.why);
            let tone = if why.is_empty() { Tone::Wrong } else { Tone::Plain };
            out.item(Item { id: format!("wait:{}", wait.id), glyph: "⋯", tone, text: wait.title.clone(), right: if why.is_empty() { "no reason given".into() } else { why }, ..Item::default() });
        }
        let left = total - page.waits.len().min(LINES) as u32;
        if left > 0 {
            out.text(&format!("and {left} more"), fg(MUTED));
        }
        if total == 0 {
            out.text("nothing", fg(MUTED));
        }
        out
    };
    let needs = |w: u16| {
        let mut out = Rows::new(w);
        let total = page.needs_total.max(page.needs.len() as u32);
        out.heading_in(if total > 0 { Tone::Needs } else { Tone::Plain }, "NEEDS YOU", Some(total), Some(("open", show(Screen::Needs, ""))));
        for need in page.needs.iter().take(calm::LINES) {
            out.item(super::needs::line(app, need, w));
        }
        more(&mut out, total - page.needs.len().min(calm::LINES) as u32, Screen::Needs);
        if total == 0 {
            if page.todos_unknown || page.needs_unknown {
                out.text("? not known", bold(ATTENTION));
            } else {
                out.text("Nothing waits for you.", fg(MUTED));
            }
        }
        out
    };
    let requests = |w: u16| {
        let mut out = Rows::new(w);
        let total = page.requests_total.max(page.requests.len() as u32);
        out.heading(label("requests", "YOUR REQUESTS"), Some(total), None);
        for request in page.requests.iter().take(LINES) {
            out.item(request_line(page, request, now));
        }
        let left = total - page.requests.len().min(LINES) as u32;
        if left > 0 {
            out.text(&format!("and {left} more"), fg(MUTED));
        }
        if total == 0 {
            out.text(if page.todos_unknown { "? not known" } else { "none" }, fg(MUTED));
        }
        out
    };
    let reports = |w: u16| {
        let mut out = Rows::new(w);
        let threads = super::outbox::threads(app, page);
        let unread = threads.iter().filter(|t| t.unread > 0).count();
        out.heading(label("outbox", "OUTBOX"), app.reports.inbox.as_ref().map(|_| unread as u32), Some(("open", show(Screen::Outbox, ""))));
        if app.reports.inbox.is_none() {
            out.text("The inbox has not come yet.", fg(MUTED));
        } else if unread == 0 {
            out.text("Nothing unread.", fg(MUTED));
        }
        for t in threads.iter().filter(|t| t.unread > 0).take(calm::LINES) {
            let mut item = super::outbox::line(app, &t.latest, t.ids.len(), true);
            item.id.insert_str(0, "report:");
            out.item(item);
        }
        more(&mut out, unread.saturating_sub(calm::LINES) as u32, Screen::Outbox);
        out
    };
    let pair = |mut a: Rows, b: Rows| {
        a.gap();
        a.append(b);
        a
    };
    let mut order = layout.order(&app.works.custom_view);
    if let Some(tile) = app.works.selected.get(&Screen::Overview).filter(|id|id.starts_with("tile:"))
        && !order.contains(&"tiles") && !order.contains(&tile.as_str()) {
        order.push(tile);
    }
    let mut sections = order.as_slice();
    while let Some((&key, rest)) = sections.split_first() {
        sections = rest;
        match key {
            "stages" if !page.stages.is_empty() => {
                let top = rows.len();
                stages(&mut rows, page);
                rows.strip = Some(top..rows.len());
            }
            "loops" => {
                rows.part_links(label("loops", "LOOPS"), &loop_counts(page), vec![("open", show(Screen::Loops, ""))]);
                rows.gap();
            }
            "needs" if rest.starts_with(&["runs", "waits", "requests", "outbox"]) => {
                sections = &rest[4..];
                if width >= WIDE {
                    let w = (width - 4) / 3;
                    let right = width - 4 - 2 * w;
                    rows.append(columns(columns(needs(w), pair(running(w), waiting(w)), 2), pair(requests(right), reports(right)), 2));
                } else if width >= NORMAL {
                    let w = (width - 2) / 2;
                    let right = width - 2 - w;
                    rows.append(columns(pair(pair(running(w), needs(w)), reports(w)), pair(waiting(right), requests(right)), 2));
                } else {
                    for part in [running(width), waiting(width), needs(width), requests(width), reports(width)] {
                        rows.append(part);
                    }
                }
            }
            "needs" => rows.append(needs(width)),
            "runs" => rows.append(running(width)),
            "waits" => rows.append(waiting(width)),
            "requests" => rows.append(requests(width)),
            "outbox" | "outputs" => rows.append(reports(width)),
            "goals" if !page.goals.is_empty() || page.todos_unknown => {
                rows.gap();
                rows.heading(label("goals", "GOALS"), None, Some(("open", show(Screen::Goals, ""))));
                if page.todos_unknown { rows.text("? not known", bold(ATTENTION)); }
                for g in &page.goals {
                    let proof: String = g.done_when.iter().map(|line| calm::done_glyph(line.state)).collect();
                    let counts = format!("{} in work · {} blocked", g.steps_in_work, g.steps_blocked);
                    rows.item(Item { id: format!("goal:{}", g.id), glyph: if g.rests { "○" } else { "▶" }, text: g.title.clone(), right: super::goals::state(g),
                        detail: format!("{proof}  {counts}"), open: Some(show(Screen::Goals, &g.id)), ..Item::default() });
                }
            }
            "resources" if !page.resources.is_empty() => {
                rows.gap();
                rows.heading(label("resources", "SHARED: ONE AT A TIME"), None, None);
                for r in &page.resources { rows.item(super::health::resource(r, now)); }
            }
            key if key.starts_with("tile:") => {
                if let Some(tile) = page.tiles.iter().find(|t| t.id == key[5..]) { rows.append(tiles::draw_tile(app,page,tile,width)); }
                else { rows.text("? Tile data unavailable.",fg(MUTED)); }
            }
            "round" | "ready" | "priorities" | "queue" => {
                if let Some((name,screen,items)) = component(page,key,layout.limit(key)) {
                    rows.heading(&name,None,Some(("open",show(screen,""))));
                    if items.is_empty() { rows.text("No items reported.",fg(MUTED)); }
                    for (id,text) in items { rows.item(Item {id:format!("{key}:{id}"),text,open:Some(show(screen,&id)),..Item::default()}); }
                }
            }
            "tiles" if !page.tiles.is_empty() => {
                rows.gap();
                rows.heading(label("tiles", "TILES OF THIS FACTORY"), None, None);
                rows.append(tiles::all(app, page, width));
            }
            _ => {
                let Some((i, p)) = layout.panels.iter().enumerate().find(|(_, p)| p.id == key) else { continue };
                rows.gap();
                let top = rows.len();
                rows.heading(&format!("FROM THIS FACTORY · {}", clean(&p.title)), None, None);
                if !p.error.is_empty() {
                    rows.text(&format!("! {}", p.error), bold(ATTENTION));
                } else if let Ok(body) = canvas_model::works::layout::panel_body(&p.content, page, false) {
                    rows.quote(&body, fg(TEXT));
                }
                rows.panels.push((top..rows.len(), i));
            }
        }
    }
    rows
}
