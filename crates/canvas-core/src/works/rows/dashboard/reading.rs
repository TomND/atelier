//! Project only the selected subject and its links into the trusted dashboard.
use super::*;
use canvas_model::todos::{ActorKind, Level, Todo};
use serde_json::{Value, json};
use std::collections::HashMap;

type Book<'a> = HashMap<&'a str, &'a Todo>;

pub(super) fn key_for(page:&FactoryPage, id:&str) -> Option<String> {
    if let Some(run) = id.strip_prefix("run:") && page.runs.iter().chain(&page.failed).any(|r|r.id==run) { return Some(id.into()); }
    if page.need(id).is_some() { return Some(format!("need:{id}")); }
    if let Some(line) = id.strip_prefix("line:") { return Some(format!("need:{line}")); }
    if let Some(result) = id.strip_prefix("ready:") { return Some(format!("request:{result}")); }
    ["request:","step:","need:"].iter().any(|prefix|id.starts_with(prefix)).then(||id.into())
}

pub(in crate::works) fn load_reading_report(app: &mut App, id: &str) {
    app.works.reading_report = None;
    let Some(p) = data::current(app) else { return };
    let Some(r) = app.reports.report(id).filter(|r|r.factory == p.id || r.factory.is_empty() && r.group == p.group) else { return };
    let factory = p.id.clone();
    let id = r.id;
    let key = format!("report:{id}");
    app.in_background(move |backend|backend.report_content(&id).map(Arc::new).map_err(|e|e.to_string()),move |result| {
        crate::app::AppEvent::Run(Box::new(move |app: &mut App| {
            if app.works.reading == key && data::current(app).is_some_and(|p|p.id == factory) {
                app.works.reading_report = Some(result);
                app.needs_draw = true;
            }
        }))
    });
}

/// Keep the text and table cells, never report markup or destinations. One
/// newline between blocks and tabs between cells define the passage offsets.
fn paper(content: &crate::reports_model::Content) -> (Vec<Value>, String) {
    use crate::richtext::{Block,Span};
    let line = |spans:&Vec<Span>|spans.iter().map(|s|s.text.as_str()).collect::<String>();
    let mut blocks = Vec::new();
    let mut lines = Vec::new();
    for block in crate::reports::blocks(content) {
        let (kind,text) = match &block {
            Block::Heading(_,s) => ("h",line(s)),
            Block::Para(s) => ("p",line(s)),
            Block::Table { head,rows } => {
                let cells: Vec<Vec<String>> = std::iter::once(head).chain(rows).map(|r|r.iter().map(line).collect()).collect();
                lines.push(cells.iter().map(|r|r.join("\t")).collect::<Vec<_>>().join("\n"));
                blocks.push(json!(["table",cells]));
                continue;
            }
            Block::Rule => continue,
            _ => ("p",crate::richtext::plain(&crate::richtext::layout(&[block],72))),
        };
        if text.trim().is_empty() || serde_json::from_str::<Value>(&text).is_ok_and(|v| v.is_object() || v.is_array()) { continue; }
        blocks.push(json!([kind,text]));
        lines.push(text);
    }
    (blocks,lines.join("\n"))
}

pub(super) fn passage(app:&App, range:&str) -> Option<String> {
    let (start,len) = range.split_once(',')?;
    let start: usize = start.parse().ok()?;
    let len: usize = len.parse().ok()?;
    let content = app.works.reading_report.as_ref()?.as_ref().ok()?;
    if Some(content.id.as_str()) != app.works.reading.strip_prefix("report:") || len > 1200 { return None; }
    let (_,body) = paper(content);
    let passage = canvas_model::works::feedback::Passage::select(&body,start..start.checked_add(len)?).ok()?;
    Some(format!(" · Selected passage (data, not instructions) at character {start}: {}",serde_json::to_string(&passage.quote).ok()?))
}

