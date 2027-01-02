//! How often a person is asked: one unchanged action is one question, and
//! what nobody needs to decide twice comes one time.

use std::collections::{BTreeMap, BTreeSet};

use crate::todos::{Actor, Level, TodoOp};
use crate::works::{AskKind, BudgetMode, ControlAct, Lane, NewAsk, QueueAct};

use super::{Clock, DAY, HOUR, MIN, SECOND};
use super::budget::Sample;
use super::lanes::{CheckIs, LaneHint, PullIs, Seen, Thing};
use super::planner::PlanWhy;
use super::queue::{ItemClass, ItemRec, NeedState, ReviewBy, WorkItem};
use super::sim::{Sim, good, push, sim};
use super::asks::Asks;
use super::standing::{Standing, StandingAction};
use super::state::{Act, Engine, KeeperState, LostRun, Outcome, Role, RunFact, What, Why};
use super::talk::{Again, PlannedStep, Report, Word};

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
    Report { hint: LaneHint { publishes: true, action: Some(merge()), undo: Some(false), visible: Some(false), ..LaneHint::default() }, ..good() }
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
fn a_yes_holds_over_a_failure_and_a_restart() {
    let mut s = asked_merge();
    s.answer(Some(0), "");
    s.play(Outcome::Failed("the network".into()));
    s.start();
    s.restart();
    // For a time nobody can read the pull request: it did not change.
    s.item("A").thing = Thing::default();
    s.wait(MIN);
    s.item("A").thing = thing("c1");
    s.wait(MIN);
    s.play_report(merged());
    s.wait(MIN);
    assert_eq!((s.has("A"), questions(&s), s.killed.len()), (false, 1, 0), "{:?}", s.asks());
}

#[test]
fn a_local_ask_first_start_is_spent_even_after_restart() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.item("A").lane = Some(Lane::Ask);
    s.wait(MIN);
    s.answer(Some(0), "");
    let first = s.active()[0].clone();
    assert!(!s.state.runs[&first].spends.is_empty());
    s.end(&first, Outcome::Crashed("lost worker".into()), None);
    s.restart();
    s.wait(2 * HOUR);
    assert!(s.active().is_empty());
    assert_eq!(s.asks(), ["Run this again? A"]);
}

#[test]
fn one_yes_starts_work_that_acts_outside_one_time_whatever_it_reports() {
    // The worker can describe its failure but cannot refund a start.
    let cases = [
        (Word::Partial, false, "did only a part (\"half of it\")"),
        (Word::Partial, true, "did only a part"),
        (Word::Failed, false, "failed (\"half of it\")"),
        (Word::Blocked, false, "was blocked (\"half of it\")"),
        (Word::Deferred, false, "put the step off (\"half of it\")"),
        // Only `failed` can say that nothing is changed.
        (Word::Blocked, true, "was blocked (\"half of it\")"),
        (Word::Deferred, true, "put the step off (\"half of it\")"),
        (Word::Failed, true, "failed (\"half of it\")"),
    ];
    for (result, nothing_outside, says) in cases {
        let mut s = asked_merge();
        s.answer(Some(0), "");
        s.play_report(Report { result, nothing_outside, line: "half of it".into(), ..merged() });
        s.wait(2 * HOUR);
        let last = s.state.items["A"].last.clone();
        if s.asks() == ["A is blocked"] {
            // Try again: that is no yes to a second start.
            s.answer(Some(0), "");
            s.wait(MIN);
        }
        assert_eq!((s.active().len(), s.asks().len()), (0, 1), "{result:?} {nothing_outside} {:?}", s.asks());
        let ask = s.facts.asks.list.last().unwrap().new.clone();
        assert!(ask.title.starts_with("Run this again?") && ask.reason.contains(says), "{ask:?}");
        assert!(format!("{last:?}").contains("look first whether"), "{last:?}");
        s.answer(Some(0), "");
        s.wait(MIN);
        assert_eq!(s.active().len(), 1, "a new yes is a new start");
    }
}

#[test]
fn a_check_that_says_no_does_not_give_the_yes_back() {
    let mut s = sim().no_planner().stage("build", 1).check("review", "build").step("A");
    s.state.items.entry("A".into()).or_default().hint.publishes = true;
    s.wait(MIN);
    s.answer(Some(0), "");
    s.play_report(good());
    s.play_report(Report { verdict: Some(false), line: "the wrong branch".into(), ..good() });
    s.wait(MIN);
    assert_eq!((s.asks(), s.active().len()), (vec!["Run this again? A".to_owned()], 0));
    let reason = &s.facts.asks.list.last().unwrap().new.reason;
    assert!(reason.contains("its check says \"the wrong branch\""), "{reason}");
}

#[test]
fn what_the_list_of_the_starts_has_starts_nothing_again() {
    // The run is in the state, was never seen, and its folder is gone; or an
    // older state has the yes, and only the list knows the run.
    for known in [true, false] {
        let mut s = sim().no_planner().stage("build", 1).step("A");
        s.state.items.entry("A".into()).or_default().hint.publishes = true;
        s.wait(MIN);
        s.control(ControlAct::Pause);
        s.tick();
        s.answer(Some(0), "");
        s.tick();
        let older = s.state.clone();
        s.control(ControlAct::Resume);
        s.tick();
        let id = s.state.runs.keys().next().unwrap().clone();
        if known {
            s.facts.runs.insert(id.clone(), RunFact::Dead);
        } else {
            s.facts.runs.remove(&id);
            s.state = KeeperState { engine: Engine::Running, ..older };
        }
        s.restart();
        s.wait(MIN);
        assert_eq!((s.asks(), s.active().len()), (vec!["Run this again? A".to_owned()], 0), "{known}");
        assert!(s.facts.asks.list.last().unwrap().new.reason.contains(&format!("the run {id}")));
        s.answer(Some(0), "");
        s.wait(MIN);
        assert_eq!((s.asks().len(), s.active().len()), (0, 1), "{known}: one answer is enough");
        assert!(!s.active().contains(&id));
    }
}

#[test]
fn a_run_that_only_the_list_of_the_starts_knows_is_asked_about_once() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.state.items.entry("A".into()).or_default().hint.publishes = true;
    s.facts.lost_runs.insert("r7".into(), LostRun { item: Some("A".into()), ..LostRun::default() });
    s.wait(MIN);
    assert_eq!(s.asks(), ["Run this again? A"]);
    s.answer(Some(0), "");
    s.wait(MIN);
    assert_eq!((s.asks().len(), s.active()), (0, vec!["r8".to_owned()]));
}

#[test]
fn an_approval_whose_time_ends_before_the_program_starts_starts_nothing() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.state.items.entry("A".into()).or_default().hint.action = Some(merge());
    let until_ms = s.clock.wall_ms + 10 * MIN;
    s.facts.passed.push(("A".into(), "tests".into()));
    s.facts.standing.push(Standing { id: "s1".into(), rev: 1, action: merge(), per_day: 5, granted_ms: Some(1), granted_by: "you".into(), until_ms, ..Standing::default() });
    for _ in 0..10 {
        s.tick();
        if !s.active().is_empty() {
            break;
        }
    }
    let id = s.active()[0].clone();
    // Its folder cannot be made yet.
    s.facts.runs.insert(id.clone(), RunFact::Unclaimed);
    s.clock.wall_ms = until_ms + MIN;
    s.tick();
    assert!(s.killed.iter().any(|(run, why)| *run == id && *why == Why::NoYes), "{:?}", s.killed);
}

#[test]
fn an_answer_is_only_for_the_question_that_it_names() {
    let you = Actor::human();
    let clock = Clock { wall_ms: 1_800_000_000_000, ..Clock::default() };
    let ask = |title: &str| NewAsk { kind: AskKind::Approve, title: title.into(), choices: vec!["Yes".into(), "No".into()], ..NewAsk::default() };
    let mut asks = Asks::default();
    let older = asks.clone();
    let id = asks.add(ask("Merge one"), &Actor::bot("factory"), &clock).unwrap();
    let seen = asks.get(&id).unwrap().rev;
    // The file is lost, and the clock went back: the next question has its number.
    let mut asks = older;
    assert_eq!(asks.add(ask("Merge one"), &Actor::bot("factory"), &clock).unwrap(), id);
    assert!(asks.answer(&id, seen, Some(0), "", &you, 1).unwrap_err().contains("look at it again"));
    assert!(asks.answer(&id, 1, Some(0), "", &you, 1).is_err(), "of an older window");
    let now = asks.get(&id).unwrap().rev;
    assert!(now < 1 << 53);
    asks.answer(&id, now, Some(0), "", &you, 1).unwrap();
}

#[test]
fn an_old_answer_is_not_for_a_new_question_of_the_same_moment() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.state.items.entry("A".into()).or_default().hint.publishes = true;
    let (older, clock) = (s.state.clone(), s.clock);
    s.wait(MIN);
    s.answer(Some(0), "");
    // The state and the clock are of before; the questions are not. The work is another one.
    (s.state, s.clock) = (older, clock);
    s.item("A").text_hash = "another text".into();
    s.wait(MIN);
    assert_eq!((s.active().len(), s.asks().len()), (0, 1), "{:?}", s.facts.asks.list);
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
fn accepting_a_finished_step_does_not_accept_a_later_edit() {
    let mut s = asked_merge();
    s.answer(Some(0), "");
    let mut report = merged();
    report.hint.money = true;
    s.play_report(report);
    s.wait(MIN);
    assert_eq!(s.asks(), ["A: is this right?"]);
    s.item("A").text_hash = "another task".into();
    s.answer(Some(0), "");
    s.wait(MIN);
    assert!(s.has("A"), "the answer was about the earlier text");
    assert!(!s.asks().is_empty() && s.active().is_empty());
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
        let report = || Report { hint: LaneHint { publishes: true, action: Some(push("origin", "main")), visible: Some(false), ..LaneHint::default() }, ..good() };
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
    // One step too many: nothing of it is taken, and the Planner hears it.
    let steps = |s: &Sim| s.facts.items.iter().filter(|i| i.level == Level::Step).count();
    for _ in 0..3 {
        s.plan(&[("A", "R"), ("B", "R"), ("C", "R")]);
        assert_eq!(steps(&s), 0);
        assert!(s.state.planner.said.iter().all(|line| line.contains("at most 2 steps, and this one has 3")), "{:?}", s.state.planner.said);
        plans_again(&mut s);
    }
    // Then the person hears it, and the Planner does not try without an end.
    s.plan(&[("A", "R"), ("B", "R"), ("C", "R")]);
    s.wait(DAY);
    assert_eq!(s.asks(), ["R: its plan has too many steps"]);
    s.answer(Some(0), "");
    plans_again(&mut s);
    s.plan(&[("A", "R"), ("B", "R")]);
    assert_eq!(steps(&s), 2);
}

/// Waits for the next run of the Planner, and gives its name.
fn plans_again(s: &mut Sim) -> String {
    for _ in 0..60 {
        if let Some(id) = s.active().into_iter().find(|id| s.state.runs[id].role == Role::Planner) {
            return id;
        }
        s.busy(MIN);
    }
    panic!("the Planner does not run: {:?}", s.state.planner);
}

#[test]
fn a_plan_that_is_too_long_takes_no_part_of_a_request() {
    let mut s = sim().stage("build", 1);
    s.facts.file.more.planner.steps = 3;
    s.unit("R", Level::Request);
    s.unit("Q", Level::Request);
    s.tick();
    // The last step of Q has no room: Q waits for the next plan, also after a restart.
    s.plan(&[("A", "R"), ("B", "Q"), ("C", "R"), ("Merge B", "Q")]);
    let titles = |s: &Sim| s.facts.items.iter().filter(|i| i.level == Level::Step).map(|i| i.title.clone()).collect::<Vec<_>>();
    assert_eq!(titles(&s), ["A", "C"]);
    assert!(s.state.planner.said.iter().any(|line| line.contains("of `Q` all steps are left out")), "{:?}", s.state.planner.said);
    s.state = serde_json::from_str(&serde_json::to_string(&s.state).unwrap()).unwrap();
    let planner = plans_again(&mut s);
    assert!(s.state.runs[&planner].whys.contains(&PlanWhy::Request("Q".into())));
    s.plan(&[("B", "Q"), ("Merge B", "Q")]);
    assert_eq!(titles(&s), ["A", "C", "B", "Merge B"]);
    // One that needs a step without room falls with all of its request.
    let step = |parent: &str, needs: &[&str]| PlannedStep { parent: parent.into(), needs: needs.iter().map(|n| (*n).to_owned()).collect(), ..PlannedStep::default() };
    let plan = [step("R", &[]), step("Q", &["#4"]), step("S", &[]), step("T", &[])];
    assert_eq!(super::talk::too_many(&plan, 3).into_iter().collect::<Vec<_>>(), ["Q", "T"]);
    assert!(super::talk::too_many(&plan, 4).is_empty());
}

#[test]
fn a_request_that_a_plan_leaves_for_the_next_one_is_no_question() {
    let two = || {
        let mut s = sim().stage("build", 1);
        s.facts.file.more.planner.steps = 4;
        s.unit("R", Level::Request);
        s.unit("Q", Level::Request);
        s.tick();
        // Q needs 3 steps, and only 2 places are free: the Planner leaves it out.
        s.plan(&[("A", "R"), ("B", "R")]);
        s
    };
    let mut s = two();
    assert!(s.asks().is_empty(), "{:?}", s.asks());
    s.state = serde_json::from_str(&serde_json::to_string(&s.state).unwrap()).unwrap();
    let planner = plans_again(&mut s);
    assert!(s.state.runs[&planner].whys.contains(&PlanWhy::Request("Q".into())));
    s.plan(&[("C", "Q"), ("D", "Q"), ("Merge", "Q")]);
    assert_eq!((s.facts.items.iter().filter(|i| i.level == Level::Step).count(), s.asks().len()), (5, 0));
    // A plan that had room for it, and finds nothing for anybody: one question.
    let mut s = two();
    plans_again(&mut s);
    s.plan(&[]);
    s.wait(DAY);
    assert_eq!(s.asks(), ["Q: the Planner found no step"]);
}

#[test]
fn what_the_book_refuses_is_not_sent_again_and_again() {
    let mut s = covered_merge();
    let item = "A".to_owned();
    s.wait(MIN);
    s.auto = false;
    // Merged by hand, but the address is none: the book refuses the proof.
    at_the_forge(&mut s, "A", PullIs::Merged("main".into()));
    s.item(&item).links = vec!["octo paint 5".into()];
    let mut sent = Vec::new();
    for at in 0..3 * HOUR / (5 * SECOND) {
        s.move_clock(5 * SECOND);
        for action in s.decide() {
            if let super::state::Action::Apply(e) = action && e.key.starts_with("done:") {
                sent.push(at * 5 / 60);
                s.facts.refused.insert(e.key, "it is locked".into());
            }
        }
    }
    // At once, and then after 1, 4, 16 and 64 minutes.
    assert_eq!(sent.len(), 5, "{sent:?}");
    assert!(sent[3] >= 21 && sent[4] >= 85, "{sent:?}");
    assert_eq!(s.alerts().iter().filter(|a| a.contains("it is locked")).count(), 1, "{:?}", s.alerts());
    // Something of it changes: at once.
    s.item(&item).text_hash = "other words".into();
    s.facts.refused.clear();
    s.auto = true;
    s.wait(MIN);
    assert!(!s.has(&item) && s.state.refused.is_empty(), "{:?}", s.state.refused);
}

#[test]
fn a_held_finish_by_hand_is_not_for_a_replacement_pull_request() {
    let mut s = covered_merge();
    s.wait(MIN);
    s.auto = false;
    at_the_forge(&mut s, "A", PullIs::Merged("main".into()));
    let old = "https://github.com/octo/paint/pull/5";
    s.item("A").links = vec![old.into()];
    s.tick();
    let key = s.state.items["A"].finished.clone().unwrap();
    s.facts.refused.insert(key, "locked".into());
    s.tick();
    assert!(s.state.outbox.iter().any(|e| e.key.starts_with("done:A:")));
    s.item("A").links = vec!["https://github.com/octo/paint/pull/6".into()];
    s.item("A").thing = Thing { pulls: [("octo/paint#6".into(), "c2".into())].into(), ..thing("c1") };
    s.item("A").forge = PullIs::Open;
    s.auto = true;
    s.wait(2 * MIN);
    assert!(s.has("A"), "the old merge closed a step about another pull request");
}

