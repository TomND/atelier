//! Needs you: everything only the person can settle, one line each, and the
//! selected one with its reason and answers. An answer carries the text it is
//! for (its revision), goes out once, and one that cannot be undone asks first.

use canvas_model::works::keeper::standing::MAX_PER_DAY;
use canvas_model::works::ops::LineAnswer;
use canvas_model::works::{FactoryPage, LoopAct, NeedKind, NeedView, Op, ProofView, ReadyView, StandingAct, calm};

use super::overview::{NORMAL, show};
use super::rows::{Button, Item, Rows, Tone, clean, clean_all, columns, wrap};
use super::{Action, Screen, data, forms};
use crate::app::App;
use crate::paint::{ATTENTION, GRAY, MUTED, TEXT, bold, fg, text_width};
use crate::paths::format_age;
use crate::spaces::{NavTarget, Space};

/// The choices of an ask, as the person sees them.
fn choices(need: &NeedView) -> Vec<String> {
    match need.kind {
        NeedKind::Do if need.choices.is_empty() => vec!["Done".into(), "Not now".into()],
        _ => need.choices.clone(),
    }
}

/// What can be done with `need`; `detail`: on its own screen, with the
/// numbers of the keys. Elsewhere only a simple choice that shows whole
/// (`width`) is answered; all others are read first.
fn buttons(need: &NeedView, detail: bool, width: u16) -> Vec<Button> {
    let room = (width as usize).saturating_sub(8);
    let whole = wrap(&clean_all(&need.title), room).len() <= 2 && need.choices.iter().all(|c| text_width(&clean_all(c)) <= room.min(40));
    if !need.lines.is_empty() {
        return if detail { list_buttons(need) } else { vec![Button::new("Open", show(Screen::Needs, &need.id))] };
    }
    match need.kind {
        NeedKind::Decide | NeedKind::Approve | NeedKind::Do if !detail && !(whole && need.simple()) => vec![Button::new("Open", show(Screen::Needs, &need.id))],
        NeedKind::Decide | NeedKind::Approve | NeedKind::Do => choices(need)
            .iter()
            .enumerate()
            .map(|(i, choice)| {
                let recommended = need.recommended == Some(i as u8);
                let label = match detail {
                    true => format!("{} {}{}", i + 1, clean(choice), if recommended { " ★ recommended" } else { "" }),
                    false => clean(choice),
                };
                let button = Button::new(&label, Action::Answer { need: need.id.clone(), rev: need.rev, choice: i as u8, sure: false });
                if recommended { button.primary() } else { button }
            })
            .collect(),
        NeedKind::Proposal => vec![
            Button::new("Accept", Action::Propose { todo: need.todo.clone(), accept: true }),
            Button::new("Decline", Action::Propose { todo: need.todo.clone(), accept: false }),
        ],
        NeedKind::Review => verdict(&need.todo, detail),
        NeedKind::Message => vec![Button::new("View", Action::ViewNode(need.node.clone()))],
        NeedKind::Loop => vec![Button::new("Run now", Action::Loop { id: need.id.clone(), act: LoopAct::Run }), Button::new("Open", show(Screen::Loops, &need.id))],
        NeedKind::Standing if !detail => vec![Button::new("Open", show(Screen::Needs, &need.id))],
        NeedKind::Standing => {
            // How long and how often come in the dialog.
            vec![Button::new("Allow it for some time", Action::Grant { need: need.id.clone(), rev: need.rev }), Button::new("No", Action::EndStanding(standing_id(&need.id).to_owned()))]
        }
        NeedKind::Unknown => Vec::new(),
    }
}

/// One answer for the lines that stand above the buttons, and for no other.
fn list_buttons(list: &NeedView) -> Vec<Button> {
    let n = list.lines.len();
    let lines: Vec<(String, u64)> = list.lines.iter().map(|line| (line.id.clone(), line.rev)).collect();
    let which = match (n, list.more) {
        (1, _) => "this one".to_owned(),
        (_, 0) => format!("all {n}"),
        _ => format!("these {n}"),
    };
    let one = |(i, choice): (usize, &String)| {
        let button = Button::new(&format!("{} {}: {which}", i + 1, clean(choice)), Action::AnswerLines { list: list.id.clone(), lines: lines.clone(), choice: i as u8, sure: false });
        if list.recommended == Some(i as u8) { button.primary() } else { button }
    };
    list.choices.iter().enumerate().map(one).collect()
}

