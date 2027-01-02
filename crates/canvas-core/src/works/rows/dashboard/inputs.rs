//! The Overview reads facts directly, not formatted lines from another screen.
use super::{Action, FactoryPage, Screen, Writer, clean, data, escape, overview};
use canvas_model::works::{PageSource, RunState, origin::{self, Entry, Source}};
use serde_json::json;
use std::collections::HashMap;
use std::fmt::Write;

/// A repaint with no new service snapshot must not walk the whole board.
/// Link dispatch still re-renders and compares the complete frame.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Stamp {
    arrived: std::time::Instant,
    factory: String,
    book: Option<u64>,
    reports: Option<u64>,
    stale: Option<&'static str>,
    split: bool,
}

pub(super) fn stamp(app: &super::App) -> Option<Stamp> {
    if app.works.screen != Screen::Overview || app.works.working || app.works.chat_open || app.demo || !app.works.reading.is_empty() { return None; }
    let page = data::current(app)?;
    if page.source == PageSource::Group { return None; }
    Some(Stamp { arrived:app.works.arrived?, factory:page.id.clone(), split:app.works.split, book:crate::tasks::book(app).map(|b| b.rev),
        reports:app.reports.inbox.as_ref().map(|s| s.version), stale:data::off(app,page) })
}

fn slot(w: &mut Writer, action: Action) -> usize {
    let i = w.frame.actions.len();
    w.frame.actions.push(action);
    i
}

fn point(w: &mut Writer, kind: &str, id: &str) -> usize {
    slot(w, Action::PointAt(format!("Look at {kind} {}. ", clean(id))))
}

fn web(target: &str) -> bool {
    target.starts_with("https://") || target.starts_with("http://")
}

