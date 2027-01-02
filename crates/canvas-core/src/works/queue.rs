//! The queue of a factory: what is on hold, and what waits in the order in
//! which it starts. A person releases, holds and moves todos here, one or many
//! at once: a filter says which ones, and one question comes before many.

use std::collections::{BTreeMap, HashMap};

use canvas_model::todos::{Level, Todo};
use canvas_model::works::ops::QUEUE_MANY;
use canvas_model::works::{FactoryPage, HeldView, Op, PageSource, QueueAct};

use super::overview::show;
use super::rows::{Button, Item, Rows, clean};
use super::{Action, Screen, data, forms};
use crate::app::App;
use crate::paint::{GRAY, MUTED, TEXT, fg};
use crate::paths::format_age;

/// Which todos of the queue show (empty: all of them).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    /// The ids of a goal and of a board.
    pub goal: String,
    pub board: String,
    pub words: String,
}

/// What a person does with many todos at once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bulk {
    Release,
    First,
    Last,
    Hold,
}

/// So many todos of each list show: with a filter, and without one.
const FOUND: usize = 50;
const LINES: usize = 3;
/// The mark of a reason to hold. Its todos stand below it with a dot.
const HELD: &str = "Ⅱ";

/// What the todo book knows of the todos of the queue.
pub(super) struct Book<'a> {
    page: &'a FactoryPage,
    todos: HashMap<&'a str, &'a Todo>,
}

impl<'a> Book<'a> {
    pub(super) fn new(app: &'a App, page: &'a FactoryPage) -> Book<'a> {
        Book { page, todos: crate::tasks::book(app).into_iter().flat_map(|book| &book.todos).map(|todo| (todo.id.as_str(), todo)).collect() }
    }

    /// Its title, or its id when nobody knows more.
    fn title(&self, id: &str) -> String {
        let of_page = || self.page.waits.iter().find(|wait| wait.id == id).map(|wait| wait.title.clone());
        self.todos.get(id).map(|todo| todo.title.clone()).or_else(of_page).unwrap_or_else(|| id.to_owned())
    }

    /// The goal that it is for.
    fn goal(&self, id: &str) -> Option<&'a Todo> {
        let mut at = *self.todos.get(id)?;
        for _ in 0..32 {
            if at.level == Level::Goal {
                return Some(at);
            }
            at = self.todos.get(at.parent.as_deref()?)?;
        }
        None
    }

    pub(super) fn fits(&self, id: &str, why: &str, filter: &Filter) -> bool {
        (filter.goal.is_empty() || self.goal(id).is_some_and(|goal| goal.id == filter.goal))
            && (filter.board.is_empty() || self.todos.get(id).is_some_and(|todo| todo.board == filter.board))
            && (filter.words.trim().is_empty() || {
                let text = format!("{id} {} {why}", self.title(id)).to_lowercase();
                filter.words.to_lowercase().split_whitespace().all(|word| text.contains(word))
            })
    }
}

pub(super) fn source(app: &App, page: &FactoryPage, id: &str) -> bool {
    app.works.work_source.is_empty() || page.work_sources.is_empty() || page.work_sources.get(id) == Some(&app.works.work_source)
}

/// The name of a reason among the others.
fn name(held: &HeldView) -> String {
    format!("held:{}:{}:{}:{}", held.aside, held.until_ms, held.by, held.why)
}

/// The todos on hold that fit the filter, by reason.
fn held<'a>(app: &App, book: &Book<'a>) -> Vec<(&'a HeldView, Vec<&'a str>)> {
    let list = book.page.held.iter().map(|one| (one, one.ids.iter().map(String::as_str).filter(|id| source(app, book.page, id) && book.fits(id, &one.why, &app.works.queue)).collect::<Vec<_>>()));
    list.filter(|(_, ids)| !ids.is_empty()).collect()
}

/// The todos that wait and fit the filter: (place in the queue, id).
fn waiting<'a>(app: &App, book: &Book<'a>) -> Vec<(usize, &'a str)> {
    let why = |id: &str| book.page.waits.iter().find(|wait| wait.id == id).map_or("", |wait| wait.why.as_str());
    book.page.queue.iter().enumerate().map(|(n, id)| (n + 1, id.as_str())).filter(|(_, id)| source(app, book.page, id) && book.fits(id, why(id), &app.works.queue)).collect()
}

