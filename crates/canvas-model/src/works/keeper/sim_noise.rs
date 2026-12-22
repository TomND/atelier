//! How often a person is asked: one unchanged action is one question, and
//! what nobody needs to decide twice comes one time.

use crate::todos::{Level, TodoOp};
use crate::works::{BudgetMode, ControlAct, Lane, QueueAct};

use super::{HOUR, MIN};
use super::budget::Sample;
use super::lanes::{LaneHint, Thing};
use super::planner::PlanWhy;
use super::queue::{ItemClass, ItemRec, NeedState};
use super::sim::{Sim, good, push, sim};
use super::standing::StandingAction;
use super::state::{KeeperState, Outcome, Role, What, Why};
use super::talk::{PlannedStep, Report, Word};

fn merge() -> StandingAction {
    StandingAction::MergeAfter { target: "main".into(), check: "tests".into() }
}

fn thing(head: &str) -> Thing {
    Thing { pulls: [("octo/paint#5".to_owned(), head.to_owned())].into(), target: "main".into(), ..Thing::default() }
}

/// A merge that waits for its yes.
fn asked_merge() -> Sim {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.state.items.entry("A".into()).or_default().hint = LaneHint { publishes: true, ..LaneHint::default() };
    s.item("A").thing = thing("c1");
    s.wait(MIN);
    assert_eq!((s.asks(), s.active().len()), (vec!["Start this? A".to_owned()], 0));
    s
}

/// The questions so far, answered or not.
fn questions(s: &Sim) -> usize {
    s.facts.asks.list.len()
}

fn last_reason(s: &Sim) -> String {
    s.facts.asks.list.last().unwrap().new.reason.clone()
}

/// What the worker of a merge says.
fn merged() -> Report {
    Report { hint: LaneHint { publishes: true, action: Some(merge()), undo: Some(false), ..LaneHint::default() }, ..good() }
}

// ----- one unchanged action, one question

#[test]
fn a_yes_to_a_merge_is_the_only_question() {
    for proof in [true, false] {
        let mut s = asked_merge();
        s.answer(Some(0), "");
        let mut report = merged();
        if !proof {
            report.proof.clear();
        }
        s.play_report(report);
        s.wait(MIN);
        assert!(!s.has("A"), "{}: {:?}", s.waits("A"), s.asks());
        assert_eq!(questions(&s), 1);
        // The Keeper closes it, and says what shows it; it is not the person's act.
        assert!(s.effects_with("accepted:").is_empty());
        let (_, done) = s.effects_with("done:A")[0];
        let What::Todo(ops) = done else { panic!("{done:?}") };
        assert!(matches!(&ops[0], TodoOp::Done { proof, .. } if !proof.is_empty()), "{ops:?}");
    }
}

#[test]
fn a_yes_holds_over_a_failure_a_restart_and_an_interruption() {
    let mut s = asked_merge();
    s.answer(Some(0), "");
    s.play(Outcome::Failed("the network".into()));
    s.play(Outcome::Interrupted);
    s.start();
    s.restart();
    // For a time nobody can read the pull request: it did not change.
    s.item("A").thing = Thing::default();
    s.wait(MIN);
    s.item("A").thing = thing("c1");
    s.wait(MIN);
    s.play_report(Report { result: Word::Partial, line: "half".into(), ..merged() });
    s.play_report(merged());
    s.wait(MIN);
    assert_eq!((s.has("A"), questions(&s), s.killed.len()), (false, 1, 0), "{:?}", s.asks());
}

#[test]
fn a_yes_holds_over_all_tries_and_a_new_plan() {
    let mut s = sim().stage("build", 1).step("A");
    s.state.items.entry("A".into()).or_default().hint.publishes = true;
    s.wait(MIN);
    s.answer(Some(0), "");
    for _ in 0..40 {
        s.tick();
        let Some(id) = s.active().first().cloned() else {
            s.wait(MIN);
            continue;
        };
        if s.state.runs[&id].role == Role::Planner {
            s.plan(&[]);
        } else {
            s.play(Outcome::Failed("the network".into()));
        }
        if s.asks().iter().any(|a| a.contains("failed")) {
            break;
        }
    }
    assert!(s.asks()[0].contains("also after a new plan"), "{:?}", s.asks());
    s.answer(Some(0), "");
    s.play_report(merged());
    s.wait(MIN);
    assert!(!s.has("A"));
    assert_eq!(s.facts.asks.list.iter().filter(|a| a.new.title.starts_with("Start") || a.new.title.contains("right?")).count(), 1);
}

