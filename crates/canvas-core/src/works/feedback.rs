//! A feedback target is captured when the reader opens the form, not at Send.
use canvas_model::works::{FactoryPage, feedback::{Item, Kind, Note, State, Submission, Thread}};
use super::{Action, App, Screen, data, loops, needs, overview, rows::{self, Button, Rows}};
use crate::paint::{ACCENT, GRAY, TEXT, bold, fg};

pub(crate) fn item(kind: Kind, id: &str, title: &str, context: &str) -> Item {
    Item { kind, id: id.into(), title: title.chars().take(240).collect(), context: context.chars().take(2000).collect(), ..Default::default() }
}

pub(crate) fn report(r: &crate::reports_model::Report) -> Item {
    Item { loop_id: r.work.loop_id.clone(), ..item(Kind::Report, &r.id, &r.title, &r.preview) }
}

pub(crate) fn for_report<'a>(app: &'a App, r: &crate::reports_model::Report) -> Option<&'a FactoryPage> {
    let mut factories = app.works.page.as_ref()?.factories.iter().filter(|p| p.feedback_enabled);
    if !r.factory.is_empty() { return factories.find(|p| p.id == r.factory); }
    if !r.group.is_empty() { return factories.find(|p| p.group == r.group); }
    let only = factories.next()?;
    factories.next().is_none().then_some(only)
}

pub(crate) fn from_reader(app: &mut App, id: &str, passage: Option<canvas_model::works::feedback::Passage>, question: bool) {
    let Some(r) = app.reports.report(id) else { return };
    let Some(page) = for_report(app, &r) else { return app.notify("No connected factory for this report.", true) };
    open(app, page.id.clone(), report(&r), passage, question);
}

pub(super) fn open(app: &mut App, factory: String, mut item: Item, passage: Option<canvas_model::works::feedback::Passage>, question: bool) {
    if !app.works.factory(&factory).is_some_and(|p| p.feedback_enabled) { return app.notify("Feedback unavailable for this factory.", true); }
    if question {
        if let Some(p) = passage { item.context = p.quote; }
        super::run(app, Action::Show { factory, screen: Screen::Overview, item: String::new() });
        ask(app, &item);
    } else {
        let mut form = super::forms::Form::feedback(Box::new(Submission::Start { item, passage, note: Note::default() }));
        form.factory = factory;
        super::form(app, form);
    }
}

pub(super) fn run_item(r: &canvas_model::works::RunView) -> Item {
    item(Kind::Run, &r.id, &r.title, &format!("{} · {} · {} · {}", r.stage, r.agent, r.todo, r.error))
}

pub(super) fn round_item(n: &canvas_model::works::NoteView) -> Item {
    item(Kind::Round, &n.id, &n.words, &n.todo)
}

pub(super) fn selected(app: &App, page: &FactoryPage) -> Option<Item> {
    let screen = app.works.screen;
    if screen == Screen::Overview && !app.works.working {
        return Some(item(Kind::Brief, &page.id, &page.name, &page.summary));
    }
    let id = app.works.selected.get(&screen).map_or("", String::as_str);
    if screen == Screen::Loops {
        let l = loops::selected(app, page)?;
        let result = if l.last.is_empty() { l.history.last().map_or("", |r| r.line.as_str()) } else { &l.last };
        return Some(Item { loop_id: l.id.clone(), ..item(Kind::Loop, &format!("{}:{}", l.id, l.last_ms), &l.name, &format!("{} · {result}", l.why)) });
    }
    let chosen = if screen == Screen::Needs { needs::selected(app, page) } else { id.into() };
    let id = chosen.as_str();
    if let Some(n) = page.need(id.strip_prefix("need:").unwrap_or(id)) {
        return Some(item(Kind::Need, &n.id, &n.title, &n.reason));
    }
    if let Some(id) = id.strip_prefix("ready:") {
        let r = page.ready.iter().chain(&page.quiet).find(|r| r.id == id)?;
        return Some(item(Kind::Step, id, &r.title, &r.said));
    }
    if let Some(id) = id.strip_prefix("run:") {
        let r = page.runs.iter().chain(&page.failed).find(|r| r.id == id)?;
        return Some(run_item(r));
    }
    if let Some(id) = id.strip_prefix("request:") {
        let r = page.requests.iter().find(|r| r.id == id)?;
        return Some(item(Kind::Step, id, &r.title, &r.words));
    }
    if let Some(id) = id.strip_prefix("step:").or_else(|| id.strip_prefix("wait:")) {
        if let Some(t) = crate::tasks::book(app).and_then(|b| b.todo(id)) { return Some(item(Kind::Step, id, &t.title, &t.body)); }
        let wait = page.waits.iter().find(|w| w.id == id);
        return Some(item(Kind::Step, id, wait.map_or(id, |w| &w.title), wait.map_or("", |w| &w.why)));
    }
    if let Some(n) = page.rounds.iter().flat_map(|r| &r.notes).find(|n| n.id == id) {
        return Some(round_item(n));
    }
    if let Some(r) = app.reports.report(id).filter(|r| r.factory == page.id || r.factory.is_empty() && r.group == page.group) {
        return Some(report(&r));
    }
    None
}

