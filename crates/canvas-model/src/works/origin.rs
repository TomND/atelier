//! Demand is independent of permission, the current worker and the last edit.
use super::{FactoryPage, NeedKind, RunState};
use crate::todos::{Level, LogKind, Status, Todo};
use std::collections::{BTreeMap, HashMap};

words! { pub enum Source { Owner, Factory, Imported, } }

data! {
    pub struct Instruction {
        pub origin: Source,
        pub channel: String,
        pub words: String,
        pub link: String,
        pub at_ms: u64,
    }
}

#[derive(Default, serde::Serialize)]
pub struct Ledger {
    pub requests: Vec<Entry>,
    pub items: BTreeMap<String, Demand>,
    pub outputs: Vec<Output>,
}

#[derive(serde::Serialize)]
pub struct Demand {
    pub origin: Source,
    pub request: String,
}

#[derive(Default, serde::Serialize)]
pub struct Entry {
    pub id: String,
    pub origin: Source,
    pub title: String,
    pub words: String,
    pub channel: String,
    pub link: String,
    pub at_ms: u64,
    pub state: String,
    pub last: String,
    pub last_ms: u64,
    pub next: String,
    pub rank: usize,
    pub why: String,
    pub runs: Vec<String>,
    pub queued: Vec<String>,
    pub stopped: Vec<String>,
    pub outputs: Vec<usize>,
    pub decision: String,
}

#[derive(Default, serde::Serialize)]
pub struct Output {
    pub kind: String,
    pub target: String,
    pub title: String,
    pub author: String,
    pub at_ms: u64,
    pub requests: Vec<String>,
    pub review: String,
    pub detail: String,
}

impl Entry {
    fn checkpoint(&mut self, ms: u64, text: &str) {
        if ms >= self.last_ms && !text.trim().is_empty() {
            self.last_ms = ms;
            self.last = text.into();
        }
    }
}

fn discovery(t: &Todo) -> bool {
    t.made.as_ref().is_some_and(|m| !matches!(m.by.as_str(), "planner" | "keeper" | ""))
}

fn input(t: &Todo, verified: bool, migration: u64) -> Instruction {
    if let Some(i) = &t.instruction { return i.clone(); }
    let external = t.origin.as_ref().map(|o| o.source.as_str());
    let origin = if verified { Source::Owner }
        else if external.is_some_and(|s| s.starts_with("chat:")) { Source::Unknown }
        else if external.is_some() || (t.created_ms > 0 && t.created_ms <= migration) { Source::Imported }
        else if t.requested_by.is_some() || t.by_command { Source::Unknown }
        else if t.made.is_some() || !t.persons_own() || t.created_by.name.is_some() { Source::Factory }
        else if t.created_ms == 0 { Source::Unknown } else { Source::Owner };
    let mut i = Instruction { origin, ..Default::default() };
    if let Some(by) = &t.requested_by {
        i.words.clone_from(&by.words);
        i.channel.clone_from(&by.source);
        i.link.clone_from(&by.link);
    }
    if i.channel.is_empty() {
        i.channel = external.or_else(|| t.made.as_ref().map(|m| m.by.as_str())).unwrap_or(if t.round.is_some() { "Round" } else { "Board" }).into();
    }
    i
}

pub fn decision(n: &super::NeedView) -> bool {
    matches!(n.kind, NeedKind::Decide | NeedKind::Approve | NeedKind::Do | NeedKind::Standing | NeedKind::Proposal)
        && (!n.title.is_empty() || !n.lines.is_empty())
}