#[test]
fn another_thing_needs_one_new_question_that_says_what_changed() {
    let failed = Thing { failed: ["tests".to_owned()].into(), ..thing("c1") };
    let cases = [(thing("c2"), "new commits"), (Thing { target: "next".into(), ..thing("c1") }, "next"), (failed, "tests"), (Thing { pulls: [("octo/paint#6".to_owned(), "c1".to_owned())].into(), ..thing("c1") }, "octo/paint#6")];
    for (now, word) in cases {
        for running in [false, true] {
            let mut s = asked_merge();
            if running {
                s.answer(Some(0), "");
                s.start();
                s.item("A").thing = now.clone();
                s.wait(MIN);
                assert_eq!(s.killed.first().map(|k| k.1), Some(Why::NoYes), "{word}");
            } else {
                // It changes while the question waits.
                s.item("A").thing = now.clone();
                s.wait(MIN);
                s.answer(Some(0), "");
                s.wait(MIN);
            }
            assert_eq!((s.asks(), s.active().len(), questions(&s)), (vec!["Start this? A".to_owned()], 0, 2), "{word}");
            assert!(last_reason(&s).contains(word), "{word}: {}", last_reason(&s));
            s.answer(Some(0), "");
            s.play_report(merged());
            s.wait(MIN);
            assert_eq!((s.has("A"), questions(&s)), (false, 2), "{word}");
        }
    }
}

#[test]
fn a_change_that_comes_with_the_result_is_asked_about() {
    let mut s = asked_merge();
    s.answer(Some(0), "");
    let id = s.start().id;
    s.end(&id, Outcome::Good, Some(merged()));
    s.item("A").thing = thing("c2");
    s.wait(MIN);
    assert_eq!(s.asks(), ["A: is this right?"]);
    assert!(last_reason(&s).contains("new commits"), "{}", last_reason(&s));
}

#[test]
fn work_that_did_more_than_its_yes_is_asked_about_once() {
    let mut s = asked_merge();
    s.answer(Some(0), "");
    let mut report = merged();
    report.hint.money = true;
    s.play_report(report);
    s.wait(MIN);
    assert_eq!(s.asks(), ["A: is this right?"]);
    assert!(last_reason(&s).contains("money"), "{}", last_reason(&s));
    s.answer(Some(0), "");
    s.wait(MIN);
    assert_eq!((s.has("A"), questions(&s)), (false, 2));
}

#[test]
fn a_standing_approval_asks_nothing() {
    for check in [false, true] {
        let mut s = sim().no_planner().stage("build", 1);
        if check {
            s = s.check("check", "build");
        }
        let mut s = s.step("A").approve(push("origin", "main"));
        s.auto = true;
        s.state.items.entry("A".into()).or_default().hint.action = Some(push("origin", "main"));
        let report = || Report { hint: LaneHint { publishes: true, action: Some(push("origin", "main")), ..LaneHint::default() }, ..good() };
        for _ in 0..if check { 2 } else { 1 } {
            s.wait(MIN);
            s.play_report(report());
        }
        s.wait(MIN);
        assert_eq!((s.has("A"), questions(&s)), (false, 0), "{:?} {}", s.asks(), s.waits("A"));
    }
}

#[test]
fn a_yes_to_new_work_is_no_yes_to_its_result() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.item("A").lane = Some(Lane::Ask);
    s.wait(MIN);
    s.answer(Some(0), "");
    s.play_report(good());
    s.wait(MIN);
    // It is shown, and is no second question.
    assert_eq!((questions(&s), s.item("A").in_review), (1, true));
}

#[test]
fn a_no_ends_a_yes_to_the_same_thing() {
    let mut s = asked_merge();
    s.answer(Some(0), "");
    s.start();
    s.queue_act("A", QueueAct::Aside { why: String::new() });
    s.wait(MIN);
    s.queue_act("A", QueueAct::Release);
    s.wait(MIN);
    assert_eq!((s.asks(), questions(&s)), (vec!["Start this? A".to_owned()], 2));
    let _ = Level::Step;
}

// ----- "later" is no failure

fn later(until_ms: Option<u64>) -> Report {
    Report { result: Word::Deferred, line: "the shop is closed".into(), until_ms, ..Report::default() }
}

#[test]
fn a_step_that_is_put_off_comes_again_at_its_time() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    let until = s.clock.wall_ms + 3 * HOUR;
    s.play_report(later(Some(until)));
    let rec = &s.state.items["A"];
    assert_eq!((rec.tries, s.state.failures.len(), rec.deferred.map(|d| d.1)), (0, 0, Some(until)));
    while s.clock.wall_ms + MIN < until {
        s.wait(MIN);
        assert!(s.active().is_empty(), "{} min before its time", (until - s.clock.wall_ms) / MIN);
    }
    s.wait(3 * MIN);
    assert_eq!(s.active().len(), 1);
    assert!(s.start().again.as_ref().is_some_and(|a| a.words().contains("the shop is closed")));
    s.play_report(good());
    assert_eq!((questions(&s), s.item("A").in_review), (0, true));
}