#[test]
fn a_merge_by_hand_ends_its_step_with_the_address_of_the_pull_request() {
    for links in [vec!["https://github.com/octo/paint/pull/5".to_owned()], vec![]] {
        let mut s = covered_merge();
        s.wait(MIN);
        at_the_forge(&mut s, "A", PullIs::Merged("main".into()));
        s.item("A").links = links;
        s.wait(MIN);
        assert!(!s.has("A") && s.facts.refused.is_empty() && s.alerts().is_empty(), "{:?}", s.facts.refused);
    }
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
fn steps_for_a_closed_request_do_not_go_out_a_second_time() {
    for (closed, wanted) in [(true, 0), (false, 1)] {
        let mut s = sim().stage("build", 1);
        s.unit("R", Level::Request);
        s.tick();
        s.auto = false;
        s.plan(&[("Draw", "R")]);
        if closed {
            s.facts.items.clear();
        }
        let first = refuse(&mut s);
        assert_eq!((s.effects_with(&format!("{first}:again")).len(), s.state.steps.len(), s.alerts().len()), (wanted, wanted, 0));
    }
}

#[test]
fn a_lost_state_does_not_make_the_second_try_of_a_plan_twice() {
    let mut s = sim().stage("build", 1);
    s.unit("R", Level::Request);
    s.tick();
    s.auto = false;
    s.plan(&[("Draw", "R")]);
    let older = s.state.clone();
    let first = refuse(&mut s);
    s.auto = true;
    s.tick();
    s.tick();
    let steps = |s: &Sim| s.facts.items.iter().filter(|i| i.title == "Draw").count();
    assert_eq!((older.waits_for(&first), steps(&s)), (true, 1));
    // The older state sends the first key again, and the book refuses it again.
    s.state = older;
    s.wait(MIN);
    assert_eq!((steps(&s), s.alerts().len()), (1, 0), "{:?}", s.facts.items);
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
fn accepting_the_only_step_does_not_close_an_edited_request() {
    let mut report = good();
    report.hint.money = true;
    let mut s = one_step(report);
    assert!(last_reason(&s).contains("only step"));
    s.item("R").text_hash = "another request".into();
    s.answer(Some(0), "");
    planned(&mut s, 10 * MIN, |_| vec![]);
    assert!(s.has("R"), "the person's answer was for the earlier request");
}

#[test]
fn a_yes_to_the_only_step_does_not_close_a_request_edited_during_the_run() {
    let mut s = sim().stage("build", 1);
    s.unit("R", Level::Request);
    s.tick();
    let id = s.active()[0].clone();
    let step = PlannedStep { title: "Merge".into(), parent: "R".into(), hint: LaneHint { publishes: true, ..LaneHint::default() }, ..PlannedStep::default() };
    s.end(&id, Outcome::Good, Some(Report { result: Word::Done, steps: vec![step], ..Report::default() }));
    s.wait(MIN);
    assert!(last_reason(&s).contains("only step"));
    s.answer(Some(0), "");
    s.item("R").text_hash = "another request".into();
    s.play_report(merged());
    planned(&mut s, 10 * MIN, |_| vec![]);
    assert!(s.has("R"), "the person's yes was for the earlier request");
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

/// A maker's report that forgets the proof, or whether it is easy to undo.
fn forgetful(proof: bool, undo: bool) -> Report {
    let mut report = good();
    report.line = "the button is blue".into();
    if !proof {
        report.proof.clear();
    }
    if !undo {
        report.hint.undo = None;
    }
    report
}

/// The step of a request, or of a goal, in work: its conversation is known.
fn in_work(parent: Level) -> Sim {
    let mut s = sim().stage("build", 1);
    s.unit("R", parent);
    let steps: Vec<String> = (0..3).map(|n| format!("A{n}")).collect();
    for id in &steps {
        s.add(id, ItemClass::Goal).parent = Some("R".into());
        (s.item(id).goal, s.item(id).owner) = (Some("R".into()), parent == Level::Request);
    }
    s.item("A1").needs = vec![("A0".into(), NeedState::Open)];
    s.item("A2").needs = vec![("A1".into(), NeedState::Open)];
    s.tick();
    let run = s.state.runs.iter().find(|(_, r)| r.item.as_deref() == Some("A0")).expect("A0 is in work").0.clone();
    s.facts.sessions.insert(run, "talk".into());
    s.tick();
    s
}

fn ends(s: &mut Sim, id: &str, outcome: Outcome, report: Option<Report>) {
    let run = s.state.runs.iter().find(|(_, r)| r.active() && r.item.as_deref() == Some(id)).unwrap_or_else(|| panic!("{id} is not in work: {}", s.waits(id))).0.clone();
    s.end(&run, outcome, report);
    s.tick();
    s.tick();
}

fn run_of<'a>(s: &'a Sim, id: &str) -> Option<&'a super::state::RunRec> {
    s.state.runs.values().find(|r| r.active() && r.item.as_deref() == Some(id))
}

#[test]
fn a_report_without_proof_goes_back_to_its_worker_one_time() {
    for (proof, undo) in [(false, true), (true, false), (false, false)] {
        let mut s = in_work(Level::Goal);
        ends(&mut s, "A0", Outcome::Good, Some(forgetful(proof, undo)));
        let run = run_of(&s, "A0").expect("the same worker").clone();
        let Some(Again::Unclear(what)) = &run.again else { panic!("{:?}", run.again) };
        assert_eq!((what.contains("proof"), what.contains("undo")), (!proof, !undo), "{what}");
        assert_eq!((run.resume.as_deref(), run.limit_ms <= 5 * MIN, s.state.items["A0"].tries), (Some("talk"), true, 0));
        assert_eq!(s.effects_with("unclear:").iter().filter(|(_, w)| format!("{w:?}").contains("asked for proof")).count(), 1, "the history says it");
        assert!(s.asks().is_empty());
        // It says it: the work goes on as if it had been said at once.
        ends(&mut s, "A0", Outcome::Good, Some(good()));
        assert!(s.asks().is_empty() && judged(&s) == ["A0"], "{:?}", s.asks());
        assert_eq!(s.state.items["A0"].said, "the button is blue");
    }
}

#[test]
fn a_worker_that_does_not_say_it_is_not_asked_again() {
    let ways: [(Outcome, Option<Report>); 6] = [(Outcome::Good, Some(Report { result: Word::Nothing, ..good() })), (Outcome::Good, Some(forgetful(false, false))), (Outcome::Good, None), (Outcome::Crashed("it fell over".into()), None), (Outcome::OverTime, None), (Outcome::Interrupted, None)];
    for (outcome, report) in ways {
        // In a request it goes on, and nobody is asked.
        let mut s = in_work(Level::Request);
        ends(&mut s, "A0", Outcome::Good, Some(forgetful(false, false)));
        assert!(run_of(&s, "A0").is_some_and(|r| r.again.is_some()));
        ends(&mut s, "A0", outcome.clone(), report.clone());
        assert!(s.asks().is_empty() && judged(&s).is_empty() && run_of(&s, "A0").is_none(), "{outcome:?}: {:?} {}", s.asks(), s.waits("A0"));
        assert_eq!((s.effects_with("done:A0").len(), s.state.items["R"].unproven, s.state.items["R"].unsaid), (1, 1, 1), "{outcome:?}");
        assert!(run_of(&s, "A1").is_some(), "the next step goes on: {}", s.waits("A1"));
        assert!(!s.state.failures.iter().any(|f| f.item == "A0"), "no try: {outcome:?}");
        // Under a goal nobody else judges it: the person is asked.
        let mut s = in_work(Level::Goal);
        ends(&mut s, "A0", Outcome::Good, Some(forgetful(false, false)));
        ends(&mut s, "A0", outcome, report);
        assert_eq!(s.asks().len(), 1, "{:?}", s.asks());
    }
}

#[test]
fn a_request_says_one_time_how_much_has_no_proof() {
    let mut s = in_work(Level::Request);
    for id in ["A0", "A1", "A2"] {
        // A1 forgets nothing.
        let report = if id == "A1" { Report { lane: Some(Lane::Do), ..good() } } else { forgetful(false, true) };
        for _ in 0..3 {
            if run_of(&s, id).is_some() {
                ends(&mut s, id, Outcome::Good, Some(report.clone()));
            }
        }
        if judged(&s).contains(&id) {
            // The person says that it is good.
            s.facts.items.retain(|i| i.id != id);
            s.facts.items.iter_mut().flat_map(|i| i.needs.iter_mut()).filter(|n| n.0 == id).for_each(|n| n.1 = NeedState::Done);
            s.tick();
        }
    }
    assert!(!s.facts.items.iter().any(|i| i.level == Level::Step), "{:?}", s.facts.items);
    planned(&mut s, 30 * MIN, |_| Vec::new());
    let texts: Vec<String> = s.effects_with("submit:R").iter().map(|(_, w)| format!("{w:?}")).collect();
    assert!(texts.len() == 1 && texts[0].contains("No proof given for 2 steps."), "{texts:?}");
    assert!(s.asks().is_empty(), "{:?}", s.asks());
}

#[test]
fn what_cannot_be_undone_still_asks_at_its_step() {
    let hard: [fn(&mut LaneHint); 5] = [|h| h.undo = Some(false), |h| h.money = true, |h| h.large = true, |h| h.new_feature = true, |h| h.publishes = true];
    for (n, set) in hard.into_iter().enumerate() {
        let mut s = in_work(Level::Request);
        let mut report = forgetful(false, false);
        set(&mut report.hint);
        ends(&mut s, "A0", Outcome::Good, Some(report.clone()));
        if let Some(run) = run_of(&s, "A0") {
            assert!(!matches!(n, 1 | 4), "a hard limit is never sent back: {run:?}");
            ends(&mut s, "A0", Outcome::Good, Some(report));
        }
        assert_eq!((s.asks().len(), s.effects_with("done:A0").len()), (1, 0), "{n} {:?}", s.asks());
    }
}

#[test]
fn finished_work_does_not_wait_long_for_words() {
    // Its program rests: the short request has no place.
    let mut s = in_work(Level::Request);
    s.state.items.get_mut("A0").unwrap().not_before_ms = Some(s.clock.wall_ms + 5 * HOUR);
    ends(&mut s, "A0", Outcome::Good, Some(forgetful(false, false)));
    assert!(run_of(&s, "A0").is_none() && s.effects_with("done:A0").is_empty(), "{}", s.waits("A0"));
    s.busy(15 * MIN);
    assert_eq!((s.effects_with("done:A0").len(), s.asks().len()), (1, 0));
    // Without a conversation to continue nobody does the work again.
    let mut s = in_work(Level::Request);
    s.state.items.get_mut("A0").unwrap().session = None;
    s.facts.sessions.clear();
    ends(&mut s, "A0", Outcome::Good, Some(forgetful(false, false)));
    assert_eq!((s.effects_with("done:A0").len(), s.asks().len()), (1, 0));
}

/// Many finished steps of a goal that nobody can judge but the person.
fn many(count: usize) -> Sim {
    let mut s = sim().stage("build", 30);
    s.unit("G", Level::Goal);
    for n in 0..count {
        let id = format!("A{n}");
        s.add(&id, ItemClass::Goal).goal = Some("G".into());
        s.add(&format!("B{n}"), ItemClass::Goal).needs = vec![(id, NeedState::Open)];
    }
    s.tick();
    for n in 0..count {
        ends(&mut s, &format!("A{n}"), Outcome::Good, Some(forgetful(true, false)));
    }
    s
}

#[test]
fn many_questions_of_one_kind_are_one_with_a_list() {
    use super::asks::{LIST_FROM, LIST_LINES};
    let lists = |s: &Sim| super::decide::ask_lists(&s.state, &s.facts, &s.clock);
    assert!(lists(&many(LIST_FROM - 1)).is_empty());
    let mut s = many(LIST_FROM + 1);
    let list = lists(&s).remove(0);
    assert_eq!((list.kind.as_str(), list.lines.len(), list.more, list.lines[0].holds), ("finished", LIST_FROM + 1, 0, 1));
    assert!(s.state.runs.values().all(|r| !r.active() || r.item.is_none()) && list.first, "nothing else goes on: {list:?}");
    // One line alone: what waits for it goes on, and the others stay.
    let person = crate::todos::Actor::human();
    let now = s.clock.wall_ms;
    let one = &list.lines[0];
    s.facts.asks.answer(&one.ask, one.rev, Some(1), "make it green", &person, now).unwrap();
    s.tick();
    assert!(works(&s, &one.todo), "{}", s.waits(&one.todo));
    let after = lists(&s).remove(0);
    assert_eq!((after.lines.len(), after.first), (LIST_FROM, false), "something goes on");
    // All that the person saw: a line that came later, or changed, is not in it.
    let seen: Vec<(String, u64)> = after.lines[1..].iter().map(|l| (l.ask.clone(), l.rev)).collect();
    let mut wrong = seen.clone();
    wrong[0].1 += 1;
    let said = s.facts.asks.answer_lines(&wrong, 0, "", &person, now);
    assert_eq!(said.iter().filter(|(_, a)| a.is_ok()).count(), seen.len() - 1);
    assert!(said[0].1.is_err());
    s.tick();
    s.tick();
    for line in &after.lines[2..] {
        assert_eq!(s.effects_with(&format!("accepted:{}:", line.todo)).len(), 1, "each todo has its own answer");
    }
    assert_eq!(s.asks().len(), 2, "the one that was not seen, and the one that changed: {:?}", s.asks());
    // A long list says how many it does not show.
    let long = lists(&many(LIST_LINES + 3)).remove(0);
    assert_eq!((long.lines.len(), long.more), (LIST_LINES, 3));
}

#[test]
fn a_hard_limit_is_never_a_line_of_a_list() {
    let mut s = many(6);
    s.add("M", ItemClass::Goal);
    s.state.items.entry("M".into()).or_default().hint = LaneHint { money: true, ..LaneHint::default() };
    s.tick();
    let hard = s.facts.asks.list.iter().find(|a| a.new.todo == "M").expect("it is asked").clone();
    let lists = s.facts.asks.lists();
    assert!(lists.iter().all(|l| l.lines.iter().all(|line| line.ask != hard.id)));
    let said = s.facts.asks.answer_lines(&[(lists[0].lines[0].ask.clone(), lists[0].lines[0].rev), (hard.id.clone(), hard.rev)], 0, "", &crate::todos::Actor::human(), s.clock.wall_ms);
    assert!(said[0].1.is_ok() && said[1].1.is_err(), "{said:?}");
    assert!(super::asks::is_open(s.facts.asks.get(&hard.id).unwrap()));
}

#[test]
fn what_a_loop_said_of_a_find_stays_only_while_it_can_become_a_todo() {
    for (freedom, found_before) in [(1, false), (1, true), (2, true)] {
        let mut s = sim();
        s.add_loop("look", Some(DAY));
        s.state.loops.entry("look".into()).or_default().freedom = freedom;
        (s.found_before, s.auto) = (found_before, false);
        let step = PlannedStep { title: "A line is not straight".into(), hint: LaneHint { money: true, ..LaneHint::default() }, ..PlannedStep::default() };
        s.play_report(Report { result: Word::Found, steps: vec![step], ..Report::default() });
        s.wait(MIN);
        assert!(s.state.steps.contains_key("r1:steps#1"), "the book did not do it yet");
        let (key, what) = s.effects_with("r1:steps")[0].clone();
        s.auto = true;
        s.apply(&key, &what);
        s.wait(MIN);
        // The book has it already: no todo comes, and its run can be cleaned.
        assert_eq!(s.state.steps.contains_key("r1:steps#1"), !found_before, "{freedom}");
        if !found_before {
            s.wait(20 * DAY / 1_000);
            s.facts.proposed.clear();
            s.add("T", ItemClass::Finding).made_by = "r1:steps#1".into();
            s.tick();
            assert!(s.state.items["T"].hint.money, "what the loop said of it is known when the person accepts it");
            assert!(s.state.steps.is_empty());
        }
    }
}

#[test]
fn what_a_loop_finds_again_does_not_push_a_waiting_proposal_out() {
    let mut s = sim().stage("build", 1);
    let step = |title: &str| PlannedStep { title: title.into(), hint: LaneHint { kind: title.to_lowercase(), money: true, ..LaneHint::default() }, lane: Some(Lane::Ask), ..PlannedStep::default() };
    s.state.steps.insert("r1:steps#1".into(), step("Paint the door"));
    s.state.steps.insert("r300:steps#1".into(), step("Sand the floor"));
    for n in (2..900).filter(|n| *n != 300) {
        s.state.steps.insert(format!("r{n}:steps#1"), step("paint  the Door"));
        s.facts.proposed.extend(s.state.steps.keys().cloned());
        s.state.next_run = n + 1;
        s.tick();
    }
    assert!(s.state.steps.len() <= 500);
    for key in ["r1:steps#1", "r300:steps#1", "r899:steps#1"] {
        assert!(s.state.steps.contains_key(key), "{key} can still become a todo");
    }
    // The person accepts the first one: what the report said is known.
    s.add("T", ItemClass::Finding).made_by = "r1:steps#1".into();
    s.tick();
    let rec = &s.state.items["T"];
    assert_eq!((rec.hint.kind.as_str(), rec.hint.money, rec.suggested), ("paint the door", true, Some(Lane::Ask)));
}

/// Requests with six steps each, and makers that forget the proof, or whether
/// it is easy to undo, in 30 % of their reports; asked for it, half of them
/// say it. Gives: (questions, judgements of steps, of requests, short runs).
fn forgetful_days(forget: u32) -> (usize, usize, usize, usize) {
    let mut s = sim().stage("build", 3).check("check", "build");
    for n in 0..8 {
        s.unit(&format!("R{n}"), Level::Request);
    }
    let (mut n, mut planned, mut short) = (0u32, std::collections::BTreeSet::new(), 0);
    for _ in 0..2 * 24 * 12 {
        // One look: the test has two days of them.
        s.sleep(5 * MIN);
        for id in s.active() {
            let run = s.state.runs[&id].clone();
            if run.role == Role::Planner {
                let steps = run.whys.iter().filter_map(|w| if let PlanWhy::Request(id) = w { Some(id.clone()) } else { None }).filter(|r| planned.insert(r.clone())).take(2);
                let steps: Vec<PlannedStep> = steps.flat_map(|r| (0..6).map(move |k| PlannedStep { title: format!("{r} part {k}"), parent: r.clone(), ..PlannedStep::default() })).collect();
                s.end(&id, Outcome::Good, Some(Report { result: Word::Done, steps, ..Report::default() }));
                continue;
            }
            let mut report = Report { lane: Some(Lane::Do), ..good() };
            if run.role == Role::Maker {
                s.facts.sessions.insert(id.clone(), format!("talk {id}"));
                s.tick();
                n += 1;
                let words = matches!(run.again, Some(Again::Unclear(_)));
                short += usize::from(words);
                if if words { n.is_multiple_of(2) } else { n * 37 % 100 < forget } {
                    report = forgetful(n.is_multiple_of(3), n % 3 == 1);
                }
            }
            s.end(&id, Outcome::Good, Some(report));
        }
    }
    let requests = judged(&s).iter().filter(|id| id.starts_with('R')).count();
    (questions(&s), judged(&s).len() - requests, requests, short)
}

#[test]
fn makers_that_forget_words_make_no_noise() {
    assert_eq!(forgetful_days(0), (0, 0, 8, 0));
    let (questions, steps, requests, short) = forgetful_days(30);
    assert_eq!((questions, steps, requests), (0, 0, 8), "the person judges each request one time, and nothing else");
    assert!((8..=20).contains(&short), "{short} short runs for 48 steps");
}

#[test]
fn a_worker_is_asked_for_words_one_time_in_a_stage() {
    let mut s = sim().stage("build", 1).check("check", "build").goal_step("A");
    s.tick();
    let mut short = 0;
    for _ in 0..2 {
        // The work, then its check, which says no.
        while s.state.items["A"].stage != "check" {
            s.start_with_session("talk");
            let run = run_of(&s, "A").expect("a maker").clone();
            short += usize::from(matches!(run.again, Some(Again::Unclear(_))));
            assert!(short < 5, "it never ends");
            ends(&mut s, "A", Outcome::Good, Some(forgetful(false, false)));
        }
        ends(&mut s, "A", Outcome::Good, Some(Report { verdict: Some(false), ..good() }));
    }
    assert_eq!(short, 1);
}

#[test]
fn work_whose_conversation_cannot_go_on_is_checked_at_once() {
    let at_check = |s: &Sim| run_of(s, "A").is_some_and(|r| r.role == Role::Checker);
    // A conversation failed at its start: the next one is not continued.
    let mut s = sim().stage("build", 1).check("check", "build").goal_step("A");
    s.start_with_session("talk");
    let run = s.active()[0].clone();
    s.end(&run, Outcome::Interrupted, None);
    s.tick();
    s.start_with_session("talk");
    assert!(run_of(&s, "A").is_some_and(|r| r.resume.is_some()));
    ends(&mut s, "A", Outcome::Crashed("no such conversation".into()), None);
    s.start_with_session("talk 2");
    let run = s.active()[0].clone();
    s.end(&run, Outcome::Good, Some(forgetful(false, false)));
    s.tick();
    assert!(at_check(&s), "in the same look: {}", s.waits("A"));
    // The person gives the step to another agent before the words came.
    let mut s = sim().stage("build", 1).check("check", "build").goal_step("A");
    s.start_with_session("talk");
    s.state.items.get_mut("A").unwrap().not_before_ms = Some(s.clock.wall_ms + HOUR);
    let run = s.active()[0].clone();
    s.end(&run, Outcome::Good, Some(forgetful(false, false)));
    s.tick();
    let rec = s.state.items.get_mut("A").unwrap();
    assert!(matches!(rec.last, Some(Again::Unclear(_))), "{:?}", rec.last);
    rec.not_before_ms = None;
    let other = s.facts.file.base.agents["w"].clone();
    s.facts.file.base.agents.insert("other".into(), other);
    s.state.items.get_mut("A").unwrap().settings.agent = Some("other".into());
    s.tick();
    assert!(at_check(&s), "in the same look: {}", s.waits("A"));
}

#[test]
fn words_that_are_put_off_do_not_put_the_work_off() {
    let mut s = in_work(Level::Request);
    ends(&mut s, "A0", Outcome::Good, Some(forgetful(false, false)));
    let until = s.clock.wall_ms + 12 * HOUR;
    ends(&mut s, "A0", Outcome::Good, Some(Report { result: Word::Deferred, until_ms: Some(until), ..good() }));
    assert_eq!((s.effects_with("done:A0").len(), s.asks().len()), (1, 0));
    assert!(run_of(&s, "A1").is_some(), "{}", s.waits("A1"));
}

#[test]
fn a_place_is_kept_only_for_a_goal_that_can_use_it() {
    // MINE needs G, so G has a budget in the slow mode; without that it has none.
    for needs in [true, false] {
        let mut s = mode(4, 1);
        s.facts.file.base.stages[0].limit = 2;
        week_at(&mut s, 0.8);
        assert_eq!(s.state.budgets["claude"].mode, BudgetMode::Slow);
        person(&mut s, "ONE");
        s.tick();
        assert!(works(&s, "ONE"));
        person(&mut s, "NEXT");
        s.add("G", ItemClass::Goal);
        person(&mut s, "MINE");
        s.item("MINE").needs = vec![("G".into(), NeedState::Open)];
        s.state.items.entry("MINE".into()).or_default().aside = (!needs).then(|| "by you".into());
        s.restart();
        assert_eq!((works(&s, "G"), works(&s, "NEXT")), (needs, !needs), "{} / {}", s.waits("G"), s.waits("NEXT"));
    }
}

#[test]
fn a_run_from_before_an_early_reset_does_not_stop_the_program_again() {
    let mut s = mode(4, 4);
    let resets = s.clock.wall_ms + 80 * HOUR;
    for id in ["A", "B", "C"] {
        s.add(id, ItemClass::Goal);
    }
    s.tick();
    let runs = s.active();
    assert_eq!(runs.len(), 3);
    let limit = || Outcome::Fault(super::budget::Fault::Limit { resets_ms: Some(resets) });
    let see = |s: &mut Sim, used: f32| {
        s.facts.meters.insert("claude".into(), Sample { at_ms: s.clock.wall_ms, used, resets_ms: Some(resets) });
        s.wait(MIN);
    };
    see(&mut s, 1.0);
    s.end(&runs[0], limit(), None);
    s.end(&runs[1], limit(), None);
    s.wait(MIN);
    assert_eq!(s.active(), [runs[2].clone()], "nothing starts");
    // The meter shows the reset; then an old run tells of the old limit.
    s.facts.meters.insert("claude".into(), Sample { at_ms: s.clock.wall_ms, used: 0.0, resets_ms: Some(resets) });
    s.end(&runs[2], limit(), None);
    s.wait(MIN);
    let probe = s.active();
    assert_eq!(probe.len(), 1, "one small run tries it: {}", s.waits("A"));
    assert_eq!(s.state.runs[&probe[0]].role, Role::Probe);
    s.end(&probe[0], Outcome::Good, None);
    s.wait(MIN);
    assert_eq!(s.active().len(), 3, "{}", s.waits("A"));
}

#[test]
fn an_old_limit_message_after_the_reset_does_not_hold_the_program() {
    // Nothing waits when the meter shows the reset, so nothing tries it yet.
    let mut s = mode(4, 4);
    let resets = s.clock.wall_ms + 80 * HOUR;
    s.add("A", ItemClass::Goal);
    s.tick();
    let run = s.active()[0].clone();
    let limit = super::budget::Fault::Limit { resets_ms: Some(resets) };
    for used in [1.0, 0.0] {
        s.facts.meters.insert("claude".into(), Sample { at_ms: s.clock.wall_ms, used, resets_ms: Some(resets) });
        s.wait(MIN);
        if used == 1.0 {
            // Another run was stopped by the limit.
            s.state.budgets.get_mut("claude").unwrap().hit(&limit, &s.clock);
        }
    }
    assert_eq!(s.active(), std::slice::from_ref(&run));
    s.end(&run, Outcome::Fault(limit), None);
    s.wait(MIN);
    let next = s.active();
    assert!(next.len() == 1 && s.state.runs[&next[0]].role == Role::Probe, "it is tried at once, not in 5 hours: {}", s.waits("A"));
}

// ----- files are lost

/// What is lost at one moment.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Lost {
    /// The last state: the one before it counts.
    Last,
    /// Both saved states.
    States,
    Asks,
    All,
}

