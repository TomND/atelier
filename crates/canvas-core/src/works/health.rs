//! Health: whether the factory is alive, what repaired it, its budget, and
//! the two switches that stop it.

use canvas_model::works::{BudgetMode, ControlAct, FactoryPage, LinkState, LinkView, Op, PageSource, PageTarget, ResourceView, RunView, UNSEEN_CHANGES, calm};

use super::overview::{NORMAL, WIDE, controls, run_line};
use super::rows::{Button, Item, Rows, Tone, clean, columns};
use super::{Action, data, forms};
use crate::app::App;
use crate::paint::{ATTENTION, GRAY, MUTED, TEXT, bold, fg};
use crate::paths::format_age;

/// How a link is: a state that is old says so, whatever it said then.
fn state(link: &LinkView, now: u64) -> LinkState {
    match link.state {
        LinkState::Ok if link.old_after_ms > 0 && now.saturating_sub(link.seen_ms) > link.old_after_ms => LinkState::Late,
        s => s,
    }
}

pub(super) fn mark(state: LinkState) -> (&'static str, &'static str) {
    match state {
        LinkState::Ok => ("✓", "ok"),
        LinkState::Late => ("△", "late"),
        LinkState::Bad => ("!", "not working"),
        LinkState::Off => ("■", "off"),
        LinkState::Unknown => ("?", "not known"),
    }
}

/// The chain with each link's state as it can be known: after a broken link
/// nothing is known.
pub(crate) fn chain(page: &FactoryPage, now: u64) -> Vec<(String, LinkState, String)> {
    let mut broken = false;
    page.health
        .links
        .iter()
        .map(|l| {
            let s = if broken { LinkState::Unknown } else { state(l, now) };
            broken |= matches!(s, LinkState::Bad | LinkState::Late);
            let mut name = clean(&l.name);
            if let Some(first) = name.chars().next() {
                name = first.to_uppercase().chain(name.chars().skip(1)).collect();
            }
            (name, s, clean(&l.note))
        })
        .collect()
}

/// One sentence about the chain.
pub(crate) fn sentence(page: &FactoryPage, now: u64) -> String {
    let chain = chain(page, now);
    if page.source == PageSource::Watched {
        return "Another program runs this factory. Atelier only reads its status file.".into();
    }
    match chain.iter().find(|(_, s, _)| matches!(s, LinkState::Bad | LinkState::Late)) {
        Some((name, ..)) if name == "Keeper" => "The Keeper does not answer. The service starts it again.".into(),
        Some((name, s, _)) => format!("{name}: {}.", mark(*s).1),
        None if chain.is_empty() => "Nothing runs here by itself.".into(),
        None if chain.iter().all(|(_, s, _)| *s == LinkState::Ok) => "The factory is alive, and it can repair itself.".into(),
        None => "Not everything is known now.".into(),
    }
}

pub fn head(app: &App, page: &FactoryPage, width: u16) -> Rows {
    let mut rows = Rows::new(width);
    let mut buttons = controls(app, page);
    if page.source == PageSource::Engine && !page.emergency {
        buttons.push(Button::new("Stop now", Action::StopNow(false)));
    }
    rows.title("Health", buttons);
    let sentence = sentence(page, data::now(app));
    let good = sentence.starts_with("The factory is alive");
    rows.text(&sentence, bold(if good || page.source != PageSource::Engine { TEXT } else { ATTENTION }));
    if page.emergency {
        rows.text("! The emergency stop is on: nothing runs until you end it.", bold(ATTENTION));
    }
    rows
}

/// All that went wrong, and what is not known (the calm view shows three).
fn wrong(page: &FactoryPage, rows: &mut Rows) {
    let all = calm::went_wrong(page);
    let unsent = page.wrong_total.saturating_sub(page.wrong.len() as u32);
    let total = all.len() as u32 + unsent;
    if total == 0 && page.gaps.is_empty() {
        return;
    }
    rows.heading_in(if total > 0 { Tone::Wrong } else { Tone::Plain }, "WENT WRONG", (total > 0).then_some(total), None);
    for w in all {
        let open = (!matches!(w.target, PageTarget::Health | PageTarget::None | PageTarget::Unknown)).then(|| Action::Link(w.target.clone()));
        rows.item(Item { id: format!("wrong:{}", w.id), glyph: "✗", tone: Tone::Wrong, text: w.text, right: w.right, open, ..Item::default() });
    }
    if unsent > 0 {
        rows.text(&format!("and {unsent} more that did not fit"), fg(MUTED));
    }
    for gap in &page.gaps {
        rows.text(&format!("? {gap}"), bold(ATTENTION));
    }
    rows.gap();
}