fn days_text(days: u64) -> String {
    if days == 1 { "1 day".into() } else { format!("{days} days") }
}

fn standing_id(need: &str) -> &str {
    need.strip_prefix("standing:").unwrap_or(need)
}

/// How many days an approval can hold. The last one is a little less than the
/// longest time that the service takes: two clocks are never equal.
const DAYS: [u64; 4] = [1, 7, 30, 90];
/// So often in 24 hours, when nobody said another number.
const OFTEN: u32 = 10;

/// The dialog of a standing approval: all that it allows, how long and how
/// often. The same one changes an approval that holds already.
pub(crate) fn grant(app: &mut App, id: &str, rev: u64) {
    let Some(page) = data::current(app) else { return };
    if let Some(why) = data::off(app, page) {
        return app.notify(why, true);
    }
    let (id, now) = (standing_id(id), data::now(app));
    let need = page.needs.iter().find(|n| n.kind == NeedKind::Standing && standing_id(&n.id) == id);
    let view = page.standing.iter().find(|s| s.id == id);
    let holds = view.filter(|s| s.granted && s.until_ms > now);
    let (of, mut lines) = match (need, holds) {
        (Some(need), _) => (need.rev, std::iter::once(need.title.as_str()).chain(need.reason.lines()).map(clean_all).collect::<Vec<_>>()),
        (None, Some(one)) => (one.rev, std::iter::once(one.text.as_str()).chain(one.why.lines()).map(clean_all).collect()),
        (None, None) => return app.notify("This question is no longer open.", false),
    };
    if of != rev || data::moved(app) {
        return app.notify("The question changed. Read it again.", false);
    }
    let day = 24 * 3_600_000;
    let mut ends: Vec<(String, u64)> = DAYS.iter().map(|days| (format!("for {}", days_text(*days)), now + days * day - if *days == 90 { 3_600_000 } else { 0 })).collect();
    let mut long = 1;
    if let Some(one) = holds {
        ends.insert(0, (format!("as now, for {} more", format_age(now, one.until_ms)), one.until_ms));
        long = 0;
    }
    let often = view.map(|s| s.per_day).filter(|n| (1..=MAX_PER_DAY).contains(n)).unwrap_or(OFTEN);
    let mut times = vec![1, 2, 3, 4, 5, 6, 8, 10, 12, 15, 20, 25, 30, 40, MAX_PER_DAY];
    if !times.contains(&often) {
        times.push(often);
        times.sort_unstable();
    }
    let at = times.iter().position(|n| *n == often).unwrap_or(0);
    lines.extend([String::new(), "Until its end, and so many times at most, it does this without a question.".into(), "You can change it or end it at any time: Health, \"May do without asking\".".into()]);
    let op = Op::Standing { factory: page.id.clone(), id: id.to_owned(), act: StandingAct::Grant { rev, until_ms: ends[long].1, per_day: often } };
    let (title, yes) = if holds.is_some() { ("Change this approval?", "Change it") } else { ("Allow this without asking?", "Allow") };
    super::confirm(app, forms::Confirm::new(title, lines, yes, Action::Send(op)).granting(ends, times, (long, at)));
}

/// Good and Not right, with their keys where the keys work.
pub(crate) fn verdict(todo: &str, keys: bool) -> Vec<Button> {
    let label = |key: &str, text: &str| if keys { format!("{key} {text}") } else { text.to_owned() };
    vec![Button::new(&label("G", "Good"), Action::Good(todo.to_owned())).primary(), Button::new(&label("B", "Not right"), Action::NotRight(todo.to_owned()))]
}

/// A line of the calm view and the working view.
pub(crate) fn line(app: &App, need: &NeedView, width: u16) -> Item {
    let mut actions = buttons(need, false, width);
    if let Some(page) = data::current(app).filter(|p| p.feedback_enabled && app.works.screen == Screen::Overview) {
        let item = super::feedback::item(canvas_model::works::feedback::Kind::Need, &need.id, &need.title, &need.reason);
        actions.extend(super::feedback::buttons(page, item));
    }
    Item {
        id: format!("need:{}", need.id),
        glyph: need.kind.glyph(),
        tone: Tone::Needs,
        text: need.title.clone(),
        buttons: actions,
        open: Some(show(Screen::Needs, &need.id)),
        busy: data::busy(app, subject(need)),
        ..Item::default()
    }
}

