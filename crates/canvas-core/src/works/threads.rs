//! Factory threads are ordinary saved session boxes. The choice is local to this window.
use crate::app::{App, AppEvent, Focus};
use crate::dialogs::{Action as MenuAction, MenuItem};
use crate::paths::format_age;
use canvas_model::agent::{agent_of, native_id};
use canvas_model::doc::{Node, NodeKind};
use canvas_model::works::FactoryPage;
use super::{Action, TellKind, data, lead, mentions, tell};

/// Only replace Atelier's initial name. Never copy a quoted passage, attachment
/// or the bootstrap instructions into the shared canvas title.
pub(super) fn first_title(app: &mut App, id: &str, words: &str) {
    let Some(node) = app.doc.node(id) else { return };
    let Some(page) = app.works.page.as_ref().and_then(|p| p.factories.iter().find(|p| belongs(node, p))) else { return };
    let initial = if id == page.chat.session { format!("Factory lead · {}", page.name) }
        else { format!("Factory lead · {} · {}", if node.parent.is_some() { "Fork" } else { "Thread" }, id.chars().take(6).collect::<String>()) };
    if node.name != initial { return; }
    let title = words.lines().map(str::trim).filter(|l| !l.starts_with("Quote (data):"))
        .map(|l| l.split("[attachments:").next().unwrap_or_default().split_whitespace().filter(|w| !w.starts_with('@')).take(9).collect::<Vec<_>>().join(" "))
        .find(|l| !l.is_empty()).unwrap_or_default();
    let title = canvas_model::reports::clean_line(&title, 60);
    if title.is_empty() || title == initial { return; }
    if let Some(node) = app.doc.node_mut(id) { node.name = title; }
    app.mark_dirty();
}

pub(super) fn belongs(node: &Node, page: &FactoryPage) -> bool {
    node.kind == NodeKind::Session && node.command.is_none() && node.passive.is_none()
        && node.cwd.as_deref().is_some_and(|p| canvas_model::doc::same_dir(p, &page.folder))
        && agent_of(node).id() == page.chat.program
        && (node.id == page.chat.session && node.source.as_deref() == Some("factory-lead")
            || node.source.as_deref().and_then(|s| s.strip_prefix("factory-thread:")) == Some(&page.id))
}

pub(super) fn select(app: &mut App, id: String) {
    let Some(page) = data::current(app) else { return };
    if !page.chat.terminal || !app.doc.node(&id).is_some_and(|n| belongs(n, page)) { return app.notify("Thread unavailable. Refresh Factory.", true); }
    let key = page.id.clone();
    tell::park(app);
    if app.works.split {
        app.select_node(&id, false);
        if app.canvas_level() == crate::levels::Level::Near { app.reveal_node(&id); }
    }
    app.works.thread.insert(key, id);
    app.works.tell.kind = TellKind::Chat;
    tell::restore(app);
    if !app.works.chat_open { app.works.chat_side = true; }
    app.works.chat_open = true;
    app.works.tell.active = true;
    app.set_focus(Focus::Canvas);
    lead::focus(app);
}

pub(super) fn menu(app: &mut App) {
    let Some(page) = data::current(app) else { return };
    let item = |label, hint, action| MenuItem { label, hint, enabled: true, action: MenuAction::Works(action) };
    let mut items = vec![item("+ New thread".into(), String::new(), Action::NewThread(false)), item("Fork thread".into(), String::new(), Action::NewThread(true)),
        item("Thread activity".into(), String::new(), Action::ThreadActivity)];
    if let Some(id) = lead::id(app) { items.push(item("Show box".into(), String::new(), Action::ViewNode(id.into()))); }
    let mut entries = Vec::new();
    for node in app.doc.nodes.iter().filter(|n| belongs(n, page)) {
        let act = page.chat.activity.iter().rev().find(|a| a.session == node.id);
        let last = node.accessed_ms.unwrap_or_default().max(app.summary(node).map_or(0, |s| s.updated_ms))
            .max(app.terms.get(&node.id).map_or(0, |t| t.last_output_ms)).max(act.map_or(0, |a| a.at_ms));
        let status = if app.owned_alive(&node.id) { "● Live" } else if app.launching.contains_key(&node.id) { "⋯ Starting" } else { "○ Saved" };
        let time = if last > 0 { format!("{} ago", format_age(last, data::now(app))) } else { "No activity".into() };
        let action = act.map(|a| format!(" · {} {}", if a.ok { "✓" } else { "!" }, a.action)).unwrap_or_default();
        let current = if lead::id(app) == Some(node.id.as_str()) { "▸ Current · " } else { "" };
        entries.push((last, item(format!("{current}{status} · {}", node.name), format!("{time}{action}"), Action::Thread(node.id.clone()))));
    }
    entries.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
    items.extend(entries.into_iter().map(|(_, i)| i));
    app.open_menu(app.layout.canvas.x, app.layout.canvas.y, ("Factory threads".into(), items));
}