fn machine_lines(machine: &canvas_model::works::MachineView, now: u64) -> Vec<String> {
    if machine == &Default::default() {
        return Vec::new();
    }
    let mut lines = Vec::new();
    for (name, sample, percent) in [("Load", &machine.load_percent, true), ("Disk free", &machine.disk_free_bytes, false), ("Memory free", &machine.memory_free_bytes, false)] {
        let line = match sample {
            Some(s) => {
                let value = if percent { format!("{}%", s.value) } else { format!("{:.1} GB", s.value as f64 / (1_u64 << 30) as f64) };
                let age = if s.at_ms > now { "age unknown".into() } else { format!("{} ago", format_age(s.at_ms, now)) };
                format!("{name}: {value} · {age}")
            }
            None => format!("{name}: not known"),
        };
        lines.push(line);
    }
    lines
}

#[test]
fn health_shows_load_disk_and_memory_with_their_age() {
    use canvas_model::works::{MachineView, Reading};
    let machine = MachineView {
        load_percent: Some(Reading { value: 25, at_ms: 99_000 }),
        disk_free_bytes: Some(Reading { value: 8 << 30, at_ms: 98_000 }),
        memory_free_bytes: Some(Reading { value: 2 << 30, at_ms: 40_000 }),
    };
    assert_eq!(machine_lines(&machine, 100_000), ["Load: 25% · 1s ago", "Disk free: 8.0 GB · 2s ago", "Memory free: 2.0 GB · 1m ago"]);
}