/// Long lists keep the same filter, ordering and view-only selection as the
/// terminal. Only IDs already received from the service can be selected.
pub(super) fn windowed(app: &App, page: &FactoryPage) -> Vec<(String, String)> {
    let book = Book::new(app, page);
    let mut entries = Vec::new();
    for (group, ids) in held(app, &book) {
        if ids.len() > LINES {
            for id in ids {
                entries.push((id.to_owned(), format!("Ⅱ {} · {}", clean(&book.title(id)), clean(&group.why))));
            }
        }
    }
    let list = waiting(app, &book);
    if list.len() > FOUND {
        for (n, id) in list {
            entries.push((id.to_owned(), format!("⋯ {n}. {}", clean(&book.title(id)))));
        }
    }
    entries
}

fn todos(n: usize) -> String {
    if n == 1 { "1 todo".into() } else { format!("{n} todos") }
}

/// The filter in words (empty: there is none).
pub(super) fn filter_words(app: &App, book: &Book, filter: &Filter) -> String {
    let title = |id: &str| book.todos.get(id).map_or_else(|| id.to_owned(), |todo| todo.title.clone());
    let board = |id: &str| crate::tasks::book(app).and_then(|b| b.boards.iter().find(|b| b.id == id)).map_or_else(|| id.to_owned(), |b| b.name.clone());
    let mut parts = Vec::new();
    if !filter.goal.is_empty() {
        parts.push(format!("goal: {}", clean(&title(&filter.goal))));
    }
    if !filter.board.is_empty() {
        parts.push(format!("board: {}", clean(&board(&filter.board))));
    }
    if !filter.words.trim().is_empty() {
        parts.push(format!("words: {}", clean(filter.words.trim())));
    }
    parts.join(" · ")
}

pub fn head(app: &App, page: &FactoryPage, width: u16) -> Rows {
    let mut rows = Rows::new(width);
    if page.source != PageSource::Engine {
        rows.title("Queue", Vec::new());
        return rows;
    }
    let filtered = app.works.queue != Filter::default();
    let mut buttons = vec![Button::new("Filter", Action::QueueFilter { clear: false })];
    if filtered {
        buttons.push(Button::new("Show all", Action::QueueFilter { clear: true }));
    }
    rows.title("Queue", buttons);
    rows.text(&format!("{} on hold · {} waiting to start", todos(page.held_total as usize), page.queue_total), fg(TEXT));
    if let Some(counts) = &page.eligible_counts && data::off(app,page).is_none() {
        let n = |source:&str| counts.get(source).copied().unwrap_or_default();
        let unknown = if n("unknown") > 0 { format!(" · Unknown {}",n("unknown")) } else { String::new() };
        rows.text(&format!("Eligible now · Owner {} · Factory {} · Imported {}{unknown}", n("owner"),n("factory"),n("imported")), fg(TEXT));
    } else if page.chat.terminal { rows.text("? Eligibility unknown",fg(MUTED)); }
    if page.backlog_total > 0 { rows.text(&format!("{} put aside or in the backlog", page.backlog_total), fg(MUTED)); }
    if filtered {
        let words = filter_words(app, &Book::new(app, page), &app.works.queue);
        rows.text(&format!("Only these are shown: {words}"), fg(GRAY));
    }
    let parts = app.works.pending.values().filter(|p| p.done.is_none() && p.factory == page.id && p.subject.starts_with(MANY)).count();
    if parts > 0 {
        rows.text(&format!("⋯ {} on the way to the factory.", if parts == 1 { "1 part is".into() } else { format!("{parts} parts are") }), fg(GRAY));
    }
    rows
}

/// How the subject of a request for many todos begins.
pub(super) const MANY: &str = "queue:many:";

/// The subject of a request about one todo of the queue.
pub(super) fn subject(todo: &str) -> String {
    format!("queue:{todo}")
}