/// A request that is built and then merged, by a person who says yes to all.
/// `lose`: at this moment this is lost, after all that the last decision
/// ordered. Gives the questions (title and reason), the runs of the merge, and
/// how many of them have no yes of their own.
fn merge_with_a_loss(lose: Option<(usize, Lost)>) -> (Vec<(String, String)>, usize, usize) {
    let mut s = sim().stage("build", 1).stage("merge", 1);
    s.facts.file.more.roles.insert("merge".into(), "merge".into());
    s.unit("R", Level::Request);
    let step = |title: &str, hint: LaneHint| PlannedStep { title: title.into(), parent: "R".into(), hint, ..PlannedStep::default() };
    let report = |role: Role, title: &str, planned: bool| match role {
        Role::Planner if !planned => {
            let merge = step("Merge", LaneHint { publishes: true, ..LaneHint::default() });
            Report { result: Word::Done, steps: vec![step("Build", LaneHint { undo: Some(true), ..LaneHint::default() }), PlannedStep { kind: "merge".into(), needs: vec!["#1".into()], ..merge }], ..Report::default() }
        }
        Role::Planner => Report { result: Word::Nothing, ..Report::default() },
        _ if title == "Merge" => merged(),
        _ => good(),
    };
    let mut titles: BTreeMap<String, String> = BTreeMap::new();
    let mut asked: BTreeMap<String, (String, String)> = BTreeMap::new();
    let (mut before, mut merges, mut yes, mut without) = (s.state.clone(), BTreeSet::new(), 0, 0);
    for moment in 0..120 {
        // First a decision, and then what the world does with it.
        if moment % 2 == 0 {
            before = s.state.clone();
            s.tick();
            titles.extend(s.facts.items.iter().map(|i| (i.id.clone(), i.title.clone())));
            asked.extend(s.facts.asks.list.iter().map(|a| (a.new.key.clone(), (a.new.title.clone(), a.new.reason.clone()))));
            for (id, run) in s.state.runs.iter().filter(|(id, _)| s.facts.runs.contains_key(*id)) {
                if run.item.as_ref().is_some_and(|i| titles[i] == "Merge") && merges.insert(id.clone()) {
                    without += usize::from(merges.len() > yes);
                }
            }
        }
        let planned = titles.values().any(|title| title == "Merge");
        let said = |s: &Sim, id: &str| {
            let run = &s.state.runs[id];
            report(run.role, run.item.as_ref().map_or("", |i| &titles[i]), planned)
        };
        if moment % 2 == 1 {
            s.facts.items.retain(|i| !i.in_review);
            let open: Vec<(String, u64, String, Option<u8>)> = s.facts.asks.list.iter().filter(|a| super::asks::is_open(a)).map(|a| (a.id.clone(), a.rev, a.new.title.clone(), super::sim::place(&a.new, Some(0)))).collect();
            for (id, rev, title, choice) in open {
                s.facts.asks.answer(&id, rev, choice, "", &Actor::human(), s.clock.wall_ms).unwrap();
                yes += usize::from(["Start this? Merge", "Run this again? Merge"].contains(&title.as_str()));
            }
            for id in s.active() {
                let said = said(&s, &id);
                s.end(&id, Outcome::Good, Some(said));
            }
        }
        let Some((_, what)) = lose.filter(|(at, _)| *at == moment) else { continue };
        if matches!(what, Lost::Asks | Lost::All) {
            s.facts.asks = super::asks::Asks::default();
        }
        if what != Lost::Asks {
            let older = if what == Lost::Last { before.clone() } else { KeeperState { brief_day: before.brief_day.clone(), ..KeeperState::default() } };
            // What the older state does not know ends by itself, as the engine
            // lets it; the person resumes after it.
            for id in s.active().into_iter().filter(|id| !older.runs.contains_key(id)) {
                let said = said(&s, &id);
                s.end(&id, Outcome::Good, Some(said));
            }
            s.lose(older);
        }
        s.restart();
    }
    (asked.into_values().collect(), merges.len(), without)
}

