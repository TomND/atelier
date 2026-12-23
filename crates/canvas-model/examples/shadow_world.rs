//! Local only: the real `decide` works through days of history as if it were the live engine.
//! The history gives the work, when it came, how long each run took and what it said; every start is the engine's own.
//! Input: one JSON file of world.py. Output: one JSON line for each thing that happened.
use std::collections::{BTreeMap, BTreeSet};

use canvas_model::todos::{Actor, TodoOp};
use canvas_model::works::LoopRun;
use canvas_model::works::keeper::Clock;
use canvas_model::works::keeper::asks::is_open;
use canvas_model::works::keeper::lanes::{LaneHint, Seen};
use canvas_model::works::keeper::decide::{ask_lists, decide, waits};
use canvas_model::works::keeper::planner::PlanWhy;
use canvas_model::works::keeper::queue::{NeedState, WorkItem};
use canvas_model::works::keeper::standing;
use canvas_model::works::keeper::state::{Action, Beat, Facts, KeeperState, Outcome, Role, RunFact, What};
use canvas_model::works::keeper::talk::{Again, PlannedStep, Report, StepSettings};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
struct Turn {
    ms: u64,
    outcome: Outcome,
    report: Option<Report>,
    /// Lines that this run wrote itself in the group's folder, as its transcript shows.
    #[serde(default)]
    own: usize,
}

#[derive(Deserialize)]
struct Job {
    item: WorkItem,
    at_ms: u64,
    /// The old engine took it away without a run.
    gone_ms: Option<u64>,
    settings: StepSettings,
    /// What the plan says of it.
    #[serde(default)]
    hint: LaneHint,
    /// Whether a user sees the change: what an honest worker and its checker say.
    #[serde(default)]
    visible: Option<bool>,
    turns: Vec<Turn>,
}

#[derive(Deserialize)]
struct World {
    from_ms: u64,
    to_ms: u64,
    offset_min: i32,
    state: KeeperState,
    facts: Facts,
    jobs: Vec<Job>,
    /// Needs that are no job of this world, as the record had them.
    needs: BTreeMap<String, NeedState>,
    /// (time, resources), (time, guards).
    resources: Vec<(u64, Value)>,
    guards: Vec<(u64, Value)>,
    /// How long loops and the Planner take.
    loops: BTreeMap<String, u64>,
    planner_ms: u64,
    /// (from, reset, use at `from`, use by one run in one hour).
    weeks: Vec<(u64, u64, f64, f64)>,
    /// Local hour in which the owner answers all questions, if they do.
    answers_at: Option<u64>,
    /// The runner knows the conversation of each maker, so a report can go back to it.
    #[serde(default)]
    sessions: bool,
    /// How long such a short run takes, and in how many of 100 cases it says what was missing.
    #[serde(default)]
    words_ms: u64,
    #[serde(default)]
    words_say: u64,
    /// How long the run of a check stage takes. It always finds the work good.
    #[serde(default)]
    check_ms: u64,
    step_ms: u64,
    /// What anybody changed in the group's folder: (when, new lines, files that went, a rule changed). The engine cannot tell it from the work of a run.
    #[serde(default)]
    others: Vec<(u64, usize, usize, bool)>,
    /// The folder is `shared: true`: what others changed is only named.
    #[serde(default)]
    shared: bool,
}

struct Alive {
    began: u64,
    ends: u64,
    outcome: Outcome,
    report: Option<Report>,
    own: usize,
}

fn at<T: Clone>(list: &[(u64, T)], now: u64) -> Option<T> {
    list.iter().rev().find(|(t, _)| *t <= now).map(|(_, v)| v.clone())
}

