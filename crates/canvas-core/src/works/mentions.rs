//! Selection and @ references are evidence for a turn, never part of a board order.
use super::{Screen, data, tell};
use crate::app::App;
use canvas_model::reports::clean_line;

fn lookup(app: &App, query: &str, exact: bool) -> Option<(String, String)> {
    let page = data::current(app)?;
    let (kind, query) = query.split_once(':').filter(|(k, _)| matches!(*k, "run" | "todo" | "need" | "report")).unwrap_or(("", query));
    let lower = query.to_lowercase();
    let matches = |what: &str, id: &str, title: &str| {
        !id.is_empty() && (kind.is_empty() || what == kind) && (id.eq_ignore_ascii_case(query)
            || !exact && (id.to_lowercase().starts_with(&lower) || title.to_lowercase().contains(&lower)))
    };
    let found = |what: &str, id: &str, title: &str, detail: &str| {
        (format!("@{what}:{id}"), clean_line(&format!("{title} · {detail}"), 360))
    };
    for n in page.needs.iter().flat_map(|n| std::iter::once(n).chain(&n.lines)) {
        if matches("need", &n.id, &n.title) { return Some(found("need", &n.id, &n.title, &format!("revision {} · {}",n.rev,n.reason))); }
    }
    for r in page.runs.iter().chain(&page.failed) {
        if matches("run", &r.id, &r.title) { return Some(found("run", &r.id, &r.title, &r.stage)); }
    }
    for r in app.reports.inbox.iter().flat_map(|s| &s.reports) {
        if (r.factory == page.id || r.factory.is_empty() && r.group == page.group) && matches("report", &r.id, &r.title) {
            return Some(found("report", &r.id, &r.title, &r.preview));
        }
    }
    for r in &page.requests {
        if matches("todo", &r.id, &r.title) { return Some(found("todo", &r.id, &r.title, &r.words)); }
    }
    if (kind.is_empty() || kind == "todo") && let Some(book) = crate::tasks::book(app) {
        let boards = book.group_board_ids(&page.group);
        for t in &book.todos {
            if boards.contains(&t.board) && matches("todo", &t.id, &t.title) { return Some(found("todo", &t.id, &t.title, &t.body)); }
        }
    }
    None
}

pub(super) fn suggestion(app: &App) -> Option<(usize, String, String)> {
    let input = &app.works.tell.input;
    if !app.works.tell.active || input.text.is_empty() || input.cursor != input.text.chars().count() { return None; }
    let word = input.text.rsplit(char::is_whitespace).next()?;
    let query = word.strip_prefix('@')?;
    let (id, label) = lookup(app, query, false)?;
    Some((input.text.len() - word.len(), id, label))
}

pub(super) fn complete(app: &mut App) -> bool {
    let Some((start, id, _)) = suggestion(app) else { return false };
    let input = &mut app.works.tell.input;
    if input.text[..start].chars().count() + id.chars().count() < tell::LONGEST {
        input.text.truncate(start);
        input.text.push_str(&id);
        input.text.push(' ');
        input.cursor = input.text.chars().count();
    }
    true
}

pub(super) fn context(app: &App, text: &str) -> String {
    let Some(page) = data::current(app) else { return String::new() };
    if !app.works.reading.is_empty() {
        let reference = &app.works.reading;
        let query = reference.strip_prefix("step:").or_else(||reference.strip_prefix("request:")).map(|id|format!("todo:{id}"));
        let mut parts = vec![clean_line(reference,512)];
        if let Some((_,title)) = lookup(app,query.as_deref().unwrap_or(reference),true) { parts.push(title); }
        references(app,text,&mut parts);
        return parts.join(" · ");
    }
    let screen = app.works.screen;
    let mut parts = vec![screen.name(page)];
    if screen == Screen::Overview && let Some(view) = page.layout.views.iter().find(|v|v.id == app.works.custom_view) {
        parts.push(format!("View {} · {}",clean_line(&view.id,64),clean_line(&view.title,60)));
    }
    let default = || match screen {
        Screen::Needs => Some(super::needs::selected(app,page)),
        Screen::Goals => super::goals::selected(app,page).map(|g|g.id.clone()),
        Screen::Loops => super::loops::selected(app,page).map(|l|l.id.clone()),
        _ => None,
    };
    if let Some(selected) = app.works.selected.get(&screen).cloned().or_else(default).as_ref().filter(|s|!s.is_empty()) {
        let reference = match screen {
            Screen::Outbox => format!("report:{selected}"),
            Screen::Needs if selected.starts_with("ready:") => selected.replacen("ready:","todo:",1),
            Screen::Needs => format!("need:{}", selected.strip_prefix("line:").unwrap_or(selected)),
            Screen::Queue => format!("step:{}", selected.strip_prefix("step:").unwrap_or(selected)),
            Screen::Goals => format!("goal:{selected}"),
            Screen::Loops => format!("loop:{selected}"),
            _ => selected.clone(),
        };
        parts.push(clean_line(&reference.replacen(':', " ", 1), 180));
        let query = reference.strip_prefix("step:").or_else(|| reference.strip_prefix("request:")).unwrap_or(&reference);
        if let Some((_, title)) = lookup(app, query, true) { parts.push(title); }
        if screen == Screen::Goals && let Some(g) = page.goals.iter().find(|g| &g.id==selected) { parts.push(clean_line(&g.title,180)); }
        if screen == Screen::Loops && let Some(l) = page.loops.iter().find(|l| &l.id==selected) { parts.push(clean_line(&format!("{} · {} · {}",l.name,l.state.word(),l.last),360)); }
        if screen == Screen::Round && let Some(n) = page.rounds.iter().flat_map(|r|&r.notes).find(|n| &n.id==selected) {
            parts.push(clean_line(&format!("request:{} revision {} · {} · {}",n.todo,n.rev,n.words,n.try_it),360));
        }
    }
    references(app, text, &mut parts);
    parts.join(" · ")
}

pub(super) fn references(app: &App, text: &str, parts: &mut Vec<String>) {
    for query in text.split_whitespace().filter_map(|s| s.strip_prefix('@')).take(8) {
        let query = query.trim_end_matches(['.', ',', '?', '!', ')', ';']);
        if let Some((id, label)) = lookup(app, query, true) { parts.push(format!("{id} {label}")); }
    }
}