fn subject(need: &NeedView) -> &str {
    match need.kind {
        NeedKind::Proposal | NeedKind::Review => &need.todo,
        _ => &need.id,
    }
}

pub(crate) fn ready_line(app: &App, ready: &ReadyView, keys: bool) -> Item {
    Item {
        id: format!("ready:{}", ready.id),
        glyph: "▷",
        tone: Tone::Good,
        text: ready.title.clone(),
        detail: if ready.try_it.is_empty() { String::new() } else { format!("Try: {}", ready.try_it) },
        buttons: verdict(&ready.id, keys),
        open: Some(show(Screen::Needs, &format!("ready:{}", ready.id))),
        busy: data::busy(app, &ready.id),
        ..Item::default()
    }
}

/// The id of the line that is selected, or the first one (empty: what was
/// opened is not here).
pub(crate) fn selected(app: &App, page: &FactoryPage) -> String {
    if super::missing(app, page, Screen::Needs) {
        return String::new();
    }
    if super::finished::filtered(app) {
        let (reviews, ready) = super::finished::shown(app, page);
        let first = || reviews.first().map(|n| n.id.clone()).or_else(|| ready.first().map(|r| format!("ready:{}", r.id)));
        return super::chosen(app, page, Screen::Needs).or_else(first).unwrap_or_default();
    }
    super::chosen(app, page, Screen::Needs).or_else(|| page.needs.iter().find(|n| super::queue::source(app, page, &n.id)).map(|n| n.id.clone())).or_else(|| page.ready.iter().find(|r| super::queue::source(app, page, &r.id)).map(|r| format!("ready:{}", r.id))).or_else(|| (!page.quiet.is_empty()).then(|| super::finished::QUIET.into())).unwrap_or_default()
}

pub fn head(app: &App, page: &FactoryPage, width: u16) -> Rows {
    let total = page.needs_total.max(page.needs.len() as u32);
    let mut rows = Rows::new(width);
    rows.title(&if total > 0 { format!("Needs you {total}") } else { "Needs you".to_owned() }, vec![Button::new("N next", Action::NextNeed)]);
    let many = super::finished::buttons(app, page, super::finished::Group::Outside);
    if !many.is_empty() {
        let (reviews, ready) = super::finished::shown(app, page);
        let filtered = super::finished::filtered(app);
        let words = match reviews.len() + ready.len() {
            0 if !filtered => String::new(),
            0 if !super::finished::quiet(app, page).is_empty() => "Finished work that you can see: none fits the filter.".to_owned(),
            0 => "No finished work fits the filter.".to_owned(),
            1 => "1 finished result waits for your verdict.".into(),
            n => format!("{n} finished results wait for your verdict."),
        };
        if !words.is_empty() {
            rows.text(&words, fg(TEXT));
        }
        super::finished::words(app, page).iter().for_each(|line| rows.text(line, fg(GRAY)));
        rows.buttons(many);
    }
    rows
}