pub(super) fn activity(app: &mut App) {
    let Some(page) = data::current(app) else { return };
    let mut lines: Vec<_> = page.chat.activity.iter().rev().map(|a| {
        let name = app.doc.node(&a.session).map_or(a.session.as_str(), |n| &n.name);
        format!("{} ago · {name} · {} {}", format_age(a.at_ms, data::now(app)), if a.ok { "✓" } else { "! Refused" }, a.action)
    }).collect();
    if lines.is_empty() { lines.push("No factory actions yet.".into()); }
    super::info(app, "Thread activity", lines);
}

pub(super) fn new(app: &mut App, fork: bool) {
    new_with_context(app, fork, mentions::context(app, ""));
}

pub(super) fn new_with_context(app: &mut App, fork: bool, context: String) {
    let Some(page) = data::current(app) else { return };
    let Some(parent) = lead::id(app).and_then(|id| app.doc.node(id)).filter(|n| belongs(n, page)) else { return };
    if !app.connected || app.resync_terms || app.restarting.is_some() || app.reconnecting || page.emergency || super::looks_only(app) {
        return app.notify("Cannot start a thread now. Check the connection and emergency stop.", true);
    }
    let kind = agent_of(parent);
    let native = native_id(parent).to_owned();
    let id = uuid::Uuid::new_v4().to_string();
    let source = format!("factory-thread:{}", page.id);
    let title = format!("Factory lead · {} · {}", if fork { "Fork" } else { "Thread" }, &id[..6]);
    let name = title.clone();
    let cwd = page.folder.clone();
    let model = parent.model.clone();
    let from = fork.then(|| parent.id.clone());
    let mut intro = format!("Open this factory thread for discussion. Do not start work. The owner looks at: {context}");
    let history = fork && kind.is_session_id(&native);
    if fork && !history {
        let actions: Vec<_> = page.chat.activity.iter().rev().filter(|a| a.session == parent.id).take(8).map(|a| a.action.as_str()).collect();
        intro += &format!("\nHistory unavailable. Handover from {}: {}. Check MEMORY.md.", parent.name, actions.join("; "));
    }
    let copy = history && kind.caps().copy_fork;
    let group = page.group.clone();
    let (_, (x, y)) = app.slot_or_overflow(&group);
    app.doc.nodes.push(Node { id: id.clone(), kind: NodeKind::Session, name: title, x, y, cwd: Some(cwd.clone()), parent: from,
        agent_key: None, source: Some(source), command: None, fresh: !copy, automation: None, synced_name: None, reviewed_ms: None,
        mcp_off: None, passive: None, no_messages: true, agent: Some(kind.id().into()), agent_session: None, last_used_ms: None,
        accessed_ms: Some(data::now(app)), stacked: false, model, subagents_shown: None, unplaced: false, hidden: false, placement: None });
    app.mark_dirty();
    select(app, id.clone());
    if !app.works.reading.is_empty() { app.works.pinned_context.insert(id.clone(),context); }
    app.pending_prompts.insert(id.clone(), intro);
    if copy {
        app.preparing.insert(id.clone());
        let node = id.clone();
        app.in_background(move |backend| backend.fork(&native, &id, &name, Some(&cwd)).map_err(|e| format!("{e:#}")), move |result| AppEvent::Forked { node, result });
    } else {
        if history { app.pending_forks.insert(id.clone(), native); }
        app.start_node(&id);
    }
}