pub fn rows(app: &App, page: &FactoryPage, width: u16) -> Rows {
    let now = data::now(app);
    let mut rows = Rows::new(width);
    let chain = chain(page, now);
    let line: Vec<String> = chain.iter().map(|(name, s, note)| format!("{} {name}{}", mark(*s).0, if note.is_empty() { String::new() } else { format!(" ({note})") })).collect();
    if width >= WIDE {
        rows.text(&line.join(" → "), fg(TEXT));
    } else {
        for (name, s, note) in &chain {
            let bad = matches!(s, LinkState::Bad | LinkState::Late);
            let words = [mark(*s).1, note].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
            rows.item(Item { id: format!("link:{name}"), glyph: mark(*s).0, tone: if bad { Tone::Wrong } else { Tone::Plain }, text: name.clone(), right: words, ..Item::default() });
        }
    }
    if !chain.is_empty() {
        rows.strip = Some(0..rows.len());
    }
    rows.gap();
    wrong(page, &mut rows);
    let two = width >= NORMAL;
    let left_w = if two { (width - 2) / 2 } else { width };
    let mut left = Rows::new(left_w);
    for line in machine_lines(&page.health.machine, now) {
        left.text(&line, fg(TEXT));
    }
    left.heading("LAST START AND REPAIRS", None, None);
    if page.health.repairs.is_empty() {
        left.text("none", fg(MUTED));
    }
    for (i, r) in page.health.repairs.iter().enumerate() {
        left.item(Item { id: format!("repair:{i}"), glyph: if r.ok { "✓" } else { "✗" }, tone: if r.ok { Tone::Plain } else { Tone::Wrong }, text: r.text.clone(), right: format!("{} ago", format_age(r.at_ms, now)), ..Item::default() });
    }
    left.gap();
    let failed = page.failed_total.max(page.failed.len() as u32);
    left.heading_in(if failed > 0 { Tone::Wrong } else { Tone::Plain }, "RUNS THAT FAILED", Some(failed), None);
    left.text(&format!("{failed} of {} runs", page.finished_total.max(failed)), fg(GRAY));
    for run in &page.failed {
        let tries = if run.of > 0 { format!(" · try {} of {}", run.tries, run.of) } else { String::new() };
        left.item(Item { glyph: "✗", tone: Tone::Wrong, detail: run.error.clone(), right: format!("{}{tries}", clean(&run.stage)), ..run_line(app, run, true) });
    }
    if !page.runs.is_empty() {
        left.gap();
        left.heading("RUNNING NOW", Some(page.runs_total.max(page.runs.len() as u32)), None);
        for run in &page.runs {
            left.item(run_line(app, run, true));
        }
    }
    let mut right = Rows::new(if two { width - left_w - 2 } else { width });
    right.heading("BUDGET", None, None);
    if page.health.budgets.is_empty() {
        right.text("not known", fg(MUTED));
    }
    for b in &page.health.budgets {
        let mode = match b.mode {
            BudgetMode::Normal => "normal",
            BudgetMode::Turbo => "turbo",
            BudgetMode::Slow => "slow",
            BudgetMode::Hold => "on hold",
            BudgetMode::Unknown => "not known",
        };
        let used = match b.used.filter(|u| u.is_finite()) {
            Some(used) => {
                let full = (used.clamp(0.0, 1.0) * 10.0).round() as usize;
                format!("{}{} {:.0} % used", "▇".repeat(full), "░".repeat(10 - full), used * 100.0)
            }
            None => "? use not known".into(),
        };
        right.text(&format!("{} · {mode}", clean(&b.agent)), fg(TEXT));
        let mut line = used;
        if b.reserve.is_finite() && b.reserve > 0.0 {
            line.push_str(&format!(", {:.0} % kept for you", b.reserve * 100.0));
        }
        right.text(&line, fg(TEXT));
        if b.rests {
            right.text(&format!("{}. {}", clean(&b.reason), calm::STILL_STARTS), fg(GRAY));
        } else if !b.reason.is_empty() || b.until_ms > now {
            let until = if b.until_ms > now { format!("for {} more", format_age(now, b.until_ms)) } else { String::new() };
            right.text(&[clean(&b.reason), until].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(", "), fg(GRAY));
        }
        if page.source == PageSource::Engine {
            let sending = app.works.pending.values().any(|p| p.done.is_none() && p.factory == page.id && matches!(&p.what, super::send::What::Works(Op::Control { act: ControlAct::Budget { agent, .. }, .. }) if *agent == b.agent));
            right.buttons(vec![Button::new(&format!("Change the budget of {}", clean(&b.agent)), Action::BudgetAsk(b.agent.clone())).off_when(sending, "It is on its way.")]);
        }
    }
    right.gap();
    if !page.loops.is_empty() {
        right.heading("HOW FREE IS EACH LOOP?", None, None);
        for l in &page.loops {
            right.item(Item { id: format!("freedom:{}", l.id), text: l.name.clone(), right: super::loops::freedom(l.freedom),
                open: Some(super::overview::show(super::Screen::Loops, &l.id)), ..Item::default() });
        }
        right.gap();
    }
    right.heading("GUARDS", None, None);
    if page.health.guards.is_empty() {
        right.text("none", fg(MUTED));
    }
    for g in &page.health.guards {
        right.item(Item { id: format!("guard:{}", g.name), glyph: if g.ok { "✓" } else { "!" }, tone: if g.ok { Tone::Plain } else { Tone::Wrong }, text: g.name.clone(), right: format!("{}{}", clean(&g.text), if g.ok { "" } else { " · new work waits" }), ..Item::default() });
    }
    if !page.health.kept_places.is_empty() {
        right.gap();
        right.heading("KEPT PLACES", None, None);
        right.text(&page.health.kept_places, fg(TEXT));
    }
    if page.source == PageSource::Engine && !page.resources.is_empty() {
        right.gap();
        right.heading("SHARED: ONE AT A TIME", None, None);
        for r in &page.resources {
            let act = if r.yours_until_ms > now { ControlAct::Release { resource: r.id.clone() } } else { ControlAct::Claim { resource: r.id.clone(), until_ms: 0 } };
            let sent = |act: &ControlAct| matches!(act, ControlAct::Claim { resource, .. } | ControlAct::Release { resource } if *resource == r.id);
            let busy = app.works.pending.values().any(|p| p.done.is_none() && p.factory == page.id && matches!(&p.what, super::send::What::Works(Op::Control { act, .. }) if sent(act)));
            let button = if r.yours_until_ms > now { Button::new("Give it back", Action::Control(act)) } else { Button::new("Take it for yourself", Action::ClaimAsk(r.id.clone())) };
            right.item(Item { buttons: vec![button], busy: if busy { "sending…".into() } else { String::new() }, ..resource(r, now) });
        }
    }
    if page.live_until_ms > now {
        right.gap();
        right.heading("YOU WORK ALONG", None, None);
        right.text(&format!("Long work waits for {} more.", format_age(now, page.live_until_ms)), fg(TEXT));
        if page.source == PageSource::Engine {
            let sending = !data::busy(app, &data::subject(&Op::Control { factory: String::new(), act: ControlAct::EndLive })).is_empty();
            right.buttons(vec![Button::new("I am away: end this now", Action::Control(ControlAct::EndLive)).off_when(sending, "It is on its way.")]);
        }
    }
    let granted: Vec<_> = page.standing.iter().filter(|s| s.granted && s.until_ms > now).collect();
    if !granted.is_empty() {
        right.gap();
        right.heading("MAY DO WITHOUT ASKING", Some(granted.len() as u32), None);
        for s in granted {
            let used = if s.last_ms > 0 { format!("used {}×, last {} ago", s.uses, format_age(s.last_ms, now)) } else { "not used yet".into() };
            let often = if s.per_day > 0 { format!(" · at most {} in 24 hours", s.per_day) } else { String::new() };
            let buttons = vec![Button::new("Change it", Action::Grant { need: s.id.clone(), rev: s.rev }), Button::new("End it", Action::EndStanding(s.id.clone()))];
            right.item(Item { id: format!("standing:{}", s.id), glyph: "✓", text: canvas_model::reports::show_hidden(&s.text), buttons, busy: data::busy(app, &format!("standing:{}", s.id)), detail: format!("{used}{often} · for {} more", format_age(now, s.until_ms)), ..Item::default() });
            // Also what stops it: the place of a run that nobody said.
            for line in s.why.lines().filter(|line| !line.trim().is_empty()) {
                right.whole(&format!("  {line}"), fg(GRAY));
            }
        }
    }
    // Seldom used, so it stands last: under the shorter column.
    let mut last = Rows::new(left_w);
    if matches!(page.source, PageSource::Engine | PageSource::Watched) {
        last.heading("CONNECTION", None, None);
        if page.source == PageSource::Engine {
            last.text("Did another engine run this factory before?", fg(MUTED));
            last.buttons(vec![Button::new("Take over", Action::TakeOver)]);
            last.gap();
        }
        last.text("This page follows the file .canvas/factory.yaml of the group.", fg(MUTED));
        last.buttons(vec![Button::new("Disconnect this factory", Action::DisconnectAsk)]);
    }
    if two {
        left.gap();
        left.append(last);
        rows.append(columns(left, right, 2));
    } else {
        left.gap();
        left.append(right);
        left.gap();
        left.append(last);
        rows.append(left);
    }
    if let Some(answers) = &page.health.rule_answers {
        rows.gap();
        rows.heading(&format!("Answered for you by rules today: {}", answers.len()), None, None);
        if !page.health.rights.is_empty() { rows.whole(&format!("Factory may: {}", page.health.rights.join(", ")), fg(GRAY)); }
        if !page.folder.is_empty() {
            let path = format!("{}/.canvas/factory.yaml", page.folder.trim_end_matches(['/', '\\']));
            rows.buttons(vec![Button::new("Edit factory rules", Action::OpenNote(path))]);
        }
        for line in answers.iter().rev() { rows.quote(line, fg(TEXT)); }
    }
    rows
}

