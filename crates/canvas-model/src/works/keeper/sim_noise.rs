//! How often a person is asked: one unchanged action is one question, and
//! what nobody needs to decide twice comes one time.

use crate::todos::{Level, TodoOp};
use crate::works::{Lane, QueueAct};

use super::{HOUR, MIN};
use super::lanes::{LaneHint, Thing};
use super::sim::{Sim, good, push, sim};
use super::standing::StandingAction;
use super::state::{Outcome, Role, What, Why};
use super::talk::{Report, Word};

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