/// A todo as a line. The selected one has its buttons.
fn line(app: &App, page: &FactoryPage, book: &Book, id: &str, held: bool, place: Option<usize>, right: String) -> Item {
    let item = format!("step:{id}");
    let act = |act: QueueAct| Action::Send(Op::Queue { factory: page.id.clone(), todo: id.to_owned(), act });
    let selected = app.works.selected.get(&Screen::Queue) == Some(&item);
    let mut buttons = Vec::new();
    if selected && held {
        buttons.push(Button::new("Release", act(QueueAct::Release)));
    } else if selected {
        buttons.extend([Button::new("To the front", act(QueueAct::First)), Button::new("To the back", act(QueueAct::Last)), Button::new("Hold", act(QueueAct::Hold { why: String::new(), until_ms: None }))]);
    }
    if selected {
        buttons.push(Button::new("Open the todo", Action::GoTasks(id.to_owned())));
    }
    let title = book.title(id);
    let right = if !held && page.eligible_counts.is_some() && data::off(app,page).is_none() {
        let source = match page.work_sources.get(id).map(String::as_str) { Some("owner") => "Owner", Some("imported") => "Imported", Some("factory") => "Factory", _ => "Unknown" };
        let reason = if page.eligible.iter().any(|key|key==id) { "▶ Eligible" } else if right.is_empty() { "Waiting" } else { &right };
        format!("{source} · {reason}")
    } else { right };
    let text = place.map_or_else(|| format!("· {title}"), |n| format!("{n}. {title}"));
    Item { open: Some(show(Screen::Queue, &item)), id: item, glyph: if held { " " } else { "⋯" }, text, right, buttons, busy: data::busy(app, &subject(id)), ..Item::default() }
}

pub(super) fn owner_waits(page: &FactoryPage, rows: &mut Rows, queue: Option<(&Book, &Filter)>) {
    // The queue's selectable rows already show their reason. A duplicate
    // title above them makes the first match a dead click target.
    let mut waits = page.waits.iter().filter(|w| page.work_sources.get(&w.id).is_some_and(|s| s == "owner") && w.why != "it is next"
        && queue.is_none_or(|(book, filter)| !page.queue.contains(&w.id) && !page.held.iter().any(|h| h.ids.contains(&w.id)) && book.fits(&w.id, &w.why, filter)))
        .take(if queue.is_some() { FOUND } else { 1 }).peekable();
    if waits.peek().is_none() { return; }
    rows.heading("YOUR WORK IS WAITING", None, queue.is_none().then(|| ("queue", show(Screen::Queue, ""))));
    for wait in waits {
        rows.whole(&format!("{}: {}", canvas_model::works::need_text(&wait.title), clean(&wait.why)), fg(TEXT));
    }
    rows.gap();
}