pub fn ledger<'a>(p: &FactoryPage, todos: impl Iterator<Item=&'a Todo>, migration: u64, reports: &[crate::reports::Report]) -> Ledger {
    let all: BTreeMap<_, _> = todos.map(|t| (t.id.as_str(), t)).collect();
    let verified: std::collections::HashSet<_> = p.verified_inputs.iter().collect();
    let mut l = Ledger::default();
    let mut entries = BTreeMap::new();
    let mut results = BTreeMap::new();
    for &t in all.values() {
        let mut root = t;
        for _ in 0..32 {
            if root.level != Level::Step || discovery(root) || root.origin.is_some() || root.created_ms > 0 && root.created_ms <= migration { break; }
            let Some(parent) = root.parent.as_deref().and_then(|id| all.get(id)) else { break };
            if parent.level == Level::Goal { break; }
            root = parent;
        }
        let a = entries.entry(root.id.clone()).or_insert_with(|| {
            let mut i = input(root, verified.contains(&root.id), migration);
            // The service supplies the lead session ID. A display name or
            // an arbitrary session's assertion is never enough.
            if i.channel == "Session" && !p.chat.session.is_empty() && i.link == p.chat.session {
                i.channel = "Lead chat".into();
                i.origin = Source::Owner;
            }
            let words = if i.words.is_empty() { root.title.clone() } else { i.words };
            let state = match root.status {
                Status::Done => "Done", Status::Canceled => "Canceled", Status::Proposed => "Proposed",
                Status::InReview => "In review", Status::InProgress => "In progress", _ => "Not started",
            };
            Entry { id:root.id.clone(), title:root.title.clone(), origin:i.origin, channel:i.channel, link:i.link, words,
                at_ms:if i.at_ms == 0 { root.created_ms } else { i.at_ms }, state:state.into(), ..Default::default() }
        });
        l.items.insert(t.id.clone(), Demand { origin:a.origin, request:a.id.clone() });
        if t.status == Status::Done && t.level == Level::Step && let Some(at) = t.done_ms { a.checkpoint(at, &t.title); }
        for note in t.log.iter().filter(|n| n.kind == LogKind::Note) { a.checkpoint(note.ms, &note.text); }
        if root.status.open() && t.status.open() && let Some(why) = &t.blocked { a.next.clone_from(why); a.state = "Waiting".into(); }
        for (kind, target, at, by) in t.proof.iter().map(|v| (v.kind.as_str(), &v.target, v.checked_ms, v.checked_by.as_deref()))
            .chain(t.prs().map(|v| ("pr", &v.target, None, None))) {
            if target.is_empty() { continue; }
            let out = results.entry((kind.to_owned(), target.clone())).or_insert_with(|| Output { kind:kind.into(), target:target.clone(), title:t.title.clone(),
                at_ms:at.or(t.done_ms).unwrap_or_default(), author:by.unwrap_or_default().into(), ..Default::default() });
            if !out.requests.contains(&a.id) { out.requests.push(a.id.clone()); }
        }
    }
    for q in p.requests.iter().filter(|q| q.question) {
        let answer = q.answer.as_ref();
        entries.entry(q.id.clone()).or_insert_with(|| Entry { id:q.id.clone(), title:q.title.clone(), words:q.words.clone(), channel:"Question".into(),
            at_ms:q.at_ms, origin:if p.source == super::PageSource::Engine { Source::Owner } else { Source::Unknown },
            state:if answer.is_some() { "Done" } else { q.state.word() }.into(), last:answer.map(|v| v.text.clone()).unwrap_or_default(),
            last_ms:answer.map_or(0, |v| v.at_ms), ..Default::default() });
    }
    let questions: HashMap<_,_> = p.requests.iter().filter(|q| q.question).map(|q| (q.id.as_str(),q.id.as_str())).collect();
    let root = |id: &str| l.items.get(id).map(|d| d.request.as_str()).or_else(|| questions.get(id).copied()).unwrap_or("");
    for r in reports.iter().filter(|r| r.factory == p.id && !p.id.is_empty() || r.factory.is_empty() && !p.group.is_empty() && r.group == p.group) {
        let out = results.entry(("report".into(), r.id.clone())).or_default();
        let id = root(&r.asked);
        if !id.is_empty() && !out.requests.iter().any(|x| x == id) { out.requests.push(id.into()); }
        *out = Output { kind:"report".into(), target:r.id.clone(), title:r.title.clone(), author:r.source_name.clone(), at_ms:r.created_ms, detail:r.preview.clone(), requests:std::mem::take(&mut out.requests), ..Default::default() };
    }
    let rounds = p.rounds.iter().flat_map(|r| &r.notes).filter(|n| n.state == super::NoteState::Ready).map(|n| (&n.todo,&n.words,&n.try_it));
    let reviews = p.needs.iter().filter(|n| n.kind == NeedKind::Review).map(|n| (&n.todo,&n.title,&n.reason));
    for (todo,title,detail) in p.ready.iter().map(|r| (&r.id,&r.title,&r.try_it)).chain(rounds).chain(reviews) {
        let id = root(todo);
        let Some(a) = entries.get_mut(id) else { continue };
        let Some(t) = all.get(todo.as_str()) else { continue };
        let key = t.proof.first().map(|v| (v.kind.clone(),v.target.clone())).unwrap_or_else(|| ("result".into(), t.id.clone()));
        let out = results.entry(key.clone()).or_insert_with(|| Output { kind:key.0, target:key.1, requests:vec![id.into()], title:title.clone(), at_ms:t.done_ms.unwrap_or(t.updated_ms), ..Default::default() });
        if !out.review.is_empty() { continue; }
        out.review.clone_from(todo);
        if !detail.is_empty() { out.detail.clone_from(detail); }
        a.state = "Waiting for you".into();
        a.next.clone_from(detail);
    }
    l.outputs = results.into_values().collect();
    for (id,reason) in &p.build_waits {
        if let Some(entry) = entries.get_mut(root(id)) && entry.state == "In review" {
            entry.state = "Waiting".into();
            entry.next.clone_from(reason);
        }
    }
    l.outputs.sort_by_key(|r| (r.review.is_empty(), std::cmp::Reverse(r.at_ms)));
    for (n,r) in l.outputs.iter().enumerate() {
        for id in &r.requests { if let Some(a) = entries.get_mut(id) { a.outputs.push(n); } }
    }
    let mut rank = 0;
    for run in &p.runs {
        if let Some(a) = entries.get_mut(root(&run.todo)) && run.live_state() == RunState::Running {
            if a.runs.is_empty() { rank += 1; a.rank = rank; a.why = "Already running.".into(); }
            a.runs.push(run.id.clone());
            a.state = "Working".into();
            a.next.clone_from(&run.title);
        }
    }
    let waits: HashMap<_,_> = p.waits.iter().map(|w| (&w.id,&w.why)).collect();
    for id in &p.queue {
        let Some(a) = entries.get_mut(root(id)) else { continue };
        a.queued.push(id.clone());
        if a.rank != 0 { continue; }
        rank += 1;
        a.rank = rank;
        let Some(t) = all.get(id.as_str()) else { continue };
        a.why = p.plan_reasons.get(id).cloned().unwrap_or_else(|| "Queue order".into());
        if let Some(why) = waits.get(id).filter(|s| !s.is_empty() && s.as_str() != super::keeper::queue::Waits::Ready.words()) {
            a.why = format!("{} · {why}", a.why);
            a.state = "Waiting".into();
            a.next = format!("{} · {why}",t.title);
        }
        if a.next.is_empty() { a.next = format!("Plan #{rank} · {}", t.title); }
    }
    for hold in &p.held {
        for id in &hold.ids {
            if let Some(a) = entries.get_mut(root(id)) && a.rank == 0 && all.get(a.id.as_str()).is_some_and(|t| t.status.open()) {
                a.state = if hold.aside { "Aside" } else { "Stopped" }.into();
                let by = if hold.by.is_empty() && !hold.aside { "You" } else { &hold.by };
                a.next = [by, &hold.why].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ");
                if !hold.aside { a.stopped.push(id.clone()); }
            }
        }
    }
    for n in p.needs.iter().flat_map(|n| std::iter::once(n).chain(&n.lines)).filter(|n| decision(n)) {
        if let Some(a) = entries.get_mut(root(&n.todo)) {
            a.decision.clone_from(&n.id);
            a.state = "Waiting for you".into();
            a.next.clone_from(&n.title);
        }
    }
    l.requests = entries.into_values().filter(|a| all.get(a.id.as_str()).is_none_or(|t| t.level != Level::Goal)).collect();
    l.requests.sort_by_key(|a| std::cmp::Reverse(a.at_ms));
    l
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::todos::{Actor, Made, Origin, Proof, RequestedBy};

    fn request(id: &str, at: u64) -> Todo {
        Todo { id: id.into(), title: id.into(), created_ms: at, level: Level::Request, ..Default::default() }
    }

    #[test]
    fn a_round_and_review_are_outputs_not_decisions_and_waits_name_the_block() {
        use super::super::{NeedView, NoteState, NoteView, RoundView, WaitView};
        let p = FactoryPage {
            queue:vec!["step".into()], waits:vec![WaitView { id:"step".into(), why:"Waiting for the printer".into(), ..Default::default() }],
            rounds:vec![RoundView { notes:vec![NoteView { todo:"check".into(), words:"Check margins".into(), build:"Edition 4".into(), state:NoteState::Ready, try_it:"Read page 5".into(), ..Default::default() }], ..Default::default() }],
            needs:vec![NeedView { kind:NeedKind::Review, todo:"check".into(), ..Default::default() }], ..Default::default()
        };
        let items = [request("step", 1),request("check", 2)];
        let l = ledger(&p,items.iter(),0,&[]);
        assert_eq!(l.outputs.len(),1);
        assert_eq!(l.requests[0].next,"Read page 5");
        assert_eq!(l.requests[1].state,"Waiting");
        assert!(l.requests[1].next.contains("printer"));
        assert!(!decision(&p.needs[0]));
    }

    #[test]
    fn ledger_tracks_demand_not_worker_or_last_edit() {
        let mut old = request("old", 1);
        old.updated_ms = 500;
        old.status = Status::Done;
        old.archived_ms = Some(100);
        let child = Todo { id:"step".into(), parent:Some("old".into()), created_by:Actor::bot("planner"), status:Status::Done,
            title:"Checked links".into(), done_ms:Some(99), proof:vec![Proof { kind:"report".into(), target:"r".into(), ..Default::default() }], ..Default::default() };
        let found = Todo { id:"fault".into(), made:Some(Made { by:"scan".into(), ..Default::default() }), ..child.clone() };
        let items = [old, request("new", 5), child, found];
        let l = ledger(&FactoryPage::default(), items.iter(), 0, &[]);
        assert_eq!(l.requests.iter().filter(|a| a.origin == Source::Owner).map(|a| a.id.as_str()).collect::<Vec<_>>(), ["new", "old"]);
        assert_eq!(l.items["step"].request, "old");
        assert_eq!(l.items["fault"].origin, Source::Factory);
        assert_eq!(l.outputs.len(), 1);
        assert_eq!(l.outputs[0].requests.len(), 2);
        assert_eq!(l.requests.iter().find(|a| a.id == "old").unwrap().last, "Checked links");
    }

    #[test]
    fn ledger_verifies_messages_and_keeps_global_ranks() {
        let dm = Todo { origin:Some(Origin { source:"chat:team".into(), ..Default::default() }), requested_by:Some(RequestedBy { person:"Owner".into(), words:"Original".into(), ..Default::default() }), ..request("dm", 10) };
        let items = [request("import", 1), dm];
        let mut p = FactoryPage { queue:vec!["import".into(), "dm".into()], ..Default::default() };
        let l = ledger(&p, items.iter(), 2, &[]);
        assert_eq!(l.items["dm"].origin, Source::Unknown);
        assert_eq!(l.items["import"].origin, Source::Imported);
        p.verified_inputs.push("dm".into());
        let l = ledger(&p, items.iter(), 2, &[]);
        assert_eq!(l.requests[0].origin, Source::Owner);
        assert_eq!(l.requests[0].words, "Original");
        assert_eq!(l.requests[0].rank, 2);
        assert_eq!(l.requests[0].state, "Not started");
    }

    #[test]
    fn only_the_recorded_lead_session_can_supply_owner_words() {
        let mut p = FactoryPage::default();
        p.chat.session = "lead-session".into();
        let from = |id:&str| Todo { instruction:Some(Instruction { channel:"Session".into(), origin:Source::Factory, link:id.into(), words:"New cover".into(), ..Default::default() }), ..request(id,42) };
        let items = [from("lead-session"),from("other")];
        let l = ledger(&p,items.iter(),0,&[]);
        assert_eq!(l.items["lead-session"].origin,Source::Owner);
        assert_eq!(l.items["other"].origin,Source::Factory);
    }

    #[test]
    fn the_plan_uses_the_scheduler_reason_and_stops_keep_the_last_checkpoint() {
        let mut p = FactoryPage { queue:vec!["r".into()], ..Default::default() };
        p.plan_reasons.insert("r".into(),"Moved to the front".into());
        let mut r = request("r",100);
        r.log.push(crate::todos::LogEntry { kind:LogKind::Note, ms:110, text:"Three pages checked".into(), ..Default::default() });
        let project = |p:&FactoryPage| ledger(p,std::iter::once(&r),0,&[]).requests.remove(0);
        assert_eq!(project(&p).why,"Moved to the front");
        p.held.push(super::super::HeldView { ids:std::mem::take(&mut p.queue), why:"Port needed".into(), ..Default::default() });
        let stopped = project(&p);
        assert_eq!(stopped.state,"Stopped");
        assert_eq!(stopped.last,"Three pages checked");
        assert_eq!(stopped.next,"You · Port needed");
    }
}