#[test]
fn a_step_does_not_put_itself_off_without_end() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    let mut runs = 0;
    while s.asks().is_empty() && runs < 50 {
        s.wait(MIN);
        if !s.active().is_empty() {
            let until = s.clock.wall_ms + 10 * MIN;
            s.play_report(later(Some(until)));
            runs += 1;
        }
    }
    assert_eq!((runs, s.asks()), (8, vec!["A puts itself off again and again".to_owned()]));
    assert!(last_reason(&s).contains("the shop is closed"));
    s.answer(Some(0), "");
    assert_eq!((s.start().item.as_deref(), s.state.items["A"].tries), (Some("A"), 0));
    // A day each time: a person hears it after some days.
    let mut s = sim().no_planner().stage("build", 1).step("A");
    let began = s.clock.wall_ms;
    while s.asks().is_empty() && s.clock.wall_ms < began + 10 * super::DAY {
        s.wait(10 * MIN);
        if !s.active().is_empty() {
            let until = s.clock.wall_ms + 30 * super::DAY;
            s.play_report(later(Some(until)));
            assert!(s.state.items["A"].deferred.is_none_or(|(from, until)| until - from <= super::DAY));
        }
    }
    assert!(s.clock.wall_ms - began <= 4 * super::DAY, "{:?}", s.asks());
}

#[test]
fn a_loop_that_is_put_off_did_not_fail() {
    let mut s = sim().stage("build", 1);
    s.add_loop("L", Some(6 * HOUR)).run = crate::works::LoopRun::Agent { agent: "w".into(), prompt: "look.md".into() };
    s.state.loops.entry("L".into()).or_default().freedom = 3;
    let until = s.clock.wall_ms + 40 * MIN;
    s.play_report(later(Some(until)));
    let rec = &s.state.loops["L"];
    assert_eq!((rec.freedom, rec.results.len(), s.active().len()), (3, 0, 0));
    s.wait(until - s.clock.wall_ms - 2 * MIN);
    assert!(s.active().is_empty(), "before its time");
    s.wait(4 * MIN);
    assert_eq!(s.active().len(), 1, "at its time, and not at the next interval");
    // A person does not wait for it.
    s.play_report(later(None));
    s.wait(MIN);
    assert!(s.active().is_empty());
    s.loop_act("L", crate::works::LoopAct::Run);
    s.tick();
    assert_eq!(s.active().len(), 1);
    // Not for ever without a word.
    for _ in 0..30 {
        if !s.alerts().is_empty() {
            break;
        }
        let until = s.clock.wall_ms + 10 * MIN;
        s.play_report(later(Some(until)));
        s.wait(12 * MIN);
    }
    assert!(s.alerts().iter().any(|a| a.contains("puts itself off") && a.contains("the shop is closed")), "{:?}", s.alerts());
    assert_eq!((s.state.loops["L"].freedom, s.state.loops["L"].results.iter().filter(|r| r.word == crate::works::LoopWord::Failed).count()), (3, 0));
}

// ----- what the Planner did not plan

/// The Planner answers, as often as it runs, and the person says "Good".
fn planned(s: &mut Sim, ms: u64, plan: impl Fn(&[String]) -> Vec<(String, String)>) {
    let end = s.clock.wall_ms + ms;
    while s.clock.wall_ms < end {
        s.wait(MIN);
        for id in s.active() {
            let run = &s.state.runs[&id];
            if run.role != Role::Planner {
                s.end(&id, Outcome::Good, Some(good()));
                continue;
            }
            let requests: Vec<String> = run.whys.iter().filter_map(|w| if let PlanWhy::Request(id) = w { Some(id.clone()) } else { None }).collect();
            let steps = plan(&requests).into_iter().map(|(title, parent)| PlannedStep { title, parent, ..PlannedStep::default() }).collect();
            s.end(&id, Outcome::Good, Some(Report { result: Word::Done, steps, line: "nothing is missing".into(), ..Report::default() }));
        }
    }
}

fn lose_what_the_state_knew(s: &mut Sim, id: &str) {
    s.state.items.insert(id.into(), ItemRec::default());
}

#[test]
fn the_book_shows_that_a_request_had_steps() {
    let mut s = sim().stage("build", 1);
    s.unit("R", Level::Request);
    s.tick();
    s.plan(&[("Draw", "R"), ("Paint", "R")]);
    lose_what_the_state_knew(&mut s, "R");
    for _ in 0..200 {
        planned(&mut s, 5 * MIN, |_| vec![]);
        s.facts.items.retain(|i| !(i.in_review && i.level == Level::Step));
    }
    assert_eq!((questions(&s), s.item("R").in_review), (0, true), "{:?}", s.asks());
}