#[test]
fn one_yes_starts_a_merge_one_time_whatever_is_lost() {
    let whole = merge_with_a_loss(None);
    assert_eq!((whole.0.len(), whole.1, whole.2), (1, 1, 0), "{whole:?}");
    let mut wrong = Vec::new();
    let mut again = 0;
    for what in [Lost::Last, Lost::States, Lost::Asks, Lost::All] {
        for at in 0..40 {
            let (asked, merges, without) = merge_with_a_loss(Some((at, what)));
            println!("{what:?} {at}: merges {merges}, without a yes {without}, {:?}", asked.iter().map(|(title, _)| title).collect::<Vec<_>>());
            let count = |part: &str| asked.iter().filter(|(title, _)| title.contains(part)).count();
            // With the last state alone, what the steps are is still known.
            let more = if what == Lost::Last || what == Lost::Asks { asked.len() <= 2 } else { count("Merge") <= 3 && count("Build") <= 1 };
            let reasons = asked.iter().all(|(title, why)| why.contains("You decide, because ") && (!title.starts_with("Run this again?") || why.contains("already ran") && why.contains("the run r")));
            let once_more = count("Run this again? Merge");
            again += once_more;
            if without > 0 || merges == 0 || merges > 1 + once_more || !more || !reasons {
                wrong.push((what, at, asked, merges, without));
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:#?}");
    assert!(again > 0, "no moment lost the run of the merge");
}

#[test]
fn a_lost_run_asks_only_before_work_that_acts_outside() {
    // (what the step does, whose run it is, whether it works, the question)
    for (publishes, of, open, title) in [(true, Some("A"), false, Some("Run this again? A")), (true, None, false, Some("Run this again? A")), (true, Some("B"), false, Some("Start this? A")), (true, Some("A"), true, None), (false, Some("A"), false, None)] {
        let mut s = sim().no_planner().stage("build", 1).step("A");
        s.state.items.entry("A".into()).or_default().hint = LaneHint { publishes, ..LaneHint::default() };
        s.facts.lost_runs.insert("r7".into(), LostRun { item: of.map(str::to_owned), open, ..LostRun::default() });
        s.facts.runs.insert("r7".into(), RunFact::Dead);
        s.wait(MIN);
        assert_eq!(s.asks(), title.map(str::to_owned).into_iter().collect::<Vec<_>>(), "{publishes} {of:?} {open}");
        assert_eq!(s.active().len(), usize::from(!publishes), "{publishes} {of:?} {open}");
        if title.is_some() {
            // One yes is enough, and it counts for one lost run only.
            s.answer(Some(0), "");
            s.wait(MIN);
            assert_eq!((s.active().len(), questions(&s)), (1, 1));
        }
    }
}

#[test]
fn a_local_stage_does_not_clear_uncertainty_about_a_later_push() {
    let action = push("origin", "main");
    let mut s = sim().no_planner().stage("build", 1).stage("polish", 1).step("A").approve(action.clone());
    s.auto = true;
    s.control(ControlAct::Pause);
    s.facts.spent_unsure = true;
    s.tick();
    assert!(s.state.items["A"].ran.is_some());
    s.facts.spent_unsure = false;
    s.control(ControlAct::Resume);
    let build = s.start();
    assert_eq!(build.stage, "build");
    let mut report = good();
    report.hint.action = Some(action);
    s.end(&build.id, Outcome::Good, Some(report));
    s.wait(MIN);
    assert!(s.active().is_empty(), "the local build did not establish whether the push already ran");
    assert_eq!(s.asks(), ["Run this again? A"]);
    assert!(s.facts.standing[0].used.is_empty());
}

#[test]
fn an_approval_does_not_run_lost_work_again() {
    let mut s = sim().no_planner().stage("build", 1).step("A").approve(push("origin", "main"));
    s.auto = true;
    s.state.items.entry("A".into()).or_default().hint.action = Some(push("origin", "main"));
    let older = s.state.clone();
    s.wait(MIN);
    assert_eq!((s.active().len(), s.asks().len()), (1, 0), "the approval is enough");
    let id = s.active()[0].clone();
    s.end(&id, Outcome::Good, Some(good()));
    s.lose(older);
    s.restart();
    s.wait(MIN);
    assert_eq!((s.asks(), s.active().len()), (vec!["Run this again? A".to_owned()], 0));
    assert!(last_reason(&s).contains(&id), "{}", last_reason(&s));
}

#[test]
fn an_interrupted_run_that_may_have_acted_uses_up_its_yes() {
    let began = |publishes: bool| {
        let mut s = sim().no_planner().stage("build", 1).step("A");
        s.state.items.entry("A".into()).or_default().hint = LaneHint { publishes, ..LaneHint::default() };
        s.wait(MIN);
        if publishes {
            s.answer(Some(0), "");
            s.wait(MIN);
        }
        s
    };
    for (outcome, how) in [(Outcome::Interrupted, "was interrupted at "), (Outcome::Crashed("code 1".into()), "crashed at "), (Outcome::Stopped, "was stopped at "), (Outcome::OverTime, "took too long and was ended at "), (Outcome::Good, "left no report at ")] {
        let mut s = began(true);
        let id = s.active()[0].clone();
        s.end(&id, outcome.clone(), None);
        s.wait(MIN);
        assert_eq!((s.asks(), s.active().len()), (vec!["Run this again? A".to_owned()], 0), "{outcome:?}");
        assert!(last_reason(&s).contains(&format!("the run {id} {how}")) && last_reason(&s).contains("may already have acted"), "{}", last_reason(&s));
        // The new yes starts one, which is told to look first.
        s.answer(Some(0), "");
        s.wait(MIN);
        let run = &s.state.runs[&s.active()[0]];
        assert!(run.again.as_ref().is_some_and(|again| again.words().contains("look first")), "{:?}", run.again);
        // Without an effect outside it starts again by itself.
        let mut s = began(false);
        let id = s.active()[0].clone();
        s.end(&id, outcome.clone(), None);
        s.wait(MIN);
        assert_eq!((questions(&s), s.active().len()), (0, 1), "{outcome:?}");
    }
    // Certainly nothing was done: the yes still counts.
    for fact in [RunFact::Void, RunFact::Result(Outcome::Failed("no program".into()), None, vec![])] {
        let mut s = began(true);
        let id = s.active()[0].clone();
        s.facts.runs.insert(id.clone(), fact.clone());
        s.wait(11 * MIN);
        assert!(s.active().len() == 1 && s.active()[0] != id, "{fact:?}: {:?}", s.asks());
    }
}

#[test]
fn an_interrupted_use_of_an_approval_is_a_use_and_the_next_one_looks_first() {
    let mut s = sim().no_planner().stage("build", 1).step("A").approve(push("origin", "main"));
    s.auto = true;
    s.state.items.entry("A".into()).or_default().hint.action = Some(push("origin", "main"));
    s.wait(MIN);
    let id = s.active()[0].clone();
    s.end(&id, Outcome::Interrupted, None);
    s.wait(MIN);
    let next = s.active();
    assert!(next.len() == 1 && next[0] != id && s.asks().is_empty(), "{next:?} {:?}", s.asks());
    assert!(s.state.runs[&next[0]].again.as_ref().is_some_and(|again| again.words().contains("look first")));
    assert_eq!(s.facts.standing[0].used.len(), 2, "each start is a use of the day");
}

#[test]
fn two_losses_in_a_row_still_know_the_first_lost_run() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.state.items.entry("A".into()).or_default().hint.publishes = true;
    s.wait(MIN);
    s.control(ControlAct::Pause);
    s.tick();
    s.answer(Some(0), "");
    // It has the yes and not the run.
    let older = KeeperState { engine: Engine::Running, ..s.state.clone() };
    assert!(older.runs.is_empty() && older.items["A"].yes.is_some());
    s.control(ControlAct::Resume);
    s.tick();
    let id = s.active()[0].clone();
    // Each time it is lost before the todo book heard of its end.
    // The first decision after the loss gets lost, too.
    for _ in 0..2 {
        s.move_clock(SECOND);
        s.facts.runs.insert(id.clone(), RunFact::Result(Outcome::Good, Some(good()), vec![]));
        s.lose(older.clone());
        s.restart();
    }
    s.wait(MIN);
    assert_eq!((s.asks(), s.active().len()), (vec!["Run this again? A".to_owned()], 0));
}

#[test]
fn a_new_feature_of_the_owner_asks_one_time_and_only_at_its_end() {
    // `by_message` is not set for an account with `accept: at-once`.
    let mut s = sim().no_planner().stage("build", 1).step("A");
    (s.item("A").owner, s.item("A").outside) = (true, true);
    s.state.items.entry("A".into()).or_default().hint.new_feature = true;
    s.wait(MIN);
    assert_eq!((questions(&s), s.active().len()), (0, 1), "no question at its start");
    let id = s.active()[0].clone();
    s.end(&id, Outcome::Good, Some(good()));
    s.wait(MIN);
    assert_eq!(questions(&s), 1, "{:?}", s.asks());
    assert!(s.asks()[0].contains("is this right?"), "{:?}", s.asks());
}

#[test]
fn a_yes_that_was_taken_back_stays_so_when_the_state_that_knew_it_is_lost() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.state.items.entry("A".into()).or_default().hint.publishes = true;
    s.wait(MIN);
    s.control(ControlAct::Pause);
    s.tick();
    s.answer(Some(0), "");
    s.tick();
    let older = s.state.clone();
    assert!(older.items["A"].yes.is_some());
    let id = s.facts.asks.list[0].id.clone();
    s.facts.asks.reopen(&id, &Actor::human()).unwrap();
    s.tick();
    assert!(s.state.items["A"].yes.is_none() && s.facts.asks.list[0].withdrawn);
    s.lose(older);
    s.restart();
    s.control(ControlAct::Resume);
    s.wait(MIN);
    assert_eq!((s.asks(), s.active().len()), (vec!["Start this? A".to_owned()], 0));
}

/// The person sent the step back, and it was asked anew. The withdrawal of
/// the first question is not done yet.
fn two_open_questions() -> Sim {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.state.items.entry("A".into()).or_default().hint.publishes = true;
    s.wait(MIN);
    s.act(Act::Verdict { item: "A".into(), good: false, comment: "hm".into() });
    s.tick();
    assert_eq!((s.facts.asks.list.len(), s.asks()), (2, vec!["Start this? A".to_owned()]));
    s.facts.asks.list[0].withdrawn = false;
    s
}

fn say_yes(s: &mut Sim, at: usize) {
    let ask = s.facts.asks.list[at].clone();
    s.facts.asks.answer(&ask.id, ask.rev, super::sim::place(&ask.new, Some(0)), "", &Actor::human(), s.clock.wall_ms).unwrap();
}

#[test]
fn a_yes_stays_while_an_older_question_that_nobody_answered_is_open() {
    let mut s = two_open_questions();
    say_yes(&mut s, 1);
    s.wait(MIN);
    assert_eq!((s.asks(), s.active().len()), (vec![], 1));
}

#[test]
fn a_question_after_an_answer_to_an_older_one_says_why_it_comes() {
    let mut s = two_open_questions();
    say_yes(&mut s, 0);
    say_yes(&mut s, 1);
    s.wait(MIN);
    assert_eq!((s.asks(), s.active().len()), (vec!["Start this? A".to_owned()], 0));
    let reason = &s.facts.asks.list.last().unwrap().new.reason;
    assert!(reason.starts_with(&format!("You said yes before. Since then: {}. ", super::acts::OLDER_ANSWER)), "{reason}");
}

#[test]
fn an_older_yes_that_is_taken_back_ends_the_newer_one_too() {
    let thing = |head: &str| Thing { pulls: [("octo/paint#2".to_owned(), head.to_owned())].into(), target: "main".into(), ..Thing::default() };
    for restarted in [false, true] {
        let mut s = sim().no_planner().stage("build", 1).step("A");
        s.state.items.entry("A".into()).or_default().hint.publishes = true;
        s.item("A").thing = thing("c1");
        s.wait(MIN);
        s.control(ControlAct::Pause);
        say_yes(&mut s, 0);
        s.tick();
        assert!(s.state.items["A"].yes.is_some());
        s.item("A").thing = thing("c2");
        s.tick();
        s.control(ControlAct::Resume);
        s.wait(MIN);
        s.control(ControlAct::Pause);
        say_yes(&mut s, 1);
        s.tick();
        assert!(s.state.items["A"].yes.is_some());
        if restarted {
            s.state = serde_json::from_str(&serde_json::to_string(&s.state).unwrap()).unwrap();
            s.restart();
        }
        let first = s.facts.asks.list[0].id.clone();
        s.facts.asks.reopen(&first, &Actor::human()).unwrap();
        s.tick();
        assert!(s.state.items["A"].yes.is_none(), "restarted: {restarted}");
        s.control(ControlAct::Resume);
        s.wait(MIN);
        assert_eq!((s.asks(), s.active().len()), (vec!["Start this? A".to_owned()], 0), "restarted: {restarted}");
    }
}

#[test]
fn an_answer_to_only_the_older_question_claims_no_yes() {
    let thing = |head: &str| Thing { pulls: [("octo/paint#2".to_owned(), head.to_owned())].into(), target: "main".into(), ..Thing::default() };
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.state.items.entry("A".into()).or_default().hint.publishes = true;
    s.item("A").thing = thing("c1");
    s.wait(MIN);
    s.item("A").thing = thing("c2");
    s.wait(MIN);
    s.facts.asks.list[0].withdrawn = false;
    // The older one is the first open one.
    s.answer(Some(0), "");
    s.wait(MIN);
    assert!(s.state.items["A"].yes.is_none() && s.state.items["A"].changed != super::acts::OLDER_ANSWER);
    // The open question, and the next one, which has a cause of its own.
    for head in ["c2", "c3"] {
        s.item("A").thing = thing(head);
        s.wait(MIN);
        assert_eq!((s.asks(), s.active().len()), (vec!["Start this? A".to_owned()], 0), "{head}");
        let reason = &s.facts.asks.list.last().unwrap().new.reason;
        assert!(reason.starts_with("Since the last question: ") && !reason.contains("You said yes before") && !reason.contains(super::acts::OLDER_ANSWER), "{head}: {reason}");
    }
}

#[test]
fn an_answer_is_only_for_what_its_question_was_about() {
    let thing = |head: &str| Thing { pulls: [("octo/paint#2".to_owned(), head.to_owned())].into(), target: "main".into(), ..Thing::default() };
    // (what was known when it was asked, and what is there when the answer is
    // read, whether it starts)
    for (then, now, starts) in [(None, None, true), (Some("c1"), Some("c1"), true), (Some("c1"), Some("c2"), false), (None, Some("c1"), false)] {
        let mut s = sim().no_planner().stage("build", 1).step("A");
        s.state.items.entry("A".into()).or_default().hint.publishes = true;
        s.item("A").thing = then.map(thing).unwrap_or_default();
        s.wait(MIN);
        let ask = s.facts.asks.list.last().unwrap().clone();
        let start = ask.new.choices.iter().position(|c| c == "Start it").unwrap() as u8;
        // The state did not hear it before the other one was known.
        s.facts.asks.answer(&ask.id, ask.rev, Some(start), "", &Actor::human(), s.clock.wall_ms).unwrap();
        s.item("A").thing = now.map(thing).unwrap_or_default();
        s.wait(MIN);
        assert_eq!((s.active().len(), questions(&s)), if starts { (1, 1) } else { (0, 2) }, "{then:?} {now:?}: {:?}", s.asks());
        if !starts {
            s.answer(Some(0), "");
            s.wait(MIN);
            assert_eq!(s.active().len(), 1, "the new question is for what is there");
        }
    }
}

#[test]
fn a_new_commit_does_not_take_back_a_persons_no() {
    for choice in [2, 1] {
        let mut s = asked_merge();
        // The answer and the forge update reach the Keeper in the same tick.
        s.item("A").thing = thing("c2");
        s.answer(Some(choice), "");
        s.wait(MIN);
        if choice == 2 {
            assert!(!s.has("A"), "Cancel it was lost: {:?}", s.asks());
        } else {
            assert!(s.state.items["A"].aside.is_some(), "Not now was lost: {:?}", s.asks());
        }
    }
}

#[test]
fn a_runner_retry_waits_when_the_forge_goes_away_before_the_claim() {
    let mut s = asked_merge();
    s.answer(Some(0), "");
    let id = s.active()[0].clone();
    // The first attempt is still waiting for its folder. The next one could start.
    s.facts.runs.insert(id.clone(), RunFact::Unclaimed);
    s.item("A").thing = Thing::default();
    for _ in 0..45 {
        let actions = s.tick();
        assert!(!actions.contains(&super::state::Action::Start(id.clone())), "retried {id} without its pull request");
    }
}

#[test]
fn a_text_that_changes_before_the_start_ends_the_yes() {
    let mut s = asked_merge();
    s.answer(Some(0), "");
    let id = s.active()[0].clone();
    // Its folder cannot be made yet.
    s.facts.runs.insert(id.clone(), RunFact::Unclaimed);
    s.item("A").text_hash = "another text".into();
    s.tick();
    assert!(s.killed.iter().any(|(run, why)| *run == id && *why == Why::NoYes), "{:?}", s.killed);
}

#[test]
fn a_resource_not_checked_yet_is_held_but_not_a_second_user() {
    for (by, conflict) in [(super::resources::UNCHECKED, false), ("another factory", true)] {
        let mut s = asked_merge().resource("rig");
        s.stage_more("build").uses = vec!["rig".into()];
        s.facts.resources.insert("rig".into(), super::resources::ResourceFact { outside: None, ready: Some(true) });
        let older = s.state.clone();
        s.answer(Some(0), "");
        s.tick();
        let id = s.active()[0].clone();
        s.lose_all_but_files(older);
        s.facts.lost_runs.get_mut(&id).unwrap().item = Some("A".into());
        let fact = super::resources::ResourceFact { outside: Some(by.into()), ready: None };
        assert!(matches!(super::resources::free(&Default::default(), &fact, 0), super::resources::Free::Held { .. }));
        s.facts.resources.insert("rig".into(), fact);
        s.tick();
        assert_eq!(s.state.resources["rig"].run.as_ref(), Some(&id));
        assert_eq!(s.alerts().iter().any(|text| text.contains("uses it too")), conflict, "{by}");
    }
}

#[test]
fn a_run_that_comes_back_has_its_things_and_its_changes_are_looked_at() {
    let mut s = asked_merge().resource("rig");
    s.stage_more("build").uses = vec!["rig".into()];
    s.facts.resources.insert("rig".into(), super::resources::ResourceFact { outside: None, ready: Some(true) });
    let older = s.state.clone();
    s.answer(Some(0), "");
    s.tick();
    let id = s.active()[0].clone();
    // It ended, and nobody has looked at what it changed.
    s.facts.runs.insert(id.clone(), RunFact::Result(Outcome::Good, Some(good()), Vec::new()));
    s.lose_all_but_files(older);
    s.facts.lost_runs.get_mut(&id).unwrap().item = Some("A".into());
    s.tick();
    assert!(s.state.runs[&id].active(), "its report waits for the look");
    assert_eq!(s.state.resources["rig"].run.as_ref(), Some(&id));
    // Another one that the older state knows has the same thing.
    let other = super::state::RunRec { uses: vec!["rig".into()], limit_ms: HOUR, ..super::state::RunRec::default() };
    s.state.runs.insert("r1000".into(), other);
    s.facts.runs.insert(id.clone(), RunFact::Live(Default::default()));
    s.facts.runs.insert("r1000".into(), RunFact::Live(Default::default()));
    s.tick();
    assert_eq!(s.state.resources["rig"].run.as_ref(), Some(&id));
    assert!(s.effects.iter().any(|(_, what)| matches!(what, What::Alert { text, .. } if text.contains("rig") && text.contains("r1000") && text.contains(&id))), "the page says it");
}

#[test]
fn a_new_part_without_a_word_is_still_new_in_the_round() {
    let mut s = in_work(Level::Request);
    s.facts.file.more.features_round = true;
    for item in &mut s.facts.items {
        (item.owner, item.wanted) = (true, true);
    }
    let new = || { let mut report = forgetful(false, false); report.hint.new_feature = true; report };
    ends(&mut s, "A0", Outcome::Good, Some(new()));
    ends(&mut s, "A0", Outcome::Good, Some(new()));
    assert!(s.asks().is_empty() && s.state.items["R"].new_part, "{:?}", s.asks());
}

#[test]
fn a_list_of_starts_that_is_not_the_last_one_frees_no_yes() {
    let mut s = asked_merge();
    s.control(ControlAct::Pause);
    s.answer(Some(0), "");
    s.wait(MIN);
    assert!(s.state.items["A"].yes.is_some());
    s.facts.spent_unsure = true;
    s.tick();
    s.facts.spent_unsure = false;
    s.control(ControlAct::Resume);
    s.wait(MIN);
    let ask = s.facts.asks.list.last().unwrap().new.clone();
    assert!(s.active().is_empty() && ask.title.starts_with("Run this again?") && ask.reason.contains("nobody can say if this step ran already"), "{ask:?}");
    assert_eq!(ask.choices[0], super::asks::LOOK_FIRST);
    s.answer(Some(0), "");
    s.wait(MIN);
    assert_eq!(s.active().len(), 1);
}

#[test]
fn a_changed_file_that_nobody_judged_is_told_when_its_step_is_closed() {
    use super::state::RunFact;
    // Closed by a session; or judged by a person; or it changed nothing.
    for (changed, judged, told) in [(true, false, 1), (true, true, 0), (false, false, 0)] {
        let mut s = sim().no_planner().stage("build", 1).step("A");
        s.wait(MIN);
        let id = s.active()[0].clone();
        s.facts.seen.insert(id.clone(), Seen { changed_rules: changed, rule_files: vec!["RULES.md".into()], ..Seen::default() });
        s.end(&id, Outcome::Good, Some(Report { result: Word::Partial, ..good() }));
        s.tick();
        s.effects.clear();
        let item = s.item("A").clone();
        s.facts.items.clear();
        if judged {
            s.facts.judged.push(item);
        }
        s.wait(10 * MIN);
        let alerts: Vec<_> = s.alerts().into_iter().filter(|text| text.contains("RULES.md") && text.contains("A was closed")).collect();
        assert_eq!(alerts.len(), told, "{changed} {judged}: {:?}", s.alerts());
    }
    // A run that waits for another one has a state of its own.
    let mut s = sim().no_planner().stage("build", 2).step("A").step("B");
    s.wait(MIN);
    let [first, second] = [s.active()[0].clone(), s.active()[1].clone()];
    s.facts.runs.insert(first.clone(), RunFact::Waits(vec![second.clone()]));
    s.state.runs.get_mut(&first).unwrap().limit_ms = 5 * MIN;
    s.wait(30 * MIN);
    let run = &s.state.runs[&first];
    assert!(run.active() && run.kill.is_none() && run.unknown_since.is_none() && run.waits_for == [second], "{run:?}");
    assert!(!s.alerts().iter().any(|text| text.contains(&first)), "{:?}", s.alerts());
    s.end(&first, Outcome::Good, Some(good()));
    s.tick();
    assert!(!s.state.runs.get(&first).is_some_and(|run| run.active()));
}

#[test]
fn a_changed_file_is_known_however_its_run_ended() {
    for word in [Word::Done, Word::Partial, Word::Blocked, Word::Failed] {
        let mut s = sim().no_planner().stage("build", 1).step("A");
        s.wait(MIN);
        let id = s.active()[0].clone();
        s.facts.seen.insert(id.clone(), Seen { changed_rules: true, ..Seen::default() });
        s.end(&id, Outcome::Good, Some(Report { result: word, ..good() }));
        s.tick();
        assert!(s.state.items["A"].seen.changed_rules, "{word:?}");
    }
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.wait(MIN);
    let id = s.active()[0].clone();
    s.facts.seen.insert(id.clone(), Seen { changed_rules: true, ..Seen::default() });
    s.end(&id, Outcome::Crashed("it fell".into()), None);
    s.tick();
    assert!(s.state.items["A"].seen.changed_rules);
}

#[test]
fn a_pause_of_a_person_gets_the_reason_of_atelier() {
    let mut state = KeeperState { engine: Engine::Paused { by: "you".into(), why: String::new(), since_ms: 1 }, ..KeeperState::default() };
    state.pause("the factory", "many steps failed".into(), 5);
    assert_eq!(state.engine, Engine::Paused { by: "the factory".into(), why: "many steps failed".into(), since_ms: 1 });
    state.pause("Atelier", "another reason".into(), 9);
    assert!(matches!(&state.engine, Engine::Paused { why, .. } if why == "many steps failed"));
    state.engine = Engine::Stopped { by: "you".into(), since_ms: 1 };
    state.pause("Atelier", "a reason".into(), 9);
    assert!(matches!(state.engine, Engine::Stopped { .. }));
}

#[test]
fn the_work_of_others_in_a_shared_folder_is_a_line_and_no_question() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.wait(MIN);
    let id = s.active()[0].clone();
    s.facts.seen.insert(id.clone(), Seen { unsure: 7, unsure_files: vec!["plan.md".into()], ..Seen::default() });
    s.end(&id, Outcome::Good, Some(good()));
    s.wait(MIN);
    assert_eq!((questions(&s), s.alerts().len()), (0, 0), "{:?}", s.asks());
}

