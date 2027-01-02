//! Project only the selected subject and its links into the trusted dashboard.
use super::*;
use canvas_model::todos::{ActorKind, Level, Todo};
use serde_json::{Value, json};
use std::collections::HashMap;

type Book<'a> = HashMap<&'a str, &'a Todo>;

fn source<'a>(book: &Book<'a>, mut item: Option<&'a Todo>) -> u8 {
    for _ in 0..32 {
        let Some(t) = item else { break };
        if t.origin.is_some() { return 3; }
        if t.level == Level::Step && let Some(parent) = t.parent.as_deref() {
            item = book.get(parent).copied();
            continue;
        }
        if t.made.is_some() || t.proposal.is_some() { return 2; }
        if t.requested_by.is_none() && !t.by_command && t.created_by.kind == ActorKind::Human { return 1; }
        if t.requested_by.is_none() && t.created_by.kind == ActorKind::Agent { return 2; }
        break;
    }
    4
}

impl Writer<'_> {
    fn destination(&mut self, action: Action) -> usize {
        let i = self.frame.actions.len();
        self.frame.actions.push(action);
        i
    }

    pub(super) fn reading(&mut self, p: &FactoryPage, key: &str) {
        let book: Book = crate::tasks::book(self.app).into_iter().flat_map(|b| &b.todos).map(|t| (t.id.as_str(), t)).collect();
        let mut d = json!({"name":p.name,"factory":p.id,"now":self.app.works.page.as_ref().map(|page|page.sent_ms),
            "since":self.app.works.previous_visit,
            "key":key,"home":self.destination(Action::Reading(String::new())),"activity":self.destination(Action::Reading("activity".into())),
            "health":self.destination(overview::show(Screen::Health,"")),"emergency":p.emergency,"needs":p.needs_total,"failures":p.wrong_total,
            "threads":[],"steps":[],"runs":[],"history":[],"proof":[],"links":{},"planTotal":p.queue_total});
        let mut asks: Vec<_> = p.requests.iter().collect();
        asks.sort_by_key(|r| std::cmp::Reverse(r.at_ms));
        d["asks"] = Value::Array(asks.into_iter().filter(|r| source(&book, book.get(r.id.as_str()).copied()) == 1 || !book.contains_key(r.id.as_str())).take(3).map(|r| {
            json!({"title":r.words,"at":r.at_ms,"status":r.state.word(),"link":self.destination(Action::Reading(format!("request:{}",r.id)))})
        }).collect());
        d["plan"] = Value::Array(p.queue.iter().take(3).map(|id| {
            let t = book.get(id.as_str()).copied();
            json!({"title":t.map_or(id,|t| &t.title),"source":source(&book,t),"status":t.map(|t|t.status.label()),"key":format!("step:{id}"),"link":self.destination(Action::Reading(format!("step:{id}")))})
        }).collect());
        if key == "activity" {
            d["lead"] = json!(self.destination(Action::LeadInput("About Factory activity: ".into())));
            d["kind"] = json!("Activity");
            d["events"] = self.events(p, &book);
        } else {
            self.subject(p, key, &book, &mut d);
        }
        self.frame.body.push_str("<div id='reading'></div>");
        let start = self.frame.body.len();
        let _ = write!(self.frame.body, "<template id='reading-data'>{}</template>", escape(&d.to_string()));
        self.end_part(start);
        self.frame.body.push_str("</main>");
    }

    fn events(&mut self, p: &FactoryPage, book: &Book<'_>) -> Value {
        let mut rows = Vec::new();
        for r in &p.requests {
            let t = book.get(r.id.as_str()).copied();
            let origin = t.map_or(1, |_| source(book,t));
            let link = self.destination(Action::Reading(format!("request:{}",r.id)));
            rows.push(json!({"at":r.at_ms,"word":"Request","title":r.title,"text":r.words,"source":origin,"link":link}));
            if let Some(a) = &r.answer { rows.push(json!({"at":a.at_ms,"word":"Answer","title":a.text,"text":r.words,"source":origin,"link":link})); }
        }
        for n in &p.needs {
            rows.push(json!({"at":n.at_ms,"word":"Needs you","title":n.title,"text":n.reason,"by":n.by,"source":source(book,book.get(n.todo.as_str()).copied()),"link":self.destination(Action::Reading(format!("need:{}",n.id)))}));
        }
        for a in &p.answered { rows.push(json!({"at":a.at_ms,"word":"Decision","title":a.title,"text":a.answer,"source":4})); }
        for h in &p.handled { rows.push(json!({"at":h.at_ms,"word":"Handled","title":h.text,"text":h.proof,"source":4})); }
        for w in &p.wrong { rows.push(json!({"at":w.at_ms,"word":"Failed","title":w.text,"text":w.right,"source":4,"link":self.destination(Action::Link(w.target.clone()))})); }
        for r in p.runs.iter().chain(&p.failed) {
            rows.push(json!({"at":r.seen_ms.max(r.since_ms),"word":if !r.error.is_empty() {"Failed"} else {"Run"},"title":r.title,"text":r.error,"by":r.agent,
                "source":source(book,book.get(r.todo.as_str()).copied()),"link":self.destination(Action::ViewRun(r.id.clone()))}));
        }
        for l in &p.loops {
            let link = self.destination(overview::show(Screen::Loops,&format!("loop:{}",l.id)));
            for r in &l.history {
                rows.push(json!({"at":r.at_ms,"loop":l.id,"word":format!("{:?}",r.word),"title":l.name,"text":r.line,"took":r.took_ms,"source":2,"link":link}));
            }
        }
        for r in self.app.reports.reports().into_iter().filter(|r|r.factory == p.id || r.factory.is_empty() && r.group == p.group) {
            rows.push(json!({"at":r.stored_ms,"word":"Report","title":r.title,"text":r.preview,"source":if r.work.loop_id.is_empty(){4}else{2},"link":self.destination(Action::OpenReport(r.id))}));
        }
        rows.sort_by_key(|r| std::cmp::Reverse(r["at"].as_u64()));
        let mut bytes = 0;
        Value::Array(rows.into_iter().take_while(|r| { bytes += r.to_string().len(); bytes < 600_000 }).collect())
    }

    fn subject(&mut self, p: &FactoryPage, key: &str, book: &Book<'_>, d: &mut Value) {
        let (kind, id) = key.split_once(':').unwrap_or_default();
        let need = p.needs.iter().find(|n|kind == "need" && n.id == id);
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
            for l in t.log.iter().rev().take(80) { history.push(json!({"at":l.ms,"by":l.by.label(),"text":l.text})); }
            for e in &t.proof {
                let link = (e.kind == "report").then(||self.destination(Action::OpenReport(e.target.clone())));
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
        if let Some(r) = ready { d["summary"] = json!(r.said); d["next"] = json!(r.try_it); }
        if let Some(n) = need {
            d["title"] = json!(n.title);
            d["original"] = json!(n.talk.join("\n\n"));
            d["status"] = json!("◆ Needs you");
            d["at"] = json!(n.at_ms);
            d["by"] = json!(n.by);
            d["why"] = json!(n.reason);
            d["next"] = json!(n.choices.join(" · "));
        }
        if d["title"].is_null() || kind == "need" && need.is_none() { d["title"] = json!("Item unavailable"); return; }
        for e in need.map(|n|&n.proof).or_else(||ready.map(|r|&r.proof)).into_iter().flatten() {
            proof.push(json!({"text":e.text,"link":(!e.open.is_empty()).then(||self.destination(Action::OpenProof(e.open.clone())))}));
        }
        let mut steps: Vec<_> = book.values().filter(|s| !todo.is_empty() && s.parent.as_deref() == Some(todo)).collect();
        steps.sort_by_key(|s|(&s.rank,&s.id));
        d["steps"] = Value::Array(steps.iter().map(|s|json!({"title":s.title,"status":s.status.label(),"link":self.destination(Action::Reading(format!("step:{}",s.id)))})).collect());
        let related = |id:&str| !id.is_empty() && (id == todo || steps.iter().any(|s|s.id == id));
        d["rank"] = json!(p.queue.iter().position(|id|related(id)).map(|i|i+1));
        d["runs"] = Value::Array(p.runs.iter().chain(&p.failed).filter(|r|related(&r.todo)).map(|r|json!({"title":r.title,"by":r.agent,"at":r.since_ms,"error":r.error,"stage":r.stage,"status":r.state.map(|s|s.word()),"link":self.destination(Action::ViewRun(r.id.clone()))})).collect());
        history.sort_by_key(|h|h["at"].as_u64());
        d["history"] = Value::Array(history);
        d["proof"] = Value::Array(proof);
        d["lead"] = json!(self.destination(Action::LeadInput(format!("About {key} ({}): ",clean(d["title"].as_str().unwrap_or_default())))));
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
        assert_eq!(source(&Book::new(), None), 4);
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