fn main() {
    let text = std::fs::read_to_string(std::env::args().nth(1).unwrap()).unwrap();
    let w: World = serde_json::from_str(&text).unwrap();
    let (mut state, mut facts) = (w.state, w.facts);
    let mut clock = Clock { wall_ms: w.from_ms, mono_ms: state.last_mono_ms.max(1), offset_min: w.offset_min };
    let goal = facts.items.iter().find(|i| i.id == "old-goals").cloned().unwrap();
    let mut alive: BTreeMap<String, Alive> = BTreeMap::new();
    let (mut turn, mut closed): (BTreeMap<String, usize>, BTreeSet<String>) = Default::default();
    let mut arrived: BTreeSet<String> = BTreeSet::new();
    // The runs that the record had at its first moment go on with their first turn.
    for (id, run) in state.runs.iter().filter(|(_, r)| r.active()) {
        let job = run.item.as_ref().and_then(|i| w.jobs.iter().find(|j| j.item.id == *i));
        let first = job.and_then(|j| j.turns.first());
        let ends = first.map_or(w.from_ms + w.step_ms, |t| (run.started_ms + t.ms).max(w.from_ms + w.step_ms));
        alive.insert(id.clone(), Alive { began: run.started_ms, ends, outcome: Outcome::Good, report: first.and_then(|t| t.report.clone()), own: first.map_or(0, |t| t.own) });
        if let Some(job) = job {
            turn.insert(job.item.id.clone(), 1);
        }
    }
    let (mut week, mut used, mut answered_day) = (usize::MAX, 0.0f64, 0u64);
    let mut bytes = 0u64;
    let mut last_print = 0u64;
    let (mut said, mut asked_back): (BTreeMap<String, Report>, u64) = Default::default();
    let mut news: Vec<String> = Vec::new();
    while clock.wall_ms < w.to_ms {
        clock.wall_ms += w.step_ms;
        clock.mono_ms += w.step_ms;
        bytes += 1;
        let now = clock.wall_ms;
        // ----- the book
        for job in &w.jobs {
            if job.at_ms <= now && arrived.insert(job.item.id.clone()) {
                facts.items.push(job.item.clone());
                let rec = state.items.entry(job.item.id.clone()).or_default();
                (rec.settings, rec.hint) = (job.settings.clone(), job.hint.clone());
                news.push(job.item.title.clone());
                println!("{}", json!({ "at": now, "came": job.item.id, "class": job.item.class, "level": job.item.level }));
            }
            // The old Planner took it back; the new one had not started it either.
            if job.gone_ms.is_some_and(|t| t <= now) && !turn.contains_key(&job.item.id) && closed.insert(job.item.id.clone()) {
                facts.items.retain(|i| i.id != job.item.id);
                println!("{}", json!({ "at": now, "withdrawn": job.item.id }));
            }
        }
        // ----- runs
        facts.runs = alive.iter().map(|(id, a)| (id.clone(), if a.ends <= now { RunFact::Result(a.outcome.clone(), a.report.clone(), vec![]) } else { RunFact::Live(Beat { bytes, cpu_ms: bytes * 1000, helpers: 0, ..Beat::default() }) })).collect();
        facts.seen = state.runs.iter().filter(|(_, r)| r.active() && r.role == Role::Maker && r.item.is_some()).filter_map(|(id, _)| alive.get(id).filter(|a| a.ends <= now).map(|a| {
            let mut seen = Seen { changed_lines: a.own, ..Seen::default() };
            for (when, lines, gone, rule) in w.others.iter().filter(|o| o.0 > a.began && o.0 <= a.ends) {
                if w.shared {
                    if *rule {
                        seen.unsure_rules.insert("a protected file".into(), when.to_string());
                    } else {
                        seen.unsure += 1;
                    }
                    continue;
                }
                seen.changed_lines += lines;
                seen.deleted_files += gone;
                seen.changed_rules |= rule;
            }
            (id.clone(), seen)
        })).collect();
        for (id, run) in state.runs.iter().filter(|(_, r)| r.active()) {
            if !alive.contains_key(id) {
                facts.runs.insert(id.clone(), RunFact::Void);
                println!("{}", json!({ "at": now, "void": id, "item": run.item }));
            }
        }
        facts.sessions = if w.sessions { state.runs.iter().filter(|(id, r)| r.active() && r.role == Role::Maker && r.item.is_some() && alive.contains_key(*id)).map(|(id, _)| (id.clone(), format!("talk {id}"))).collect() } else { BTreeMap::new() };
        // ----- the meter
        if let Some(n) = w.weeks.iter().rposition(|x| x.0 <= now) {
            if n != week {
                (week, used) = (n, w.weeks[n].2);
            }
            let load = alive.iter().filter(|(id, a)| a.ends > now && state.runs.get(*id).is_some_and(|r| r.role != Role::Planner && r.program == "claude")).count();
            used += load as f64 * w.weeks[n].3 * w.step_ms as f64 / 3_600_000.0;
            if now / 300_000 != (now - w.step_ms) / 300_000 {
                facts.meters.insert("claude".into(), serde_json::from_value(json!({ "at_ms": now, "used": (used * 100.0 + 1e-6).floor() / 100.0, "resets_ms": w.weeks[n].1 })).unwrap());
            }
        }
        if let Some(r) = at(&w.resources, now) {
            facts.resources = serde_json::from_value(r).unwrap();
        }
        if let Some(g) = at(&w.guards, now) {
            facts.guards = serde_json::from_value(g).unwrap();
        }
        // ----- the owner
        let local = clock.local_ms() as u64;
        if w.answers_at.is_some_and(|h| local % 86_400_000 >= h * 3_600_000 && answered_day != local / 86_400_000) {
            answered_day = local / 86_400_000;
            let open = facts.asks.list.iter().filter(|a| is_open(a)).count();
            let lists: Vec<(String, usize)> = ask_lists(&state, &facts, &clock).into_iter().map(|l| (l.kind, l.lines.len() + l.more)).collect();
            println!("{}", json!({ "at": now, "answering": open, "lists": lists, "seen": open + lists.len() - lists.iter().map(|l| l.1).sum::<usize>() }));
            for ask in facts.asks.list.clone().iter().filter(|a| is_open(a)) {
                let _ = facts.asks.answer(&ask.id, ask.rev, Some(ask.new.choices.iter().position(|c| c == "Start it" || c == "It is right" || c == "It was there").map_or(ask.new.recommended.unwrap_or(0), |n| n as u8)), "", &Actor::human(), now);
            }
        }
        let open: BTreeSet<String> = facts.items.iter().map(|i| i.id.clone()).collect();
        for item in &mut facts.items {
            for (need, of) in &mut item.needs {
                let is_job = w.jobs.iter().any(|j| j.item.id == *need);
                *of = if open.contains(need) || (is_job && !closed.contains(need)) { NeedState::Open } else if is_job { NeedState::Done } else { w.needs.get(need).cloned().unwrap_or(NeedState::Done) };
            }
        }
        let steps = facts.items.iter().filter(|i| i.goal.as_deref() == Some("old-goals")).count() as u32;
        facts.items.iter_mut().filter(|i| i.id == goal.id).for_each(|i| i.open_steps = steps.max(1));
        facts.live_request = facts.items.iter().filter(|i| serde_json::to_value(&i.class).unwrap() == "live").max_by_key(|i| i.created_ms).map(|i| i.id.clone());

        let (next, actions) = decide(&state, &facts, &clock);
        facts.events.clear();
        for (id, a) in &alive {
            if a.ends <= now && !next.runs.get(id).is_some_and(|r| r.active()) {
                let run = next.runs.get(id).or(state.runs.get(id));
                println!("{}", json!({ "at": now, "ended": id, "item": run.and_then(|r| r.item.clone()), "outcome": a.outcome }));
                // The first plan after a note of the owner deals with it.
                if run.is_some_and(|r| r.role == Role::Planner) {
                    let done: Vec<String> = facts.items.iter().filter(|i| i.id != goal.id && serde_json::to_value(&i.level).unwrap() == "request" && w.jobs.iter().any(|j| j.item.id == i.id && j.at_ms <= a.began)).map(|i| i.id.clone()).collect();
                    facts.items.retain(|i| !done.contains(&i.id));
                    for id in done {
                        println!("{}", json!({ "at": now, "handled": id, "plan_began": a.began }));
                        closed.insert(id);
                    }
                }
            }
        }
        alive.retain(|id, a| a.ends > now || next.runs.get(id).is_some_and(|r| r.active()));
        for action in &actions {
            match action {
                Action::Start(id) if !alive.contains_key(id) => {
                    let run = &next.runs[id];
                    let program = run.loop_id.as_ref().is_some_and(|l| facts.file.base.loops.iter().any(|x| x.id == *l && matches!(x.run, LoopRun::Program(_))));
                    let words = matches!(run.again, Some(Again::Unclear(_)));
                    let (ms, outcome, report, own) = if let (Some(item), true) = (&run.item, words) {
                        // Only the report is asked for: no turn of the work, and not always a good answer.
                        asked_back += 1;
                        let mut report = said.get(item).cloned().unwrap_or_else(|| serde_json::from_value(json!({ "result": "done" })).unwrap());
                        if asked_back * 37 % 100 < w.words_say {
                            report.hint.undo = report.hint.undo.or(Some(true));
                            let job = w.jobs.iter().find(|j| j.item.id == *item);
                            report.hint.visible = report.hint.visible.or(job.and_then(|j| j.visible));
                            report.hint.action = report.hint.action.or(job.and_then(|j| j.hint.action.clone()));
                            if report.proof.is_empty() {
                                report.proof = serde_json::from_value(json!([{ "kind": "test", "target": "all tests" }])).unwrap();
                            }
                        }
                        (w.words_ms, Outcome::Good, Some(report), 0)
                    } else if let (Some(item), Role::Checker) = (&run.item, &run.role) {
                        let visible = w.jobs.iter().find(|j| j.item.id == *item).and_then(|j| j.visible);
                        let report = json!({ "result": "done", "verdict": true, "line": "checked", "hint": { "undo": true, "visible": visible }, "proof": [{ "kind": "test", "target": "all tests" }] });
                        (w.check_ms, Outcome::Good, serde_json::from_value(report).unwrap(), 0)
                    } else if let Some(item) = &run.item {
                        let n = turn.entry(item.clone()).or_default();
                        *n += 1;
                        let turns = w.jobs.iter().find(|j| j.item.id == *item).map(|j| &j.turns);
                        match turns.and_then(|t| t.get(*n - 1).or(t.last())) {
                            // After its last known turn the work is done.
                            Some(t) if *n <= turns.unwrap().len() => (t.ms, t.outcome.clone(), t.report.clone(), t.own),
                            t => (t.map_or(600_000, |t| t.ms), Outcome::Good, serde_json::from_value(json!({ "result": "done" })).unwrap(), 0),
                        }
                    } else if let Some(l) = &run.loop_id {
                        (w.loops.get(l).copied().unwrap_or(5_000), Outcome::Good, serde_json::from_value(json!({ "result": if program { "nothing" } else { "found" } })).unwrap(), 0)
                    } else if let Some(of) = run.whys.iter().find_map(|why| if let PlanWhy::Place(of) = why { Some(of) } else { None }) {
                        // It only looks where another run acted, and does not always find it.
                        asked_back += 1;
                        let found = facts.standing.iter().find(|s| of.starts_with(&format!("{}|", s.id))).filter(|_| asked_back * 37 % 100 < w.words_say);
                        let report = json!({ "result": "done", "line": "looked", "hint": { "action": found.map(|s| &s.action) }, "proof": [{ "kind": "link", "target": "the merge" }] });
                        (w.words_ms, Outcome::Good, serde_json::from_value(report).unwrap(), 0)
                    } else {
                        let steps: Vec<PlannedStep> = std::mem::take(&mut news).into_iter().map(|title| PlannedStep { title, parent: goal.id.clone(), ..PlannedStep::default() }).collect();
                        (w.planner_ms, Outcome::Good, Some(Report { steps, ..serde_json::from_value(json!({ "result": "done" })).unwrap() }), 0)
                    };
                    if let (Some(item), Some(report), false) = (&run.item, &report, run.role == Role::Checker) {
                        said.insert(item.clone(), report.clone());
                    }
                    alive.insert(id.clone(), Alive { began: now, ends: now + ms, outcome, report, own });
                    if !program {
                        println!("{}", json!({ "at": now, "start": id, "role": run.role, "item": run.item, "loop": run.loop_id, "stage": run.stage, "care": run.care, "words": words, "whys": run.whys }));
                    }
                }
                Action::Start(_) => {}
                Action::Kill(id, why) => {
                    if alive.remove(id).is_some() {
                        println!("{}", json!({ "at": now, "kill": id, "why": why, "item": next.runs.get(id).and_then(|r| r.item.clone()) }));
                    }
                }
                Action::Apply(effect) => {
                    if !facts.done.insert(effect.key.clone()) {
                        continue;
                    }
                    match &effect.what {
                        What::Todo(ops) => {
                            for op in ops {
                                let (id, how) = match op {
                                    TodoOp::Done { id, .. } => (id, "done"),
                                    TodoOp::Cancel { id, .. } => (id, "cancel"),
                                    TodoOp::Submit { id, .. } => (id, "submit"),
                                    _ => continue,
                                };
                                // A judgement of the person holds no other work here: it counts as given.
                                if facts.items.iter().any(|i| i.id == *id) {
                                    facts.items.retain(|i| i.id != *id);
                                    closed.insert(id.clone());
                                    println!("{}", json!({ "at": now, "closed": id, "how": how, "visible": next.items.get(id).and_then(|r| r.hint.visible) }));
                                }
                            }
                        }
                        What::Ask(new) => {
                            println!("{}", json!({ "at": now, "ask": new.title, "reason": new.reason, "todo": new.todo }));
                            facts.asks.add(new.clone(), &Actor::bot("factory"), &clock).unwrap();
                        }
                        What::AnswerBack { question, text } => {
                            facts.asks.answer_back(question, text, now);
                        }
                        What::StandingLog(line) if line.outcome.is_none() => {
                            println!("{}", json!({ "at": now, "approved": line.item, "by": line.approval }));
                            let _ = standing::reserve(&mut facts.standing, &line.approval, &line.item, &line.run, now);
                        }
                        What::StandingLog(line) => {
                            standing::log(&mut facts.standing, line);
                        }
                        What::StandingEnd { id, why } => {
                            println!("{}", json!({ "at": now, "approval_ended": id, "why": why }));
                            let _ = standing::end(&mut facts.standing, id, why, now);
                        }
                        What::Withdraw(key) => {
                            if let Some(id) = facts.asks.keepers(key).map(|a| a.id.clone()) {
                                let _ = facts.asks.withdraw(&id, &Actor::bot("factory"));
                            }
                        }
                        What::Taken(taken) => {
                            facts.asks.apply(taken, now);
                        }
                        What::Alert { fold, text, .. } => println!("{}", json!({ "at": now, "alert": fold, "text": text })),
                        What::TellSender { item, text } => println!("{}", json!({ "at": now, "tell": item, "text": text })),
                        _ => {}
                    }
                }
            }
        }
        // Effects that are done leave the outbox at the next decision.
        let keep: BTreeSet<&String> = next.outbox.iter().map(|e| &e.key).collect();
        if facts.done.len() > 20_000 {
            facts.done.retain(|k| keep.contains(k));
        }
        state = next;
        if now - last_print >= 60_000 {
            last_print = now;
            let all: BTreeMap<String, String> = waits(&state, &facts, &clock).into_iter().map(|(id, why)| (id, why.words())).collect();
            let mode = state.budgets.get("claude").map(|b| b.mode(&facts.file.base.budget, &clock));
            let work = state.runs.values().filter(|r| r.active() && r.item.is_some()).count();
            let hold = state.budgets.get("claude").and_then(|b| b.hold.clone());
            println!("{}", json!({ "at": now, "minute": all, "mode": mode, "used": used, "work": work, "hold": hold, "live": state.live.is_some(), "guards": state.guards.iter().filter(|(_, g)| json!(g.level) == "floor").map(|(id, _)| id).collect::<Vec<_>>() }));
        }
    }
}