pub fn rows(app: &App, page: &FactoryPage, width: u16) -> Rows {
    let mut rows = Rows::new(width);
    if page.source != PageSource::Engine {
        rows.text(if page.source == PageSource::Watched { "Another program runs this factory, and has the queue." } else { "A group has no queue. A factory has one." }, fg(TEXT));
        return rows;
    }
    let now = data::now(app);
    let book = Book::new(app, page);
    if app.works.work_source.is_empty() || app.works.work_source == "owner" { owner_waits(page, &mut rows, Some((&book, &app.works.queue))); }
    let filtered = app.works.queue != Filter::default() || !app.works.work_source.is_empty();
    let most = if filtered { FOUND } else { LINES };
    let ask = |label: String, bulk: Bulk, group: Option<String>| Button::new(&label, Action::QueueAsk { bulk, group });

    let groups = held(app, &book);
    let all: usize = groups.iter().map(|(_, ids)| ids.len()).sum();
    rows.heading("ON HOLD", Some(if filtered { all as u32 } else { page.held_total }), None);
    if groups.is_empty() {
        rows.text(if filtered && page.held_total > 0 { "none that fits the filter" } else { "nothing" }, fg(MUTED));
    }
    if groups.len() > 1 {
        rows.buttons(vec![ask(format!("Release all {all}"), Bulk::Release, None)]);
        rows.gap();
    }
    for (one, ids) in &groups {
        let who = if one.by.is_empty() { "by you".to_owned() } else { format!("by {}", clean(&one.by)) };
        let until = if one.until_ms > now { format!("for {} more", format_age(now, one.until_ms)) } else { String::new() };
        let state = if one.aside { "put aside " } else { "" };
        let right = [todos(ids.len()), format!("{state}{who}"), until].into_iter().filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" · ");
        let why = if one.why.trim().is_empty() { "No reason given".to_owned() } else { one.why.clone() };
        let label = if ids.len() == 1 { "Release it".to_owned() } else { format!("Release these {}", ids.len()) };
        rows.item(Item { id: name(one), glyph: HELD, text: why, right, buttons: vec![ask(label, Bulk::Release, Some(name(one)))], ..Item::default() });
        // The last one has its own line, not "and 1 more".
        let most = if ids.len() == most + 1 { most + 1 } else { most };
        let selected = app.works.selected.get(&Screen::Queue).and_then(|s| s.strip_prefix("step:"));
        let extra = ids.iter().skip(most).find(|id| Some(**id) == selected);
        for id in ids.iter().take(most).chain(extra) {
            let number = (book.title(id) != *id).then(|| (*id).to_owned());
            let right = [number, book.goal(id).map(|goal| clean(&goal.title))].into_iter().flatten().collect::<Vec<_>>().join(" · ");
            rows.item(line(app, page, &book, id, true, None, right));
        }
        let remaining = ids.len().saturating_sub(most + usize::from(extra.is_some()));
        if remaining > 0 {
            rows.line(vec![(format!("  and {remaining} more{}", if filtered { "" } else { ": a filter finds them" }), fg(MUTED))]);
        }
        rows.gap();
    }
    let sent: usize = page.held.iter().map(|one| one.ids.len()).sum();
    if sent < page.held_total as usize {
        rows.text(&format!("{} more are on hold and did not fit on this page. They come when these are released.", page.held_total as usize - sent), fg(MUTED));
    }
    rows.gap();

    let list = waiting(app, &book);
    rows.heading("WAITING, IN THIS ORDER", Some(if filtered { list.len() as u32 } else { page.queue_total }), None);
    if list.is_empty() {
        rows.text(if filtered && page.queue_total > 0 { "none that fits the filter" } else { "nothing" }, fg(MUTED));
    }
    if filtered && list.len() > 1 {
        let n = list.len();
        rows.buttons(vec![ask(format!("These {n} to the front"), Bulk::First, None), ask(format!("These {n} to the back"), Bulk::Last, None), ask(format!("Hold these {n}"), Bulk::Hold, None)]);
    }
    let why: BTreeMap<&str, &str> = page.waits.iter().map(|wait| (wait.id.as_str(), wait.why.as_str())).collect();
    let selected = app.works.selected.get(&Screen::Queue).and_then(|s| s.strip_prefix("step:"));
    let extra = list.iter().skip(FOUND).find(|(_, id)| Some(*id) == selected);
    for (place, id) in list.iter().take(FOUND).chain(extra) {
        rows.item(line(app, page, &book, id, false, Some(*place), why.get(id).map(|why| clean(why)).unwrap_or_default()));
    }
    let remaining = list.len().saturating_sub(FOUND + usize::from(extra.is_some()));
    if remaining > 0 {
        rows.text(&format!("and {remaining} more"), fg(MUTED));
    }
    if (page.queue.len() as u32) < page.queue_total {
        rows.text(&format!("This page has the first {} of {}. The others come when these start.", page.queue.len(), page.queue_total), fg(MUTED));
    }
    if !list.is_empty() {
        rows.text("Select a todo to move it or to hold it.", fg(MUTED));
    }
    rows
}