pub fn rows(app: &App, page: &FactoryPage, width: u16) -> Rows {
    let total = page.needs_total.max(page.needs.len() as u32);
    let nothing = |rows: &mut Rows| {
        if page.todos_unknown {
            rows.text("? What needs you is not fully known: the todo book cannot be read.", bold(ATTENTION));
        } else if page.needs_unknown {
            rows.text("? What needs you is not fully known.", bold(ATTENTION));
            for gap in &page.gaps {
                rows.text(gap, fg(GRAY));
            }
        } else {
            rows.text("Nothing needs you.", fg(TEXT));
        }
        rows.gap();
    };
    if total == 0 && page.ready.is_empty() && page.quiet.is_empty() {
        let mut rows = Rows::new(width);
        nothing(&mut rows);
        answered(app, page, &mut rows);
        return rows;
    }
    let chosen = selected(app, page);
    let two = width >= NORMAL;
    let left_w = if two { (width * 2 / 5).min(60) } else { width };
    let mut left = Rows::new(left_w);
    if total == 0 && page.ready.is_empty() {
        nothing(&mut left);
    }
    // With a filter only finished work shows, not the questions.
    let filtered = super::finished::filtered(app);
    let (reviews, ready) = super::finished::shown(app, page);
    let mut needs: Vec<&NeedView> = if filtered { reviews } else { page.needs.iter().collect() };
    needs.retain(|n| super::queue::source(app, page, &n.id));
    let filtered = filtered || !app.works.work_source.is_empty();
    if total > 0 && !(filtered && needs.is_empty()) {
        left.heading_in(Tone::Needs, "QUEUE", Some(if filtered { needs.len() as u32 } else { total }), None);
    }
    let grouped = total > 5 && !page.work_sources.is_empty();
    if grouped { needs.sort_by_key(|n| n.kind.word()); }
    let mut previous = None;
    for need in &needs {
        if grouped && previous != Some(need.kind) {
            let count = needs.iter().filter(|n| n.kind == need.kind).count();
            left.heading(need.kind.word(), Some(count as u32), None);
            previous = Some(need.kind);
        }
        // One line each: the word says what to do, the rest stands beside it.
        let mut own = line(app, need, left_w);
        if let Some(first) = need.lines.first().filter(|_| app.works.selected.get(&Screen::Needs).is_none_or(|on| *on == need.id) && chosen == need.id) {
            // It shows already: Enter goes to its lines.
            own.open = Some(show(Screen::Needs, &format!("line:{}", first.id)));
        }
        let title = if grouped { clean(&need.title) } else { format!("{:<8}{}", need.kind.word(), clean(&need.title)) };
        left.item(Item { id: need.id.clone(), text: title, buttons: Vec::new(), busy: String::new(), right: data::busy(app, subject(need)), ..own });
    }
    let unsent = total - page.needs.len() as u32;
    if unsent > 0 && !filtered {
        left.text(&format!("and {unsent} more, after these"), fg(MUTED));
    }
    if !ready.is_empty() {
        left.gap();
        left.heading("READY FOR YOU", Some(if filtered { ready.len() as u32 } else { page.ready_total.max(page.ready.len() as u32) }), None);
        for ready in ready {
            left.item(Item { detail: String::new(), buttons: Vec::new(), busy: String::new(), right: data::busy(app, &ready.id), ..ready_line(app, ready, true) });
        }
    }
    quiet(app, page, &mut left);
    let mut right = Rows::new(if two { width - left_w - 2 } else { width });
    if let Some(need) = page.need(&chosen) {
        if let Some(list) = page.list_of(&chosen) {
            // It has no line at the left: this one is the selected line.
            right.item(Item { id: need.id.clone(), text: format!("One of {} equal questions", list.lines.len() as u32 + list.more), buttons: vec![Button::new("Back to the list", show(Screen::Needs, &list.id))], ..Item::default() });
        }
        if need.lines.is_empty() { detail(app, page, need, &mut right) } else { list(app, page, need, &mut right) }
    } else if let Some(ready) = page.ready.iter().chain(&page.quiet).find(|r| format!("ready:{}", r.id) == chosen) {
        right.text("REVIEW", bold(ATTENTION));
        right.whole(&ready.title, bold(TEXT));
        if !ready.try_it.is_empty() {
            right.whole(&format!("Try: {}", ready.try_it), fg(TEXT));
        }
        if !ready.said.is_empty() {
            right.quote(&ready.said, fg(GRAY));
        }
        proof(&ready.proof, &mut right);
        if ready.holds_up > 0 {
            right.text(&format!("Holds up {} step{}", ready.holds_up, if ready.holds_up == 1 { "" } else { "s" }), fg(GRAY));
        }
        right.gap();
        press(app, &ready.id, verdict(&ready.id, true), &mut right);
        right.text(if ready.undo { "You can undo this." } else { "This cannot be undone." }, fg(MUTED));
        if let Some(goal) = page.goals.iter().find(|g| g.id == ready.goal) {
            right.links(&format!("Goal: {}", clean(&goal.title)), vec![("open", show(Screen::Goals, &goal.id))]);
        }
    } else if chosen == super::finished::QUIET {
        right.whole("The worker says that a user sees nothing of these changes. Nobody else said it.", fg(TEXT));
        match page.quiet.iter().filter(|r| r.holds_up > 0).count() {
            0 => {}
            1 => right.whole("1 of them holds up other steps.", fg(TEXT)),
            n => right.whole(&format!("{n} of them hold up other steps."), fg(TEXT)),
        }
        right.whole("They wait for your verdict too. Enter opens and closes the list.", fg(MUTED));
    }
    right.gap();
    answered(app, page, &mut right);
    if two {
        return columns(left, right, 2);
    }
    left.rule();
    left.append(right);
    left
}