/// Who has a resource, since when, and until when.
pub(crate) fn resource(r: &ResourceView, now: u64) -> Item {
    let since = if r.since_ms > 0 { format!(" for {}", format_age(r.since_ms, now)) } else { String::new() };
    let until = if r.until_ms == u64::MAX { ", until release".into() } else if r.until_ms > now { format!(", {} left", format_age(now, r.until_ms)) } else { String::new() };
    let who = match r.by.as_str() {
        "" if r.ready => "free".into(),
        "" => "not ready".into(),
        "you" => format!("you have it{since}{until}"),
        by => format!("{} has it{since}{until}", clean(by)),
    };
    // A run has it, and the person is next.
    let detail = if r.yours_until_ms > now && r.by != "you" { "You get it when that run ends.".to_owned() } else { String::new() };
    Item { id: format!("resource:{}", r.id), glyph: if r.by.is_empty() && r.ready { "○" } else { "■" }, text: r.name.clone(), right: who, detail, ..Item::default() }
}

/// Asks before the factory is taken off. The service does not do it while
/// agents work, so then the stop comes first.
pub(crate) fn disconnect(app: &mut App) {
    let Some(page) = data::current(app) else { return };
    let runs = page.runs_total.max(page.runs.len() as u32);
    if page.source == PageSource::Engine && runs > 0 {
        let work = if runs == 1 { "1 agent works now.".to_owned() } else { format!("{runs} agents work now.") };
        let lines = vec![work, "Stop them first: their work goes back to the queue. Then disconnect the factory here.".into()];
        return super::confirm(app, forms::Confirm::new("Stop the factory first?", lines, "Stop now", Action::StopNow(true)));
    }
    let ends = if page.source == PageSource::Watched { "What ends: this page. The other program goes on with its work." } else { "What ends: nothing starts here by itself any more, and its loops do not run." };
    let lines = vec![
        ends.into(),
        String::new(),
        "What stays: the todos, the notes, the history, and the file factory.yaml.".into(),
        String::new(),
        "To connect it again: open this group here and approve its file (◇ in the list on the left).".into(),
    ];
    let title = format!("Disconnect {}?", clean(&page.name));
    let op = Op::Disconnect { factory: page.id.clone() };
    super::confirm(app, forms::Confirm::new(&title, lines, "Disconnect", Action::Send(op)));
}

