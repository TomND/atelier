//! Loops: work that comes back. Whether each one runs when it should, what it
//! found, and why it exists.

use canvas_model::works::{FactoryPage, LoopAct, LoopKind, LoopResult, LoopState, LoopView, LoopWord, calm};

use super::overview::{NORMAL, loop_counts, show};
use super::rows::{Button, Item, Rows, Tone, clean, columns};
use super::{Action, Screen, data, forms, info};
use crate::app::App;
use crate::paint::{ATTENTION, GRAY, MUTED, TEXT, bold, fg};
use crate::paths::format_age;

/// The last results, one mark for each, newest at the right; then `✗` for
/// each run that did not happen.
pub fn strip(history: &[LoopResult], missed: u32, cells: usize) -> String {
    let missed = (missed as usize).min(cells);
    let from = history.len().saturating_sub(cells - missed);
    let marks = history[from..].iter().map(|r| match r.word {
        LoopWord::Found => '■',
        LoopWord::Nothing => '□',
        LoopWord::Failed => '!',
        LoopWord::Unknown => '?',
    });
    marks.chain(std::iter::repeat_n('✗', missed)).collect()
}

/// Numbers as a line of small bars, at most `cells`; the last one is the
/// last number.
pub fn spark(numbers: &[f64], cells: usize) -> String {
    const BARS: [char; 7] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇'];
    let all: Vec<f64> = numbers.iter().copied().filter(|n| n.is_finite()).collect();
    if all.is_empty() || cells == 0 {
        return String::new();
    }
    let n = all.len().min(cells);
    // Spread over all of them; the last bar is the last number.
    let picked: Vec<f64> = (0..n).map(|i| all[if n == 1 { all.len() - 1 } else { i * (all.len() - 1) / (n - 1) }]).collect();
    let (low, high) = all.iter().fold((f64::MAX, f64::MIN), |(l, h), v| (l.min(*v), h.max(*v)));
    let span = high - low;
    picked.iter().map(|v| if span > 0.0 { BARS[(((v - low) / span) * 6.0).round() as usize] } else { BARS[3] }).collect()
}

/// "25.4": at most two decimals, none when there are none.
pub(crate) fn number(n: f64) -> String {
    if !n.is_finite() {
        return "not known".into();
    }
    let text = format!("{n:.2}");
    let text = text.trim_end_matches('0').trim_end_matches('.');
    if text == "-0" { "0".into() } else { text.into() }
}

fn state(l: &LoopView, now: u64) -> String {
    match l.state {
        LoopState::Late if calm::late_ms(l, now) > 0 => format!("Late {}", format_age(0, calm::late_ms(l, now))),
        LoopState::Missed if l.missed > 1 => format!("Missed {}", l.missed),
        s => {
            let mut word = s.word().to_owned();
            word[..1].make_ascii_uppercase();
            word
        }
    }
}

pub(crate) fn selected<'a>(app: &App, page: &'a FactoryPage) -> Option<&'a LoopView> {
    if super::missing(app, page, Screen::Loops) {
        return None;
    }
    let id = super::chosen(app, page, Screen::Loops);
    let order = || KINDS.iter().filter_map(|(kind, _)| page.loops.iter().find(|l| l.kind == *kind)).next();
    page.loops.iter().find(|l| Some(&l.id) == id.as_ref()).or_else(order)
}

const KINDS: [(LoopKind, &str); 4] =
    [(LoopKind::Watcher, "WATCHERS: speak only when they find something"), (LoopKind::Maker, "MAKERS: change things"), (LoopKind::Reporter, "REPORTERS: write for people"), (LoopKind::Unknown, "OTHERS")];

pub fn head(_app: &App, page: &FactoryPage, width: u16) -> Rows {
    let mut rows = Rows::new(width);
    rows.title("Loops", Vec::new());
    if !page.loops.is_empty() {
        rows.part_text(&loop_counts(page), fg(TEXT));
    }
    rows
}