fn start(item: Item) -> Action {
    Action::Feedback(Box::new(Submission::Start { item, passage: None, note: Note::default() }))
}

fn reply(id: &str) -> Action {
    Action::Feedback(Box::new(Submission::Reply { id: id.into(), note: Note::default() }))
}

pub(super) fn buttons(page: &FactoryPage, item: Item) -> Vec<Button> {
    let mut actions = vec![Button::new("Feedback (I)", start(item.clone()))];
    if !page.chat.agent.is_empty() { actions.push(Button::new("Ask about this (A)", Action::AskItem(Box::new(item.clone())))); }
    if let Some(t) = page.feedback.iter().find(|t| t.item.kind == item.kind && t.item.id == item.id) {
        actions.push(Button::new(t.state.label(), overview::show(Screen::Feedback, &t.id)));
    }
    actions
}

pub(super) fn ask(app: &mut App, item: &Item) {
    if data::current(app).is_none_or(|p| p.chat.agent.is_empty()) { return app.notify("This factory has no lead configured.", true); }
    super::run(app, Action::Chat(true));
    if !app.works.tell.input.text.is_empty() { return app.notify("Finish your lead draft first. Nothing sent.", false); }
    let context: String = rows::clean(&item.context).chars().take(750).collect();
    super::tell::text(app, &format!("About {:?} {} — {} ({context}): ", item.kind, rows::clean(&item.id), rows::clean(&item.title)));
}

fn visible(t: &Thread, filter: &str) -> bool {
    match filter {
        "all" => true,
        "new" => t.state == State::New,
        "seen" => t.state == State::Seen,
        "acted" => t.state == State::Acted,
        _ => t.state != State::Acted,
    }
}

pub(super) fn key(app: &mut App, ask: bool) {
    let Some(page) = data::current(app).filter(|p| p.feedback_enabled) else { return };
    let action = if app.works.screen == Screen::Feedback {
        let selected = app.works.selected.get(&Screen::Feedback);
        let Some(t) = page.feedback.iter().find(|t| selected.is_none_or(|id| id == &t.id) && visible(t, &app.works.feedback_filter)) else { return };
        if ask { Action::AskItem(Box::new(t.item.clone())) } else { reply(&t.id) }
    } else if let Some(item) = selected(app, page) {
        if ask { Action::AskItem(Box::new(item)) } else { start(item) }
    } else { return app.notify("Select an item first.", false) };
    super::run(app, action);
}

pub(super) fn rows(app: &App, page: &FactoryPage, width: u16) -> (Rows, Rows) {
    let (mut head, mut body) = (Rows::new(width), Rows::new(width));
    let filter = app.works.feedback_filter.as_str();
    let filters = [("", "Open"), ("new", "New"), ("seen", "Seen"), ("acted", "Acted on"), ("all", "All")];
    head.title("Feedback", filters.into_iter().map(|(key, label)| {
        let name = if key == filter { format!("● {label}") } else { label.into() };
        Button::new(&name, Action::FeedbackFilter(key.into()))
    }).collect());
    let mut count = 0;
    for t in page.feedback.iter().filter(|t| visible(t, filter)) {
        count += 1;
        body.item(rows::Item { id: t.id.clone(), text: format!("{:?} · {}", t.item.kind, t.item.title), right: t.state.label().into(), open: Some(reply(&t.id)), ..Default::default() });
        if let Some(p) = &t.passage { body.quote(&p.quote, fg(GRAY)); }
        for entry in &t.notes {
            let note = &entry.note;
            let who = if entry.lead { "Lead".into() } else { format!("You · {}", note.reaction.label()) };
            body.text(&who, bold(ACCENT));
            for line in note.text.lines() { body.whole(line, fg(TEXT)); }
            if !note.attachment.is_empty() { body.whole(&format!("Attachment: {}", note.attachment), fg(GRAY)); }
        }
        let mut actions = vec![Button::new("Reply", reply(&t.id))];
        if !page.chat.agent.is_empty() { actions.push(Button::new("Ask about this", Action::AskItem(Box::new(t.item.clone())))); }
        if t.item.kind == Kind::Report { actions.push(Button::new("Open report", Action::OpenReport(t.item.id.clone()))); }
        body.buttons(actions);
        body.gap();
    }
    if count == 0 { body.text("No matching threads. Press I on a Factory item to leave feedback.", fg(GRAY)); }
    (head, body)
}
