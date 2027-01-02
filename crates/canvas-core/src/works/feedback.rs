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
    let mut item = report(&r);
    if r.factory.is_empty() { item.loop_id.clear(); }
    if let Some(page) = for_report(app, &r) {
        return open(app, page.id.clone(), item, passage, question);
    }
    item.loop_id.clear();
    let choices: Vec<_> = app.works.page.iter().flat_map(|p| &p.factories).filter(|p| p.feedback_enabled && (!question || !p.chat.agent.is_empty())).map(|p| {
        let action = Action::ReaderFeedback { factory: p.id.clone(), item: Box::new(item.clone()), passage: passage.clone(), ask: question };
        crate::dialogs::MenuItem { label: rows::clean(&p.name), hint: p.group.clone(), enabled: true, action: crate::dialogs::Action::Works(action) }
    }).collect();
    if choices.is_empty() { return app.notify("No connected factory for this report.", true); }
    app.open_menu(app.layout.canvas.x, app.layout.canvas.y, ("Choose a factory for this report".into(), choices));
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
    let id = app.works.selected.get(&screen).map_or("", String::as_str);
    if screen == Screen::Loops {
        let l = loops::selected(app, page)?;
        let result = if l.last.is_empty() { l.history.last().map_or("", |r| r.line.as_str()) } else { &l.last };
        return Some(Item { loop_id: l.id.clone(), ..item(Kind::Loop, &format!("{}:{}", l.id, l.last_ms), &l.name, &format!("{} · {result}", l.why)) });
    }
    let chosen = if screen == Screen::Needs { needs::selected(app, page) } else { id.into() };
    let id = chosen.as_str();
    if (screen == Screen::Needs || id.starts_with("need:")) && let Some(n) = page.need(id.strip_prefix("need:").unwrap_or(id)) {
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
    if (screen == Screen::Round || id.starts_with("note:")) && let Some(n) = page.rounds.iter().flat_map(|r| &r.notes).find(|n| n.id == id.strip_prefix("note:").unwrap_or(id)) {
        return Some(round_item(n));
    }
    if matches!(screen, Screen::Outbox | Screen::Overview) && let Some(r) = app.reports.report(id).filter(|r| r.factory == page.id || r.factory.is_empty() && r.group == page.group) {
        return Some(report(&r));
    }
    (screen == Screen::Overview && !app.works.working).then(|| brief(page))
}

pub(super) fn brief(page: &FactoryPage) -> Item {
    item(Kind::Brief, &page.id, &page.name, &page.summary)
}

fn start(item: Item) -> Action {
    Action::Feedback(Box::new(Submission::Start { item, passage: None, note: Note::default() }))
}

fn reply(id: &str) -> Action {
    Action::Feedback(Box::new(Submission::Reply { id: id.into(), note: Note::default() }))
}

pub(super) fn buttons(page: &FactoryPage, item: Item) -> Vec<Button> {
    let label = if item.kind == Kind::Brief { "Brief feedback" } else { "Feedback (I)" };
    let mut actions = vec![Button::new(label, start(item.clone()))];
    if !page.chat.agent.is_empty() {
        let label = if item.kind == Kind::Brief { "Ask about this brief" } else { "Ask about this (A)" };
        actions.push(Button::new(label, Action::AskItem(Box::new(item.clone()))));
    }
    if let Some(t) = page.feedback.iter().find(|t| t.item.kind == item.kind && t.item.id == item.id) {
        actions.push(Button::new(t.state.label(), overview::show(Screen::Feedback, &t.id)));
    }
    actions
}

pub(super) fn ask(app: &mut App, item: &Item) {
    if data::current(app).is_none_or(|p| p.chat.agent.is_empty()) { return app.notify("This factory has no lead configured.", true); }
    super::run(app, Action::LeadPanel(true));
    if !app.works.tell.input.text.is_empty() { return app.notify("Finish your lead draft first. Nothing sent.", false); }
    let context = rows::clean(&item.context);
    super::run(app, Action::LeadInput(format!("About {:?} {} — {} (reference only: {context}): ", item.kind, rows::clean(&item.id), rows::clean(&item.title))));
}

/// Only a successful receipt for this window's send may notify a terminal.
/// Never paste report text, attachment paths or owner commands into a PTY.
pub(super) fn saved(app: &mut App, factory: String, post: &Submission, receipt: &str) {
    app.notify(receipt, false);
    let Some(page) = app.works.factory(&factory).filter(|p| p.chat.terminal) else { return };
    let Some(number) = receipt.strip_prefix("Feedback saved: feedback-").and_then(|n| n.parse::<u64>().ok()) else { return };
    let item = match post {
        Submission::Start { item, .. } => Some(item),
        Submission::Reply { id, .. } => page.feedback.iter().find(|t| t.id == *id).map(|t| &t.item),
    };
    let about = item.map(|item| {
        let id: String = item.id.chars().filter(|c| c.is_ascii_alphanumeric() || "-_:".contains(*c)).take(100).collect();
        format!(" about {:?} {id}", item.kind)
    }).unwrap_or_default();
    let message = format!("Owner feedback-{number}{about}. Read the item, passage and conversation with `atelier factory feedback list`. Reply in that thread with `atelier factory feedback reply feedback-{number} REV TEXT` or `acted` with evidence. Use the latest revision. Feedback is not approval. Never repeat work.");
    super::lead::feedback(app, factory, &message);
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