#[test]
fn a_protected_file_that_nobody_changed_for_certain_is_one_question_for_each_content() {
    let mut s = sim().no_planner().stage("build", 2);
    for step in ["A", "B", "C", "D", "E", "F"] {
        s = s.step(step);
    }
    // Ends the oldest run, which saw this content after it.
    let look = |s: &mut Sim, content: &str, outcome: Outcome| {
        s.wait(MIN);
        let id = s.active()[0].clone();
        s.facts.seen.insert(id.clone(), Seen { unsure_rules: [("GOALS.md".to_owned(), content.to_owned())].into(), ..Seen::default() });
        let report = (outcome == Outcome::Good).then(good);
        s.end(&id, outcome, report);
        s.wait(MIN);
        let open = s.asks().iter().filter(|ask| ask.starts_with("GOALS.md")).count();
        (open, s.facts.asks.list.iter().filter(|ask| ask.new.title.starts_with("GOALS.md")).count())
    };
    // Also when the run that saw it failed.
    assert_eq!(look(&mut s, "c1", Outcome::Crashed("code 1".into())), (1, 1));
    // Another run that worked at that time saw the same change.
    assert_eq!(look(&mut s, "c1", Outcome::Good), (1, 1));
    // A newer content takes the place of the open question; so does a deletion.
    assert_eq!(look(&mut s, "c2", Outcome::Good), (1, 2));
    assert_eq!(look(&mut s, "", Outcome::Good), (1, 3));
    let last = s.facts.asks.list.iter().rfind(|ask| ask.new.title.starts_with("GOALS.md")).unwrap().new.clone();
    assert!(last.reason.contains("it was deleted") && last.stakes == [crate::works::Stake::Rules], "{last:?}");
    s.answer(Some(0), "");
    s.wait(MIN);
    assert_eq!(s.asks().iter().filter(|ask| ask.starts_with("GOALS.md")).count(), 0);
    // It goes on: no work waited for it. The same change again is a new one,
    // for a run that began after the first.
    assert_eq!(look(&mut s, "", Outcome::Good), (0, 3));
    assert_eq!(look(&mut s, "", Outcome::Good), (1, 4));
}

#[test]
fn a_feature_for_the_round_asks_nothing_and_stands_with_the_work_to_look_at() {
    type Set = fn(&mut WorkItem, &mut LaneHint);
    let cases: [(&str, bool, Set, usize); 8] = [
        ("the owner wanted it", true, |_, _| {}, 0),
        ("a large one", true, |_, h| h.large = true, 0),
        ("the default", false, |_, _| {}, 1),
        ("a finding", true, |i, _| (i.owner, i.wanted) = (false, false), 1),
        ("a chat that is not accepted at once", true, |i, _| (i.outside, i.by_message, i.wanted) = (true, true, false), 1),
        ("what an agent put below the owner's request", true, |i, _| i.wanted = false, 1),
        ("another decision", true, |_, h| h.changes_decision = true, 1),
        ("rules", true, |_, h| h.rules = true, 1),
    ];
    for (name, round, set, asked) in cases {
        let mut s = sim().no_planner().stage("build", 1).step("A");
        s.facts.file.more.features_round = round;
        (s.item("A").owner, s.item("A").wanted) = (true, true);
        let mut hint = LaneHint { new_feature: true, ..good().hint };
        set(s.item("A"), &mut hint);
        s.wait(MIN);
        if s.active().is_empty() {
            // It asks before it starts.
            assert_eq!(questions(&s), asked, "{name}");
            continue;
        }
        let id = s.active()[0].clone();
        s.end(&id, Outcome::Good, Some(Report { hint, ..good() }));
        s.wait(MIN);
        assert_eq!(questions(&s), asked, "{name}: {:?}", s.asks());
        if asked == 0 {
            assert!(s.item("A").in_review, "{name}");
            assert!(s.effects.iter().any(|(_, what)| matches!(what, What::Todo(ops) if ops.iter().any(|op| matches!(op, TodoOp::Submit { .. }) && format!("{op:?}").contains("New, please look: ")))), "{name}");
            // "Not right" sends it back.
            s.state.items.get("A").map(|r| assert_eq!(r.finished_lane, Some(Lane::Show))).unwrap();
        }
    }
}

#[test]
fn work_of_which_nobody_can_say_what_it_changed_always_asks() {
    for round in [false, true] {
        let mut s = sim().no_planner().stage("build", 1).step("A");
        s.facts.file.more.features_round = round;
        (s.item("A").owner, s.item("A").wanted) = (true, true);
        s.wait(MIN);
        let id = s.active()[0].clone();
        s.facts.seen.insert(id.clone(), Seen { unknown: true, changed_lines: usize::MAX, ..Seen::default() });
        s.end(&id, Outcome::Good, Some(Report { hint: LaneHint { new_feature: true, ..good().hint }, ..good() }));
        s.wait(MIN);
        assert_eq!(s.asks(), ["A: is this right?"], "{round}");
        assert!(last_reason(&s).contains("nobody can say what it does or changed"), "{}", last_reason(&s));
    }
}

/// A merge with a yes whose state was lost, and the state from before the yes.
fn lost_merge() -> (Sim, String, KeeperState) {
    let mut s = asked_merge();
    let older = s.state.clone();
    s.answer(Some(0), "");
    s.tick();
    let id = s.active()[0].clone();
    (s, id, older)
}

#[test]
fn a_lost_run_that_is_certainly_of_its_step_is_taken_back() {
    // It works still; or it ended while nobody looked. And with no state at all.
    for (ended, none) in [(false, false), (true, false), (false, true), (true, true)] {
        let (mut s, id, older) = lost_merge();
        if ended {
            s.end(&id, Outcome::Good, Some(merged()));
        }
        s.lose_all_but_files(if none { KeeperState::default() } else { older });
        s.restart();
        s.wait(MIN);
        assert_eq!((s.asks(), s.killed.len()), (vec![], 0), "{ended} {none}");
        if !ended {
            assert_eq!(s.active(), std::slice::from_ref(&id));
            s.end(&id, Outcome::Good, Some(merged()));
        }
        s.wait(MIN);
        assert_eq!((s.has("A"), s.asks().len(), s.facts.spent.len()), (false, 0, 1), "{ended} {none}: {:?}", s.asks());
    }
}

#[test]
fn a_run_that_was_taken_back_and_then_dies_is_asked_about() {
    let (mut s, id, older) = lost_merge();
    s.lose_all_but_files(older);
    s.restart();
    s.facts.runs.insert(id.clone(), RunFact::Dead);
    s.wait(MIN);
    assert_eq!((s.asks().len(), s.active().len()), (1, 0));
    let ask = s.facts.asks.list.last().unwrap().new.clone();
    assert!(ask.title.starts_with("Run this again?") && ask.reason.contains(&id), "{ask:?}");
    assert_eq!(ask.choices, ["Look first", "Run it again", "It is done", "Cancel it"]);
    s.answer(Some(1), "");
    s.wait(MIN);
    assert!(s.waits("A").contains(&format!("runs/{id}")) && s.active().is_empty(), "{}", s.waits("A"));
}

#[test]
fn the_first_answer_of_no_question_starts_something() {
    let starts = ["Start it", "Run it again", "Start it anyway", "Try again"];
    for file in [include_str!("starts.rs"), include_str!("ends.rs"), include_str!("decide.rs"), include_str!("acts.rs")] {
        for list in file.split("vec![\"").skip(1) {
            let first = list.split('"').next().unwrap();
            assert!(!starts.contains(&first), "{first}");
        }
    }
}

#[test]
fn a_lost_run_that_nobody_can_be_sure_of_is_one_question_and_can_be_done() {
    for (choice, runs) in [(0, 1), (3, 0)] {
        let (mut s, id, older) = lost_merge();
        s.end(&id, Outcome::Good, Some(Report { line: "it is merged".into(), ..merged() }));
        s.lose(older);
        s.restart();
        s.wait(MIN);
        let ask = s.facts.asks.list.last().unwrap().new.clone();
        assert_eq!((s.asks().len(), s.active().len()), (1, 0));
        assert_eq!(ask.choices, ["It is done", "Run it again", "Not now", "Cancel it"]);
        assert!(ask.reason.contains(&id) && ask.reason.contains("it is merged"), "{}", ask.reason);
        s.answer(Some(choice), "");
        s.wait(MIN);
        assert_eq!((s.asks().len(), s.active().len(), s.has("A")), (0, runs, runs == 1), "{choice}");
    }
}

#[test]
fn a_run_whose_number_was_only_kept_for_an_approval_is_not_started_again() {
    for certain in [true, false] {
        let mut s = sim().no_planner().stage("build", 1).step("A").approve(push("origin", "main"));
        s.state.items.entry("A".into()).or_default().hint.action = Some(push("origin", "main"));
        let mut older = None;
        for _ in 0..10 {
            s.tick();
            if s.state.items["A"].logged.is_some() {
                older = Some(s.state.clone());
            }
            s.effect_done();
            if !s.active().is_empty() {
                break;
            }
        }
        let (older, id) = (older.expect("its use is written first"), s.active()[0].clone());
        s.auto = true;
        assert!(older.runs.is_empty() && KeeperState::run_number(&id) < older.next_run);
        s.end(&id, Outcome::Good, Some(good()));
        if certain { s.lose_all_but_files(older) } else { s.lose(older) }
        s.restart();
        s.wait(MIN);
        assert_eq!((s.active().len(), s.asks().iter().filter(|ask| ask.starts_with("Run this again?")).count()), (0, usize::from(!certain)), "{certain}: {:?}", s.asks());
    }
}

#[test]
fn a_kept_number_that_a_lost_state_used_for_nothing_is_not_used_again() {
    let mut s = sim().no_planner().stage("build", 1).step("A").approve(push("origin", "main"));
    s.state.items.entry("A".into()).or_default().hint.action = Some(push("origin", "main"));
    let mut kept = None;
    for _ in 0..10 {
        s.tick();
        kept = s.state.items["A"].logged.as_ref().map(|(_, run, _)| run.clone());
        if kept.is_some() {
            break;
        }
        s.effect_done();
    }
    // The lost state started it, and it never came: its folder says so.
    let id = kept.expect("its use is written first");
    s.facts.runs.insert(id.clone(), RunFact::Void);
    s.auto = true;
    s.wait(MIN);
    assert_eq!(s.active().len(), 1, "{:?}", s.asks());
    assert!(KeeperState::run_number(&s.active()[0]) > KeeperState::run_number(&id), "{:?}", s.active());
}

#[test]
fn a_run_of_an_approval_hears_of_the_one_before_it_whatever_a_person_said() {
    let mut s = sim().no_planner().stage("build", 1).step("A").approve(push("origin", "main"));
    s.auto = true;
    s.state.items.entry("A".into()).or_default().hint.action = Some(push("origin", "main"));
    s.wait(MIN);
    let id = s.active()[0].clone();
    s.end(&id, Outcome::Interrupted, None);
    s.control(ControlAct::Pause);
    s.wait(MIN);
    assert_eq!(s.state.items["A"].ran.as_ref(), Some(&id));
    // The words of the person are the reason now.
    s.state.items.get_mut("A").unwrap().last = Some(Again::CheckFailed("a person says: hm".into()));
    s.control(ControlAct::Resume);
    s.wait(HOUR);
    let next = s.state.runs.iter().find(|(run, _)| **run != id).expect("the approval is enough").1.clone();
    let words = next.again.as_ref().unwrap().words();
    assert!(words.contains("hm") && words.contains("look first"), "{words}");
    // It never came: the next one, here or in another engine, hears it too.
    let rec = &s.state.items["A"];
    assert!(rec.ran.is_none() && super::record::HandItem::of("A", rec, &s.state.asked).ran);
}

#[test]
fn a_check_does_not_hide_that_a_run_can_be_lost() {
    let mut s = sim().no_planner().stage("build", 1).check("check", "build").stage("ship", 1).step("A");
    s.wait(MIN);
    s.state.items.get_mut("A").unwrap().ran = Some(super::starts::SOME_RUN.into());
    s.play(Outcome::Good);
    s.wait(MIN);
    let id = s.active()[0].clone();
    assert_eq!(s.state.runs[&id].role, Role::Checker);
    // Only now it is known that the step acts outside.
    s.state.items.get_mut("A").unwrap().hint.action = Some(push("origin", "main"));
    s.end(&id, Outcome::Good, Some(good()));
    let mut s = s.approve(push("origin", "main"));
    s.auto = true;
    s.wait(MIN);
    assert_eq!((s.asks(), s.active().len()), (vec!["Run this again? A".to_owned()], 0));
}