/// Finished work that no user sees, says the worker: one line until a person
/// opens it, and one *Good* for all of it.
fn quiet(app: &App, page: &FactoryPage, rows: &mut Rows) {
    use super::finished::{self, Group, QUIET};
    let shown = finished::quiet(app, page);
    if shown.is_empty() {
        return;
    }
    let all = if finished::filtered(app) { shown.len() as u32 } else { page.quiet_total.max(page.quiet.len() as u32) };
    let good = finished::buttons(app, page, Group::Quiet).into_iter().filter(|b| matches!(b.action, Action::GoodAsk(_))).collect();
    let open = app.works.quiet_open;
    rows.gap();
    rows.item(Item {
        id: QUIET.into(),
        glyph: if open { "▾" } else { "▸" },
        tone: Tone::Dim,
        text: format!("Nothing visible, says the worker {all}"),
        buttons: good,
        open: Some(Action::QuietOpen),
        ..Item::default()
    });
    if open {
        for ready in &shown {
            rows.item(Item { detail: String::new(), buttons: Vec::new(), busy: String::new(), tone: Tone::Plain, right: data::busy(app, &ready.id), ..ready_line(app, ready, true) });
        }
        if all as usize > shown.len() {
            rows.text(&format!("and {} more, after these", all as usize - shown.len()), fg(MUTED));
        }
    }
}

/// The buttons, or what became of them.
fn press(app: &App, subject: &str, buttons: Vec<Button>, rows: &mut Rows) {
    match data::busy(app, subject) {
        busy if busy.is_empty() => rows.buttons(buttons),
        busy => rows.text(&busy, bold(TEXT)),
    }
}

/// What shows a result, with the way to it.
fn proof(list: &[ProofView], rows: &mut Rows) {
    for one in list {
        rows.whole(&format!("Proof: {}", one.text), fg(TEXT));
        if !one.open.is_empty() {
            rows.buttons(vec![Button::new("Open", Action::OpenProof(one.open.clone()))]);
        }
    }
}

/// Many equal questions: each line opens, and all have one answer below.
fn list(app: &App, page: &FactoryPage, need: &NeedView, rows: &mut Rows) {
    rows.text(need.kind.word(), bold(ATTENTION));
    rows.whole(&need.title, bold(TEXT));
    if need.first {
        rows.whole("! No other step can go on before these answers.", bold(ATTENTION));
    }
    rows.whole("Open a line to see its proof, or to give it another answer or a note (Enter goes to the lines).", fg(MUTED));
    rows.gap();
    for line in &need.lines {
        let mut detail: Vec<String> = Vec::new();
        if line.holds_up > 0 {
            detail.push(format!("Holds up {} step{}", line.holds_up, if line.holds_up == 1 { "" } else { "s" }));
        }
        if app.works.notes.contains_key(&forms::of(&page.id, &line.id)) {
            detail.push("with your note".into());
        }
        if line.proof.is_empty() {
            detail.push("no proof".into());
        }
        rows.item(Item {
            // Another id than the question's: to walk over it does not open it.
            id: format!("line:{}", line.id),
            glyph: line.kind.glyph(),
            tone: Tone::Needs,
            text: line.title.clone(),
            detail: detail.join(" · "),
            right: format_age(line.at_ms, data::now(app)),
            open: Some(show(Screen::Needs, &line.id)),
            busy: data::busy(app, &line.id),
            ..Item::default()
        });
    }
    if need.more > 0 {
        rows.text(&format!("and {} more: they come after these, and no answer here is for them", need.more), fg(MUTED));
    }
    rows.gap();
    press(app, &need.id, buttons(need, true, rows.width), rows);
    rows.whole(if need.undo { "You can undo each answer." } else { "Not all of these can be undone." }, fg(MUTED));
}