#[test]
fn a_request_without_a_step_is_one_question() {
    for words in ["", "just look again"] {
        let mut s = sim().stage("build", 1);
        s.unit("R", Level::Request);
        planned(&mut s, 10 * MIN, |_| vec![]);
        assert_eq!(s.asks(), ["R: the Planner found no step"]);
        s.answer(words.is_empty().then_some(0), words);
        planned(&mut s, 3 * HOUR, |_| vec![]);
        // The Planner looked again: now the person has the request itself.
        assert_eq!((questions(&s), s.item("R").in_review), (1, true), "{:?}", s.asks());
        // Another text is another request.
        let item = s.item("R");
        (item.in_review, item.not_right, item.text_hash) = (false, true, "other".into());
        planned(&mut s, 3 * HOUR, |_| vec![]);
        assert_eq!(questions(&s), 2);
    }
}

#[test]
fn more_requests_than_a_plan_has_steps_wait_for_the_next_plan() {
    // It wants a step for each, and gives as many as it may, or all.
    for most in [12, 100] {
        let mut s = sim().stage("build", 4);
        for n in 0..30 {
            s.unit(&format!("R{n}"), Level::Request);
        }
        let done = std::cell::RefCell::new(std::collections::BTreeSet::new());
        planned(&mut s, 5 * HOUR, |requests| {
            let new: Vec<String> = requests.iter().filter(|id| !done.borrow().contains(*id)).take(most).cloned().collect();
            // The first 12 come into the book.
            done.borrow_mut().extend(new.iter().take(12).cloned());
            new.into_iter().map(|id| (format!("Do {id}"), id)).collect()
        });
        assert_eq!((questions(&s), s.facts.items.iter().filter(|i| i.in_review && i.level == Level::Request).count()), (0, 30), "{:?}", s.asks());
    }
}

#[test]
fn a_plan_that_is_always_full_does_not_hide_a_request() {
    let mut s = sim().stage("build", 1);
    s.unit("G", Level::Goal);
    s.unit("R", Level::Request);
    let n = std::cell::Cell::new(0);
    planned(&mut s, 30 * MIN, |_| {
        n.set(n.get() + 1);
        (0..12).map(|i| (format!("Goal step {} {i}", n.get()), "G".to_owned())).collect()
    });
    assert_eq!(s.asks(), ["R: the Planner found no step"]);
}