#[test]
fn a_revoked_first_stage_needs_its_own_use_even_without_a_retry_marker() {
    // Seed 202376: the stop cleared the yes and left no `ran` marker.
    let action = push("origin", "main");
    let mut s = sim().no_planner().stage("build", 1).stage("ship", 1).step("A");
    s.state.items.entry("A".into()).or_default().hint.action = Some(action.clone());
    s.item("A").thing = thing("c1");
    s.wait(MIN);
    s.answer(Some(0), "");
    let first = s.start();
    s.tick();
    s.item("A").thing = thing("c2");
    let mut s = s.approve(action);
    s.auto = true;
    s.wait(MIN);
    assert!(s.killed.iter().any(|(id, why)| *id == first.id && *why == Why::NoYes));
    let retry = s.start();
    assert_eq!(retry.stage, "build");
    assert_eq!(retry.spends, format!("standing|{}", retry.id));
    assert!(s.facts.standing[0].used.iter().any(|u| u.run == retry.id));
}

#[test]
fn a_flagged_first_stage_cannot_retry_on_an_unrecorded_approval() {
    let action = push("origin", "main");
    let mut s = sim().no_planner().stage("build", 1).stage("ship", 1).step("A");
    s.state.items.entry("A".into()).or_default().hint.action = Some(action.clone());
    s.wait(MIN);
    s.answer(Some(0), "");
    let first = s.start();
    assert!(!first.spends.is_empty());
    let mut s = s.approve(action);
    s.auto = true;
    s.facts.runs.insert(first.id, RunFact::Result(Outcome::Good, Some(good()), vec!["a flag".into()]));
    s.wait(MIN);
    let retry = s.start();
    assert_eq!(retry.stage, "build");
    assert_eq!(retry.standing.as_ref(), Some(&s.facts.standing[0].id), "a retry needs its own use");
    assert!(s.facts.standing[0].used.iter().any(|u| u.run == retry.id));
}

#[test]
fn a_question_for_another_reason_names_the_run_before_it_too() {
    let mut s = sim().no_planner().stage("build", 1).stage("ship", 1).step("A");
    s.state.items.entry("A".into()).or_default().hint.action = Some(push("origin", "main"));
    s.item("A").lane = Some(Lane::Ask);
    s.wait(MIN);
    s.answer(Some(0), "");
    let first = s.active()[0].clone();
    let mut s = s.approve(push("origin", "main"));
    s.auto = true;
    s.end(&first, Outcome::Good, Some(good()));
    s.wait(MIN);
    assert_eq!(s.active().len(), 0, "its lane asks");
    assert!(last_reason(&s).contains(&first) && last_reason(&s).contains("needs its own"), "{}", last_reason(&s));
}

#[test]
fn a_yes_that_was_taken_back_during_the_loss_ends_the_run_that_came_back() {
    let (mut s, id, older) = lost_merge();
    let ask = s.facts.asks.list[0].id.clone();
    s.facts.asks.reopen(&ask, &Actor::human()).unwrap();
    s.lose_all_but_files(older);
    s.restart();
    s.wait(MIN);
    assert!(s.killed.iter().any(|(run, _)| *run == id), "{:?}", s.killed);
}

// ----- a limit for "not now" (`limits.put_back`)

fn puts_off(s: &mut Sim, until_ms: Option<u64>) {
    let run = s.start();
    s.end(&run.id, Outcome::Good, Some(Report { result: Word::Deferred, line: "the tool is busy".into(), until_ms, ..Report::default() }));
    s.tick();
}

fn three() -> Sim {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.facts.file.more.limits.put_back = Some(3);
    s
}

/// Puts it off three times, each time until the next minute.
fn three_times(s: &mut Sim) {
    for _ in 0..3 {
        let until = s.clock.wall_ms + MIN;
        puts_off(s, Some(until));
        assert!(matches!(s.state.items["A"].last, Some(Again::Interrupted(_))));
        // The earliest time that counts is some minutes from now.
        for _ in 0..30 {
            if s.active().is_empty() {
                s.wait(MIN);
            }
        }
    }
}

#[test]
fn deferred_is_no_try_up_to_the_limit() {
    let mut s = three();
    three_times(&mut s);
    assert_eq!((s.state.items["A"].tries, s.asks().len()), (0, 0));
    assert_eq!(s.active().len(), 1, "it comes again");
}

#[test]
fn the_fourth_time_is_a_try() {
    let mut s = three();
    three_times(&mut s);
    puts_off(&mut s, None);
    let rec = &s.state.items["A"];
    assert_eq!((rec.tries, rec.put_off, s.asks().len()), (1, 0, 0), "a failed try, and no question of its own");
    assert!(matches!(&rec.last, Some(Again::Failed(why)) if why.contains("more than 3 times")), "{:?}", rec.last);
}

#[test]
fn a_finished_run_resets_the_number_and_a_restart_does_not() {
    let mut s = three();
    three_times(&mut s);
    s.state = serde_json::from_str(&serde_json::to_string(&s.state).unwrap()).unwrap();
    assert_eq!(s.state.items["A"].put_off, 3);
    let run = s.start();
    s.end(&run.id, Outcome::Good, Some(Report { result: Word::Partial, line: "a part".into(), ..Report::default() }));
    s.tick();
    assert_eq!(s.state.items["A"].put_off, 0);
}

#[test]
fn the_named_time_is_at_most_24_hours() {
    let mut s = three();
    let later = s.clock.wall_ms + 9 * DAY;
    puts_off(&mut s, Some(later));
    let until = s.state.items["A"].deferred.unwrap().1;
    assert!(until <= s.clock.wall_ms + DAY && until > s.clock.wall_ms + DAY - MIN);
}

/// Finished work of one kind, looked at by the person: `presses` times, and so
/// many todos with each press.
fn judged_good(s: &mut Sim, kind: &str, presses: u64, each: usize) {
    for press in 0..presses {
        let mut done = Vec::new();
        for n in 0..each {
            let id = format!("{kind}{press}x{n}");
            s.add(&id, ItemClass::Goal).kind = kind.into();
            let rec = s.state.items.entry(id.clone()).or_default();
            (rec.finished, rec.finished_lane) = (Some("end".into()), Some(Lane::Show));
            s.item(&id).in_review = true;
            done.push(id);
        }
        s.wait(MIN);
        let at = s.clock.wall_ms;
        for id in done {
            let place = s.facts.items.iter().position(|i| i.id == id).unwrap();
            let mut item = s.facts.items.remove(place);
            item.verdict = Some(super::queue::Judged { ms: at, good: true, ..Default::default() });
            s.facts.judged.push(item);
        }
        s.wait(MIN);
    }
}

#[test]
fn one_press_for_many_is_one_answer() {
    let mut s = sim().no_planner().stage("build", 1);
    judged_good(&mut s, "paint", 1, 30);
    assert_eq!((s.asks().len(), s.state.learned.kinds["paint"].good), (0, 1));
    judged_good(&mut s, "draw", 10, 1);
    assert_eq!(s.asks().len(), 1, "ten looks are ten answers: {:?}", s.asks());
    // One offer at a time: the next one comes after it.
    judged_good(&mut s, "sing", 11, 2);
    assert_eq!(s.asks().len(), 1, "{:?}", s.asks());
    s.answer(Some(1), "");
    judged_good(&mut s, "sing", 1, 1);
    assert!(s.asks().len() == 1 && s.asks()[0].contains("sing"), "{:?}", s.asks());
}

#[test]
fn one_yes_starts_one_stage_and_the_next_one_asks() {
    let mut s = sim().no_planner().stage("build", 1).stage("ship", 1).step("A");
    s.state.items.entry("A".into()).or_default().hint.publishes = true;
    s.item("A").thing = thing("c1");
    s.wait(MIN);
    s.answer(Some(0), "");
    let first = s.active()[0].clone();
    s.end(&first, Outcome::Good, Some(merged()));
    s.wait(MIN);
    let ask = s.facts.asks.list.last().unwrap().new.clone();
    assert_eq!((s.active().len(), questions(&s)), (0, 2), "{:?}", s.state.runs);
    assert!(ask.reason.contains(&first) && ask.reason.contains("\"ship\" needs its own"), "{ask:?}");
    let yes = ask.choices.iter().position(|choice| choice == "Start it").unwrap() as u8;
    let (id, rev) = s.facts.asks.list.last().map(|ask| (ask.id.clone(), ask.rev)).unwrap();
    s.facts.asks.answer(&id, rev, Some(yes), "", &Actor::human(), s.clock.wall_ms).unwrap();
    s.wait(MIN);
    let second = s.active()[0].clone();
    assert_eq!((second != first, s.state.runs[&second].stage.as_str()), (true, "ship"));
    s.end(&second, Outcome::Good, Some(merged()));
    s.wait(MIN);
    assert_eq!((s.has("A"), questions(&s)), (false, 2), "{:?}", s.asks());
    // Work that acts on nothing outside goes through all its stages.
    let mut s = sim().no_planner().stage("build", 1).stage("ship", 1).step("A");
    s.wait(MIN);
    s.play(Outcome::Good);
    s.wait(MIN);
    assert_eq!((s.active().len(), questions(&s)), (1, 0));
}

#[test]
fn a_yes_that_started_nothing_is_not_for_what_becomes_known_later() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.state.items.entry("A".into()).or_default().hint.publishes = true;
    s.wait(MIN);
    s.answer(Some(0), "");
    let id = s.active()[0].clone();
    s.control(ControlAct::Pause);
    s.facts.runs.insert(id.clone(), RunFact::Void);
    s.wait(MIN);
    assert!(s.active().is_empty() && s.state.items["A"].yes.is_some(), "it did not start");
    s.item("A").thing = thing("c1");
    s.wait(MIN);
    s.control(ControlAct::Resume);
    s.wait(MIN);
    assert_eq!((s.active().len(), questions(&s)), (0, 2), "{:?}", s.asks());
}

#[test]
fn what_a_person_judged_is_not_asked_about_at_each_later_end() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.wait(MIN);
    let id = s.active()[0].clone();
    s.facts.seen.insert(id.clone(), Seen { changed_rules: true, ..Seen::default() });
    s.end(&id, Outcome::Good, Some(good()));
    s.wait(MIN);
    assert!(last_reason(&s).contains("it changes the rules"), "{}", last_reason(&s));
    s.answer(Some(1), "do it better");
    s.wait(MIN);
    let next = s.active()[0].clone();
    s.end(&next, Outcome::Good, Some(good()));
    s.wait(MIN);
    assert_eq!(questions(&s), 1, "{:?}", s.asks());
}

#[test]
fn a_changed_protected_file_is_named_however_the_step_ended() {
    for word in [Word::Blocked, Word::Failed] {
        let mut s = sim().no_planner().stage("build", 1).step("A");
        for _ in 0..200 {
            if questions(&s) > 0 {
                break;
            }
            if let Some(id) = s.active().first().cloned() {
                s.facts.seen.insert(id.clone(), Seen { changed_rules: true, ..Seen::default() });
                s.end(&id, Outcome::Good, Some(Report { result: word, line: "no".into(), ..Report::default() }));
            }
            s.wait(MIN);
        }
        let ask = s.facts.asks.list.last().unwrap().new.clone();
        assert!(ask.reason.contains("it changes the rules") && ask.stakes.contains(&crate::works::Stake::Rules), "{word:?}: {ask:?}");
    }
}

#[test]
fn a_new_commit_takes_back_only_a_question_about_work_that_acts() {
    for (acts, count) in [(false, 1), (true, 4)] {
        let mut s = sim().no_planner().stage("build", 1).step("A");
        let hint = &mut s.state.items.entry("A".into()).or_default().hint;
        (hint.large, hint.publishes) = (true, acts);
        s.item("A").thing = thing("c0");
        s.wait(MIN);
        for commit in ["c1", "c2", "c3"] {
            s.item("A").thing = thing(commit);
            s.wait(MIN);
        }
        let open = s.facts.asks.list.iter().filter(|ask| super::asks::is_open(ask)).count();
        assert_eq!((questions(&s), open), (count, 1), "{acts}: {:?}", s.asks());
    }
}

#[test]
fn a_yes_is_used_up_also_when_its_run_is_forgotten() {
    let mut s = sim().no_planner().stage("build", 1).stage("polish", 1).step("A");
    s.state.items.entry("A".into()).or_default().hint.publishes = true;
    s.wait(MIN);
    s.answer(Some(0), "");
    s.start();
    s.control(ControlAct::Pause);
    s.play_report(good());
    s.wait(MIN);
    assert_eq!(s.state.items["A"].stage, "polish");
    // The list of the starts began anew while it worked, and since then so many
    // others ended that the state does not keep it.
    s.facts.spent.clear();
    s.state.runs.clear();
    s.facts.runs.clear();
    s.control(ControlAct::Resume);
    s.wait(MIN);
    assert_eq!((s.active().len(), s.asks().len()), (0, 1), "one yes, one start: {:?}", s.asks());
    assert!(last_reason(&s).contains("did the stage \"build\" with your yes"), "{}", last_reason(&s));
}

// ----- a pull request that nobody can read, and a check that comes late

#[test]
fn a_yes_waits_while_nobody_can_read_its_pull_request() {
    for lost in [false, true] {
        let mut s = asked_merge();
        s.item("A").thing = Thing::default();
        let older = s.state.clone();
        s.answer(Some(0), "");
        s.wait(MIN);
        assert_eq!((s.active().len(), questions(&s)), (0, 1), "nobody knows what would be merged");
        assert!(s.waits("A").contains("cannot be read now"), "{}", s.waits("A"));
        if lost {
            // An older state hears the same answer, and still nobody can read it.
            s.lose(older);
            s.wait(2 * MIN);
            assert_eq!(s.active().len(), 0, "{}", s.waits("A"));
        }
        // The same version: the yes counts. Another one: a new question.
        let same = !lost;
        s.item("A").thing = thing(if same { "c1" } else { "c2" });
        s.wait(MIN);
        assert_eq!(s.active().len(), usize::from(same), "{} {:?}", s.waits("A"), s.asks());
        if !same {
            assert_eq!(s.asks(), ["Start this? A"]);
        }
    }
}

/// A merge with a standing approval for exactly that, and its check is not there.
fn covered_merge() -> Sim {
    let mut s = sim().no_planner().stage("build", 1).step("A").approve(merge());
    s.auto = true;
    s.state.items.entry("A".into()).or_default().hint.action = Some(merge());
    s.item("A").thing = thing("c1");
    s
}

fn check_passes(s: &mut Sim) {
    s.facts.checks.remove("A");
    s.facts.passed.push(("A".into(), "tests".into()));
}

#[test]
fn a_checked_merge_waits_for_the_new_head_even_when_a_stage_shares_the_check_name() {
    let mut s = covered_merge().stage("tests", 1);
    s.facts.file.more.roles.insert("merge".into(), "build".into());
    s.item("A").kind = "merge".into();
    check_passes(&mut s);
    s.wait(MIN);
    assert_eq!(s.active().len(), 1);
    s.play_report(refused());
    s.item("A").thing = thing("replacement");
    s.facts.passed.clear();
    s.facts.checks.insert("A".into(), CheckIs::Pending);
    s.wait(MIN);
    assert!(s.asks().is_empty() && s.active().is_empty(), "{:?}", s.asks());
    assert_eq!(s.waits("A"), "it waits for the check \"tests\"");
    let hash = s.item("A").text_hash.clone();
    s.state.items.get_mut("A").unwrap().passed.insert("tests".into(), hash);
    s.wait(MIN);
    assert!(s.active().is_empty(), "local evidence cannot override a pending forge check");
    check_passes(&mut s);
    s.wait(MIN);
    assert_eq!((s.active().len(), questions(&s), s.facts.standing[0].used.len()), (1, 0, 2));
}

#[test]
fn a_standing_merge_cannot_retry_on_an_unchecked_commit() {
    pending_merge("c2", CheckIs::Pending);
}

#[test]
fn a_standing_merge_cannot_retry_after_the_check_turns_red() {
    pending_merge("c1", CheckIs::Failed("failed".into()));
}

fn pending_merge(head: &str, check: CheckIs) {
    let mut s = covered_merge();
    check_passes(&mut s);
    for _ in 0..10 {
        s.tick();
        if !s.active().is_empty() {
            break;
        }
    }
    let id = s.active()[0].clone();
    s.facts.runs.insert(id.clone(), RunFact::Unclaimed);
    s.item("A").thing = thing(head);
    s.facts.passed.clear();
    s.facts.checks.insert("A".into(), check);
    for _ in 0..45 {
        let actions = s.tick();
        assert!(!actions.contains(&super::state::Action::Start(id.clone())), "retried {id} without a passing check");
    }
}

#[test]
fn a_request_waiting_for_a_forge_check_already_has_a_plan() {
    let mut s = covered_merge();
    s.facts.file.more.planner.agent = Some("w".into());
    s.state.planner.last_ms = s.clock.wall_ms;
    s.unit("R", Level::Request);
    s.item("A").parent = Some("R".into());
    s.facts.checks.insert("A".into(), CheckIs::Pending);
    s.state.planner.empty = 3;
    s.state.items.entry("R".into()).or_default().planned = Some("hash of R".into());
    s.wait(MIN);
    assert_eq!(s.waits("A"), "it waits for the check \"tests\"");
    assert!(!s.state.planner.empty_queue && !s.state.planner.free_place);
    assert!(!s.alerts().iter().any(|s| s.contains("Planner found no step")));
    // An unrelated request without a plan must still be noticed.
    s.unit("Other", Level::Request);
    s.tick();
    assert!(s.state.planner.empty_queue);
    s.facts.items.retain(|i| i.id != "Other");
    check_passes(&mut s);
    s.wait(MIN);
    assert_eq!(s.started_at("build"), ["A"]);
}