fn detail(app: &App, page: &FactoryPage, need: &NeedView, rows: &mut Rows) {
    rows.text(need.kind.word(), bold(ATTENTION));
    rows.whole(&need.title, bold(TEXT));
    let card = !page.work_sources.is_empty();
    if card {
        let reason = canvas_model::works::need_text(&need.reason);
        let why = reason.split_inclusive(['.', '!', '?', '\n']).next().filter(|s| !s.trim().is_empty()).unwrap_or(match need.kind {
            NeedKind::Proposal => "Only you can accept this proposed work.",
            NeedKind::Review => "The result needs your verdict.",
            NeedKind::Standing => "This would let the factory act again without asking.",
            _ => "The factory needs your choice to continue.",
        });
        let consequence = if need.no_answer.is_empty() { "The decision stays open." } else { &need.no_answer };
        let short = |s: &str, n| s.split_whitespace().take(n).collect::<Vec<_>>().join(" ");
        rows.whole(&format!("Why you: {}", short(why, 24)), fg(TEXT));
        rows.whole(&format!("If you do nothing: {}", short(consequence, 16)), fg(GRAY));
        if let Some(goal) = page.goals.iter().find(|g| g.id == need.goal) {
            rows.links(&format!("Goal: {}", short(&canvas_model::works::need_text(&goal.title), 8)), vec![("open", show(Screen::Goals, &goal.id))]);
        }
        if !need.todo.is_empty() {
            let title = crate::tasks::book(app).and_then(|b| b.todo(&need.todo)).map_or(need.todo.as_str(), |t| &t.title);
            rows.links(&format!("Step: {}", short(&canvas_model::works::need_text(title), 8)), vec![("open", Action::GoTasks(need.todo.clone()))]);
        }
        let context = short(&need.context, 12);
        if !context.is_empty() { rows.whole(&format!("Last update: {context}"), fg(GRAY)); }
        let expanded = app.works.expanded_need.as_ref().is_some_and(|(id, rev)| *id == need.id && *rev == need.rev);
        let fold = !reason.is_empty() && short(why, 24) != reason || short(consequence, 16) != consequence || context != need.context || !need.talk.is_empty() || need.proof.len() > 2;
        if fold {
            rows.buttons(vec![Button::new(if expanded { "Less" } else { "More" }, Action::NeedMore(need.id.clone(), need.rev))]);
            if expanded {
                rows.quote(&reason, fg(GRAY));
                if context != need.context { rows.quote(&need.context, fg(GRAY)); }
                if short(consequence, 16) != consequence { rows.quote(consequence, fg(GRAY)); }
            }
        }
        for one in need.proof.iter().take(if expanded { usize::MAX } else { 2 }) {
            let label = one.text.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or("Evidence");
            if one.open.is_empty() { rows.text(&format!("Evidence: {}", clean(label)), fg(GRAY)); }
            else { rows.buttons(vec![Button::new(&clean(label), Action::OpenProof(one.open.clone()))]); }
        }
        if fold && !expanded && need.kind != NeedKind::Standing && (need.kind == NeedKind::Approve || !need.stakes.is_empty() || !need.undo) {
            rows.text("Read More before deciding.", bold(ATTENTION));
            return;
        }
        if expanded { for line in &need.talk { rows.quote(line, fg(TEXT)); } }
    } else if !need.reason.is_empty() {
        rows.quote(&need.reason, fg(GRAY));
    }
    if !need.stakes.is_empty() {
        let words: Vec<&str> = need.stakes.iter().map(|s| s.word()).collect();
        rows.whole(&format!("! At stake: {}.", words.join(", ")), bold(ATTENTION));
    }
    if !card {
        proof(&need.proof, rows);
        for line in &need.talk { rows.whole(line, fg(TEXT)); }
    }
    rows.gap();
    if !need.difference.is_empty() {
        rows.buttons(vec![Button::new("Show the difference", Action::Difference(need.id.clone()))]);
    }
    let mut all = buttons(need, true, rows.width);
    let ask = matches!(need.kind, NeedKind::Decide | NeedKind::Approve | NeedKind::Do | NeedKind::Unknown);
    if ask && !need.choices_only {
        all.push(Button::new("Ask back", Action::AskBack(need.id.clone())));
    }
    press(app, subject(need), all, rows);
    if ask || need.kind == NeedKind::Standing {
        let undo = if need.undo { "You can undo this." } else { "This cannot be undone." };
        rows.whole(&if card || need.no_answer.is_empty() { undo.to_owned() } else { format!("With no answer: \"{}\" {undo}", clean_all(&need.no_answer)) }, fg(MUTED));
    }
    if ask && !need.choices_only {
        rows.gap();
        match app.works.notes.get(&forms::of(&page.id, &need.id)) {
            Some(note) => {
                rows.heading("YOUR NOTE", None, Some(("change", Action::NeedNote(need.id.clone()))));
                rows.text(note, fg(TEXT));
            }
            None => rows.buttons(vec![Button::new("Add a note to your answer", Action::NeedNote(need.id.clone()))]),
        }
    }
    rows.gap();
    // Who asks is the service's word, whatever the title says.
    let by = if need.by.is_empty() { "Asked by: not known".to_owned() } else { format!("Asked by {}", clean(&need.by)) };
    let age = if need.at_ms > 0 { format!(", {} ago", format_age(need.at_ms, data::now(app))) } else { String::new() };
    rows.text(&format!("{by}{age}"), fg(GRAY));
    if need.holds_up > 0 {
        rows.text(&format!("Holds up {} step{}", need.holds_up, if need.holds_up == 1 { "" } else { "s" }), fg(GRAY));
    }
    if !card && let Some(goal) = page.goals.iter().find(|g| g.id == need.goal) {
        rows.links(&format!("Goal: {}", clean(&goal.title)), vec![("open", show(Screen::Goals, &goal.id))]);
    }
    if !need.node.is_empty() && need.kind != NeedKind::Message {
        rows.links("Its session", vec![("view", Action::ViewNode(need.node.clone()))]);
    }
}