pub fn rows(app: &App, page: &FactoryPage, width: u16) -> Rows {
    if page.loops.is_empty() {
        let mut rows = Rows::new(width);
        rows.text("No loops yet.", fg(TEXT));
        rows.text("A loop is work that comes back, for example a check each night. Tell the factory what to look at.", fg(GRAY));
        return rows;
    }
    let two = width >= NORMAL;
    let left_w = if two { width * 11 / 20 } else { width };
    let now = data::now(app);
    let mut left = Rows::new(left_w);
    for (kind, heading) in KINDS {
        let of: Vec<&LoopView> = page.loops.iter().filter(|l| l.kind == kind).collect();
        if of.is_empty() {
            continue;
        }
        left.gap();
        left.heading(heading, None, None);
        for l in of {
            let tone = match l.state {
                LoopState::Missed | LoopState::Failed => Tone::Wrong,
                LoopState::Late => Tone::Needs,
                LoopState::Paused => Tone::Dim,
                _ => Tone::Plain,
            };
            let marks = strip(&l.history, if l.state == LoopState::Missed { l.missed.max(1) } else { 0 }, if left_w >= 65 { 14 } else { 5 });
            left.item(Item { id: l.id.clone(), glyph: l.state.glyph(), tone, text: l.name.clone(), right: format!("{}  {marks:<5}  {:<9}", clean(&l.schedule), state(l, now)), open: Some(show(Screen::Loops, &l.id)), ..Item::default() });
        }
    }
    left.gap();
    left.text("■ found · □ nothing · ! failed · ✗ did not run", fg(MUTED));
    let mut right = Rows::new(if two { width - left_w - 2 } else { width });
    if let Some(l) = selected(app, page) {
        detail(app, page, l, &mut right);
    }
    if two {
        return columns(left, right, 2);
    }
    left.rule();
    left.append(right);
    left
}

pub(super) fn freedom(level: u8) -> String {
    match level {
        1 => "1 · proposes only".into(),
        2 => "2 · works with a checker".into(),
        3 => "3 · works alone".into(),
        _ => "? not known".into(),
    }
}

fn picked(app: &App, l: &LoopView) -> Option<u64> {
    app.works.loop_result.as_ref().filter(|(id, _)| *id == l.id).map(|(_, at)| *at)
}

fn result<'a>(app: &App, l: &'a LoopView) -> Option<&'a LoopResult> {
    match picked(app, l) {
        Some(at) => l.history.iter().find(|r| r.at_ms == at),
        None => l.history.last(),
    }
}

fn adjacent(app: &App, l: &LoopView, newer: bool) -> Option<Action> {
    let at = result(app, l)?.at_ms;
    let i = l.history.iter().position(|r| r.at_ms == at)?;
    let next = l.history.get(if newer { i + 1 } else { i.checked_sub(1)? })?;
    if newer && i + 2 == l.history.len() { return Some(show(Screen::Loops, &l.id)); }
    Some(Action::LoopResult { id: l.id.clone(), at_ms: next.at_ms })
}

pub(super) fn browse(app: &mut App, newer: bool) {
    let Some(l) = data::current(app).filter(|p| p.feedback_enabled).and_then(|p| selected(app, p)) else { return };
    if let Some(action) = adjacent(app, l, newer) { super::run(app, action); }
    else if newer && picked(app, l).is_some() { app.works.loop_result = None; }
}

pub(super) fn feedback_result(app: &App, l: &LoopView) -> Option<(u64, String)> {
    if picked(app, l).is_some() {
        return result(app, l).map(|r| (r.at_ms, result_text(r)));
    }
    let text = if l.last.is_empty() { l.history.last().map(result_text).unwrap_or_default() } else { l.last.clone() };
    Some((l.last_ms, text))
}

fn result_text(r: &LoopResult) -> String {
    let state = match r.word { LoopWord::Found => "Found", LoopWord::Nothing => "Nothing found", LoopWord::Failed => "Failed", LoopWord::Unknown => "Result unknown" };
    let mut text = state.to_owned();
    if let Some(n) = r.number { text.push_str(&format!(" · {}", number(n))); }
    if !r.line.trim().is_empty() { text.push_str(&format!(": {}", r.line)); }
    text
}