#[test]
fn the_number_of_steps_is_in_the_file() {
    let mut s = sim().stage("build", 1);
    let text = |more: &str| format!("name: A
agents: {{ w: {{ program: claude }} }}
planner: {{ {more} }}
");
    let file = |more: &str| super::file::parse(&text(more)).file.unwrap();
    assert_eq!((file("").more.planner.steps, file("steps: 2").more.planner.steps), (12, 2));
    assert!(super::file::parse(&text("steps: 0")).file.is_none() && super::file::parse(&text("steps: 101")).file.is_none());
    s.facts.file.more.planner.steps = 2;
    s.unit("R", Level::Request);
    s.tick();
    s.plan(&[("A", "R"), ("B", "R"), ("C", "R")]);
    assert_eq!(s.facts.items.iter().filter(|i| i.level == Level::Step).count(), 2);
}

// ----- one result, one judgement

/// A request with one step that says this at its end; the Planner adds nothing.
fn one_step(report: Report) -> Sim {
    let mut s = sim().stage("build", 1);
    s.unit("R", Level::Request);
    s.tick();
    s.plan(&[("R", "R")]);
    s.play_report(report);
    planned(&mut s, 10 * MIN, |_| vec![]);
    s
}

fn judged(s: &Sim) -> Vec<&str> {
    s.effects.iter().filter_map(|(_, w)| if let What::Todo(ops) = w { ops.iter().find_map(|op| if let TodoOp::Submit { id, .. } = op { Some(id.as_str()) } else { None }) } else { None }).collect()
}

#[test]
fn a_request_with_one_step_is_judged_once() {
    // Shown, or not clear: the person judges the request, with its words.
    for undo in [Some(true), None] {
        let mut report = good();
        (report.line, report.hint.undo) = ("the button is blue".into(), undo);
        let mut s = one_step(report);
        assert_eq!((questions(&s), judged(&s)), (0, vec!["R"]), "{undo:?} {:?}", s.asks());
        assert!(s.item("R").in_review);
        let (_, What::Todo(ops)) = s.effects_with("submit:R")[0] else { panic!() };
        assert!(matches!(&ops[0], TodoOp::Submit { summary: Some(text), proof, .. } if text.contains("the button is blue") && !proof.is_empty()), "{ops:?}");
        // Not right: it is planned again, and judged again.
        (s.item("R").in_review, s.item("R").not_right) = (false, true);
        let once = std::cell::Cell::new(true);
        planned(&mut s, 20 * MIN, |r| r.iter().filter(|_| once.take()).map(|id| ("Green".to_owned(), id.clone())).collect());
        assert_eq!((s.item("R").in_review, judged(&s)), (true, vec!["R", "R"]));
    }
}

/// The todo book does not take the new steps that wait, and says why.
fn refuse(s: &mut Sim) -> String {
    let key = s.state.outbox.iter().find(|e| matches!(e.what, What::Steps { .. })).expect("steps on their way").key.clone();
    s.facts.refused.insert(key.clone(), "the board is locked".into());
    s.tick();
    key
}

#[test]
fn a_plan_that_the_book_did_not_take_goes_out_again() {
    let mut s = sim().stage("build", 1);
    s.unit("R", Level::Request);
    s.tick();
    s.auto = false;
    s.plan(&[("Draw", "R")]);
    let first = refuse(&mut s);
    // The same steps with another key, and nobody is told.
    let again = s.effects_with(&format!("{first}:again")).first().map(|(k, _)| k.clone()).expect("they go out again");
    assert_eq!((s.alerts().len(), s.state.items["R"].steps, s.state.steps.len()), (0, 1, 1));
    // The person hears it, and it is not planned without an end.
    assert_eq!(refuse(&mut s), again);
    assert_eq!((s.state.items["R"].steps, s.state.items["R"].had_steps, s.state.steps.len()), (0, false, 0));
    assert_eq!(s.alerts(), ["1 new steps are not in the todo book (Draw): the board is locked"]);
    assert!(s.waits("R").contains("does not take its new steps"), "{}", s.waits("R"));
}

#[test]
fn a_step_waits_for_the_new_key_of_what_was_made_for_it() {
    let mut s = sim().stage("build", 1).step("A");
    s.tick();
    s.auto = false;
    s.state.items.get_mut("A").unwrap().after = vec!["r9:steps#1".into()];
    let step = PlannedStep { title: "First".into(), parent: "A".into(), ..PlannedStep::default() };
    s.state.steps.insert("r9:steps#1".into(), step.clone());
    s.state.outbox.push(super::state::Effect { key: "r9:steps".into(), what: What::Steps { steps: vec![step], propose: false, by: "planner".into() } });
    refuse(&mut s);
    let after = s.state.items["A"].after.clone();
    assert!(after.len() == 1 && after[0].starts_with("r9:steps:again:") && s.state.steps.contains_key(&after[0]), "{after:?}");
}

#[test]
fn a_finding_that_the_book_did_not_take_is_not_forgotten() {
    let mut s = sim();
    s.add_loop("look", Some(HOUR));
    s.tick();
    s.auto = false;
    let found = PlannedStep { title: "The door squeaks".into(), ..PlannedStep::default() };
    s.play_report(Report { result: Word::Found, line: "one".into(), steps: vec![found], ..Report::default() });
    refuse(&mut s);
    assert_eq!(s.alerts(), Vec::<String>::new());
    refuse(&mut s);
    assert!(s.alerts().iter().any(|a| a.contains("The door squeaks")), "{:?}", s.alerts());
}

#[test]
fn a_state_that_begins_anew_uses_no_key_again() {
    let mut s = sim().stage("build", 1).step("A");
    s.tick();
    let (before, run) = (s.state.seq, KeeperState::run_number(&s.active()[0]));
    // The state and the folders of the runs are gone; the todo book is there.
    s.wait(MIN);
    s.facts.runs.clear();
    s.facts.last_run = run;
    s.state = KeeperState { approved: true, ..KeeperState::default() };
    s.tick();
    assert!(s.state.seq > before + 1_000, "{} {before}", s.state.seq);
    assert!(s.state.next_run > run + 1 && s.active().iter().all(|id| KeeperState::run_number(id) > run), "{:?}", s.active());
}

#[test]
fn an_answer_about_the_only_step_is_for_its_request_too() {
    let mut report = good();
    report.hint.money = true;
    let mut s = one_step(report);
    assert_eq!(s.asks(), ["R: is this right?"]);
    assert!(last_reason(&s).contains("only step"), "{}", last_reason(&s));
    s.answer(Some(0), "");
    planned(&mut s, 10 * MIN, |_| vec![]);
    assert_eq!((s.has("R"), questions(&s), judged(&s).len()), (false, 1, 0));
    assert_eq!(s.effects_with("accepted:R").len(), 1);
}

#[test]
fn a_yes_to_the_only_step_ends_its_request_too() {
    let mut s = sim().stage("build", 1);
    s.unit("R", Level::Request);
    s.tick();
    let id = s.active()[0].clone();
    let step = PlannedStep { title: "Merge".into(), parent: "R".into(), hint: LaneHint { publishes: true, ..LaneHint::default() }, ..PlannedStep::default() };
    s.end(&id, Outcome::Good, Some(Report { result: Word::Done, steps: vec![step], ..Report::default() }));
    s.wait(MIN);
    assert_eq!(s.asks(), ["Start this? Merge"]);
    assert!(last_reason(&s).contains("only step"), "{}", last_reason(&s));
    s.answer(Some(0), "");
    s.play_report(merged());
    planned(&mut s, 10 * MIN, |_| vec![]);
    assert_eq!((s.facts.items.len(), questions(&s), judged(&s).len()), (0, 1, 0), "{:?}", s.asks());
}

#[test]
fn a_request_with_more_steps_is_judged_after_its_merge() {
    // Build it, then merge it: one yes for the merge, one word for the result.
    let mut s = sim().stage("build", 1);
    s.unit("R", Level::Request);
    s.tick();
    let id = s.active()[0].clone();
    let steps = vec![
        PlannedStep { title: "Build".into(), parent: "R".into(), ..PlannedStep::default() },
        PlannedStep { title: "Merge".into(), parent: "R".into(), needs: vec!["#1".into()], hint: LaneHint { publishes: true, ..LaneHint::default() }, ..PlannedStep::default() },
    ];
    s.end(&id, Outcome::Good, Some(Report { result: Word::Done, steps, ..Report::default() }));
    s.tick();
    s.play_report(good());
    s.facts.items.retain(|i| !(i.in_review && i.title == "Build"));
    s.wait(MIN);
    s.answer(Some(0), "");
    s.play_report(merged());
    planned(&mut s, 10 * MIN, |_| vec![]);
    assert_eq!((questions(&s), s.item("R").in_review), (1, true));
}

// ----- a stage without a place of the budget

/// Two writers have every place of the budget; the bench is free.
fn bench() -> Sim {
    use super::spec::{BudgetMore, ModeSpec};
    let mut s = sim().no_planner().stage("write", 4).stage("bench", 1).resource("rig");
    s.facts.file.more.roles.insert("measure".into(), "bench".into());
    s.stage_more("bench").uses = vec!["rig".into()];
    s.stage_more("bench").without_place = true;
    let modes = vec![(BudgetMode::Normal, ModeSpec { places: Some(2), ..ModeSpec::default() })];
    s.facts.file.more.budget.insert("claude".into(), BudgetMore { modes, ..BudgetMore::default() });
    for id in ["A", "B", "C"] {
        s.add(id, ItemClass::Goal);
    }
    s.tick();
    assert_eq!(s.active().len(), 2, "the places of the mode");
    for id in ["M", "N"] {
        s.add(id, ItemClass::Goal).kind = "measure".into();
    }
    s
}

#[test]
fn a_stage_without_a_place_never_waits_for_the_writers() {
    let mut s = bench();
    assert_eq!((s.started_at("bench"), s.active().len()), (vec!["M".to_owned()], 3));
    // Its own limit and its thing stay; and it takes no place from a writer.
    assert!(s.waits("N").contains("rig"), "{}", s.waits("N"));
    s.stage_more("bench").uses.clear();
    s.tick();
    assert_eq!(s.started_at("bench").len(), 1, "its limit is 1: {}", s.waits("N"));
    let writer = s.active()[0].clone();
    s.end(&writer, Outcome::Good, Some(good()));
    s.wait(MIN);
    assert_eq!(s.active().len(), 3, "C has the place of A, beside the bench");
    // The thing is in use outside.
    let mut s = bench();
    s.facts.resources.entry("rig".into()).or_default().outside = Some("another program".into());
    assert!(s.started_at("bench").is_empty());
}

#[test]
fn slow_the_reserve_and_a_limit_hold_a_stage_without_a_place() {
    let sample = |s: &Sim, used: f32| Sample { at_ms: s.clock.wall_ms, used, resets_ms: Some(s.clock.wall_ms + 4 * HOUR) };
    for used in [0.7, 0.96] {
        let mut s = bench();
        let now = sample(&s, used);
        s.facts.meters.insert("claude".into(), now);
        assert!(s.started_at("bench").is_empty(), "{used}: {}", s.waits("M"));
    }
    let mut s = bench();
    s.control(ControlAct::Budget { agent: "claude".into(), mode: BudgetMode::Hold, until_ms: None, until_reset: false, cap: None });
    assert!(s.started_at("bench").is_empty());
    let mut s = bench();
    s.state.budgets.entry("claude".into()).or_default().hit(&super::budget::Fault::Limit { resets_ms: None }, &s.clock);
    assert!(s.started_at("bench").is_empty());
}

#[test]
fn a_new_engine_does_not_ask_again_about_a_request_without_a_step() {
    let mut s = sim().stage("build", 1);
    s.unit("R", Level::Request);
    planned(&mut s, 5 * HOUR, |_| Vec::new());
    assert_eq!(s.asks().len(), 1, "{:?}", s.asks());
    let mut state = KeeperState { engine: super::state::Engine::Paused { by: "you".into(), why: String::new(), since_ms: 0 }, seq: s.state.seq, next_run: s.state.next_run, approved: true, ..Default::default() };
    super::record::Handover::from_state(&s.state, &s.facts).unwrap().into_state(&mut state, &s.facts, &s.clock).unwrap();
    let hash = s.item("R").text_hash.clone();
    assert_eq!(state.items["R"].no_step, Some(hash));
}

#[test]
fn a_request_that_comes_back_still_knows_that_it_has_no_step() {
    let mut s = sim().stage("build", 1);
    s.unit("R", Level::Request);
    planned(&mut s, 5 * HOUR, |_| Vec::new());
    let at = s.facts.items.iter().position(|i| i.id == "R").unwrap();
    let gone = s.facts.items.remove(at);
    s.tick();
    s.facts.items.push(gone);
    s.wait(MIN);
    let hash = s.item("R").text_hash.clone();
    assert_eq!(s.state.items["R"].no_step, Some(hash));
}

// ----- the slow mode without places, and the person's place

/// `normal` places, and none or more in the slow mode; the factory's work runs.
fn mode(normal: u32, slow: u32) -> Sim {
    use super::spec::{BudgetMore, ModeSpec};
    let mut s = sim().no_planner().stage("write", 4).stage("polish", 4);
    let of = |places| ModeSpec { places: Some(places), ..ModeSpec::default() };
    s.facts.file.more.budget.insert("claude".into(), BudgetMore { modes: vec![(BudgetMode::Normal, of(normal)), (BudgetMode::Slow, of(slow))], ..BudgetMore::default() });
    s
}

/// The use of the week goes ahead of its line, or comes back to it.
fn week_at(s: &mut Sim, used: f32) {
    // A week that is half over.
    let resets = s.state.budgets.get("claude").and_then(|b| b.samples.last()).and_then(|s| s.resets_ms).unwrap_or(s.clock.wall_ms + 84 * HOUR);
    s.state.budgets.entry("claude".into()).or_default().longest_ms = 168 * HOUR;
    for _ in 0..3 {
        s.facts.meters.insert("claude".into(), Sample { at_ms: s.clock.wall_ms, used, resets_ms: Some(resets) });
        s.wait(5 * MIN);
    }
}

fn person(s: &mut Sim, id: &str) {
    s.add(id, ItemClass::Request).owner = true;
}

fn works(s: &Sim, id: &str) -> bool {
    s.active().iter().any(|run| s.state.runs[run].item.as_deref() == Some(id))
}

#[test]
fn the_person_never_waits_behind_runs_from_before_the_slow_mode() {
    for slow in [0, 1] {
        let mut s = mode(4, slow);
        for id in ["A", "B", "C"] {
            s.add(id, ItemClass::Goal);
        }
        s.tick();
        assert_eq!(s.active().len(), 3);
        week_at(&mut s, 0.8);
        assert_eq!((s.state.budgets["claude"].mode, s.active().len()), (BudgetMode::Slow, 3));
        person(&mut s, "MINE");
        s.add("D", ItemClass::Goal);
        s.tick();
        assert!(works(&s, "MINE") && !works(&s, "D"), "slow {slow}: {}, D: {}", s.waits("MINE"), s.waits("D"));
        // One place, not each place that there is.
        person(&mut s, "NEXT");
        s.tick();
        assert!(s.waits("NEXT").contains("every place"), "{}", s.waits("NEXT"));
        // Live work has the place that the file gives it, beside that one.
        s.live_request("NOW");
        s.tick();
        assert!(works(&s, "NOW"), "slow {slow}: {}", s.waits("NOW"));
    }
    // From turbo to normal, too.
    let mut s = mode(1, 0);
    s.control(ControlAct::Budget { agent: "claude".into(), mode: BudgetMode::Turbo, until_ms: Some(s.clock.wall_ms + HOUR), until_reset: false, cap: None });
    for id in ["A", "B", "C"] {
        s.add(id, ItemClass::Goal);
    }
    s.tick();
    assert_eq!(s.active().len(), 3);
    s.busy(HOUR + MIN);
    person(&mut s, "MINE");
    s.tick();
    assert!(works(&s, "MINE"), "{}", s.waits("MINE"));
}

#[test]
fn a_pause_for_the_even_use_of_the_week_is_no_trouble() {
    let mut s = mode(4, 0);
    s.facts.file.more.planner.agent = s.facts.file.base.agents.keys().next().cloned();
    s.unit("G", Level::Goal);
    s.facts.file.more.limits.long_wait_ms = 2 * HOUR;
    s.tick();
    for id in s.active() {
        s.end(&id, Outcome::Good, Some(Report { result: Word::Nothing, ..Report::default() }));
    }
    week_at(&mut s, 0.8);
    s.add("A", ItemClass::Goal);
    let before = s.state.next_run;
    // The meter goes on to say the same.
    for _ in 0..60 {
        let last = s.facts.meters["claude"].clone();
        s.facts.meters.insert("claude".into(), Sample { at_ms: s.clock.wall_ms, ..last });
        s.wait(5 * MIN);
    }
    assert_eq!(s.state.budgets["claude"].mode, BudgetMode::Slow);
    assert!(s.waits("A").contains("goes on at about"), "{}", s.waits("A"));
    assert_eq!(s.state.next_run, before, "no plan for work that would wait");
    assert!(s.alerts().is_empty(), "{:?}", s.alerts());
    // The person's request is planned at once.
    s.unit("R", Level::Request).owner = true;
    s.busy(HOUR);
    assert!(s.state.runs.values().any(|r| r.role == Role::Planner && r.whys.contains(&PlanWhy::Request("R".into()))));
    // The line comes up to the use.
    let last = s.facts.meters["claude"].clone();
    for _ in 0..6 {
        s.move_clock(12 * HOUR);
        s.facts.meters.insert("claude".into(), Sample { at_ms: s.clock.wall_ms, ..last.clone() });
        s.tick();
    }
    assert!(works(&s, "A"), "{}", s.waits("A"));
}

#[test]
fn many_reasons_do_not_hide_a_request_of_the_person_in_a_pause() {
    for units in [false, true] {
        let mut s = mode(4, 0);
        s.facts.file.more.planner.agent = s.facts.file.base.agents.keys().next().cloned();
        s.unit("G", Level::Goal);
        s.busy(HOUR);
        week_at(&mut s, 0.8);
        assert_eq!(s.state.budgets["claude"].mode, BudgetMode::Slow);
        for n in 0..70 {
            if units {
                s.unit(&format!("U{n}"), Level::Request).owner = false;
            } else {
                s.add(&format!("S{n}"), ItemClass::Goal);
            }
        }
        s.tick();
        // Closed work leaves its results as reasons.
        s.facts.items.retain(|i| !i.id.starts_with('S'));
        s.tick();
        assert!(s.state.planner.due.len() >= 60, "{:?}", s.state.planner.due);
        s.unit("R", Level::Request);
        s.busy(HOUR);
        assert!(s.state.runs.values().any(|r| r.role == Role::Planner && r.whys.contains(&PlanWhy::Request("R".into()))), "{units}: {:?}", s.state.planner.due);
    }
}

#[test]
fn what_the_persons_work_needs_does_not_wait_for_the_even_use() {
    let mut s = mode(4, 0);
    week_at(&mut s, 0.8);
    for id in ["FAR", "NEAR", "OTHER"] {
        s.add(id, ItemClass::Goal);
    }
    s.item("NEAR").needs = vec![("FAR".into(), NeedState::Open)];
    person(&mut s, "MINE");
    s.item("MINE").needs = vec![("NEAR".into(), NeedState::Open)];
    s.tick();
    assert!(works(&s, "FAR") && !works(&s, "OTHER"), "{} / {}", s.waits("FAR"), s.waits("OTHER"));
    // It has the one place of the person, and gives no other right.
    person(&mut s, "NEXT");
    s.tick();
    assert!(s.waits("NEXT").contains("every place"), "{}", s.waits("NEXT"));
    // What the person holds waits for nothing.
    let mut s = mode(4, 0);
    week_at(&mut s, 0.8);
    s.add("G", ItemClass::Goal);
    person(&mut s, "MINE");
    s.item("MINE").needs = vec![("G".into(), NeedState::Open)];
    s.state.items.entry("MINE".into()).or_default().aside = Some("by you".into());
    s.tick();
    assert!(!works(&s, "G"));
    // The same for live work.
    s.add("L", ItemClass::Live).needs = vec![("G".into(), NeedState::Open)];
    s.facts.live_request = Some("L".into());
    s.tick();
    assert!(works(&s, "G"), "{}", s.waits("G"));
}

#[test]
fn a_meter_that_is_silent_for_long_is_said_one_time() {
    let mut s = mode(4, 0);
    week_at(&mut s, 0.3);
    s.wait(5 * HOUR);
    assert!(s.alerts().is_empty(), "{:?}", s.alerts());
    for _ in 0..3 * 24 * 12 {
        s.sleep(5 * MIN);
    }
    let said = s.alerts();
    assert!(said.len() == 1 && said[0].contains("meter") && said[0].contains("estimate"), "{said:?}");
}