fn answered(app: &App, page: &FactoryPage, rows: &mut Rows) {
    if page.answered.is_empty() {
        return;
    }
    rows.heading("ANSWERED TODAY", Some(page.answered.len() as u32), None);
    for a in &page.answered {
        rows.item(Item {
            id: format!("answered:{}", a.id),
            glyph: "✓",
            text: format!("{}: {}", clean(&a.title), clean(&a.answer)),
            buttons: if a.undo { vec![Button::new("Change", Action::Reopen(a.id.clone()))] } else { Vec::new() },
            right: if a.undo { String::new() } else { format!("{} ago", format_age(a.at_ms, data::now(app))) },
            busy: data::busy(app, &a.id),
            ..Item::default()
        });
    }
}

/// `1` to `4` on this screen: the answer with that number of the selected ask.
pub(crate) fn digit(app: &mut App, choice: u8) {
    if super::looks_only(app) {
        return app.notify(super::NOT_HERE, true);
    }
    let Some(page) = data::current(app) else { return };
    let id = selected(app, page);
    if page.need(&id).is_some_and(|n| matches!(n.kind, NeedKind::Decide | NeedKind::Approve | NeedKind::Do) && (choice as usize) < choices(n).len()) {
        super::press(app, &id, |a| matches!(a, Action::Answer { need: of, choice: c, .. } | Action::AnswerLines { list: of, choice: c, .. } if *of == id && *c == choice));
    }
}

/// The answer to `id` as it was at `rev`; `sure`: the person said so.
pub(crate) fn give(app: &mut App, id: &str, rev: u64, choice: u8, sure: bool) {
    let Some(page) = data::current(app) else { return };
    let factory = page.id.clone();
    if let Some(why) = data::off(app, page) {
        return app.notify(why, true);
    }
    let Some(need) = page.need(id).cloned() else { return app.notify("This question is no longer open.", false) };
    if need.rev != rev || data::moved(app) {
        return app.notify("The question changed. Read it again.", false);
    }
    let Some(text) = choices(&need).get(choice as usize).map(|c| clean_all(c)) else { return };
    if !data::busy(app, id).is_empty() {
        return;
    }
    if !need.undo && !sure {
        let lines = vec![clean_all(&need.title), String::new(), format!("Your answer: {text}"), "This cannot be undone.".into()];
        let action = Action::Answer { need: need.id.clone(), rev, choice, sure: true };
        return super::confirm(app, forms::Confirm::new("Answer?", lines, "Answer", action));
    }
    let note = app.works.notes.get(&forms::of(&factory, id)).cloned().unwrap_or_default();
    let list = page_list(app, id);
    if data::send(app, Op::Answer { factory, need: id.to_owned(), rev, choice, note })
        && let Some(list) = list
        && app.works.screen == Screen::Needs
    {
        // Back to the other lines.
        app.works.target = None;
        app.works.chosen.insert(Screen::Needs, list);
        app.works.selected.insert(Screen::Needs, format!("line:{id}"));
        app.works.reveal = true;
    }
}