fn detail(app: &App, page: &FactoryPage, l: &LoopView, rows: &mut Rows) {
    let now = data::now(app);
    rows.text(&format!("{}  {} {}", clean(&l.name), l.state.glyph(), state(l, now)), bold(TEXT));
    match l.why.trim() {
        "" => rows.text("! Nobody wrote why this loop exists.", bold(ATTENTION)),
        why => rows.whole(&format!("Why: {why}"), fg(GRAY)),
    }
    let mut times = vec![clean(&l.schedule)];
    if l.grace_ms > 0 {
        times.push(format!("grace {}", format_age(0, l.grace_ms)));
    }
    times.push(if l.last_ms > 0 { format!("last {} ago", format_age(l.last_ms, now)) } else { "never ran".into() });
    if l.next_ms > now {
        times.push(format!("next in {}", format_age(now, l.next_ms)));
    } else if l.next_ms > 0 {
        times.push("due now".into());
    }
    times.retain(|t| !t.is_empty());
    rows.text(&times.join(" · "), fg(GRAY));
    rows.gap();
    if l.keep_it {
        rows.heading_in(Tone::Needs, "KEEP IT?", None, None);
        rows.text("It found nothing for a long time.", fg(TEXT));
    }
    match data::busy(app, &l.id) {
        busy if busy.is_empty() => {
            // A loop offers only what its owner can do with it.
            let button = |label: &str, act: LoopAct| l.can.contains(&act).then(|| Button::new(label, Action::Loop { id: l.id.clone(), act }));
            let mut buttons: Vec<Button> = Vec::new();
            if l.keep_it {
                buttons.extend(button("Keep it", LoopAct::Keep));
            }
            buttons.extend([button("Run now", LoopAct::Run), if l.state == LoopState::Paused { button("Resume", LoopAct::Resume) } else { button("Pause", LoopAct::Pause) }, button("Retire", LoopAct::Retire)].into_iter().flatten());
            buttons.push(Button::new("Tell it…", Action::LoopFeedback(l.id.clone())));
            rows.buttons(buttons);
        }
        busy => rows.text(&busy, bold(TEXT)),
    }
    rows.gap();
    if (1..=3).contains(&l.freedom) {
        let what = ["proposes only", "works, and a checker looks at it", "works alone"][l.freedom as usize - 1];
        rows.text(&format!("Freedom {} of 3: {what}", l.freedom), fg(TEXT));
        if l.freedom < 3 && l.can.contains(&LoopAct::Up) {
            rows.buttons(vec![Button::new("Up one level", Action::Loop { id: l.id.clone(), act: LoopAct::Up })]);
        }
        rows.gap();
    }
    if picked(app, l).is_some() {
        rows.heading("EARLIER RESULT", None, Some(("Latest", show(Screen::Loops, &l.id))));
        if let Some(r) = result(app, l) {
            rows.text(&format!("{} ago", format_age(r.at_ms, now)), fg(GRAY));
            rows.quote(&result_text(r), fg(TEXT));
        } else { rows.text("This result is no longer in the history.", fg(ATTENTION)); }
    } else {
        rows.heading("LAST RESULT", None, (!l.report.is_empty()).then(|| ("open", Action::OpenReport(l.report.clone()))));
        if !l.last.trim().is_empty() { rows.quote(&l.last, fg(TEXT)); }
        else if page.feedback_enabled && let Some(r) = l.history.last() { rows.quote(&result_text(r), fg(TEXT)); }
        else { rows.text("none yet", fg(TEXT)); }
    }
    if page.feedback_enabled && l.history.len() > 1 {
        let controls = [(false, "← Older result"), (true, "Newer result →")].into_iter().filter_map(|(newer, label)| {
            adjacent(app, l, newer).map(|a| Button::new(label, a))
        }).collect();
        rows.buttons(controls);
    }
    if let Some(last) = l.numbers.iter().rev().find(|n| n.is_finite()) {
        rows.gap();
        rows.heading("MEASURES", None, None);
        let unit = clean(&l.unit);
        let cells = (rows.width as usize).saturating_sub(30).clamp(8, 40);
        let mut line = vec![(format!("{} {unit}  ", number(*last)), bold(TEXT)), (spark(&l.numbers, cells), fg(GRAY))];
        if let Some(limit) = l.limit.filter(|n| n.is_finite()) {
            line.push((format!("  limit {}", number(limit)), fg(GRAY)));
            if *last > limit {
                line.push(("  ! over".into(), bold(ATTENTION)));
            }
        }
        rows.line(line);
    }
    if let Some(goal) = page.goals.iter().find(|g| g.id == l.goal) {
        rows.gap();
        rows.links(&format!("Goal: {}", clean(&goal.title)), vec![("open", show(Screen::Goals, &goal.id))]);
    }
}