/// The question before many todos change. It is about the todos of now, by
/// their ids: what comes to the queue later is not in it.
pub(super) fn ask(app: &mut App, bulk: Bulk, group: Option<&str>) {
    let Some(page) = data::current(app) else { return };
    let book = Book::new(app, page);
    let ids: Vec<String> = match bulk {
        Bulk::Release => held(app, &book).into_iter().filter(|(one, _)| group.is_none_or(|group| name(one) == group)).flat_map(|(_, ids)| ids).map(str::to_owned).collect(),
        _ => waiting(app, &book).into_iter().map(|(_, id)| id.to_owned()).collect(),
    };
    if ids.is_empty() {
        return app.notify("The page changed. Look again.", false);
    }
    let n = todos(ids.len());
    let mut lines = vec![match bulk {
        Bulk::Release => format!("{n} can start again."),
        Bulk::First => format!("{n} go before the other work of the same kind."),
        Bulk::Last => format!("{n} go behind the other work of the same kind."),
        Bulk::Hold => format!("{n} do not start until you release them, or until the time that you choose."),
    }];
    if bulk == Bulk::Release {
        lines.push("They do not start all at once. Each one waits for a free place and for the budget, and it asks you first where it must.".into());
    }
    let words = filter_words(app, &book, &app.works.queue);
    if !words.is_empty() {
        lines.push(format!("Your filter: {words}"));
    }
    lines.push(String::new());
    lines.extend(ids.iter().take(3).map(|id| Some(clean(&book.title(id))).filter(|title| title != id).map_or_else(|| id.clone(), |title| format!("{id}: {title}"))));
    if ids.len() > 3 {
        lines.push(format!("and {} more", ids.len() - 3));
    }
    let parts = ids.len().div_ceil(QUEUE_MANY);
    if parts > 1 {
        lines.extend([String::new(), format!("They go out in {parts} parts, with at most {QUEUE_MANY} in each.")]);
    }
    let (title, yes, act) = match bulk {
        Bulk::Hold => return super::form(app, forms::Form::hold(ids, &lines[0])),
        Bulk::Release => (format!("Release {n}?"), "Release", QueueAct::Release),
        Bulk::First => (format!("Move {n} to the front?"), "Move", QueueAct::First),
        Bulk::Last => (format!("Move {n} to the back?"), "Move", QueueAct::Last),
    };
    super::confirm(app, forms::Confirm::new(&title, lines, yes, Action::QueueMany { ids, act }));
}

/// Sends one act for many todos, in parts. False: not all went out.
pub(super) fn send(app: &mut App, factory: &str, ids: &[String], act: &QueueAct) -> bool {
    let mut parts: Vec<&[String]> = ids.chunks(QUEUE_MANY).collect();
    if *act == QueueAct::First {
        // The part that comes last goes before the others.
        parts.reverse();
    }
    parts.into_iter().all(|part| data::send(app, Op::QueueMany { factory: factory.to_owned(), todos: part.to_vec(), act: act.clone() }))
}

/// The form of the filter: the goals and boards of what is in the queue.
pub(super) fn filter_form(app: &App) -> Option<forms::Form> {
    let page = data::current(app)?;
    let ids: Vec<&str> = page.held.iter().flat_map(|one| &one.ids).chain(&page.queue).map(String::as_str).collect();
    let (goals, boards) = choices(app, &Book::new(app, page), &ids);
    Some(forms::Form::filter(&app.works.queue, false, goals, boards))
}

/// A list to choose from: (id, name), by name.
type Names = Vec<(String, String)>;

/// The goals and the boards of these todos.
pub(super) fn choices(app: &App, book: &Book, ids: &[&str]) -> (Names, Names) {
    let by_name = |list: BTreeMap<String, String>| {
        let mut list: Vec<(String, String)> = list.into_iter().collect();
        list.sort_by_key(|(_, name)| name.to_lowercase());
        list
    };
    let goals = by_name(ids.iter().filter_map(|id| book.goal(id)).map(|goal| (goal.id.clone(), clean(&goal.title))).collect());
    let boards: BTreeMap<&str, &str> = crate::tasks::book(app).into_iter().flat_map(|b| &b.boards).map(|b| (b.id.as_str(), b.name.as_str())).collect();
    let boards = by_name(ids.iter().filter_map(|id| book.todos.get(id)).map(|todo| (todo.board.clone(), clean(boards.get(todo.board.as_str()).unwrap_or(&todo.board.as_str())))).collect());
    (goals, boards)
}