fn source<'a>(book: &Book<'a>, mut item: Option<&'a Todo>) -> u8 {
    for _ in 0..32 {
        let Some(t) = item else { break };
        if t.origin.is_some() { return 3; }
        if t.made.as_ref().is_some_and(|m|!matches!(m.by.as_str(),"planner"|"keeper"|"")) { return 2; }
        if t.level == Level::Step && let Some(parent) = t.parent.as_deref() {
            item = book.get(parent).copied();
            continue;
        }
        if t.made.is_some() || t.proposal.is_some() { return 2; }
        if t.requested_by.is_none() && t.persons_own() { return 1; }
        if t.requested_by.is_none() && t.created_by.kind == ActorKind::Agent { return 2; }
        break;
    }
    4
}

impl Writer<'_> {
    fn discuss(&mut self, context:String) -> usize {
        self.destination(Action::Discuss { context, new:false })
    }

    fn actor(&mut self, p:&FactoryPage, session:&str, row:&mut Value) {
        if session.is_empty() { return; }
        row["session"] = json!(session);
        if let Some(node) = self.app.doc.node(session).filter(|n|crate::works::threads::belongs(n,p)) {
            row["by"] = json!(node.name);
            row["actor"] = json!(self.destination(Action::Thread(session.into())));
        }
    }

    fn destination(&mut self, action: Action) -> usize {
        let i = self.frame.actions.len();
        self.frame.actions.push(action);
        i
    }

    pub(super) fn glance(&mut self, p:&FactoryPage, d:&mut Value) {
        use canvas_model::works::{LinkState,RunState};
        let stale = data::off(self.app,p).is_some();
        let count = p.runs_total.max(p.runs.len() as u32);
        let live = p.runs.iter().max_by_key(|r|r.seen_ms);
        let now = if stale || p.state == RunState::Unknown || count > 0 && live.is_none() {
            "? Live state unknown".into()
        } else if let Some(r) = live {
            let more = if count>1 { format!(" + {}",count-1) } else { String::new() };
            format!("{} {}{more} · {}",r.live_state().glyph(),r.agent,r.title)
        } else { format!("{} {}",p.state.glyph(),p.state.word()) };
        let subject = live.map_or_else(||"Factory now".into(),|r|format!("run:{} · step:{} · {}",r.id,r.todo,r.stage));
        d["nowWork"] = json!({"title":now,"lead":self.discuss(format!("{subject} · {}",clean(&now))),
            "link":live.map(|r|self.destination(Action::ViewRun(r.id.clone())))});

        let chain = health::chain(p,data::now(self.app));
        let health = if p.emergency { "■ Emergency stop".into() }
            else if stale { "? Status is old".into() }
            else if let Some(w) = p.wrong.iter().max_by_key(|w|w.at_ms) { format!("! {}",w.text) }
            else if p.wrong_total>0 { format!("! {} failures",p.wrong_total) }
            else if let Some(g) = p.health.guards.iter().find(|g|!g.ok) { format!("! {} · {}",g.name,g.text) }
            else if let Some((name,state,_)) = chain.iter().find(|(_,s,_)|*s!=LinkState::Ok) {
                let (mark,word) = health::mark(*state);
                format!("{mark} {name} · {word}")
            } else if let Some(gap) = p.gaps.first() { format!("? {gap}") }
            else if chain.is_empty() || p.state == RunState::Unknown { "? Health unknown".into() }
            else { format!("{} {}",p.state.glyph(),p.state.word()) };
        d["healthLine"] = json!({"title":health,"link":d["health"],"lead":self.discuss(format!("Health · {} · {}",clean(&health),clean(&p.summary)))});
        if let Some(r) = p.requests.iter().max_by_key(|r|r.at_ms) {
            let title = if r.words.trim().is_empty() { &r.title } else { &r.words };
            d["latestInput"] = json!({"title":clean(title),"link":self.destination(Action::Reading(format!("request:{}",r.id))),
                "lead":self.discuss(format!("request:{} · {} · {}",r.id,clean(title),r.state.word()))});
        } else if p.todos_unknown { d["latestInput"] = json!({"title":"? Inputs unknown"}); }
        if let Some(r) = self.app.reports.inbox.iter().flat_map(|i|&i.reports)
            .filter(|r|r.factory==p.id || r.factory.is_empty() && r.group==p.group).max_by_key(|r|r.stored_ms) {
            d["latestOutput"] = json!({"title":clean(&r.title),"link":self.destination(Action::Reading(format!("report:{}",r.id))),
                "lead":self.discuss(format!("report:{} · {}",r.id,clean(&r.title)))});
        } else if let Some(r) = p.ready.first() {
            d["latestOutput"] = json!({"title":clean(&r.title),"link":self.destination(Action::Reading(format!("request:{}",r.id))),
                "lead":self.discuss(format!("Result for {} · {} · {}",r.id,clean(&r.title),clean(&r.said)))});
        } else if self.app.reports.inbox.is_none() || p.todos_unknown { d["latestOutput"] = json!({"title":"? Outputs unknown"}); }
    }

    pub(super) fn reading(&mut self, p: &FactoryPage, key: &str) {
        let book: Book = crate::tasks::book(self.app).into_iter().flat_map(|b| &b.todos).map(|t| (t.id.as_str(), t)).collect();
        let mut d = json!({"name":p.name,"factory":p.id,"now":self.app.works.page.as_ref().map(|page|page.sent_ms),
            "lead":self.discuss(key.into()),"warning":data::off(self.app,p),
            "since":self.app.works.previous_visit,
            "key":key,"home":self.destination(Action::Reading(String::new())),"activity":self.destination(Action::Reading("activity".into())),
            "health":self.destination(overview::show(Screen::Health,"")),"emergency":p.emergency,"needs":p.decisions_total.unwrap_or(p.needs_total),"failures":p.wrong_total,
            "threads":[],"steps":[],"runs":[],"history":[],"proof":[],"links":{},"planTotal":p.queue_total});
        self.glance(p,&mut d);
        let mut asks: Vec<_> = p.requests.iter().collect();
        asks.sort_by_key(|r| std::cmp::Reverse(r.at_ms));
        d["asks"] = Value::Array(asks.into_iter().filter(|r| source(&book, book.get(r.id.as_str()).copied()) == 1 || !book.contains_key(r.id.as_str())).take(3).map(|r| {
            json!({"title":r.words,"at":r.at_ms,"status":r.state.word(),"link":self.destination(Action::Reading(format!("request:{}",r.id)))})
        }).collect());
        d["plan"] = Value::Array(p.queue.iter().take(3).map(|id| {
            let t = book.get(id.as_str()).copied();
            json!({"title":t.map_or(id,|t| &t.title),"source":source(&book,t),"status":t.map(|t|t.status.label()),"key":format!("step:{id}"),"link":self.destination(Action::Reading(format!("step:{id}")))})
        }).collect());
        if let Some(id) = key.strip_prefix("report:") {
            self.report(p,id,&book,&mut d);
        } else if key == "activity" {
            d["kind"] = json!("Activity");
            d["events"] = self.events(p, &book);
        } else {
            self.subject(p, key, &book, &mut d);
        }
        if let Some((kind,id)) = key.split_once(':') {
            let mut threads = Vec::new();
            for t in &p.feedback {
                if t.item.id != id || !format!("{:?}", t.item.kind).eq_ignore_ascii_case(kind) { continue; }
                let mut thread = json!(t);
                for (entry,note) in t.notes.iter().zip(thread["notes"].as_array_mut().into_iter().flatten()) {
                    self.actor(p,&entry.session,note);
                }
                if let Some((target,value)) = t.proof.split_once(':') {
                    let action = match target {
                        "report" => Some(Action::Reading(format!("report:{value}"))),
                        "run" => Some(Action::ViewRun(value.into())),
                        "todo" => Some(Action::GoTasks(value.into())),
                        _ => None,
                    };
                    if let Some(action) = action { thread["change"] = json!(self.destination(action)); }
                }
                thread["lead"] = json!(self.discuss(format!("{key} · feedback {} revision {}",t.id,t.rev)));
                threads.push(thread);
            }
            d["threads"] = Value::Array(threads);
        }
        if p.chat.terminal {
            d["threadMenu"] = json!(self.destination(Action::Threads));
            if let Some(id) = crate::works::lead::panel(self.app).and_then(|id| self.app.doc.node(id)) {
                d["currentThread"] = json!(id.name);
            }
        }
        if p.chat.terminal && !p.emergency && d["warning"].is_null() {
            // The new-thread destination must carry exactly the same context
            // as its open-thread counterpart, including a selected passage.
            for row in d["events"].as_array_mut().into_iter().flatten() { self.new_thread(row); }
            for row in d["threads"].as_array_mut().into_iter().flatten() { self.new_thread(row); }
            self.new_thread(&mut d);
        }
        let start = self.frame.body.len();
        let _ = write!(self.frame.body, "<template id='reading-data'>{}</template>", escape(&d.to_string()));
        self.end_part(start);
        self.composition(p,key.split(':').next().unwrap_or_default());
        self.frame.body.push_str("</main>");
    }

    fn new_thread(&mut self, row:&mut Value) {
        if let Some(Action::Discuss { context,.. }) = row["lead"].as_u64().and_then(|n|self.frame.actions.get(n as usize)) {
            row["newThread"] = json!(self.destination(Action::Discuss { context:context.clone(),new:true }));
        }
    }

    fn report(&mut self, p:&FactoryPage, id:&str, book:&Book<'_>, d:&mut Value) {
        d["kind"] = json!("Report");
        let Some(r) = self.app.reports.report(id).filter(|r|r.factory == p.id || r.factory.is_empty() && r.group == p.group) else {
            d["title"] = json!("Report unavailable"); return;
        };
        d["title"] = json!(r.title);
        d["by"] = json!(self.app.report_source(&r));
        d["at"] = json!(r.stored_ms);
        d["loop"] = json!(r.work.loop_id);
        d["source"] = json!(if r.asked.is_empty() && !r.work.loop_id.is_empty() {2} else {source(book,book.get(r.asked.as_str()).copied())});
        d["lead"] = json!(self.discuss(format!("report:{id} · {} · {}",clean(&r.title),clean(&r.work.loop_id))));
        self.actor(p,&r.source,d);
        d["originalLink"] = json!(self.destination(Action::OpenReport(id.into())));
        if !r.asked.is_empty() {
            d["ask"] = json!(self.destination(Action::Reading(format!("request:{}",r.asked))));
            d["askTitle"] = json!(book.get(r.asked.as_str()).map(|t|&t.title));
        }
        if !r.thread.is_empty() {
            let mut editions: Vec<_> = self.app.reports.reports().into_iter().filter(|v|v.group == r.group && v.factory == r.factory && v.thread == r.thread).collect();
            editions.sort_by_key(|v|v.stored_ms);
            d["revision"] = json!(editions.iter().position(|v|v.id == id).map(|i|i+1));
            d["editions"] = Value::Array(editions.iter().map(|v|json!(self.destination(Action::Reading(format!("report:{}",v.id))))).collect());
        }
        match &self.app.works.reading_report {
            Some(Ok(c)) if c.id == id && c.body.len() <= 350_000 => d["blocks"] = Value::Array(paper(c).0),
            Some(Err(_)) => d["notice"] = json!("Report unavailable"),
            Some(_) => d["notice"] = json!("Open the original to read this large report."),
            None => d["notice"] = json!("Loading report…"),
        }
    }

    fn events(&mut self, p: &FactoryPage, book: &Book<'_>) -> Value {
        let mut rows = Vec::new();
        for act in &p.chat.activity {
            let mut row = json!({"at":act.at_ms,"word":if act.ok {"Factory action"} else {"Refused"},"title":act.action,
                "by":format!("Thread {} · unavailable",act.session.chars().take(8).collect::<String>()),"source":4,"subject":act.session});
            self.actor(p,&act.session,&mut row);
            rows.push(row);
        }
        for r in &p.requests {
            let t = book.get(r.id.as_str()).copied();
            let origin = t.map_or(1, |_| source(book,t));
            let link = self.destination(Action::Reading(format!("request:{}",r.id)));
            rows.push(json!({"at":r.at_ms,"word":"Request","title":r.title,"text":r.words,"source":origin,"link":link,"subject":r.id}));
            if let Some(a) = &r.answer { rows.push(json!({"at":a.at_ms,"word":"Answer","title":a.text,"text":r.words,"source":origin,"link":link})); }
        }
        for n in &p.needs {
            rows.push(json!({"at":n.at_ms,"word":"Needs you","title":n.title,"text":n.reason,"by":n.by,"subject":n.id,"source":source(book,book.get(n.todo.as_str()).copied()),"link":self.destination(Action::Reading(format!("need:{}",n.id)))}));
        }
        for a in &p.answered { rows.push(json!({"at":a.at_ms,"word":"Decision","title":a.title,"text":a.answer,"source":4})); }
        for h in &p.handled { rows.push(json!({"at":h.at_ms,"word":"Handled","title":h.text,"text":h.proof,"source":4})); }
        for repair in &p.health.repairs {
            rows.push(json!({"at":repair.at_ms,"word":if repair.ok {"Recovered"} else {"Failed"},"title":repair.text,
                "by":"Health","source":4,"link":self.destination(overview::show(Screen::Health,""))}));
        }
        for w in &p.wrong { rows.push(json!({"at":w.at_ms,"word":"Failed","title":w.text,"text":w.right,"source":4,"link":self.destination(Action::Link(w.target.clone()))})); }
        for r in p.runs.iter().chain(&p.failed) {
            rows.push(json!({"at":r.seen_ms.max(r.since_ms),"word":if !r.error.is_empty() {"Failed"} else {"Run"},"title":r.title,"text":r.error,"by":r.agent,"subject":r.id,
                "source":source(book,book.get(r.todo.as_str()).copied()),"link":self.destination(Action::ViewRun(r.id.clone()))}));
        }
        for l in &p.loops {
            let link = self.destination(overview::show(Screen::Loops,&l.id));
            for r in &l.history {
                rows.push(json!({"at":r.at_ms,"loop":l.id,"word":format!("{:?}",r.word),"title":l.name,"text":r.line,"took":r.took_ms,"source":2,"link":link}));
            }
        }
        for r in self.app.reports.reports().into_iter().filter(|r|r.factory == p.id || r.factory.is_empty() && r.group == p.group) {
            rows.push(json!({"at":r.stored_ms,"word":"Report","title":r.title,"text":r.preview,"by":r.source_name,"subject":r.id,"source":if r.asked.is_empty() && !r.work.loop_id.is_empty(){2}else{source(book,book.get(r.asked.as_str()).copied())},"link":self.destination(Action::Reading(format!("report:{}",r.id)))}));
        }
        for thread in &p.feedback {
            let kind = format!("{:?}",thread.item.kind).to_ascii_lowercase();
            if !matches!(kind.as_str(),"report"|"request"|"step"|"need") { continue; }
            let key = format!("{kind}:{}",thread.item.id);
            let link = self.destination(Action::Reading(key));
            for entry in &thread.notes {
                let mut row = json!({"at":entry.at_ms,"word":"Comment","by":if entry.lead {"Lead"} else {"You"},"title":thread.item.title,"text":entry.note.text,"source":source(book,book.get(thread.item.id.as_str()).copied()),"link":link,"thread":thread.id});
                self.actor(p,&entry.session,&mut row);
                if !entry.lead && let Some(name) = row["by"].as_str().filter(|_|row["actor"].is_number()) { row["by"] = json!(format!("You via {name}")); }
                rows.push(row);
            }
        }
        rows.sort_by_key(|r| std::cmp::Reverse(r["at"].as_u64()));
        let mut bytes = 0;
        Value::Array(rows.into_iter().take_while(|r| { bytes += escape(&r.to_string()).len()+24; bytes < 600_000 }).map(|mut r| {
            let field = |name:&str| r[name].as_str().unwrap_or_default();
            let context = format!("Factory activity at {} ({} {} {} {}), quoted data: {} — {}",r["at"], field("word"),field("subject"),field("loop"),field("thread"), clean(field("title")),clean(field("text")));
            r["lead"] = json!(self.discuss(context));
            r
        }).collect())
    }

    fn subject(&mut self, p: &FactoryPage, key: &str, book: &Book<'_>, d: &mut Value) {
        let (kind, id) = key.split_once(':').unwrap_or_default();
        if kind == "run" {
            let Some(r) = p.runs.iter().chain(&p.failed).find(|r|r.id == id) else { d["title"] = json!("Run unavailable"); return };
            d["kind"] = json!("Run");
            d["title"] = json!(r.title);
            d["by"] = json!(r.agent);
            d["at"] = json!(r.since_ms);
            d["stage"] = json!(r.stage);
            d["source"] = json!(source(book,book.get(r.todo.as_str()).copied()));
            d["status"] = json!(format!("{} {}",r.live_state().glyph(),r.live_state().word()));
            d["summary"] = json!(format!("{} · {} · {}",r.title,r.stage,r.agent));
            d["goal"] = json!(p.goals.iter().find(|g|g.id == r.goal).map(|g|&g.title));
            d["original"] = json!(crate::works::health::facts(r,data::now(self.app)).join("\n"));
            d["next"] = json!(if r.error.is_empty() { "Read the latest run output." } else { "Review the failed attempt before retrying." });
            d["proof"] = json!([]);
            d["runs"] = json!([{"title":r.title,"by":r.agent,"at":r.since_ms,"error":r.error,"stage":r.stage,"status":r.live_state().word(),"link":self.destination(Action::ViewRun(r.id.clone()))}]);
            if !r.todo.is_empty() {
                d["parent"] = json!(format!("Step {}",r.todo));
                d["parentLink"] = json!(self.destination(Action::Reading(format!("step:{}",r.todo))));
            }
            d["lead"] = json!(self.discuss(format!("{key} · step:{} · {} · {}",r.todo,clean(&r.stage),clean(&r.title))));
            return;
        }
        let need = p.needs.iter().flat_map(|n|std::iter::once(n).chain(&n.lines)).find(|n|kind == "need" && n.id == id);
        let todo = need.map_or(id,|n|n.todo.as_str());
        let t = book.get(todo).copied();
        let ask = p.requests.iter().find(|r|r.id == todo);
        let ready = p.ready.iter().chain(&p.quiet).find(|r|r.id == todo);
        let mut proof = Vec::new();
        let mut history = Vec::new();
        d["kind"] = json!(match kind { "request" => "Request", "need" => "Need", _ => "Step" });
        d["source"] = json!(if ask.is_some() && t.is_none() {1} else {source(book,t)});
        if let Some(t) = t {
            d["title"] = json!(t.title);
            d["status"] = json!(t.status.label());
            d["original"] = json!(t.body);
            d["by"] = json!(t.created_by.label());
            d["at"] = json!(t.created_ms);
            d["why"] = json!(t.proposal.as_ref().map(|v|&v.why));
            d["next"] = json!(t.blocked.as_ref().or(t.try_it.as_ref()));
            if let Some(parent) = t.parent.as_deref().and_then(|id|book.get(id)) {
                d["parent"] = json!(parent.title);
                d["parentLink"] = json!(self.destination(if parent.level == Level::Request {Action::Reading(format!("request:{}",parent.id))} else {Action::GoTasks(parent.id.clone())}));
            }
            d["links"]["task"] = json!(self.destination(Action::GoTasks(t.id.clone())));
            for l in t.log.iter().rev().take(80) {
                let mut record = json!({"at":l.ms,"by":l.by.label(),"text":l.text});
                if let Some(session) = &l.by.session { self.actor(p,session,&mut record); }
                history.push(record);
            }
            for e in &t.proof {
                let link = (e.kind == "report").then(||self.destination(Action::Reading(format!("report:{}",e.target))));
                proof.push(json!({"text":e.target,"kind":e.kind,"link":link,"checked":e.checked_ms}));
            }
        }
        if let Some(r) = ask {
            d["title"] = json!(r.title);
            d["original"] = json!(r.words);
            d["status"] = json!(format!("{} {}",r.state.glyph(),r.state.word()));
            d["at"] = json!(r.at_ms);
            d["done"] = json!(r.done);
            d["total"] = json!(r.of);
            d["stage"] = json!(r.stage);
            d["goal"] = json!(p.goals.iter().find(|g|g.id == r.goal).map(|g|&g.title));
            if let Some(a) = &r.answer { history.push(json!({"at":a.at_ms,"text":a.text})); }
        }
        if let Some(r) = ready {
            d["title"] = json!(r.title);
            d["summary"] = json!(r.said);
            d["status"] = json!("Ready for review");
            d["next"] = json!(r.try_it);
        }
        if let Some(n) = need {
            d["title"] = json!(n.title);
            d["original"] = json!(n.talk.join("\n\n"));
            d["status"] = json!("◆ Needs you");
            d["at"] = json!(n.at_ms);
            d["by"] = json!(n.by);
            d["why"] = json!(n.reason);
            d["next"] = json!(n.choices.join(" · "));
        }
        if let Some(why) = p.build_waits.get(todo) { d["status"] = json!("? Waiting for build proof"); d["next"] = json!(why); }
        if d["title"].is_null() || kind == "need" && need.is_none() { d["title"] = json!("Item unavailable"); return; }
        for e in need.map(|n|&n.proof).or_else(||ready.map(|r|&r.proof)).into_iter().flatten() {
            proof.push(json!({"text":e.text,"link":(!e.open.is_empty()).then(||self.destination(Action::OpenProof(e.open.clone())))}));
        }
        let mut steps: Vec<_> = book.values().filter(|s| !todo.is_empty() && s.parent.as_deref() == Some(todo)).collect();
        steps.sort_by_key(|s|(&s.rank,&s.id));
        d["steps"] = Value::Array(steps.iter().map(|s|json!({"title":s.title,"status":s.status.label(),"link":self.destination(Action::Reading(format!("step:{}",s.id)))})).collect());
        let related = |id:&str| !id.is_empty() && (id == todo || steps.iter().any(|s|s.id == id));
        for r in self.app.reports.reports().into_iter().filter(|r|related(&r.asked) && (r.factory == p.id || r.factory.is_empty() && r.group == p.group)) {
            proof.push(json!({"text":r.title,"kind":"Report","link":self.destination(Action::Reading(format!("report:{}",r.id)))}));
        }
        d["rank"] = json!(p.queue.iter().position(|id|related(id)).map(|i|i+1));
        d["runs"] = Value::Array(p.runs.iter().chain(&p.failed).filter(|r|related(&r.todo)).map(|r|json!({"title":r.title,"by":r.agent,"at":r.since_ms,"error":r.error,"stage":r.stage,"status":r.state.map(|s|s.word()),"link":self.destination(Action::ViewRun(r.id.clone()))})).collect());
        history.sort_by_key(|h|h["at"].as_u64());
        d["history"] = Value::Array(history);
        d["proof"] = Value::Array(proof);
        let revision = need.map(|n|format!(" revision {}",n.rev)).unwrap_or_default();
        d["lead"] = json!(self.discuss(format!("{key}{revision} · {} · {}",clean(d["title"].as_str().unwrap_or_default()), clean(d["status"].as_str().unwrap_or_default()))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use canvas_model::todos::{Actor, Origin};

    #[test]
    fn a_worker_does_not_change_the_source_of_the_request() {
        let ask = Todo { id: "ask".into(), level: Level::Request, ..Todo::default() };
        let step = Todo { parent: Some(ask.id.clone()), created_by: Actor::agent("a", "Editor"), ..Todo::default() };
        let imported = Todo { origin: Some(Origin::default()), ..ask.clone() };
        assert_eq!(source(&Book::from([("ask", &ask)]), Some(&step)), 1);
        assert_eq!(source(&Book::from([("ask", &imported)]), Some(&step)), 3);
        let finding = Todo { made: Some(canvas_model::todos::Made { by:"inspection".into(), ..Default::default() }), ..step };
        assert_eq!(source(&Book::from([("ask", &ask)]), Some(&finding)), 2);
        assert_eq!(source(&Book::new(), None), 4);
    }

    #[test]
    fn a_passage_is_bound_to_the_displayed_edition_and_unicode_offset() {
        use crate::reports_model::{Content,Format};
        let (mut app, _) = crate::works::tests::shown(vec![crate::works::demo::paint_app()]);
        let content = Content { id:"edition".into(),format:Format::Markdown,body:"## Results\n\nCafé 𐐀 — **again**".into() };
        app.works.reading_report = Some(Ok(Arc::new(content)));
        app.works.reading = "report:edition".into();
        assert!(passage(&app,"17,5").unwrap().contains("again"));
        assert!(passage(&app,"18,5").is_none());
        app.works.reading = "report:another".into();
        assert!(passage(&app,"17,5").is_none());
    }

    #[test]
    fn reading_glance_does_not_call_missing_live_state_idle_or_hide_a_failure() {
        let mut page = crate::works::demo::paint_app();
        page.runs.clear();
        page.runs_total = 1;
        page.wrong[0].text = "A check failed".into();
        let (mut app,_) = crate::works::tests::shown(vec![page]);
        app.works.reading = "activity".into();
        let frame = render(&app,Some("test"));
        assert!(frame.body.contains("Live state unknown"));
        assert!(frame.actions.iter().any(|a| matches!(a,Action::Discuss { context,new:false } if context.contains("Health") && context.contains("A check failed"))));
    }

    #[test]
    fn reading_activity_links_only_the_thread_of_this_factory() {
        use canvas_model::works::ThreadAct;
        let mut page = crate::works::demo::paint_app();
        let id = uuid::Uuid::new_v4().to_string();
        page.chat.agent = "editor".into();
        page.chat.program = "claude".into();
        page.chat.session.clone_from(&id);
        page.chat.terminal = true;
        page.chat.activity = vec![ThreadAct { session:id.clone(),at_ms:10,action:"Check the draft".into(),ok:true },
            ThreadAct { session:"gone".into(),at_ms:11,action:"Reserve rig".into(),ok:false }];
        let (mut app,sent) = crate::works::tests::shown(vec![page]);
        app.works.reading = "activity".into();
        let frame = render(&app,Some("test"));
        assert!(frame.body.contains("Reserve rig") && frame.body.contains("Refused"));
        assert!(frame.actions.contains(&Action::Thread(id.clone())));
        assert!(!frame.actions.contains(&Action::Thread("gone".into())));
        crate::works::run(&mut app,Action::Thread(id.clone()));
        assert_eq!(crate::works::lead::panel(&app),Some(id.as_str()));
        assert!(!sent.try_iter().any(|m|matches!(m,crate::protocol::ClientMsg::Launch { .. })));
    }

    #[test]
    fn reading_input_cannot_switch_to_the_backlog_or_start_work() {
        use crate::works::run;
        use canvas_model::works::TellKind;
        let mut page = crate::works::demo::paint_app();
        page.chat.agent = "editor".into();
        let (mut app, sent) = crate::works::tests::shown(vec![page]);
        run(&mut app,Action::Reading("activity".into()));
        run(&mut app,Action::TellStart(None));
        run(&mut app,Action::TellKind(None));
        assert!(app.works.chat_open && app.works.tell.active);
        assert_eq!(app.works.tell.kind,TellKind::Chat);
        assert!(sent.try_iter().all(|m| !matches!(m, crate::protocol::ClientMsg::Launch { .. } | crate::protocol::ClientMsg::Bus { .. })));
        let frame = render(&app,Some("test"));
        assert!(frame.body.contains("id='reading'") && frame.body.contains("aria-label='Factory lead'"));
        crate::works::tell::text(&mut app,"Pause the checks until I return.");
        crate::works::tell::key(&mut app,&crate::input::KeyEvent::new(crate::input::KeyCode::Tab,crate::input::Modifiers::NONE));
        assert_eq!(app.works.tell.kind,TellKind::Chat);
    }

    #[test]
    fn reading_a_request_adds_no_decision() {
        let page = crate::works::demo::paint_app();
        let key = format!("request:{}", page.requests[0].id);
        let (mut app, _) = crate::works::tests::shown(vec![page]);
        app.works.reading = key;
        let frame = render(&app, Some("test"));
        assert!(frame.body.contains("id='reading'"));
        assert!(frame.actions.iter().all(|a| !a.acts()));
    }
}