/// A press on one of a loop's buttons: what gives it more freedom or ends it
/// asks first.
pub(crate) fn act(app: &mut App, id: &str, act: LoopAct) {
    let Some(page) = data::current(app) else { return };
    let op = canvas_model::works::Op::Loop { factory: page.id.clone(), id: id.to_owned(), act };
    let l = page.loops.iter().find(|l| l.id == id);
    let name = l.map(|l| clean(&l.name)).unwrap_or_default();
    let confirm = match (act, l) {
        (LoopAct::Retire, _) => forms::Confirm::new("Retire this loop?", vec![name, "It does not run again. Its results stay.".into()], "Retire", Action::Send(op.clone())),
        (LoopAct::Up, Some(l)) if l.freedom < 3 => {
            let what = if l.freedom <= 1 { "It will change things itself, and a checker looks at each change." } else { "It will change things itself, and nobody looks at each change first." };
            forms::Confirm::new("More freedom for this loop?", vec![name, what.into()], "Up one level", Action::Send(op.clone()))
        }
        (LoopAct::Up, _) => return info(app, "Freedom", vec!["This loop has the highest level.".into()]),
        _ => {
            data::send(app, op);
            return;
        }
    };
    super::confirm(app, confirm);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spark_handles_flat_empty_and_broken_numbers() {
        assert_eq!(spark(&[], 20), "");
        assert_eq!(spark(&[f64::NAN, f64::INFINITY], 20), "");
        assert_eq!(spark(&[5.0; 9], 20), "▄".repeat(9));
        let mut many: Vec<f64> = (0..200).map(f64::from).collect();
        many[7] = f64::NAN;
        many.push(0.0);
        let line = spark(&many, 20);
        assert_eq!((line.chars().count(), line.chars().last()), (20, Some('▁')), "{line}");
        assert_eq!(spark(&[1.0, 2.0], 1), "▇");
    }

    #[test]
    fn a_strip_ends_with_what_did_not_run() {
        let of = |words: &[LoopWord]| words.iter().map(|w| LoopResult { word: *w, ..Default::default() }).collect::<Vec<_>>();
        let history = of(&[LoopWord::Failed, LoopWord::Found, LoopWord::Nothing, LoopWord::Nothing]);
        assert_eq!(strip(&history, 2, 5), "■□□✗✗");
        assert_eq!(strip(&history, 0, 5), "!■□□");
        assert_eq!(strip(&[], 9, 5), "✗✗✗✗✗");
    }

    #[test]
    fn loop_states_have_their_glyph_and_word() {
        let pairs = [(LoopState::New, "○", "new"), (LoopState::OnTime, "✓", "on time"), (LoopState::Late, "△", "late"), (LoopState::Missed, "✗", "missed"), (LoopState::Failed, "!", "failed"), (LoopState::Paused, "Ⅱ", "paused")];
        for (state, glyph, word) in pairs {
            assert_eq!((state.glyph(), state.word(), crate::paint::text_width(state.glyph())), (glyph, word, 1));
        }
    }

    #[test]
    fn numbers_are_short_and_never_invented() {
        assert_eq!([25.4, 28.0, -0.001, 1234.567, f64::NAN].map(number), ["25.4", "28", "0", "1234.57", "not known"]);
    }
}
