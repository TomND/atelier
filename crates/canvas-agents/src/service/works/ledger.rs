//! Use the same projection as the window, including the service's verified accounts.
use super::{Host, Reply, Shared, factories, json, lock, now_ms, todos, works_page};
use canvas_model::works::origin::{Source, ledger};
use serde_json::Value;

pub(super) fn read(shared: &Shared, host: &Host, verb: &str, data: &Value, canvas: &str, group: &str) -> Result<Reply, String> {
    if ["source", "account"].iter().any(|k| data[k].as_str().is_some_and(|v| !v.is_empty())) { return Err("A chat cannot read the request ledger.".into()); }
    let key = host.named(data, canvas, group)?;
    let views = factories(shared);
    let view = views.list.iter().find(|v| v.reg.key == key).ok_or("Factory unavailable")?;
    let canvas = &view.reg.canvas;
    let book = todos::read_book(shared, canvas)?;
    let now = now_ms();
    let (inputs, _) = super::super::works_input::page_inputs(shared, canvas, Some(&book), now);
    let input = inputs.iter().find(|i| i.key == key).ok_or("Factory unavailable")?;
    let mut page = works_page::project_ledger(input, now);
    // The command is not subject to the dashboard's transport limits.
    page.plan_reasons.clone_from(&input.plan_reasons);
    page.held.clone_from(&input.held);
    page.runs.clone_from(&input.runs);
    page.waits.clone_from(&input.waits);
    let reports:Vec<_> = lock(&shared.reports).reports().iter().filter(|r| r.factory == key || r.factory.is_empty() && r.group == page.group).cloned().collect();
    let mut l = ledger(&page, input.todos.iter(), book.migration.as_ref().map_or(0, |m| m.ms), &reports);
    let id = data["id"].as_str().unwrap_or_default();
    let mut lines = Vec::new();
    let value = match verb {
        "outputs" => {
            for o in &l.outputs { lines.push(format!("{} · {} · {} · {}", o.kind, o.title, o.target, o.requests.join(", "))); }
            json!(l.outputs)
        }
        "now" => {
            for r in &page.runs { lines.push(format!("{} · {} · {} · {}", r.id, r.agent, r.stage, r.title)); }
            json!(page.runs)
        }
        "asks" | "priorities" => {
            if verb == "priorities" {
                l.requests.retain(|a| a.rank != 0);
                l.requests.sort_by_key(|a| a.rank);
            } else {
                l.requests.retain(|a| if id.is_empty() { a.origin == Source::Owner } else { a.id == id });
                if !id.is_empty() && l.requests.is_empty() { return Err("Request not found".into()); }
            }
            let rows: Vec<_> = l.requests.iter().map(|a| {
                let outputs: Vec<_> = a.outputs.iter().map(|i| &l.outputs[*i]).collect();
                let plan = if a.rank == 0 { String::new() } else { format!(" · #{} {}", a.rank, a.why) };
                lines.push(format!("{} · {:?} · {} · {} · {}{plan}\n  {}\n  {} · {}", a.id, a.origin, a.channel, a.at_ms, a.state, a.words, if a.last.is_empty() { "No update" } else { &a.last }, a.next));
                for o in &outputs { lines.push(format!("  {} · {}", o.kind, o.target)); }
                let mut row = json!(a);
                row["outputs"] = json!(outputs);
                row
            }).collect();
            json!(rows)
        }
        _ => {
            lines.push(format!("{} · {} inputs · {} runs · {} outputs", page.summary, l.requests.len(), page.runs_total, l.outputs.len()));
            json!({"ledger":l, "runs":page.runs, "needs":page.needs, "gaps":page.gaps, "emergency":page.emergency, "state":page.state,
                "resources":page.resources, "held":page.held, "queue":page.queue, "loops":page.loops, "health":page.health, "goals":page.goals,
                "eligible":page.eligible, "eligible_counts":page.eligible_counts, "queue_counts":page.queue_counts, "work_sources":page.work_sources,
                "build_waits":page.build_waits,"rounds":page.rounds,"ready":page.ready})
        }
    };
    Ok(Reply { ok:true, message:if lines.is_empty() { "No matches.".into() } else { lines.join("\n") }, data:Some(value) })
}