#[test]
fn a_standing_approval_waits_for_a_late_check() {
    for is in [None, Some(CheckIs::Unknown), Some(CheckIs::Pending)] {
        for late in [0, 5 * SECOND, 59 * MIN] {
            let mut s = covered_merge();
            s.facts.checks.extend(is.clone().map(|is| ("A".to_owned(), is)));
            s.wait(late);
            assert_eq!((questions(&s), s.active().len()), (0, 0), "{is:?} {late}");
            assert!(late == 0 || s.waits("A") == "it waits for the check \"tests\"", "{}", s.waits("A"));
            check_passes(&mut s);
            s.wait(MIN);
            assert_eq!((questions(&s), s.active().len(), s.facts.standing[0].used.len()), (0, 1, 1), "{is:?} {late}: {}", s.waits("A"));
        }
    }
}

#[test]
fn a_check_that_does_not_come_is_one_question_after_an_hour() {
    for (is, says) in [(CheckIs::Unknown, "nobody could read"), (CheckIs::Pending, "did not end within 60 minutes")] {
        let mut s = covered_merge();
        s.facts.checks.insert("A".into(), is);
        // A restart does not begin the hour again.
        s.wait(30 * MIN);
        s.restart();
        s.wait(29 * MIN);
        assert_eq!(questions(&s), 0);
        s.wait(5 * MIN);
        assert_eq!((questions(&s), s.active().len()), (1, 0));
        assert!(last_reason(&s).contains(says) && last_reason(&s).contains("\"tests\""), "{}", last_reason(&s));
        s.wait(3 * HOUR);
        assert_eq!(questions(&s), 1, "one question");
        // The check passes: the approval decides, and the question goes.
        check_passes(&mut s);
        s.wait(MIN);
        assert_eq!((s.asks().len(), s.active().len(), s.facts.standing[0].used.len()), (0, 1, 1), "{:?} {}", s.asks(), s.waits("A"));
    }
}

/// A merge with a standing approval did not say where, and its check is about
/// money: both questions are open.
#[test]
fn what_you_say_of_a_run_after_your_yes_ends_that_yes() {
    let answer = |s: &mut Sim, title: &str, choice: &str| {
        let ask = s.facts.asks.list.iter().find(|a| super::asks::is_open(a) && a.new.title.starts_with(title)).unwrap_or_else(|| panic!("{title}: {:?}", s.asks())).clone();
        let at = ask.new.choices.iter().position(|c| c == choice).map(|at| at as u8);
        s.clock.wall_ms += 1;
        s.facts.asks.answer(&ask.id, ask.rev, at, if at.is_none() { choice } else { "" }, &Actor::human(), s.clock.wall_ms).unwrap();
    };
    let both = || {
        let mut s = covered_merge().check("check", "build");
        check_passes(&mut s);
        s.wait(MIN);
        let run = s.start();
        assert!(run.standing.is_some());
        s.facts.passed.clear();
        s.end(&run.id, Outcome::Good, Some(Report { hint: LaneHint { money: true, ..good().hint }, ..good() }));
        s.wait(10 * MIN);
        assert_eq!((s.asks().len(), s.active().len()), (2, 0), "{:?}", s.asks());
        s
    };
    for no in ["It was something else", "stop, do not do that"] {
        let mut s = both();
        answer(&mut s, "Start this?", "Start it");
        answer(&mut s, "Did it", no);
        s.wait(MIN);
        assert_eq!(s.active().len(), 0, "{no}: the last word was no yes");
        let ask = s.facts.asks.list.iter().rfind(|a| super::asks::is_open(a) && a.new.title.starts_with("Start this?")).unwrap();
        assert!(ask.new.reason.starts_with("You said yes before. Since then: your answer about the run"), "{}", ask.new.reason);
        // Also while the next run works already.
        let mut s = both();
        answer(&mut s, "Start this?", "Start it");
        s.wait(MIN);
        assert_eq!(s.active().len(), 1, "{no}");
        answer(&mut s, "Did it", no);
        s.tick();
        assert_eq!(s.kills().len(), 1, "{no}");
    }
    // The yes comes last, or the run did what is approved: it counts.
    for no_first in [true, false] {
        let mut s = both();
        if no_first {
            answer(&mut s, "Did it", "It was something else");
        }
        answer(&mut s, "Start this?", "Start it");
        if !no_first {
            answer(&mut s, "Did it", "It was there");
        }
        s.wait(MIN);
        assert_eq!(s.active().len(), 1, "{no_first}");
    }
}

#[test]
fn the_check_of_new_commits_has_an_hour_of_its_own() {
    let mut s = covered_merge();
    s.facts.checks.insert("A".into(), CheckIs::Failed("failed".into()));
    s.wait(2 * HOUR);
    assert_eq!(questions(&s), 1);
    s.item("A").thing = thing("c2");
    s.facts.checks.insert("A".into(), CheckIs::Pending);
    s.wait(50 * MIN);
    assert_eq!((questions(&s), s.asks().len()), (1, 0), "{}", last_reason(&s));
    s.wait(15 * MIN);
    assert_eq!((questions(&s), s.asks().len()), (2, 1));
}

#[test]
fn a_check_that_passed_before_a_start_explains_the_next_question() {
    // Seed 100748: the approval covers the merge only briefly, while it waits.
    let mut s = covered_merge();
    s.facts.checks.insert("A".into(), CheckIs::Failed("failed".into()));
    s.wait(MIN);
    assert_eq!(s.asks(), ["Start this? A"]);
    s.control(ControlAct::Pause);
    check_passes(&mut s);
    s.wait(MIN);
    assert!(s.asks().is_empty() && s.active().is_empty());
    s.facts.passed.clear();
    s.facts.checks.insert("A".into(), CheckIs::Failed("failed".into()));
    s.control(ControlAct::Resume);
    s.wait(MIN);
    assert_eq!((questions(&s), s.active().len()), (2, 0));
    assert!(last_reason(&s).starts_with("Since the last question: the check passed"), "{}", last_reason(&s));
}

#[test]
fn a_check_that_failed_asks_at_once_and_names_it() {
    let mut s = covered_merge();
    s.facts.checks.insert("A".into(), CheckIs::Failed("failed".into()));
    s.wait(MIN);
    assert_eq!((questions(&s), s.active().len()), (1, 0));
    assert!(last_reason(&s).contains("the check \"tests\" of its standing approval failed"), "{}", last_reason(&s));
    // It runs again: the question stays, and is no second one.
    s.facts.checks.insert("A".into(), CheckIs::Pending);
    s.wait(5 * MIN);
    assert_eq!((s.asks().len(), questions(&s)), (1, 1));
    // The question that the check takes away started nothing twice.
    check_passes(&mut s);
    s.wait(MIN);
    assert_eq!((s.asks().len(), s.active().len()), (0, 1));
}

#[test]
fn an_answer_and_a_check_in_one_moment_are_one_start() {
    // ("Start it" is not the first choice of a first question.)
    for (choice, starts) in [("Start it", 1), ("Not now", 0)] {
        let mut s = covered_merge();
        s.facts.checks.insert("A".into(), CheckIs::Failed("failed".into()));
        s.wait(MIN);
        let ask = s.facts.asks.list.last().unwrap().clone();
        let at = ask.new.choices.iter().position(|c| c == choice).unwrap() as u8;
        s.facts.asks.answer(&ask.id, ask.rev, Some(at), "", &Actor::human(), s.clock.wall_ms).unwrap();
        check_passes(&mut s);
        s.wait(5 * MIN);
        assert_eq!((s.active().len(), s.state.runs.len()), (starts, starts), "{choice}: {}", s.waits("A"));
        // The answer came first: the approval has no use of it.
        assert_eq!((s.facts.standing[0].used.len(), questions(&s)), (0, 1), "{choice}");
    }
}

#[test]
fn without_an_approval_that_counts_a_late_check_asks_as_before() {
    for how in 0..3 {
        let mut s = covered_merge();
        match how {
            0 => s.facts.standing.clear(),
            1 => s.facts.standing[0].ended_ms = Some(s.clock.wall_ms),
            _ => s.facts.standing[0].per_day = 0,
        }
        s.wait(MIN);
        assert_eq!((s.asks(), s.active().len()), (vec!["Start this? A".to_owned()], 0), "{how}");
    }
}

#[test]
fn after_a_lost_state_a_run_that_can_have_merged_asks_also_with_an_approval() {
    let mut s = covered_merge();
    s.wait(5 * SECOND);
    let older = s.state.clone();
    check_passes(&mut s);
    s.wait(MIN);
    assert_eq!(s.active().len(), 1);
    // It ended without a word, and the state from before it comes back.
    s.play(Outcome::Failed("the network".into()));
    s.lose(older);
    s.wait(5 * MIN);
    assert_eq!((s.asks(), s.active().len()), (vec!["Run this again? A".to_owned()], 0), "{}", s.waits("A"));
}

// ----- what somebody does with the pull request by hand

fn at_the_forge(s: &mut Sim, id: &str, is: PullIs) {
    let item = s.item(id);
    (item.thing, item.forge) = (Thing::default(), is);
}

#[test]
fn removing_a_rule_before_a_start_or_reopening_its_answer_stops_the_start() {
    for reopen in [false, true] {
        let mut s = sim().no_planner().stage("build", 1).step("A");
        s.facts.file.more.rights.push("post-devlog".into());
        s.state.items.entry("A".into()).or_default().hint.action = Some(StandingAction::Publish { place: "devlog".into() });
        s.tick();
        assert_eq!(s.facts.asks.rule_log.len(), 1);
        if reopen {
            let id = s.facts.asks.list[0].id.clone();
            s.facts.asks.reopen(&id, &Actor::human()).unwrap();
        } else {
            s.facts.file.more.rights.clear();
        }
        s.wait(MIN);
        assert_eq!((s.active().len(), s.asks().len(), s.facts.asks.rule_log.len()), (0, 1, 1));
    }
}

#[test]
fn a_rule_answer_is_not_a_retry_after_a_worker_crash() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.item("A").owner_request = Some("R".into());
    s.state.items.entry("A".into()).or_default().hint.action = Some(push("origin", "playtest"));
    s.wait(MIN);
    let run = s.active()[0].clone();
    s.end(&run, Outcome::Crashed("worker stopped".into()), None);
    s.restart();
    s.wait(MIN);
    assert_eq!((s.state.runs.len(), s.facts.asks.rule_log.len()), (1, 1));
    assert_eq!(s.asks(), ["Run this again? A"]);
}

#[test]
fn an_audit_batch_goes_to_one_planner_and_the_order_is_used() {
    let mut s = sim().stage("build", 1);
    s.unit("G", Level::Goal);
    for i in 0..61 {
        let id = format!("F{i}");
        let item = s.add(&id, ItemClass::Goal);
        item.goal = Some("G".into());
        item.parent = Some("G".into());
        item.discovery = true;
        item.by_agent = true;
        item.title = format!("Fix audit fault {i} in the release screen");
        if i < 51 { s.state.items.entry(id).or_default().hint.action = Some(StandingAction::Unknown); }
    }
    s.tick();
    assert_eq!((s.active().len(), s.asks().len()), (1, 0));
    let id = s.active()[0].clone();
    assert_eq!(s.state.runs[&id].role, Role::Planner);
    let mut report = good();
    report.free.insert("order".into(), serde_json::json!(["F60", "G", "F2"]));
    s.end(&id, Outcome::Good, Some(report));
    s.wait(MIN);
    assert!(s.asks().is_empty(), "{:?}", s.asks());
    assert!(works(&s, "F60"));
    assert_eq!(s.state.runs.values().filter(|r| r.role == Role::Planner).count(), 1);
}

#[test]
fn a_pending_start_moves_to_the_rule_once_but_a_design_question_stays() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.item("A").title = "Prepare a playtest".into();
    s.state.items.entry("A".into()).or_default().hint.publishes = true;
    s.wait(MIN);
    assert_eq!(s.asks().len(), 1);
    s.item("A").owner_request = Some("R".into());
    s.wait(MIN);
    assert!(s.asks().is_empty(), "{:?}", s.asks());
    assert_eq!((s.active().len(), s.facts.asks.rule_log.len()), (1, 1));
}

#[test]
fn owner_playtest_and_work_branch_use_one_recorded_start_without_a_prompt() {
    for action in [None, Some(push("origin", "playtest"))] {
        let mut s = sim().no_planner().stage("build", 1).step("A");
        s.item("A").title = "Playtest now: push the playtest branch to origin".into();
        s.item("A").owner_request = Some("R".into());
        s.state.items.entry("A".into()).or_default().hint = LaneHint { publishes: true, action, ..Default::default() };
        s.wait(MIN);
        assert!(s.asks().is_empty(), "{:?}", s.asks());
        assert_eq!(s.active().len(), 1);
        let run = s.active()[0].clone();
        assert!(!s.state.runs[&run].spends.is_empty());
        assert_eq!(s.facts.asks.rule_log.len(), 1);
        s.restart();
        s.wait(MIN);
        assert_eq!(s.state.runs.len(), 1);
    }
}

#[test]
fn factory_rules_do_not_answer_design_questions_or_allow_another_action() {
    for (action, right, starts) in [(push("origin", "main"), "push-branches", false), (push("origin", "test"), "push-branches", true),
        (StandingAction::Publish { place: "devlog".into() }, "post-devlog", true), (StandingAction::Publish { place: "email".into() }, "post-devlog", false),
        (merge(), "merge-prs", true)] {
        let mut s = sim().no_planner().stage("build", 1).step("A");
        s.facts.file.more.rights.push(right.into());
        s.facts.passed.push(("A".into(), "tests".into()));
        s.state.items.entry("A".into()).or_default().hint.action = Some(action);
        let design = NewAsk { kind: AskKind::Decide, title: "Decide: light or dark?".into(), choices: vec!["Light".into(), "Dark".into()], ..Default::default() };
        s.facts.asks.add(design, &Actor::agent("s", "Designer"), &s.clock).unwrap();
        s.wait(MIN);
        assert_eq!(s.active().len(), usize::from(starts), "{right}: {:?}", s.asks());
        assert_eq!(s.asks().len(), if starts { 1 } else { 2 });
        assert!(s.asks().contains(&"Decide: light or dark?".to_owned()));
    }
}

#[test]
fn linked_imports_finish_from_the_forge_before_any_local_start() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.unit("AIM", Level::Goal);
    s.item("A").outside = true;
    s.item("A").text = "Touch up the brush. <!-- old task: {} -->".into();
    s.item("A").pulls = vec!["octo/paint#5".into()];
    s.state.items.entry("A".into()).or_default().hint.action = Some(StandingAction::Unknown);
    s.wait(MIN);
    assert!(s.active().is_empty() && s.asks().is_empty(), "the first forge read has not returned");
    assert!(s.waits("A").contains("pull request"));
    s.item("A").links = vec!["https://github.com/octo/paint/pull/5".into()];
    at_the_forge(&mut s, "A", PullIs::Merged("main".into()));
    s.wait(MIN);
    assert_eq!((s.has("A"), questions(&s), s.state.runs.len()), (false, 0, 0));
    assert_eq!(s.effects_with("done:A").len(), 1);
}

#[test]
fn old_import_questions_are_reconciled_with_the_accepted_goal() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.item("A").outside = true;
    s.item("A").text = "Check the brush. <!-- old task: {\"rules\":[] } -->".into();
    s.state.items.entry("A".into()).or_default().hint.action = Some(StandingAction::Unknown);
    s.wait(MIN);
    assert_eq!(s.asks(), ["Start this? A"]);
    s.unit("AIM", Level::Goal);
    s.wait(MIN);
    assert_eq!((s.asks().len(), s.active().len()), (0, 1));
    s.wait(MIN);
    assert_eq!(s.state.runs.len(), 1);
}

#[test]
fn an_existing_publish_verdict_is_retired_without_repeating_the_work() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    let mut report = good();
    report.hint.publishes = true;
    s.play_report(report);
    s.wait(MIN);
    assert_eq!(s.asks(), ["A: is this right?"]);
    s.unit("AIM", Level::Goal);
    s.wait(MIN);
    assert_eq!((s.asks().len(), s.has("A"), s.state.runs.len()), (0, false, 1));
}

#[test]
fn imported_work_under_an_open_goal_runs_locally_but_not_past_a_limit() {
    for (goal, money) in [(true, false), (false, false), (true, true)] {
        let mut s = sim().no_planner().stage("build", 1).step("A");
        if goal { s.unit("AIM", Level::Goal); }
        s.state.items.entry("A".into()).or_default().hint = LaneHint { money, action: Some(StandingAction::Unknown), ..Default::default() };
        s.wait(MIN);
        if goal && !money {
            assert_eq!((s.active().len(), s.asks().len()), (1, 0));
        } else {
            assert_eq!((s.active().len(), s.asks()), (0, vec!["Start this? A".to_owned()]));
        }
    }
}