/// Stop now asks first and says what it ends.
pub(crate) fn stop_now(app: &mut App, sure: bool) {
    let Some(page) = data::current(app) else { return };
    let op = Op::Control { factory: page.id.clone(), act: ControlAct::StopNow };
    if sure {
        data::send(app, op);
        return;
    }
    let text = if calm::news(page, data::now(app)) != calm::News::Fresh {
        "All agents of this factory stop now. How many run is not known. Their work goes back to the queue.".to_owned()
    } else {
        match page.runs_total.max(page.runs.len() as u32) {
            0 => "No agent runs now. Nothing new starts until you end the stop.".into(),
            1 => "1 agent stops now. Its work goes back to the queue.".into(),
            n => format!("{n} agents stop now. Their work goes back to the queue."),
        }
    };
    let confirm = forms::Confirm::new("Stop now?", vec![text], "Stop now", Action::StopNow(true));
    super::confirm(app, confirm);
}

/// What is known of a run, for one that has no box on the canvas.
pub(crate) fn facts(run: &RunView, now: u64) -> Vec<String> {
    let mut lines = vec![clean(&run.title), String::new()];
    let mut fact = |name: &str, text: String| {
        if !text.is_empty() {
            lines.push(format!("{name}: {text}"));
        }
    };
    fact("Stage", clean(&run.stage));
    fact("Agent", clean(&run.agent));
    fact("Todo", clean(&run.todo));
    if run.since_ms > 0 {
        fact("Started", format!("{} ago", format_age(run.since_ms, now)));
    }
    fact("Last sign of life", if run.seen_ms > 0 { format!("{} ago", format_age(run.seen_ms, now)) } else { "not known".into() });
    if run.of > 0 {
        fact("Try", format!("{} of {}", run.tries, run.of));
    }
    fact("Error", clean(&run.error));
    // Whatever is said of a run, this is not in it.
    lines.extend([String::new(), UNSEEN_CHANGES.to_owned()]);
    lines
}