pub(super) fn write(w: &mut Writer, p: &FactoryPage) {
    let book = crate::tasks::book(w.app);
    let boards = book.map(|b| b.group_board_ids(&p.group)).unwrap_or_default();
    let todos = book.into_iter().flat_map(|b| &b.todos).filter(|t| boards.contains(&t.board));
    let migration = book.and_then(|b| b.migration.as_ref()).map_or(0, |m| m.ms);
    let reports = w.app.reports.inbox.as_ref().map_or(&[][..], |i| &i.reports[..]);
    let mut l = origin::ledger(p, todos, migration, reports);
    // A watched factory can send requests without a local board. Its time is
    // an update time; it cannot supply a verified owner or the original date.
    for r in &p.requests {
        if r.question || l.items.contains_key(&r.id) { continue; }
        l.requests.push(Entry { id:r.id.clone(), title:r.title.clone(), words:if r.words.is_empty() { r.title.clone() } else { r.words.clone() },
            channel:"Factory".into(), origin:Source::Unknown, state:r.state.word().into(), next:r.stage.clone(), ..Default::default() });
    }
    l.requests.sort_by_key(|a| std::cmp::Reverse(a.at_ms));
    let by_id: HashMap<_,_> = l.requests.iter().map(|a| (a.id.as_str(),a)).collect();
    let owner = |id: &str| l.items.get(id).and_then(|x| by_id.get(x.request.as_str())).copied().or_else(|| by_id.get(id).copied());
    let mut requests = Vec::new();
    for a in &l.requests {
        let mut row = json!({"id":a.id,"words":a.words,"origin":a.origin,"channel":a.channel,"at_ms":a.at_ms,"state":a.state,
            "ask":point(w,"request",&a.id)});
        if a.words != a.title { row["title"] = json!(a.title); }
        if a.rank != 0 { row["rank"] = json!(a.rank); row["why"] = json!(a.why); }
        if !a.last.is_empty() { row["last"] = json!(a.last); }
        if !a.next.is_empty() { row["next"] = json!(a.next); }
        if !a.runs.is_empty() { row["runs"] = json!(a.runs); }
        if !a.outputs.is_empty() { row["outputs"] = json!(a.outputs); }
        if l.items.contains_key(&a.id) { row["board"] = slot(w,Action::GoTasks(a.id.clone())).into(); }
        if l.items.contains_key(&a.id) || p.requests.iter().any(|r| r.id == a.id) { row["detail"] = slot(w,Action::Reading(format!("request:{}",a.id))).into(); }
        if web(&a.link) { row["source"] = slot(w,Action::OpenProof(a.link.clone())).into(); }
        else if a.channel == "Lead chat" { row["source"] = slot(w,Action::LeadPanel(true)).into(); }
        requests.push(row);
    }
    let mut unknown = false;
    let runs:Vec<_> = p.runs.iter().map(|r| {
        let a = owner(&r.todo);
        unknown |= a.is_none();
        json!({"id":r.id,"agent":r.agent,"stage":r.stage,"title":r.title,"since_ms":r.since_ms,"seen_ms":r.seen_ms,"state":r.live_state().word(),
            "request":a.map(|a| &a.id),"line":a.filter(|a| a.last_ms >= r.since_ms).map(|a| &a.last),"line_ms":a.map(|a| a.last_ms),
            "live":slot(w,Action::ViewRun(r.id.clone())),"detail":slot(w,Action::Reading(format!("run:{}",r.id))),"ask":point(w,"run",&r.id)})
    }).collect();
    let outputs:Vec<_> = l.outputs.iter().map(|o| {
        let mut row = json!(o);
        unknown |= o.requests.is_empty();
        let open = if o.kind == "report" && reports.iter().any(|r| r.id == o.target) { Some(Action::Reading(format!("report:{}",o.target))) }
            else if web(&o.target) { Some(Action::OpenProof(o.target.clone())) }
            else if let Some(proof) = p.ready.iter().chain(&p.quiet).flat_map(|r| &r.proof).find(|v| !v.open.is_empty() && v.text == format!("{}: {}",o.kind,o.target)) { Some(Action::OpenProof(proof.open.clone())) }
            else if let Some(note) = p.rounds.iter().flat_map(|r| &r.notes).find(|n| !o.review.is_empty() && n.todo == o.review) { Some(overview::show(Screen::Round,&note.id)) }
            else if let Some(n) = p.needs.iter().find(|n| !o.review.is_empty() && n.todo == o.review) { Some(overview::show(Screen::Needs,&n.id)) }
            else if !o.review.is_empty() { Some(overview::show(Screen::Needs,&format!("ready:{}",o.review))) }
            else { None };
        if let Some(action) = open { row["open"] = slot(w,action).into(); }
        row["ask"] = point(w,"output",&o.target).into();
        row
    }).collect();
    let decisions:usize = p.needs.iter().filter(|n| origin::decision(n)).map(|n| n.lines.len().max(1) + n.more as usize).sum();
    let needs:Vec<_> = p.needs.iter().flat_map(|n| if n.lines.is_empty() { std::slice::from_ref(n) } else { n.lines.as_slice() }).filter(|n| origin::decision(n)).map(|n| {
        let request = owner(&n.todo);
        unknown |= request.is_none();
        json!({"title":n.title,"reason":n.reason,"request":request.map(|a| &a.id),"open":slot(w,overview::show(Screen::Needs,&n.id)),"ask":point(w,"decision",&format!("{} (revision {})",n.id,n.rev))})
    }).collect();
    let stale = data::off(w.app,p);
    let mut warnings = p.gaps.clone();
    if let Some(why) = stale { warnings.insert(0,why.into()); }
    if p.source == PageSource::Watched { warnings.push("Read only · watched factory".into()); }
    if p.emergency { warnings.insert(0,"■ Emergency stop".into()); }
    if matches!(p.state, RunState::Stopped | RunState::Paused | RunState::Failed | RunState::Held) { warnings.push(format!("{} · {}",p.state.word(),p.summary)); }
    if p.queue_total as usize > p.queue.len() { warnings.push(format!("Plan preview · {} of {} steps",p.queue.len(),p.queue_total)); }
    let now = w.app.works.page.as_ref().map_or(0,|page| page.sent_ms);
    let mut model = json!({"name":p.name,"key":p.id,"now":now,"state":p.state.word(),"requests":requests,"runs":runs,"runsTotal":p.runs_total.max(runs.len() as u32),
        "unknownLive":stale.is_some() || p.state==RunState::Unknown || p.runs.iter().any(|r| r.live_state()==RunState::Unknown),"outputs":outputs,
        "needs":needs,"decisions":p.decisions_total.unwrap_or(decisions as u32),"unknownNeeds":p.needs_unknown || stale.is_some() || p.decisions_total.is_none() && p.needs_total as usize > p.needs.len(),"hasUnknown":unknown,"stale":warnings.join(" · "),
        "readOnly":stale.is_some() || p.source == PageSource::Watched || crate::works::looks_only(w.app),"wrongTotal":p.wrong_total,"outputsTotal":outputs.len(),
        "wrong":p.wrong.iter().map(|item| &item.text).collect::<Vec<_>>(),"working":slot(w,Action::View {working:true}),"lead":slot(w,Action::AskLead),
        "health":slot(w,overview::show(Screen::Health,"")),"round":slot(w,overview::show(Screen::Round,""))});
    if p.layout.version == 1 {
        model["order"] = json!(p.layout.pages.get("overview"));
        model["labels"] = json!(p.layout.labels);
        model["limits"] = json!(p.layout.limits);
    }
    let start = w.frame.body.len();
    if stale.is_none() && p.layout.version == 1 && let Some(keys) = p.layout.pages.get("overview") {
        w.frame.body.push_str("<template data-workflow><div class='workflow-cards'>");
        for key in keys.iter().take(16) {
            if !matches!(key.as_str(),"requests"|"priorities"|"runs"|"outputs") { w.component(p,key); }
        }
        w.frame.body.push_str("</div></template>");
    }
    let mut text = escape(&model.to_string());
    if text.len() > 850_000 {
        // Keep source counts and IDs when a verbose board exceeds the host budget.
        for row in model["requests"].as_array_mut().into_iter().flatten().filter(|r| r["origin"] != "owner" && r["rank"].is_null()) {
            if let Some(obj) = row.as_object_mut() { obj.retain(|k,_| matches!(k.as_str(),"id"|"origin"|"board"|"ask"|"at_ms"|"state"|"words")); }
            row["words"] = json!(canvas_model::reports::clean_line(row["words"].as_str().unwrap_or_default(),80));
        }
        if let Some(list) = model["outputs"].as_array_mut() { list.truncate(100); }
        text = escape(&model.to_string());
    }
    if text.len() > 850_000 {
        let important = |id:&str| by_id.get(id).is_some_and(|a| a.origin == Source::Owner || a.rank != 0 || !a.runs.is_empty());
        let mut counts = HashMap::new();
        for a in &l.requests { *counts.entry(a.origin).or_insert(0usize) += 1; }
        model["counts"] = json!(counts);
        if let Some(rows) = model["requests"].as_array_mut() {
            rows.sort_by_key(|r| !important(r["id"].as_str().unwrap_or_default()));
            rows.truncate(400);
            rows.sort_by_key(|r| std::cmp::Reverse(r["at_ms"].as_u64()));
            for r in rows {
                for field in ["words","last","next","why"] {
                    if let Some(value) = r[field].as_str() { r[field] = json!(canvas_model::reports::clean_line(value,300)); }
                }
            }
        }
        text = escape(&model.to_string());
    }
    let _ = write!(w.frame.body,"<style>{}</style><div class='factory-overview' data-ask-lead><h1>Working overview</h1><p>{}</p><p>WENT WRONG · {}</p></div><template data-overview>{text}</template>",include_str!("../../../../../canvas-gui/src/factory_overview.css"), escape(&p.summary),p.wrong_total);
    w.end_part(start);
}