fn page_list(app: &App, id: &str) -> Option<String> {
    data::current(app)?.list_of(id).map(|list| list.id.clone())
}

/// One answer for these lines of a list, as they stood on the screen: the
/// service refuses each one that changed since, and nothing else is answered.
pub(crate) fn give_lines(app: &mut App, id: &str, lines: Vec<(String, u64)>, choice: u8, sure: bool) {
    let Some(page) = data::current(app) else { return };
    let factory = page.id.clone();
    if let Some(why) = data::off(app, page) {
        return app.notify(why, true);
    }
    if data::moved(app) {
        return app.notify("The page changed. Look again.", false);
    }
    let Some(list) = page.needs.iter().find(|n| n.id == id && !n.lines.is_empty()) else { return app.notify("This list is no longer open. Look at the questions that are left.", false) };
    let Some(text) = list.choices.get(choice as usize).map(|c| clean_all(c)) else { return };
    if !data::busy(app, id).is_empty() {
        return;
    }
    if !list.undo && !sure {
        let mut said = vec![clean_all(&list.title), String::new(), format!("Your answer for {}: {text}", if lines.len() == 1 { "1 line".into() } else { format!("{} lines", lines.len()) })];
        said.push("Not all of these can be undone.".into());
        let action = Action::AnswerLines { list: id.to_owned(), lines, choice, sure: true };
        return super::confirm(app, forms::Confirm::new("Answer?", said, "Answer", action));
    }
    let lines = lines
        .into_iter()
        .map(|(need, rev)| LineAnswer { note: app.works.notes.get(&forms::of(&factory, &need)).cloned().unwrap_or_default(), need, rev, choice })
        .collect();
    data::send(app, Op::AnswerLines { factory, list: id.to_owned(), lines });
}

/// `N`: the next thing that needs the person, over all factories.
pub(crate) fn next(app: &mut App) {
    let all: Vec<(String, String)> = app.works.page.iter().flat_map(|p| &p.factories).flat_map(|f| f.needs.iter().filter(|n| super::queue::source(app, f, &n.id)).map(|n| (f.id.clone(), n.id.clone()))).collect();
    // What is old, or was not read, says nothing about now.
    let now = data::now(app);
    let unknown = match &app.works.page {
        Some(page) if data::is_now(app) => page.more > 0 || page.factories.iter().any(|f| f.todos_unknown || f.needs_unknown || calm::news(f, now) != calm::News::Fresh),
        _ => true,
    };
    if all.is_empty() {
        return if !data::is_now(app) {
            app.notify("What needs you is not known now: there is no page of now.", true);
        } else if unknown {
            app.notify("Nothing that is known needs you. The state of some groups is not known.", false);
        } else {
            app.notify("Nothing needs you.", false);
        };
    }
    let at = data::current(app).filter(|_| app.works.screen == Screen::Needs).and_then(|page| {
        let on = selected(app, page);
        let here = (page.id.clone(), page.list_of(&on).map_or(on, |list| list.id.clone()));
        all.iter().position(|n| *n == here)
    });
    match all.get(at.map_or(0, |i| i + 1)) {
        Some((factory, item)) => {
            // The next one can be a question: no filter hides it.
            app.works.finished = Default::default();
            app.navigate(Space::Works, NavTarget::Works { factory: factory.clone(), screen: Screen::Needs, item: item.clone() });
        }
        None if unknown => app.notify("Nothing else that is known needs you. The state of some groups is not known.", false),
        None => app.notify("Nothing else needs you.", false),
    }
}