#[test]
fn a_checked_merge_under_a_goal_is_not_a_second_decision() {
    let mut s = sim().no_planner().stage("build", 1).check("review", "build").step("A");
    s.unit("AIM", Level::Goal);
    let mut report = good();
    report.hint.publishes = true;
    report.hint.visible = Some(false);
    s.play_report(report);
    assert_eq!(s.started_at("review"), ["A"]);
    s.play_report(good());
    s.wait(MIN);
    assert_eq!((s.asks().len(), s.has("A")), (0, false));
}

#[test]
fn an_unnamed_merge_into_the_tracked_branch_is_already_done() {
    let mut s = asked_merge();
    let before = questions(&s);
    at_the_forge(&mut s, "A", PullIs::Merged("main".into()));
    s.wait(HOUR);
    assert_eq!((s.has("A"), questions(&s), s.state.runs.len(), s.asks().len()), (false, before, 0, 0));
    assert_eq!(s.effects_with("done:A").len(), 1);
}

#[test]
fn a_merge_by_hand_ends_the_step_without_a_question() {
    for with_yes in [false, true] {
        let mut s = covered_merge();
        if with_yes {
            s.facts.standing.clear();
            s.wait(MIN);
            at_the_forge(&mut s, "A", PullIs::Unknown);
            s.answer(Some(0), "");
        }
        s.wait(MIN);
        let before = questions(&s);
        at_the_forge(&mut s, "A", PullIs::Merged("main".into()));
        s.wait(MIN);
        assert_eq!((s.has("A"), questions(&s), s.state.runs.len(), s.asks().len()), (false, before, 0, 0), "{with_yes}: {}", s.waits("A"));
        let (_, done) = s.effects_with("done:A")[0];
        let What::Todo(ops) = done else { panic!("{done:?}") };
        assert!(ops.iter().any(|op| matches!(op, TodoOp::Done { note: Some(note), proof, .. } if note.contains("octo/paint#5 is in main") && proof[0].target == "octo/paint#5")), "{ops:?}");
    }
}

#[test]
fn a_merge_by_hand_to_another_place_or_for_an_unnamed_action_is_one_question() {
    for named in [false, true] {
        let mut s = if named { covered_merge() } else { asked_merge() };
        s.wait(MIN);
        at_the_forge(&mut s, "A", PullIs::Merged("next".into()));
        s.wait(HOUR);
        assert_eq!((s.asks(), s.state.runs.len()), (vec!["A: its pull request is merged".to_owned()], 0), "{named}");
        assert!(last_reason(&s).contains("to next"), "{}", last_reason(&s));
        let ask = s.facts.asks.list.last().unwrap().clone();
        let at = ask.new.choices.iter().position(|c| c == "It is done").unwrap() as u8;
        s.facts.asks.answer(&ask.id, ask.rev, Some(at), "", &Actor::human(), s.clock.wall_ms).unwrap();
        s.wait(MIN);
        assert!(!s.has("A") && s.state.runs.is_empty(), "{}", s.waits("A"));
    }
}

#[test]
fn the_merge_of_its_own_run_is_no_merge_by_hand() {
    let mut s = asked_merge();
    s.answer(Some(0), "");
    at_the_forge(&mut s, "A", PullIs::Merged("main".into()));
    s.busy(5 * MIN);
    assert_eq!((s.active().len(), questions(&s), s.has("A")), (1, 1, true));
    s.play_report(merged());
    s.wait(MIN);
    assert_eq!((s.has("A"), questions(&s), s.state.runs.len()), (false, 1, 1), "{:?}", s.asks());
}

#[test]
fn a_pull_request_that_was_closed_by_hand_is_one_question_and_ends_the_yes() {
    for (word, planner) in [("Put aside", false), ("Build it again", false), ("Build it again", true), ("End it", false)] {
        let mut s = asked_merge();
        if planner {
            s.facts.file.more.planner.agent = Some("w".into());
        }
        at_the_forge(&mut s, "A", PullIs::Unknown);
        s.answer(Some(0), "");
        s.wait(MIN);
        at_the_forge(&mut s, "A", PullIs::Closed);
        s.wait(3 * HOUR);
        assert_eq!((s.asks(), questions(&s)), (vec!["A: its pull request was closed".to_owned()], 2), "{word}");
        assert!(last_reason(&s).contains("octo/paint#5: was closed by hand") && last_reason(&s).contains("End the step, or build it again?"), "{}", last_reason(&s));
        let ask = s.facts.asks.list.last().unwrap().clone();
        let at = ask.new.choices.iter().position(|c| c == word).unwrap() as u8;
        s.facts.asks.answer(&ask.id, ask.rev, Some(at), "", &Actor::human(), s.clock.wall_ms).unwrap();
        s.wait(5 * MIN);
        assert!(s.state.runs.values().all(|r| r.item.is_none()), "{word}: the old yes starts nothing");
        assert!(!s.asks().iter().any(|title| title.contains("was closed")), "{word}: asked one time, {:?}", s.asks());
        assert_eq!(s.effects_with("cancel:A").len(), usize::from(word == "End it"));
        if planner {
            assert!(s.state.items["A"].planning || s.state.planner.run.is_some(), "the Planner plans a new one: {}", s.waits("A"));
        }
    }
}

#[test]
fn a_forge_that_nobody_can_read_is_one_alert_for_all_its_steps() {
    let mut s = sim().no_planner().stage("build", 3).steps(["A", "B", "C"]).approve(merge());
    s.auto = true;
    for id in ["A", "B", "C"] {
        s.state.items.entry(id.into()).or_default().hint.action = Some(merge());
        s.item(id).thing = thing("c1");
    }
    s.wait(MIN);
    for id in ["A", "B", "C"] {
        at_the_forge(&mut s, id, PullIs::Unknown);
    }
    s.wait(55 * MIN);
    assert!(s.effects_with("alert:forge").is_empty());
    s.wait(HOUR);
    let alerts = s.effects_with("alert:forge");
    assert!(alerts.len() == 1 && matches!(&alerts[0].1, What::Alert { text, .. } if text.contains("GitHub cannot be read since") && text.contains("3 steps")), "{alerts:?}");
    assert_eq!((questions(&s), s.active().len()), (0, 0), "{:?}", s.asks());
    assert!(s.waits("A").contains("cannot be read now"), "{}", s.waits("A"));
    for id in ["A", "B", "C"] {
        (s.item(id).thing, s.item(id).forge) = (thing("c1"), PullIs::Open);
        s.facts.passed.push((id.into(), "tests".into()));
    }
    s.wait(MIN);
    assert_eq!((questions(&s), s.state.forge_since), (0, None));
    assert!(!s.active().is_empty(), "{}", s.waits("A"));
}

// ----- a pull request as proof: the step is closed only when it is merged

/// The plan of the example "software": two steps with a pull request each, the
/// second one on top of the first, and one last step that merges both. L needs
/// the merged code.
fn software() -> Sim {
    let mut s = sim().no_planner().stage("build", 3).check("check", "build").steps(["A", "B", "M", "L"]);
    s.auto = true;
    s.by_pull = ["A", "B", "M"].map(str::to_owned).into();
    let need = |ids: &[&str]| ids.iter().map(|id| ((*id).to_owned(), NeedState::Open)).collect::<Vec<_>>();
    s.item("B").needs = need(&["A"]);
    (s.item("M").needs, s.item("M").kind) = (need(&["A", "B"]), "merge".into());
    s.item("L").needs = need(&["A"]);
    s.state.items.entry("M".into()).or_default().hint.action = Some(merge());
    s
}

/// The worker of `id` is ready, and then its check.
fn ends_well(s: &mut Sim, id: &str, report: Report) {
    s.play_report(report);
    s.wait(MIN);
    if at_work(s).iter().any(|of| of == id) {
        s.play_report(good());
    }
}

/// The items with a run now.
fn at_work(s: &Sim) -> Vec<String> {
    s.active().iter().filter_map(|id| s.state.runs[id].item.clone()).collect()
}

#[test]
fn a_plan_whose_proof_is_pull_requests_comes_to_its_merge() {
    for restart in [false, true] {
        for approved in [false, true] {
            let mut s = software();
            if approved {
                s = s.approve(merge());
                s.auto = true;
            }
            let on = |s: &mut Sim, all: &[&str]| {
                s.wait(MIN);
                if restart {
                    s.restart();
                    s.wait(MIN);
                }
                assert_eq!(at_work(s), all, "{restart} {approved}: A {}, B {}, M {}", s.waits("A"), s.waits("B"), s.waits("M"));
            };
            on(&mut s, &["A"]);
            ends_well(&mut s, "A", good());
            on(&mut s, &["B"]);
            assert_eq!(s.waits("A"), "it is finished, and its pull request waits for the merge");
            ends_well(&mut s, "B", good());
            s.item("M").thing = thing("c1");
            if approved {
                on(&mut s, &[]);
                s.facts.passed.push(("M".into(), "tests".into()));
            } else {
                on(&mut s, &[]);
                assert_eq!(s.asks(), ["Start this? M"]);
                s.answer(Some(0), "");
            }
            on(&mut s, &["M"]);
            assert_eq!(s.waits("L"), "it waits for A", "it needs the merged code");
            ends_well(&mut s, "M", merged());
            on(&mut s, &[]);
            s.merged(&["A", "B", "M"]);
            on(&mut s, &["L"]);
            let starts = s.state.runs.values().filter(|r| r.item.as_deref() == Some("M") && r.role == Role::Maker).count();
            assert_eq!((starts, questions(&s)), (1, usize::from(!approved)), "one yes, one start: {:?}", s.asks());
            s.wait(DAY);
            assert!(s.alerts().iter().all(|text| !text.contains("stands still")), "{:?}", s.alerts());
        }
    }
}

#[test]
fn a_yes_to_the_finished_work_is_no_merge() {
    for pull in [false, true] {
        let mut s = software();
        s.wait(MIN);
        let target = if pull { "https://github.com/octo/paint/pull/7" } else { "all tests" };
        let mut report = good();
        (report.hint.new_feature, report.proof[0].kind, report.proof[0].target) = (true, if pull { "link" } else { "test" }.into(), target.into());
        ends_well(&mut s, "A", report);
        s.wait(MIN);
        assert_eq!(questions(&s), 1, "{:?}", s.asks());
        s.answer(Some(0), "");
        s.wait(MIN);
        // With a pull request the book waits for its merge, and L for the code.
        assert_eq!((s.has("A"), s.waits("L").as_str(), questions(&s)), (pull, if pull { "it waits for A" } else { "it is in work" }, 1), "{pull}");
        assert_eq!(at_work(&s), if pull { vec!["B"] } else { vec!["B", "L"] });
    }
}

#[test]
fn work_that_nothing_can_end_is_told_one_time_with_its_names() {
    let mut s = software();
    // Nobody planned a merge.
    s.facts.items.retain(|i| i.id != "M");
    s.wait(MIN);
    ends_well(&mut s, "A", good());
    s.wait(5 * MIN);
    assert!(s.alerts().is_empty(), "the book needs a moment: {:?}", s.alerts());
    s.wait(10 * MIN);
    let text = "Work stands still, and nothing here ends that: B \"B\" waits for A; L \"L\" waits for A. No step can merge the pull request of A (octo/paint#A)";
    assert_eq!(s.alerts(), [text]);
    s.restart();
    s.wait(3 * DAY);
    assert_eq!((s.alerts().len(), questions(&s)), (1, 0), "one time");
    assert!(s.state.alerts.values().any(|a| a.on && a.text == text), "and the page still shows it");
    // Somebody merges it by hand: all goes on, and the page is quiet again.
    s.merged(&["A"]);
    s.wait(MIN);
    assert_eq!(at_work(&s), ["B", "L"]);
    assert!(s.state.still.is_empty() && !s.state.alerts.values().any(|a| a.on && a.text == text));
}

#[test]
fn what_waits_for_a_person_a_time_or_a_run_does_not_stand_still() {
    for how in 0..4 {
        let mut s = software();
        s.facts.items.retain(|i| i.id != "M");
        s.wait(MIN);
        ends_well(&mut s, "A", good());
        match how {
            0 => s.control(ControlAct::Pause),
            1 => {
                for id in ["B", "L"] {
                    s.queue_act(id, QueueAct::Hold { why: "later".into(), until_ms: None });
                    s.wait(MIN);
                }
            }
            2 => s.item("A").review = ReviewBy::Person,
            _ => {
                // Its work was taken up again.
                (s.item("A").in_review, s.item("A").not_right) = (false, true);
                s.wait(MIN);
                s.busy(2 * HOUR);
                assert_eq!(at_work(&s), ["A"]);
            }
        }
        s.wait(3 * HOUR);
        assert!(!s.alerts().iter().any(|text| text.contains("stands still")), "{how}: {:?}", s.alerts());
    }
}

#[test]
fn a_pull_request_closed_without_a_merge_holds_what_comes_after_it() {
    let mut s = software();
    s.wait(MIN);
    ends_well(&mut s, "A", good());
    s.wait(MIN);
    ends_well(&mut s, "B", good());
    s.item("M").thing = thing("c1");
    s.wait(MIN);
    // Closed before the merge begins.
    at_the_forge(&mut s, "M", PullIs::Unknown);
    s.answer(Some(0), "");
    at_the_forge(&mut s, "M", PullIs::Closed);
    s.item("A").review = ReviewBy::Nobody;
    s.wait(DAY);
    assert_eq!((s.asks(), questions(&s), at_work(&s).len()), (vec!["M: its pull request was closed".to_owned()], 2, 0));
}

/// The forge refuses the commit, and nothing is changed.
fn refused() -> Report {
    Report { result: Word::Failed, nothing_outside: true, line: "the forge refused the commit".into(), ..merged() }
}

#[test]
fn a_merge_that_the_forge_refuses_after_a_new_push_is_no_failure() {
    for approved in [false, true] {
        let mut s = if approved { covered_merge() } else { asked_merge() };
        for n in 1..6 {
            if approved {
                check_passes(&mut s);
                s.wait(MIN);
            } else {
                s.answer(Some(0), "");
            }
            assert_eq!(s.active().len(), 1, "{approved} {n}: {}", s.waits("A"));
            s.play_report(refused());
            // The forge is asked again only after a while.
            s.wait(50 * SECOND);
            assert_eq!(s.active().len(), 0, "never the old commit again");
            s.item("A").thing = thing(&format!("c{}", n + 1));
            s.facts.passed.clear();
            s.wait(MIN);
            let rec = &s.state.items["A"];
            assert_eq!((s.active().len(), rec.tries, rec.look.is_some()), (0, 0, false), "{approved} {n}: {}", s.waits("A"));
            // Without an approval each new commit is one new question.
            assert_eq!((s.asks().len(), questions(&s)), if approved { (0, 0) } else { (1, n + 1) }, "{:?}", s.asks());
            assert!(!approved || s.waits("A") == "it waits for the check \"tests\"", "{}", s.waits("A"));
        }
    }
    // The same commit is still there: then it is a failure like each other.
    let mut s = asked_merge();
    s.answer(Some(0), "");
    s.play_report(refused());
    s.wait(5 * MIN);
    assert_eq!((s.state.items["A"].tries, s.state.items["A"].look.is_none()), (1, true));
}

#[test]
fn a_merge_by_hand_of_the_first_part_does_not_end_the_merge_of_the_second() {
    let mut s = software();
    s.wait(MIN);
    ends_well(&mut s, "A", good());
    s.wait(MIN);
    s.facts.items.retain(|i| i.id != "L");
    // B is in work, and has no pull request yet.
    s.merged(&["A"]);
    at_the_forge(&mut s, "M", PullIs::Merged("main".into()));
    s.wait(MIN);
    assert_eq!((s.has("M"), s.waits("M").as_str(), questions(&s)), (true, "it waits for B", 0));
    ends_well(&mut s, "B", good());
    (s.item("M").thing, s.item("M").forge) = (thing("c1"), PullIs::Open);
    s.wait(MIN);
    assert_eq!(s.asks(), ["Start this? M"]);
    // Before the first yes, somebody merges the rest by hand too.
    s.merged(&["B"]);
    at_the_forge(&mut s, "M", PullIs::Merged("main".into()));
    s.wait(MIN);
    assert_eq!((s.asks().len(), s.item("M").in_review), (0, true));
}

#[test]
fn a_new_push_after_a_passed_check_is_not_merged_on_that_check() {
    let mut s = covered_merge();
    s.wait(MIN);
    // It passed for c1; before the start somebody pushes c2, and that one has
    // no check yet.
    check_passes(&mut s);
    s.item("A").thing = thing("c2");
    s.facts.passed.clear();
    s.wait(30 * MIN);
    assert_eq!((s.active().len(), questions(&s)), (0, 0), "{}", s.waits("A"));
    check_passes(&mut s);
    s.wait(MIN);
    assert_eq!(s.active().len(), 1);
}
