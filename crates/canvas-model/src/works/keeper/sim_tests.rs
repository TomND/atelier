//! Tests of the decision core (plan 2, tasks 12 and 13).

use crate::todos::Level;
use crate::works::{BudgetMode, ControlAct, Lane, LoopAct, LoopRun, LoopWord, NewAsk, QueueAct};

use super::budget::Fault;
use super::planner::PlanWhy;
use super::queue::{ItemClass, NeedState};
use super::sim::{Sim, good, push, sim};
use super::spec::{AlertKind, GuardSpec};
use super::state::{Act, Action, Engine, KeeperState, Outcome, Phase, Role, RunFact, RunRec, Stop, What, Why};
use super::talk::{Again, PlannedStep, Report, Word};
use super::{DAY, HOUR, MIN, SECOND};

fn failed() -> Outcome {
    Outcome::Failed("tests".into())
}

fn limit() -> Outcome {
    Outcome::Fault(Fault::Limit { resets_ms: None })
}

// ----- order, tries and time

#[test]
fn a_start_is_an_intent_first() {
    let mut s = sim().stage("build", 1).step("A");
    let actions = s.tick();
    assert_eq!(actions, [Action::Start("r1".into())]);
    assert_eq!(s.state.runs["r1"].phase, Phase::Intended, "the state that the caller saves before it acts");
    assert_eq!(s.tick(), [], "the same facts start nothing twice");
}

#[test]
fn the_order_of_work() {
    let s = sim().stage("build", 9).finding("F").goal_step("G").request("R").note("N").live("L");
    assert_eq!(s.order(), ["L", "N", "R", "G", "F"]);
}

#[test]
fn one_place_stays_for_goals() {
    let mut s = sim().stage("build", 2).request("R1").request("R2").goal_step("G");
    assert_eq!(s.started(), ["R1", "G"]);
    let mut one = sim().stage("build", 1).request("R1").request("R2").goal_step("G");
    assert_eq!(one.play_all(), ["R1", "G", "R2"], "with one place they take turns");
}

#[test]
fn a_finding_never_stands_before_the_owner() {
    let mut s = sim().stage("build", 4).check("check", "build").step("X").finding("F").request("R");
    for id in ["X", "F", "R"] {
        s.at_stage(id, "check");
    }
    s.item("X").class = ItemClass::Live;
    assert_eq!(s.started_at("check"), ["X"]);
    let run = s.start();
    s.end(&run.id, Outcome::Good, Some(good()));
    assert_eq!(s.started_at("check"), ["R"]);
    assert_eq!(s.waits("F"), "every place of its stage is in use");
}

#[test]
fn owner_request_gets_the_next_two_editors_before_another_factory_check() {
    let mut s = sim().no_planner().stage("edit", 1).resource("left").resource("right").step("running");
    s.stage_more("edit").uses = vec!["left".into(), "right".into()];
    let running = s.start();
    let other = s.add("other", ItemClass::Request);
    other.owner = false;
    other.discovery = true;
    other.kind = "audit".into();
    s.facts.file.more.mix.insert("audit".into(), 1.0);
    let play = s.add("play", ItemClass::Request);
    play.owner_request = Some("R".into());
    s.state.goal_turn.insert("edit".into());
    s.add_loop("scan", Some(HOUR));
    s.loop_more("scan").uses = vec!["left".into()];
    s.tick();
    assert_eq!(s.active().as_slice(), std::slice::from_ref(&running.id));
    assert!(s.waits("play").contains("left"));
    s.end(&running.id, Outcome::Good, Some(good()));
    s.tick();
    let next = s.start();
    assert_eq!(next.item.as_deref(), Some("play"));
    assert_eq!(s.state.resources["right"].run.as_ref(), Some(&next.id));
    assert_eq!(s.state.resources["left"].run.as_ref(), Some(&next.id));
}

#[test]
fn an_owner_request_is_not_skipped_for_a_reserved_goal_place() {
    let mut s = sim().no_planner().stage("edit", 1).step("factory").request("owner");
    s.item("owner").owner_request = Some("R".into());
    s.state.goal_turn.insert("edit".into());
    assert_eq!(s.start().item.as_deref(), Some("owner"));
}

#[test]
fn four_simultaneous_api_errors_never_pause_or_spend_a_try() {
    let mut s = sim().no_planner().stage("build", 4).steps(["A", "B", "C", "D"]);
    s.tick();
    assert_eq!(s.active().len(), 4);
    for id in s.active() {
        s.end(&id, Outcome::Crashed("API Error: Can't reach the API server (ENOTFOUND)".into()), None);
    }
    s.tick();
    assert!(s.state.failures.is_empty() && s.state.items.values().all(|r| r.tries == 0));
    assert!(matches!(s.state.engine, Engine::Running) && s.asks().is_empty());
    assert!(s.waits("A").contains("offline"), "{}", s.waits("A"));
    s.restart();
    s.wait(31 * SECOND);
    assert_eq!((s.active().len(), s.start().role), (1, Role::Probe));
    s.play(Outcome::Fault(Fault::Offline));
    s.wait(35 * SECOND);
    assert!(s.active().is_empty());
    s.wait(30 * SECOND);
    assert_eq!(s.start().role, Role::Probe);
    s.play(Outcome::Good);
    s.tick();
    assert_eq!(s.active().len(), 4);
    assert!(s.state.failures.is_empty());
}

#[test]
fn three_tries_a_new_plan_then_an_ask() {
    let mut s = sim().stage("build", 1).step("A");
    for _ in 0..3 {
        s.play(failed());
    }
    assert_eq!(s.started_role(), Role::Planner, "the Planner may plan it again once");
    s.plan(&[]);
    for _ in 0..3 {
        assert_eq!(s.started_role(), Role::Maker);
        s.play(failed());
    }
    assert_eq!(s.asks(), ["A failed 3 times, also after a new plan"]);
    let ask = &s.facts.asks.list.last().unwrap().new;
    assert!(ask.reason.contains("1. ") && ask.reason.contains("2. ") && ask.reason.contains("3. "), "{}", ask.reason);
    assert_eq!(ask.choices, ["Put aside", "Try again", "Cancel it"]);
    assert_eq!(s.tick(), []);
    assert_eq!(s.waits("A"), "it waits for your answer");
    s.answer(Some(0), "");
    assert_eq!((s.start().item.as_deref(), s.state.items["A"].tries), (Some("A"), 0));
}

#[test]
fn a_new_plan_with_steps_comes_before_the_next_try() {
    let mut s = sim().stage("build", 1).step("A");
    for _ in 0..3 {
        s.play(failed());
    }
    s.plan(&[("Look for the reason", "A")]);
    assert_eq!(s.start().item.as_deref(), Some("P1"));
    assert_eq!(s.waits("A"), "it waits for the steps that were made for it");
    s.item("P1").in_review = true;
    s.play(Outcome::Good);
    s.facts.items.retain(|i| i.id != "P1");
    s.tick();
    assert_eq!(s.start().item.as_deref(), Some("A"));
}

#[test]
fn without_a_planner_the_owner_is_asked() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    for _ in 0..3 {
        s.play(failed());
    }
    assert_eq!(s.asks(), ["A failed 3 times"]);
}

#[test]
fn a_limit_a_shutdown_and_an_interruption_are_no_try() {
    let mut s = sim().stage("build", 1).step("A");
    for out in [limit(), Outcome::Fault(Fault::Login), Outcome::Stopped, Outcome::Interrupted] {
        s.play(out);
        s.probe_works();
        s.tick();
    }
    assert_eq!((s.state.items["A"].tries, s.start().item.as_deref()), (0, Some("A")));
}

#[test]
fn a_limit_that_only_one_step_hits_is_a_try() {
    let mut s = sim().stage("build", 2).step("A").step("B");
    for n in 0..3 {
        s.tick();
        let run = |s: &Sim, item: &str| s.active().into_iter().find(|id| s.state.runs[id].item.as_deref() == Some(item));
        let id = run(&s, "A").unwrap();
        s.end(&id, limit(), None);
        s.tick();
        if n < 2 {
            s.probe_works();
        }
    }
    assert_eq!(s.state.items["A"].tries, 1);
}

#[test]
fn a_silent_worker_that_computes_is_not_stopped() {
    let mut s = sim().stage("build", 1).step("A");
    s.start();
    for _ in 0..90 {
        s.beat(0, 2_000);
        s.wait(MIN);
    }
    assert!(s.kills().is_empty());
    s.wait(31 * MIN);
    assert_eq!(s.kills()[0], ("r1".to_owned(), Why::NoProgress));
}

#[test]
fn a_run_that_repeats_ends_as_no_progress_with_the_line() {
    // (the limit of the stage, how often in the first minute and each minute after it, ended)
    for (limit, first, more, ends) in [(None, 12, 1, true), (None, 11, 0, false), (None, 500, 0, false), (Some(0), 50, 5, false), (Some(20), 12, 1, false), (Some(20), 12, 9, true)] {
        let mut s = sim().stage("build", 1).step("A");
        s.stage_more("build").repeat_limit = limit;
        s.start();
        s.repeat(first, "Read a.txt");
        s.busy(MIN);
        assert!(s.kills().is_empty(), "one minute is not enough");
        for _ in 0..4 {
            s.repeat(more, "Read a.txt");
            s.busy(MIN);
        }
        assert_eq!(s.kills().first().map(|kill| kill.1), ends.then_some(Why::NoProgress), "{limit:?} {first} {more}");
        if ends {
            let id = s.kills()[0].0.clone();
            s.end(&id, Outcome::Stopped, None);
            assert_eq!(s.state.runs[&id].phase, Phase::Ended(Outcome::NoProgress));
            assert!(matches!(&s.state.items["A"].last, Some(Again::Failed(why)) if why.contains("Read a.txt")), "{:?}", s.state.items["A"].last);
        }
    }
    // It goes on with its work.
    let mut s = sim().stage("build", 1).step("A");
    s.start();
    s.repeat(30, "wait");
    s.busy(MIN);
    s.repeat(0, "");
    s.busy(MIN);
    s.repeat(13, "wait");
    s.busy(MIN);
    assert!(s.kills().is_empty());
}

#[test]
fn a_helper_program_that_does_not_run_is_an_alert_until_it_does() {
    let mut s = sim().stage("build", 1).step("A");
    s.facts.helpers.insert("relay".into(), "Helper relay reached its start limit in one hour.".into());
    s.tick();
    s.tick();
    assert!(s.state.alerts["helper:relay"].on);
    assert_eq!(s.active().len(), 1, "the work goes on");
    s.facts.helpers.clear();
    s.tick();
    assert!(!s.state.alerts["helper:relay"].on);
}

#[test]
fn an_idle_program_is_ended_and_a_slow_build_is_not() {
    // (processor time, each so often, whether it ends)
    for (cpu, each, ends) in [(50, 90 * SECOND, true), (500, MIN, false), (250, MIN, false), (100, MIN, true)] {
        let mut s = sim().stage("build", 1).step("A");
        s.start();
        for _ in 0..2 * HOUR / each {
            s.beat(0, cpu);
            s.wait(each);
        }
        assert_eq!(s.kills().first().map(|(_, why)| *why), ends.then_some(Why::NoProgress), "{cpu} ms in {each}");
    }
}

#[test]
fn a_sleep_of_the_computer_ends_nobody_and_is_no_progress() {
    let mut s = sim().stage("build", 1).step("A");
    s.start();
    for _ in 0..3 {
        s.beat(0, 500);
        s.wait(MIN);
    }
    s.sleep(HOUR);
    s.wait(5 * MIN);
    assert!(s.kills().is_empty(), "{:?}", s.kills());
    // What an idle program used in all that time is no work of this moment.
    let was = s.state.runs["r1"].beat_active_ms;
    s.beat(0, 2_000);
    s.sleep(HOUR);
    assert_eq!(s.state.runs["r1"].beat_active_ms, was);
}

#[test]
fn a_working_helper_is_progress() {
    let mut s = sim().stage("build", 1).step("A");
    s.start();
    for _ in 0..12 {
        s.helpers(0, 0, 600);
        s.wait(5 * MIN);
    }
    assert!(s.kills().is_empty());
    s.helpers(0, 100, 100);
    s.wait(31 * MIN);
    assert_eq!(s.kills()[0].1, Why::NoProgress, "a helper that only lives is none");
}

#[test]
fn the_time_limit_of_a_run() {
    let mut s = sim().stage("build", 1).step("A");
    s.stage_more("build").limit_ms = HOUR;
    s.start();
    s.busy(HOUR + MIN);
    assert_eq!(s.kills()[0].1, Why::OverTime);
    assert_eq!(s.state.items["A"].tries, 1);
}

#[test]
fn sleep_and_clock_changes_stop_nobody() {
    let mut s = sim().stage("build", 1).step("A");
    s.start();
    s.sleep(9 * HOUR); // one tick, a large difference on both clocks
    s.set_wall(-(DAY as i64));
    s.set_wall(7 * DAY as i64);
    assert!(s.kills().is_empty() && s.state.items["A"].tries == 0);
}

#[test]
fn a_storm_of_failures_pauses_with_one_alert() {
    let mut s = sim().stage("build", 4).steps(["A", "B", "C", "D", "E"]);
    s.play_each(Outcome::Failed("no network".into()));
    assert!(matches!(s.state.engine, Engine::Paused { .. }));
    s.wait(HOUR);
    assert_eq!((s.alerts().len(), s.active().len()), (1, 0));
    s.control(ControlAct::Resume);
    s.tick();
    assert_eq!((&s.state.engine, s.active().len()), (&Engine::Running, 4));
}

#[test]
fn the_maker_does_not_check_its_own_step() {
    let mut s = sim().stage("build", 1).check("check", "build").step("A");
    s.play(Outcome::Good);
    let run = s.start();
    assert_eq!((run.role, run.item.as_deref(), run.resume.clone()), (Role::Checker, Some("A"), None));
    assert_ne!(Some(run.id), s.state.items["A"].maker_run, "a new run with no history of the first");
}

#[test]
fn pause_lets_runs_finish_and_stop_now_ends_them() {
    let mut s = sim().stage("build", 1).step("A").step("B");
    s.start();
    s.control(ControlAct::Pause);
    s.tick();
    assert!(s.kills().is_empty());
    s.play(Outcome::Good);
    assert!(s.active().is_empty() && s.waits("B").contains("paused"));
    s.control(ControlAct::Resume);
    assert_eq!(s.start().item.as_deref(), Some("B"));
    s.control(ControlAct::StopNow);
    s.wait(MIN);
    assert_eq!(s.kills().len(), 1);
    assert_eq!((s.kills()[0].1, s.state.items["B"].tries, s.active().len()), (Why::Stop, 0, 0));
}

#[test]
fn a_failed_check_goes_back_to_the_maker_as_a_try() {
    let mut s = sim().stage("build", 1).check("check", "build").step("A");
    s.start_with_session("c-1");
    s.play(Outcome::Good);
    s.play_report(Report { verdict: Some(false), line: "the edge is missing".into(), ..good() });
    let run = s.start();
    assert_eq!((run.role, run.again.clone(), run.resume.as_deref()), (Role::Maker, Some(Again::CheckFailed("the edge is missing".into())), Some("c-1")));
    assert_eq!(s.state.items["A"].tries, 1);
}

#[test]
fn flags_of_the_check_program_are_a_failed_check() {
    let mut s = sim().stage("build", 1).step("A");
    let run = s.start();
    s.facts.runs.insert(run.id, RunFact::Result(Outcome::Good, Some(good()), vec!["a test was deleted".into()]));
    s.tick();
    assert_eq!((s.start().again.clone(), s.state.items["A"].tries), (Some(Again::Flagged(vec!["a test was deleted".into()])), 1));
}

#[test]
fn a_run_with_no_report_is_a_crash_and_a_try() {
    let mut s = sim().stage("build", 1).step("A");
    let run = s.start();
    s.end(&run.id, Outcome::Good, None);
    s.tick();
    assert_eq!(s.state.items["A"].tries, 1);
}

#[test]
fn a_verdict_without_proof_is_none() {
    let mut s = sim().stage("build", 1).check("check", "build").step("A");
    s.play(Outcome::Good);
    s.play_report(Report { proof: vec![], ..good() });
    assert_eq!((s.start().role, s.state.items["A"].tries), (Role::Checker, 1));
}

#[test]
fn an_item_that_closed_or_lost_its_stage_ends_its_run() {
    let mut s = sim().stage("build", 1).stage("polish", 1).step("A").step("B");
    s.at_stage("B", "polish");
    s.tick();
    s.facts.items.retain(|i| i.id != "A");
    s.facts.file.base.stages.retain(|t| t.id != "polish");
    s.tick();
    let kills = s.kills();
    assert_eq!(kills.iter().map(|k| k.1).collect::<Vec<_>>(), [Why::Closed, Why::Closed]);
    s.tick();
    assert_eq!((s.start().item.as_deref(), s.state.items["B"].tries), (Some("B"), 0));
}

#[test]
fn removed_stage_moves_its_items_to_the_first_stage() {
    let mut s = sim().stage("build", 1).stage("polish", 1).step("A");
    s.at_stage("A", "polish");
    s.facts.file.base.stages.retain(|t| t.id != "polish");
    assert_eq!((s.start().stage.as_str(), s.state.items["A"].stage.as_str()), ("build", "build"));
}

#[test]
fn an_effect_is_sent_again_with_the_same_key() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.auto = false;
    s.play(Outcome::Good);
    let first = s.tick();
    assert_eq!((first.len(), s.tick()), (1, first));
    s.effect_done();
    assert_eq!(s.tick(), []);
    assert!(s.item("A").in_review);
}

#[test]
fn an_effect_that_can_never_be_done_is_told() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.auto = false;
    s.play(Outcome::Good);
    let key = s.state.outbox[0].key.clone();
    s.facts.refused.insert(key, "the todo is locked".into());
    s.tick();
    assert_eq!(s.alerts(), ["something could not be done: the todo is locked (\"A\")"]);
    assert!(s.waits("A").contains("locked"));
    assert!(s.active().is_empty());
}

#[test]
fn a_missed_loop_runs_once_after_repair() {
    let mut s = sim();
    s.add_loop("look", Some(HOUR));
    assert_eq!(s.started(), ["look"]);
    s.play(Outcome::Good);
    s.sleep(9 * HOUR);
    s.restart();
    assert_eq!(s.active().len(), 1);
    s.play(Outcome::Good);
    s.wait(10 * MIN);
    assert_eq!((s.active().len(), s.state.loops["look"].results.len()), (0, 2));
}

#[test]
fn a_loop_after_a_loop_waits_for_its_good_result() {
    let mut s = sim();
    s.add_loop("first", Some(HOUR));
    s.add_loop("second", Some(HOUR));
    s.loop_more("second").after = vec!["first".into()];
    assert_eq!(s.started(), ["first"]);
    s.play(failed());
    assert!(s.active().is_empty(), "a failure is no result");
    s.wait(HOUR);
    assert_eq!(s.started(), ["first"]);
    s.play(Outcome::Good);
    assert_eq!(s.started(), ["second"]);
}

#[test]
fn an_interrupted_program_loop_runs_once_more_and_not_three_times() {
    let mut s = sim();
    s.add_loop("look", Some(DAY));
    s.play(Outcome::Interrupted);
    assert_eq!(s.active().len(), 1, "once more");
    s.play(Outcome::Interrupted);
    assert_eq!(s.active().len(), 0);
    assert_eq!(s.state.loops["look"].results[0].word, LoopWord::Failed);
}

#[test]
fn many_runs_of_a_program_loop_push_no_other_run_out_of_the_list() {
    let mut s = sim();
    let ended = |role, agent: &str| RunRec { phase: Phase::Ended(Outcome::Good), role, agent: agent.into(), ..RunRec::default() };
    for n in 1..=3 {
        s.state.runs.insert(format!("r{n}"), ended(Role::Maker, "w"));
        s.state.runs.insert(format!("r{}", n + 3), ended(Role::Loop, "w"));
    }
    for n in 7..=206 {
        s.state.runs.insert(format!("r{n}"), ended(Role::Loop, ""));
    }
    s.state.next_run = 207;
    s.tick();
    let left: Vec<u64> = s.state.runs.keys().filter_map(|id| id[1..].parse().ok()).collect::<std::collections::BTreeSet<u64>>().into_iter().collect();
    assert_eq!(left, (1..=6).chain(157..=206).collect::<Vec<_>>());
}

#[test]
fn a_loop_of_an_agent_waits_for_its_limit() {
    let mut s = sim();
    s.add_loop("look", Some(DAY)).run = LoopRun::Agent { agent: "w".into(), prompt: "look.md".into() };
    s.play(limit());
    assert!(s.active().is_empty() && s.state.due.contains_key("look"));
    s.probe_works();
    assert_eq!(s.start().loop_id.as_deref(), Some("look"));
}

#[test]
fn freedom_1_makes_proposals_only() {
    for (freedom, proposes) in [(0, true), (1, true), (2, false)] {
        let mut s = sim();
        s.add_loop("look", Some(DAY));
        s.state.loops.entry("look".into()).or_default().freedom = freedom;
        let steps = vec![PlannedStep { title: "A line is not straight".into(), ..PlannedStep::default() }];
        s.play_report(Report { result: Word::Found, steps, ..Report::default() });
        let made = s.effects_with("r1:steps");
        assert!(matches!(&made[0].1, What::Steps { propose, by, .. } if *propose == proposes && by == "look"));
    }
}

#[test]
fn what_people_do_with_loops() {
    let mut s = sim();
    s.add_loop("look", Some(HOUR));
    s.loop_act("look", LoopAct::Pause);
    s.wait(2 * HOUR);
    assert!(s.active().is_empty());
    s.loop_act("look", LoopAct::Run);
    assert_eq!(s.started(), ["look"], "a person can start a paused loop");
    s.play(Outcome::Good);
    s.loop_act("look", LoopAct::Up);
    s.tick();
    assert_eq!(s.state.loops["look"].freedom, 2);
    s.loop_act("look", LoopAct::Retire);
    s.tick();
    s.loop_act("look", LoopAct::Resume);
    s.wait(3 * HOUR);
    assert!(s.active().is_empty());
}

#[test]
fn findings_share_rounds_down_but_one_may_run_when_nothing_else_is_ready() {
    let mut s = sim().stage("build", 9).finding("F1").finding("F2").finding("F3").step("G");
    s.facts.file.base.limits.findings_share = 0.25;
    assert_eq!(s.started(), ["G", "F1", "F2"]);
    assert_eq!(s.waits("F3"), "findings have their share of the places");
    let mut small = sim().stage("build", 2).finding("F1").finding("F2");
    assert_eq!(small.started(), ["F1"]);
}

#[test]
fn a_person_puts_things_in_order() {
    let mut s = sim().stage("build", 1).step("A").step("B");
    s.queue_act("A", QueueAct::Aside { why: "later".into() });
    assert_eq!(s.start().item.as_deref(), Some("B"));
    assert_eq!(s.waits("A"), "it is put aside: later");
    s.play(Outcome::Good);
    s.queue_act("A", QueueAct::Release);
    assert_eq!(s.start().item.as_deref(), Some("A"));
}

#[test]
fn stages_come_one_after_the_other() {
    let mut s = sim().stage("build", 1).check("check", "build").stage("polish", 1).step("A");
    let mut seen = Vec::new();
    for _ in 0..3 {
        seen.push(s.start().stage.clone());
        s.play(Outcome::Good);
    }
    assert_eq!(seen, ["build", "check", "polish"]);
    assert!(s.item("A").in_review && s.active().is_empty());
}

#[test]
fn an_exclusive_kind_goes_to_its_stage_only() {
    let mut s = sim().stage("build", 1).stage("release", 1).step("A").step("M");
    s.facts.file.more.roles.insert("merge".into(), "release".into());
    s.item("M").kind = "merge".into();
    s.tick();
    assert_eq!((s.started_at("build"), s.started_at("release")), (vec!["A".to_owned()], vec!["M".to_owned()]));
    for id in s.active() {
        s.end(&id, Outcome::Good, Some(good()));
    }
    s.tick();
    assert!(s.item("A").in_review && s.active().is_empty(), "a normal step does not go through the merge stage");
}

#[test]
fn a_step_that_names_its_stage_is_done_there_only() {
    let mut s = sim().stage("draw", 1).stage("polish", 1).stage("ship", 1).check("look", "draw").step("A").step("B").step("C").step("D");
    s.facts.file.more.roles.insert("merge".into(), "ship".into());
    s.item("B").stage = Some("polish".into());
    (s.item("C").stage, s.item("C").kind) = (Some("polish".into()), "merge".into());
    s.item("D").stage = Some("look".into());
    s.tick();
    assert_eq!((s.started_at("draw"), s.started_at("polish")), (vec!["A".to_owned()], vec!["B".to_owned()]));
    assert_eq!(s.started_at("ship"), ["C"], "the file's stage for a kind comes first");
    assert!(s.started_at("look").is_empty(), "a check is no place for work");
    let polish = s.active().into_iter().find(|id| s.state.runs[id].stage == "polish").unwrap();
    s.end(&polish, Outcome::Good, Some(good()));
    s.tick();
    assert!(s.item("B").in_review, "it does not go through the other stages");
}

#[test]
fn a_message_of_the_owner_is_no_yes_to_a_new_feature() {
    let asked = |by_message: bool, owner: bool| {
        let mut s = sim().stage("build", 1).step("A");
        (s.item("A").owner, s.item("A").by_message) = (owner, by_message);
        s.state.items.entry("A".into()).or_default().hint.new_feature = true;
        s.tick();
        s.asks()
    };
    assert_eq!(asked(true, true), ["Start this? A"]);
    assert!(asked(false, true).is_empty(), "a request of a window asked for it");
    assert_eq!(asked(false, false), ["Start this? A"]);
}

#[test]
fn what_needs_an_answer_asks_before_it_starts() {
    let mut s = sim().stage("build", 1).step("A");
    s.tick();
    let mut s2 = sim().stage("build", 1).step("A");
    s2.item("A").lane = Some(Lane::Ask);
    s2.tick();
    assert_eq!((s.active().len(), s2.active().len()), (1, 0));
    assert_eq!(s2.asks(), ["Start this? A"]);
    s2.answer(None, "only the left side");
    assert_eq!(s2.start().role, Role::Planner, "words are not a yes");
    s2.plan(&[]);
    s2.tick();
    s2.answer(Some(0), "");
    assert_eq!(s2.start().item.as_deref(), Some("A"));
}

#[test]
fn finished_work_that_a_person_must_accept() {
    let mut s = sim().stage("build", 1).step("A");
    s.play_report(Report { hint: super::lanes::LaneHint { money: true, ..Default::default() }, ..good() });
    assert_eq!(s.asks(), ["A: is this right?"]);
    assert_eq!(s.waits("A"), "it waits for your verdict");
    s.answer(Some(1), "too small");
    // "Not right" is not a yes to spend money once more.
    s.tick();
    assert_eq!((s.asks(), s.active().len()), (vec!["Start this? A".to_owned()], 0));
    s.answer(Some(0), "");
    assert_eq!(s.start().again, Some(Again::CheckFailed("a person says: too small".into())));
    // The yes was for exactly this: its end is no second question.
    s.play_report(good());
    s.tick();
    assert!(!s.has("A") && s.asks().is_empty());
}

#[test]
fn a_thousand_released_steps_do_not_start_at_once() {
    let ids: Vec<String> = (0..1_000).map(|n| format!("S{n:04}")).collect();
    let mut s = ids.iter().fold(sim().stage("build", 3), |s, id| s.step(id));
    for id in &ids {
        s.item(id).lane = (id == "S0000").then_some(Lane::Ask);
    }
    s.act(Act::QueueMany { items: ids.clone(), act: QueueAct::Hold { why: "old".into(), until_ms: None } });
    s.tick();
    // The act comes with the first look, before anything starts.
    assert_eq!((s.active().len(), s.asks().len()), (0, 0));
    s.act(Act::QueueMany { items: ids.clone(), act: QueueAct::Release });
    for _ in 0..5 {
        s.tick();
        assert!(s.active().len() <= 3, "the places of the stage stay");
    }
    assert_eq!(s.active().len(), 3);
    assert!(s.state.items.values().all(|rec| rec.hold.is_none()));
    // A release is no yes.
    assert_eq!(s.asks(), ["Start this? S0000"]);
    assert!(!s.active().iter().any(|id| s.state.runs[id].item.as_deref() == Some("S0000")));
}

#[test]
fn many_steps_keep_their_order_at_the_front() {
    let mut s = sim().stage("build", 1).steps(["A", "B", "C", "D"]);
    s.act(Act::QueueMany { items: vec!["D".into(), "C".into(), "gone".into()], act: QueueAct::First });
    s.tick();
    assert!(!s.state.items.contains_key("gone"));
    assert_eq!(s.order(), ["C", "D", "A", "B"]);
}

#[test]
fn lead_claim_stops_matching_workers_and_loops_until_release_even_after_restart() {
    let mut s = sim().no_planner().stage("build", 1).stage("write", 1).resource("rig").resource("screen").steps(["A", "B"]);
    s.stage_more("build").uses = vec!["rig".into()];
    s.at_stage("B", "write");
    s.add_loop("preview", Some(MIN));
    s.loop_more("preview").uses = vec!["screen".into()];
    s.tick();
    s.tick();
    let users: Vec<_> = s.active().into_iter().filter(|id| !s.state.runs[id].uses.is_empty()).collect();
    assert_eq!(users.len(), 2);
    s.control(ControlAct::ClaimNow { resources: vec!["rig".into(), "screen".into()] });
    let actions = s.tick();
    for id in &users { assert!(actions.contains(&Action::Kill(id.clone(), Why::Stop)), "{actions:?}"); }
    assert_eq!(actions.iter().filter(|a| matches!(a, Action::Kill(..))).count(), 2);
    assert!(s.active().iter().any(|id| s.state.runs[id].item.as_deref() == Some("B") && s.state.runs[id].kill.is_none()));
    s.restart();
    s.move_clock(30 * DAY);
    s.tick();
    for resource in ["rig", "screen"] { assert_eq!(s.state.resources[resource].owner_until_ms, Some(u64::MAX)); }
    assert!(s.active().iter().all(|id| s.state.runs[id].uses.is_empty()));
    s.control(ControlAct::Release { resource: "rig".into() });
    s.tick();
    assert_eq!(s.state.resources["rig"].owner_until_ms, None);
    assert_eq!(s.state.resources["screen"].owner_until_ms, Some(u64::MAX));
}

#[test]
fn a_claim_that_gets_longer_began_at_its_begin() {
    let mut s = sim().stage("build", 1).resource("phone");
    let claim = |s: &mut Sim, ms: u64| {
        let until_ms = s.clock.wall_ms + ms;
        s.control(ControlAct::Claim { resource: "phone".into(), until_ms });
        s.tick();
        s.state.resources["phone"].owner_since_ms.unwrap()
    };
    let first = claim(&mut s, HOUR);
    s.move_clock(MIN);
    assert_eq!(claim(&mut s, 2 * HOUR), first);
    s.move_clock(3 * HOUR);
    assert!(claim(&mut s, HOUR) > first, "the first one was over");
    s.control(ControlAct::Release { resource: "phone".into() });
    s.tick();
    assert_eq!(s.state.resources["phone"].owner_since_ms, None);
}

#[test]
fn an_ask_that_got_lost_is_asked_again() {
    let mut s = sim().stage("build", 1).step("A");
    s.item("A").lane = Some(Lane::Ask);
    s.tick();
    s.facts.asks.list.clear();
    s.tick();
    s.tick();
    assert_eq!(s.asks(), ["Start this? A"]);
    s.answer(Some(0), "");
    assert_eq!(s.start().item.as_deref(), Some("A"));
}

#[test]
fn only_a_person_who_accepts_closes_work_as_a_person() {
    // The todo book takes `accepted:` as the person's own act.
    let mut s = sim().no_planner().stage("build", 1).steps(["A", "B"]);
    s.play_report(Report { hint: super::lanes::LaneHint { money: true, ..Default::default() }, ..good() });
    s.tick();
    assert_eq!(s.asks(), ["A: is this right?"]);
    assert!(s.effects_with("accepted:").is_empty());
    s.answer(Some(0), "");
    s.tick();
    assert_eq!((s.effects_with("accepted:A").len(), s.has("A")), (1, false));
    s.play_report(good());
    s.tick();
    assert!(s.effects_with("accepted:B").is_empty());
}

#[test]
fn a_closed_item_takes_its_ask_back() {
    let mut s = sim().stage("build", 1).step("A");
    s.item("A").lane = Some(Lane::Ask);
    s.tick();
    s.facts.items.clear();
    s.tick();
    assert!(s.asks().is_empty() && s.state.asked.is_empty());
}

#[test]
fn partial_work_ends_too() {
    let mut s = sim().stage("build", 1).step("A");
    for _ in 0..3 {
        s.play_report(Report { result: Word::Partial, line: "a bit".into(), ..Report::default() });
    }
    assert_eq!(s.state.items["A"].tries, 1);
    assert_eq!(s.start().again, Some(Again::Failed("it is still not finished: a bit".into())));
}

#[test]
fn what_is_blocked_goes_to_the_planner_then_to_the_owner() {
    let mut s = sim().stage("build", 1).step("A");
    let blocked = Report { result: Word::Blocked, line: "no key".into(), ..Report::default() };
    s.play_report(blocked.clone());
    assert_eq!(s.start().whys, [PlanWhy::Blocked("A".into())]);
    s.plan(&[]);
    s.play_report(blocked);
    assert_eq!(s.asks(), ["A is blocked"]);
}

// ----- live mode, care, continuing and approvals

#[test]
fn live_mode() {
    let mut s = sim().stage("build", 1).long_stage("bench", 1).resource("screen").step("A").step("B");
    s.item("B").kind = "bench".into();
    s.facts.file.more.roles.insert("bench".into(), "bench".into());
    s.queue_act("B", QueueAct::Hold { why: String::new(), until_ms: None });
    s.start(); // A runs
    s.live_request("L");
    s.queue_act("B", QueueAct::Release);
    assert_eq!(s.started(), ["L"], "one more place for the owner; long work waits");
    assert_eq!(s.waits("B"), "long work waits while you are here");
    s.busy(45 * MIN);
    assert!(s.state.live.is_none());
    assert_eq!(s.effects_with("live:").len(), 1, "one clean-up step");
    s.restart();
    assert_eq!(s.effects_with("live:").len(), 1, "and not a second one");
}

#[test]
fn live_mode_limits() {
    let mut s = sim().stage("build", 1).resource("screen").step("A");
    s.stage_more("build").uses = vec!["screen".into()];
    s.start();
    s.live_request("L");
    assert_eq!(s.started(), Vec::<String>::new(), "never a second user of the screen");
    s.guard_floor_urgent("disk", "cleanup");
    assert_eq!(s.started(), ["cleanup"], "an urgent repair is never stopped");
    let mut agent = sim().stage("build", 1);
    agent.live_request("X");
    agent.item("X").owner = false;
    agent.tick();
    assert!(agent.state.live.is_none(), "items of agents do not start it");
}

#[test]
fn a_word_ends_live_mode() {
    let mut s = sim().stage("build", 1).live("L");
    s.tick();
    assert!(s.state.live.is_some());
    s.control(ControlAct::EndLive);
    s.tick();
    s.tick();
    assert!(s.state.live.is_none(), "the same request does not start it again");
}

#[test]
fn live_time_does_not_run_while_the_computer_sleeps() {
    let mut s = sim().stage("build", 1).live("L");
    s.tick();
    s.sleep(9 * HOUR);
    assert!(s.state.live.is_some());
}

#[test]
fn an_interrupted_conversation_continues() {
    let mut s = sim().stage("build", 1).step("A");
    s.start_with_session("c-1");
    s.play(Outcome::Interrupted);
    let run = s.start();
    assert_eq!((run.resume.as_deref(), run.again.clone()), (Some("c-1"), Some(Again::Interrupted("the computer or the runner stopped".into()))));
    s.play_after(30 * SECOND, Outcome::Crashed("no such conversation".into()));
    assert_eq!((s.start().resume.clone(), s.state.items["A"].tries), (None, 0), "fresh, and not a try, one time");
}

#[test]
fn a_standing_approval_is_logged_before_the_run() {
    let mut s = sim().no_planner().stage("release", 1).step("A").approve(push("origin", "main"));
    s.state.items.entry("A".into()).or_default().hint.action = Some(push("origin", "main"));
    assert_eq!(s.tick_kinds(), ["StandingLog"]);
    s.effect_done();
    assert_eq!(s.tick_kinds(), ["Start"]);
    let mut report = good();
    report.hint.action = Some(push("origin", "other"));
    s.play_report(report);
    s.effect_done();
    s.tick();
    assert!(s.standing_ended() && s.alerts().len() == 1);
    assert_eq!(s.facts.standing[0].used[0].outcome, Some(false));
}

/// A push with a standing approval that is done, and does not say where; and
/// another step that wants the same push.
fn place_unsaid() -> Sim {
    let mut s = sim().no_planner().stage("release", 1).step("A").step("B").approve(push("origin", "main"));
    s.auto = true;
    for id in ["A", "B"] {
        s.state.items.entry(id.into()).or_default().hint.action = Some(push("origin", "main"));
    }
    s.wait(MIN);
    let run = s.start();
    assert!(run.standing.is_some());
    s.end(&run.id, Outcome::Good, Some(good()));
    s.wait(10 * MIN);
    s
}

#[test]
fn a_place_that_is_not_said_asks_one_time_and_the_approval_stays() {
    let mut s = place_unsaid();
    assert_eq!((s.asks(), s.active().len()), (vec!["Did it push main to origin?".to_owned()], 0));
    assert!(s.facts.standing[0].active(s.clock.wall_ms) && !s.standing_ended() && s.alerts().is_empty());
    assert!(s.waits("B").contains("until you say where the run"), "{}", s.waits("B"));
    let ask = s.facts.asks.list.last().unwrap().clone();
    assert!(ask.new.reason.contains("does not say where") && ask.new.reason.contains("push main to origin"), "{}", ask.new.reason);
    // A state that is lost or older knows it from the approval.
    s.state = serde_json::from_value(serde_json::to_value(&s.state).unwrap()).unwrap();
    s.answer(Some(0), "");
    s.wait(MIN);
    assert_eq!((s.asks().len(), s.active().len(), s.facts.standing[0].used[0].outcome), (0, 1, Some(true)), "the next one starts by itself");
    let run = s.start();
    assert!(run.standing.is_some() && run.item.as_deref() == Some("B"));
    s.end(&run.id, Outcome::Good, Some(Report { hint: super::lanes::LaneHint { action: Some(push("origin", "main")), ..good().hint }, ..good() }));
    s.wait(10 * MIN);
    assert_eq!((s.asks().len(), s.facts.standing[0].ended_ms), (0, None), "it said where");
}

#[test]
fn only_the_person_or_another_place_ends_the_approval() {
    let mut s = place_unsaid();
    // Words without a choice say nothing about the place.
    s.answer(None, "all is well");
    s.wait(MIN);
    assert_eq!((s.asks().len(), s.active().len(), s.standing_ended()), (1, 0, false));
    s.answer(Some(1), "");
    s.wait(MIN);
    assert!(s.standing_ended() && s.facts.standing[0].ended_why.contains("you said that the run"), "{:?}", s.facts.standing[0]);
    assert_eq!(s.asks(), ["Start this? B"], "without an approval it asks");
}

#[test]
fn an_answer_about_the_place_can_be_taken_back() {
    let mut s = place_unsaid();
    s.answer(Some(0), "");
    let id = s.facts.asks.list.iter().find(|a| a.new.title.starts_with("Did it")).unwrap().id.clone();
    s.wait(MIN);
    s.facts.asks.reopen(&id, &crate::todos::Actor::human()).unwrap();
    s.wait(MIN);
    assert_eq!((s.asks(), s.facts.standing[0].unsaid().is_some()), (vec!["Did it push main to origin?".to_owned()], true));
}

#[test]
fn a_lost_state_asks_about_the_place_again() {
    let mut s = place_unsaid();
    s.lose_all_but_files(KeeperState::default());
    s.restart();
    s.wait(MIN);
    assert_eq!(s.asks().iter().filter(|ask| ask.starts_with("Did it push")).count(), 1, "{:?}", s.asks());
    assert!(!s.active().iter().any(|id| s.state.runs[id].standing.is_some()));
}

/// A night of merges, one after the other, with one standing approval. What
/// each report says of its place, and what the run that looks for it says.
/// The owner sleeps. How many ran, and the world.
fn night(places: &[Option<super::standing::StandingAction>], look: Option<super::standing::StandingAction>, proven: bool) -> (usize, Sim) {
    let main = push("origin", "main");
    let mut s = sim().stage("release", 1).approve(main.clone());
    s.auto = true;
    for n in 0..places.len() {
        let id = format!("M{n}");
        s.add(&id, ItemClass::Goal);
        s.state.items.entry(id).or_default().hint.action = Some(main.clone());
    }
    let mut ran = 0;
    for _ in 0..400 {
        s.wait(MIN);
        for id in s.active() {
            let run = s.state.runs[&id].clone();
            let hint = |action| super::lanes::LaneHint { action, ..good().hint };
            let report = match run.role {
                Role::Maker => {
                    assert!(run.standing.is_some());
                    ran += 1;
                    Report { hint: hint(places[ran - 1].clone()), ..good() }
                }
                Role::Planner if matches!(run.whys[0], PlanWhy::Place(_)) => {
                    assert!(super::told::only_answers(&run) && run.item.is_none(), "it reads, and starts nothing");
                    Report { hint: hint(look.clone()), line: "I looked".into(), proof: if proven { good().proof } else { vec![] }, ..good() }
                }
                _ => Report { result: Word::Done, line: "nothing to plan".into(), ..Report::default() },
            };
            s.end(&id, Outcome::Good, Some(report));
        }
    }
    (ran, s)
}

#[test]
fn a_forgotten_place_does_not_stop_the_night() {
    let main = push("origin", "main");
    let mut places = vec![Some(main.clone()); 10];
    places[3] = None;
    let (ran, s) = night(&places, Some(main), true);
    assert_eq!((ran, s.asks().len(), s.standing_ended()), (10, 0, false), "{:?}", s.asks());
    let said: Vec<&super::standing::Use> = s.facts.standing[0].used.iter().filter(|used| !used.said_by.is_empty()).collect();
    assert_eq!((said.len(), said[0].outcome), (1, Some(true)), "and it is known who said it");
}

#[test]
fn a_place_that_nobody_can_show_waits_for_the_owner() {
    let main = push("origin", "main");
    let mut places = vec![Some(main.clone()); 10];
    places[3] = None;
    for (look, proven, says) in [(None, true, "I looked"), (Some(push("origin", "other")), true, "push other to origin"), (Some(main.clone()), false, "I looked")] {
        let (ran, s) = night(&places, look.clone(), proven);
        assert_eq!((ran, s.asks(), s.standing_ended()), (4, vec!["Did it push main to origin?".to_owned()], false), "{look:?}");
        let reason = &s.facts.asks.list.last().unwrap().new.reason;
        assert!(reason.contains(says), "{reason}");
    }
}

#[test]
fn a_really_different_place_stops_the_night() {
    let main = push("origin", "main");
    let mut places = vec![Some(main.clone()); 10];
    places[3] = Some(push("origin", "other"));
    let (ran, s) = night(&places, Some(main), true);
    assert_eq!((ran, s.standing_ended()), (4, true));
    assert!(s.facts.standing[0].ended_why.contains("push other to origin") && !s.asks().is_empty());
}

#[test]
fn what_a_user_sees_is_looked_at_one_time_also_after_a_yes() {
    let main = push("origin", "main");
    // (what the merge says, the step before was looked at, looks)
    for (visible, before, looks) in [(Some(true), false, 1), (None, false, 1), (Some(false), false, 0), (Some(true), true, 0), (None, true, 0)] {
        let mut s = sim().no_planner().stage("release", 1).approve(main.clone());
        s.auto = true;
        if before {
            s.add("P", ItemClass::Goal);
            let run = s.start();
            s.end(&run.id, Outcome::Good, Some(good()));
            s.wait(MIN);
        }
        let looked = |s: &Sim, id: &str| s.effects.iter().filter(|(_, what)| matches!(what, What::Todo(ops) if ops.iter().any(|op| matches!(op, crate::todos::TodoOp::Submit { id: of, .. } if of == id)))).count();
        assert_eq!(looked(&s, "P"), usize::from(before));
        s.add("M", ItemClass::Goal).needs = if before { vec![("P".into(), NeedState::Done)] } else { vec![] };
        s.state.items.entry("M".into()).or_default().hint.action = Some(main.clone());
        s.wait(MIN);
        let id = s.active()[0].clone();
        s.end(&id, Outcome::Good, Some(Report { hint: super::lanes::LaneHint { visible, action: Some(main.clone()), ..good().hint }, ..good() }));
        s.wait(MIN);
        assert_eq!((looked(&s, "M"), s.asks().len()), (looks, 0), "{visible:?} {before}");
    }
}

/// Finished and checked work: what becomes of it, "closed" or "look".
fn end_of(change: impl Fn(&mut Sim), maker: Option<bool>, checker: Option<bool>) -> &'static str {
    let mut s = sim().no_planner().stage("build", 1).stage("check", 1).step("A");
    s.facts.file.base.stages[1].checks = Some("build".into());
    change(&mut s);
    for visible in [maker, checker] {
        let run = s.start();
        s.end(&run.id, Outcome::Good, Some(Report { hint: super::lanes::LaneHint { visible, ..good().hint }, ..good() }));
        s.tick();
    }
    s.wait(MIN);
    assert!(s.asks().is_empty(), "{:?}", s.asks());
    let of = |op: &crate::todos::TodoOp| match op {
        crate::todos::TodoOp::Submit { .. } => Some("look"),
        crate::todos::TodoOp::Done { .. } => Some("closed"),
        _ => None,
    };
    s.effects.iter().filter_map(|(_, what)| if let What::Todo(ops) = what { ops.iter().find_map(of) } else { None }).next_back().expect("it is finished")
}

#[test]
fn only_what_no_user_sees_closes_without_a_look() {
    assert_eq!(end_of(|_| {}, Some(false), Some(false)), "closed");
    for (maker, checker) in [(None, Some(false)), (Some(false), None), (Some(true), Some(false)), (Some(false), Some(true)), (None, None)] {
        assert_eq!(end_of(|_| {}, maker, checker), "look", "{maker:?} {checker:?}");
        // Also when the worker suggests that nobody looks.
        assert_eq!(end_of(|s| s.state.items.entry("A".into()).or_default().suggested = Some(Lane::Do), maker, checker), "look");
    }
    // The worker wants a look; and the owner asked for exactly this.
    assert_eq!(end_of(|s| s.state.items.entry("A".into()).or_default().suggested = Some(Lane::Show), Some(false), Some(false)), "look");
    assert_eq!(end_of(|s| s.item("A").owner = true, Some(false), Some(false)), "look");
    // The Planner made it for the owner's own work: nobody asked for it by name.
    let planned = |s: &mut Sim| {
        s.state.items.entry("A".into()).or_default();
        (s.item("A").owner, s.item("A").made_by) = (true, "r1:steps#1".into());
    };
    assert_eq!(end_of(planned, Some(false), Some(false)), "closed");
    // The owner said that this kind of work needs no look.
    let learned = |s: &mut Sim| {
        s.state.items.entry("A".into()).or_default().hint.kind = "paint".into();
        s.state.learned.kinds.insert("paint".into(), super::lanes::KindRec { lanes: vec![Lane::Do], ..Default::default() });
    };
    assert_eq!(end_of(learned, None, None), "closed");
}

/// What the page reads: the word of the last work, and a "yes" of the checker.
#[test]
fn an_older_no_is_not_the_word_of_the_new_work() {
    let run = |s: &mut Sim, visible| {
        let run = s.start();
        s.end(&run.id, Outcome::Good, Some(Report { hint: super::lanes::LaneHint { visible, ..good().hint }, ..good() }));
        s.tick();
    };
    let mut s = sim().no_planner().stage("build", 1).check("check", "build").step("A");
    run(&mut s, Some(false));
    run(&mut s, None);
    assert_eq!(s.state.items["A"].hint.visible, Some(false), "only the worker says it");
    let mut s = sim().no_planner().stage("build", 1).check("check", "build").step("A");
    run(&mut s, Some(false));
    run(&mut s, Some(true));
    assert_eq!(s.state.items["A"].hint.visible, Some(true));
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.state.items.entry("A".into()).or_default().hint.visible = Some(false);
    run(&mut s, None);
    assert_eq!(s.state.items["A"].hint.visible, None, "the Planner's word before the work");
}

#[test]
fn a_push_without_an_approval_asks() {
    let mut s = sim().stage("release", 1).step("A").approve(push("origin", "main"));
    s.auto = true;
    s.state.items.entry("A".into()).or_default().hint.action = Some(push("origin", "next"));
    s.tick();
    s.tick();
    assert_eq!((s.asks(), s.active().len()), (vec!["Start this? A".to_owned()], 0));
}

#[test]
fn the_care_place_is_outside_the_limits_and_only_for_care() {
    let mut s = sim().stage("build", 1).step("G").step("H");
    s.start();
    s.add("C", ItemClass::Care);
    s.guard_floor_urgent("disk", "cleanup");
    let started = s.started();
    assert_eq!(started, ["cleanup"], "one care run at a time: the loop of the guard first");
    s.play(Outcome::Good);
    let ids = s.active();
    assert!(ids.iter().any(|id| s.state.runs[id].item.as_deref() == Some("C")));
    assert!(s.waits("H").contains("floor"), "{}", s.waits("H"));
}

#[test]
fn an_away_default_goes_through_the_outbox_once() {
    let mut s = sim();
    let new = NewAsk { kind: crate::works::AskKind::Decide, title: "Blue or green?".into(), choices: vec!["Blue".into(), "Green".into()], default_choice: Some(1), default_after_ms: HOUR, undo: true, ..NewAsk::default() };
    let id = s.facts.asks.add(new, &crate::todos::Actor::bot("w"), &s.clock).unwrap();
    s.auto = false;
    s.wait(50 * MIN);
    s.sleep(5 * HOUR);
    assert!(s.effects_with("taken:").is_empty(), "sleep is not the owner's time");
    s.wait(15 * MIN);
    assert_eq!(s.effects_with("taken:").len(), 1);
    s.effect_done();
    s.wait(HOUR);
    assert_eq!(s.effects_with("taken:").len(), 1);
    assert!(s.facts.asks.get(&id).unwrap().answer.as_ref().unwrap().taken);
}

#[test]
fn tell_the_sender_the_time_in_a_usage_pause() {
    let mut s = sim().stage("build", 1).request("R");
    s.play(limit());
    s.wait(10 * MIN);
    assert_eq!(s.effects_with("tell:").len(), 1);
    assert!(matches!(&s.effects_with("tell:")[0].1, What::TellSender { item, text } if item == "R" && text.contains("2027-01-15 08:3")), "{:?}", s.effects_with("tell:"));
    s.probe_works();
    s.play(limit());
    s.tick();
    assert_eq!(s.effects_with("tell:").len(), 2, "once for each time that it stops");
}

#[test]
fn a_replayed_decision_cannot_give_two_alerts_the_same_key() {
    let s = sim();
    // Seed 1963: after losing the last state, the same sequence number can
    // come back with a different count of Planner failures.
    let key = |count| {
        let mut core = super::decide::Core::new(&s.state, &s.facts, &s.clock);
        core.alert("planner", AlertKind::Wrong, format!("the Planner failed {count} times"));
        core.s.outbox[0].key.clone()
    };
    assert_eq!(key(4), key(4));
    assert_ne!(key(4), key(3));
}

#[test]
fn alerts_fold_and_repeat_after_their_time() {
    let mut s = sim();
    s.facts.file.more.guards.push(GuardSpec { id: "disk".into(), floor: 10.0, ..GuardSpec::default() });
    s.facts.guards.insert("disk".into(), Some(5.0));
    s.wait(3 * HOUR);
    assert_eq!(s.alerts().len(), 1);
    s.wait(2 * HOUR);
    assert_eq!(s.alerts().len(), 2, "again after 4 hours");
    s.set_wall(-(DAY as i64));
    s.wait(5 * HOUR);
    assert_eq!(s.alerts().len(), 3, "a clock that goes back does not make it silent");
    assert_eq!(s.state.alerts["guard:disk"].kind, AlertKind::Guard);
}

#[test]
fn emergency_starts_nothing_also_after_a_restart() {
    let mut s = sim().stage("build", 1).step("A").step("B");
    s.start();
    s.facts.stop = Stop::Emergency;
    s.tick();
    assert_eq!(s.kills()[0].1, Why::Emergency);
    s.facts.stop = Stop::No;
    s.restart();
    s.wait(HOUR);
    assert!(s.active().is_empty() && s.state.emergency, "the file is gone, and it still holds");
    s.control(ControlAct::Resume);
    s.wait(MIN);
    assert!(s.active().is_empty());
    s.control(ControlAct::EndEmergency);
    assert_eq!(s.start().item.as_deref(), Some("A"));
}

#[test]
fn an_agent_ends_no_emergency_and_resumes_nothing() {
    let mut s = sim().stage("build", 1).step("A");
    s.facts.stop = Stop::Emergency;
    s.tick();
    s.facts.stop = Stop::No;
    s.control(ControlAct::EndEmergency);
    s.facts.acts[0].by = crate::todos::Actor::agent("s-1", "worker");
    s.tick();
    assert!(s.state.emergency);
}

#[test]
fn handed_over_starts_nothing() {
    let mut s = sim().stage("build", 1).step("A");
    s.unit("R", Level::Request);
    s.add_loop("look", Some(HOUR));
    s.state.engine = Engine::HandedOver { to: "another engine".into(), since_ms: 1 };
    s.control(ControlAct::Resume);
    s.wait(3 * HOUR);
    assert!(s.active().is_empty() && s.waits("A").contains("another engine"));
}

// ----- repair

#[test]
fn unclaimed_is_voided_and_queued() {
    let mut s = sim().stage("build", 1).step("A");
    s.tick();
    s.facts.runs.insert("r1".into(), RunFact::Void);
    s.restart();
    assert_eq!((s.active(), s.state.items["A"].tries, s.state.items["A"].interrupted), (vec!["r2".to_owned()], 0, 0));
}

#[test]
fn a_runner_that_does_not_come_is_started_again() {
    let mut s = sim().stage("build", 1).step("A");
    s.tick();
    s.facts.runs.insert("r1".into(), RunFact::Unclaimed);
    s.wait(20 * SECOND);
    s.move_clock(5 * SECOND);
    let mut again = 0;
    for _ in 0..20 {
        again += s.tick().iter().filter(|a| **a == Action::Start("r1".into())).count();
    }
    assert_eq!((again, s.active().len()), (1, 1));
}

#[test]
fn live_is_adopted() {
    let mut s = sim().stage("build", 1).step("A");
    s.start();
    s.restart();
    s.wait(MIN);
    assert_eq!((s.active(), s.kills().len()), (vec!["r1".to_owned()], 0));
}

#[test]
fn dead_without_result_is_interrupted() {
    let mut s = sim().stage("build", 1).step("A");
    s.start();
    s.tick();
    s.facts.runs.insert("r1".into(), RunFact::Dead);
    s.restart();
    assert_eq!((s.state.runs["r1"].phase.clone(), s.state.items["A"].tries, s.active().len()), (Phase::Ended(Outcome::Interrupted), 0, 1));
}

#[test]
fn a_result_from_the_time_without_a_service_is_used() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.start();
    s.end("r1", Outcome::Good, Some(good()));
    s.restart();
    assert!(s.item("A").in_review && s.active().is_empty());
}

#[test]
fn a_run_folder_that_the_state_does_not_know_is_killed_if_live_and_else_left() {
    let mut s = sim().stage("build", 1).step("A");
    s.facts.runs.insert("r7".into(), RunFact::Live(Default::default()));
    s.facts.runs.insert("r8".into(), RunFact::Dead);
    let actions = s.tick();
    assert_eq!(actions, [Action::Kill("r7".into(), Why::Unknown), Action::Start("r9".into())], "and its number is not used again");
}

#[test]
fn resources_of_dead_runs_are_free() {
    let mut s = sim().stage("build", 1).resource("screen").step("A");
    s.stage_more("build").uses = vec!["screen".into()];
    s.state.resources.entry("screen".into()).or_default().run = Some("r3".into());
    assert_eq!(s.start().item.as_deref(), Some("A"));
}

#[test]
fn repair_twice_is_repair_once() {
    let mut s = sim().stage("build", 2).step("A").step("B");
    s.start();
    s.facts.runs.insert("r1".into(), RunFact::Dead);
    let (one, _) = super::repair::repair(&s.state, &s.facts, &s.clock);
    let (two, actions) = super::repair::repair(&one, &s.facts, &s.clock);
    assert_eq!(super::state::KeeperState { seq: one.seq, ..two }, one);
    assert!(actions.is_empty());
}

#[test]
fn a_state_of_a_newer_version_is_not_touched() {
    let mut s = sim().stage("build", 1).step("A");
    s.state.version = super::state::STATE_VERSION + 1;
    let before = s.state.clone();
    assert_eq!(s.tick(), []);
    assert_eq!(s.state, before);
}

// ----- the Planner

/// The reasons of the Planner's run, if it runs.
fn whys(s: &Sim) -> Vec<PlanWhy> {
    s.active().iter().map(|id| &s.state.runs[id]).find(|r| r.role == Role::Planner).map(|r| r.whys.clone()).unwrap_or_default()
}

fn asks_for(s: &Sim, id: &str) -> bool {
    whys(s).contains(&PlanWhy::Request(id.into()))
}

#[test]
fn requests_always_work() {
    let base = || {
        let mut s = sim().stage("build", 1);
        s.unit("R", Level::Request);
        s
    };
    let mut s = base();
    s.tick();
    assert!(asks_for(&s, "R"));
    let mut paused = base();
    paused.control(ControlAct::Pause);
    paused.tick();
    assert!(asks_for(&paused, "R"));
    let mut held = base();
    held.facts.file.more.guards.push(GuardSpec { id: "disk".into(), floor: 10.0, ..GuardSpec::default() });
    held.facts.guards.insert("disk".into(), Some(1.0));
    held.tick();
    assert!(asks_for(&held, "R"));
    let mut full = base().step("A");
    full.control(ControlAct::Budget { agent: "claude".into(), mode: BudgetMode::Slow, until_ms: None, until_reset: false, cap: None });
    full.tick();
    assert!(asks_for(&full, "R") && full.active().len() == 2);
    for act in [ControlAct::StopNow, ControlAct::Pause] {
        let mut off = base();
        off.state.emergency = act == ControlAct::Pause;
        off.control(act);
        off.tick();
        assert!(off.active().is_empty());
    }
    // Its program is at its limit: it waits, and the sender knows how long.
    let mut limited = base();
    limited.play(limit());
    limited.wait(5 * MIN);
    assert!(limited.active().is_empty());
    assert_eq!(limited.effects_with("tell:R").len(), 1);
}

#[test]
fn in_a_pause_the_planner_reads_owner_requests_only() {
    let mut s = sim().stage("build", 1);
    s.unit("G", Level::Goal).owner = false;
    s.control(ControlAct::Pause);
    s.wait(3 * HOUR);
    assert!(s.active().is_empty());
    s.unit("R", Level::Request);
    s.tick();
    assert_eq!(whys(&s), [PlanWhy::Request("R".into())]);
    s.plan(&[("Draw the line", "R")]);
    s.wait(10 * MIN);
    assert!(s.has("P1") && s.active().is_empty(), "a step that it plans in a pause does not start");
}

#[test]
fn the_steps_of_a_request() {
    let mut s = sim().stage("build", 2);
    s.unit("R", Level::Request);
    s.tick();
    s.plan(&[("Draw", "R"), ("Colour", "R")]);
    s.tick();
    assert_eq!(s.active().len(), 2);
    assert_eq!(s.waits("R"), "2 of its steps are open");
    s.play_each(Outcome::Good);
    for _ in 0..20 {
        let Some(id) = s.active().first().cloned() else { break };
        s.end(&id, Outcome::Good, Some(good()));
        s.tick();
    }
}

#[test]
fn a_request_is_shown_when_all_its_steps_are_done() {
    let mut s = sim().stage("build", 1);
    s.unit("R", Level::Request);
    s.tick();
    s.plan(&[("Draw", "R")]);
    s.play(Outcome::Good);
    s.wait(3 * MIN);
    assert!(asks_for(&s, "R"), "{:?}", whys(&s));
    s.plan(&[]);
    s.tick();
    assert!(s.item("R").in_review);
    // Not right: it is planned again.
    (s.item("R").in_review, s.item("R").not_right) = (false, true);
    s.wait(3 * MIN);
    assert!(asks_for(&s, "R"));
}

#[test]
fn a_request_without_a_step_is_asked_about() {
    let mut s = sim().stage("build", 1);
    s.unit("R", Level::Request);
    s.tick();
    s.plan(&[]);
    s.tick();
    assert_eq!(s.asks(), ["R: the Planner found no step"]);
}

#[test]
fn each_reason_starts_it() {
    let goal = || {
        let mut s = sim().stage("build", 1);
        s.unit("G", Level::Goal);
        s.tick();
        s.plan(&[("Draw", "G")]);
        s
    };
    let mut changed = goal();
    changed.item("G").text_hash = "other".into();
    changed.busy(3 * MIN);
    assert!(asks_for(&changed, "G"));
    let mut result = goal();
    result.play(Outcome::Good);
    result.wait(3 * MIN);
    assert!(whys(&result).contains(&PlanWhy::Result("P1".into())), "{:?}", whys(&result));
    let mut empty = goal();
    empty.queue_act("P1", QueueAct::Aside { why: String::new() });
    empty.wait(3 * MIN);
    assert!(whys(&empty).contains(&PlanWhy::EmptyQueue), "{:?}", whys(&empty));
    let mut free = sim().stage("build", 2);
    free.unit("G", Level::Goal);
    free.tick();
    free.plan(&[("Draw", "G")]);
    free.busy(3 * MIN);
    assert!(whys(&free).contains(&PlanWhy::FreePlace), "{:?}", whys(&free));
    let mut time = goal();
    time.busy(2 * HOUR + MIN);
    assert!(whys(&time).contains(&PlanWhy::Interval), "{:?}", whys(&time));
}

#[test]
fn the_minimum_gap_and_the_back_off() {
    let mut s = sim().stage("build", 1);
    s.unit("G", Level::Goal);
    s.item("G").open_steps = 1;
    // It waits for work that is not of this goal: nothing of the goal itself
    // waits for the owner.
    s.add("Z", ItemClass::Finding).in_review = true;
    s.add("X", ItemClass::Goal).parent = Some("G".into());
    s.item("X").needs = vec![("Z".into(), NeedState::Open)];
    s.tick();
    s.tick();
    let mut gaps = Vec::new();
    for _ in 0..4 {
        s.plan(&[]);
        let from = s.state.active_ms;
        while whys(&s).is_empty() {
            s.wait(10 * SECOND);
            assert!(s.state.active_ms - from < 3 * HOUR, "the Planner never comes: {:?}", s.state.planner);
        }
        gaps.push((s.state.active_ms - from) / MIN);
    }
    assert_eq!(gaps, [2, 4, 8, 16]);
    s.plan(&[]);
    s.unit("R", Level::Request);
    s.wait(2 * MIN + 10 * SECOND);
    assert!(asks_for(&s, "R"), "a request resets it");
    s.plan(&[("Draw", "R")]);
    s.unit("L", Level::Request);
    s.facts.live_request = Some("L".into());
    s.tick();
    s.tick();
    assert!(asks_for(&s, "L"), "the owner is here: no gap");
}

#[test]
fn ten_results_in_the_gap_are_one_run_with_ten_reasons() {
    let mut s = sim().stage("build", 9);
    s.unit("G", Level::Goal);
    s.tick();
    s.plan(&[]);
    // The Planner found nothing for a new goal: the owner is asked.
    s.answer(Some(1), "");
    for n in 0..10 {
        s.add(&format!("S{n}"), ItemClass::Goal);
    }
    s.tick();
    s.facts.items.retain(|i| !i.id.starts_with('S'));
    s.tick();
    assert!(whys(&s).is_empty());
    s.wait(3 * MIN);
    let planners = s.active().iter().filter(|id| s.state.runs[*id].role == Role::Planner).count();
    assert_eq!((planners, whys(&s).iter().filter(|w| matches!(w, PlanWhy::Result(_))).count()), (1, 10));
}

#[test]
fn its_time_limit_is_its_own() {
    let mut s = sim().stage("build", 1);
    s.unit("R", Level::Request);
    s.start();
    s.busy(11 * MIN);
    assert_eq!(s.kills()[0], ("r1".to_owned(), Why::OverTime));
}

#[test]
fn the_same_text_is_not_planned_twice() {
    let mut s = sim().stage("build", 1);
    s.unit("R", Level::Request);
    s.tick();
    s.plan(&[("Draw", "R")]);
    s.busy(10 * MIN);
    let runs = s.state.runs.values().filter(|r| r.whys.contains(&PlanWhy::Request("R".into()))).count();
    assert_eq!(runs, 1);
}

#[test]
fn a_bad_need_goes_to_the_planner_once_for_each_change() {
    let mut s = sim().stage("build", 1).step("A");
    s.item("A").needs = vec![("X".into(), NeedState::Failed)];
    s.tick();
    s.tick();
    assert_eq!(whys(&s), [PlanWhy::BadNeed("A".into())]);
    s.plan(&[]);
    s.tick();
    assert_eq!(s.asks(), ["A waits for X"], "the second time it is the owner's");
    assert!(s.facts.asks.list.last().unwrap().new.reason.contains("Start it anyway"));
    s.answer(Some(0), "");
    assert_eq!(s.start().item.as_deref(), Some("A"));
}

#[test]
fn a_long_wait_is_told_after_the_clock_moves_back() {
    let mut s = sim().no_planner().stage("build", 1).step("A").step("B");
    s.facts.file.more.limits.long_wait_ms = 10 * MIN;
    s.busy(MIN);
    s.clock.wall_ms -= 30 * DAY;
    s.busy(12 * MIN);
    assert!(s.alerts().iter().any(|a| a.contains("waits very long")), "{:?}", s.alerts());
}

#[test]
fn slowness_is_one_incident() {
    let mut s = sim().stage("build", 1).step("A").step("B").step("C").step("D");
    s.facts.file.base.limits.tries = 9;
    s.facts.file.more.limits.storm = 0;
    for _ in 0..3 {
        s.play(Outcome::Failed("no file at 12 C:/x/y".into()));
    }
    s.tick();
    let slow = |s: &Sim| s.alerts().iter().filter(|t| t.contains("slow")).count();
    assert_eq!(slow(&s), 1);
    s.facts.file.more.limits.long_wait_ms = 10 * MIN;
    s.busy(30 * MIN);
    assert_eq!(slow(&s), 1, "a new cause changes its text only");
    assert!(s.state.slow.text.contains("waits for"), "{}", s.state.slow.text);
    s.facts.file.more.limits.long_wait_ms = 9 * DAY;
    s.busy(2 * HOUR + 15 * MIN);
    assert_eq!(s.state.slow.text, "");
    let mut paused = sim().stage("build", 1).step("A");
    paused.facts.file.more.limits.long_wait_ms = 10 * MIN;
    paused.control(ControlAct::Pause);
    paused.wait(HOUR);
    assert!(paused.alerts().is_empty());
}

#[test]
fn a_worker_at_work_twice_is_one() {
    let mut s = sim().stage("build", 5).step("A");
    s.tick();
    s.act(Act::TryNow { program: "claude".into() });
    s.tick();
    assert!(matches!(s.effects.first(), None | Some((_, What::Todo(_)))) && s.active().len() == 1);
    
}

// ----- found by the random world

#[test]
fn starting_despite_one_cancelled_need_does_not_waive_another() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.item("A").needs = vec![("X".into(), NeedState::Cancelled)];
    s.wait(MIN);
    assert_eq!(s.asks(), ["A waits for X"]);
    s.item("A").needs.push(("Y".into(), NeedState::Cancelled));
    s.answer(Some(0), "");
    s.wait(MIN);
    assert!(s.active().is_empty(), "the question never named Y");
    assert_eq!(s.asks(), ["A waits for Y"]);
}

#[test]
fn an_answer_that_decides_nothing_does_not_end_the_question() {
    // Put aside and released: the question comes again, for a bad need ...
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.item("A").needs = vec![("X".into(), NeedState::Cancelled)];
    s.tick();
    s.tick();
    s.answer(Some(1), "");
    s.queue_act("A", QueueAct::Release);
    s.tick();
    s.tick();
    assert_eq!(s.asks(), ["A waits for X"]);
    s.answer(Some(0), "");
    assert_eq!(s.start().item.as_deref(), Some("A"));
    // ... and a request without a step is planned again.
    let mut s = sim().stage("build", 1);
    s.unit("R", Level::Request);
    s.tick();
    s.plan(&[]);
    s.tick();
    s.answer(Some(1), "");
    s.queue_act("R", QueueAct::Release);
    s.wait(10 * MIN);
    assert!(asks_for(&s, "R"), "{}", s.waits("R"));
}

#[test]
fn care_and_a_step_of_the_same_moment_do_not_share_a_thing() {
    let mut s = sim().no_planner().stage("build", 2).resource("screen");
    s.stage_more("build").uses = vec!["screen".into()];
    s = s.request("A");
    s.add("C", ItemClass::Care);
    s.tick();
    assert_eq!(s.active().len(), 1);
    let waiting: Vec<String> = ["A", "C"].iter().map(|id| s.waits(id)).filter(|w| w.contains("screen")).collect();
    assert_eq!(waiting.len(), 1, "{waiting:?}");
}

#[test]
fn a_run_that_nobody_can_read_counts_as_alive() {
    let mut s = sim().no_planner().stage("build", 1).step("A").step("B");
    let run = s.start().id;
    s.facts.runs.insert(run.clone(), RunFact::Unknown("the claim cannot be read".into()));
    s.wait(MIN);
    assert!(s.active() == std::slice::from_ref(&run) && s.alerts().is_empty() && s.kills().is_empty());
    s.wait(HOUR);
    assert_eq!((s.active(), s.alerts().len()), (vec![run.clone()], 1), "no other run, and a person hears it once");
    assert!(s.kills().is_empty(), "no progress is not known");
    assert_eq!(s.state.items["A"].tries, 0);
    // It can be read again: it is as it was.
    s.facts.runs.insert(run.clone(), RunFact::Live(Default::default()));
    s.tick();
    assert!(s.state.runs[&run].unknown_since.is_none() && s.kills().is_empty());
}

#[test]
fn a_run_that_had_a_runner_never_starts_again() {
    for gone in [true, false] {
        let mut s = sim().no_planner().stage("build", 1).step("A");
        let run = s.start().id;
        s.tick();
        assert!(s.state.runs[&run].seen);
        if gone {
            s.facts.runs.remove(&run);
        } else {
            s.facts.runs.insert(run.clone(), RunFact::Unclaimed);
        }
        for _ in 0..240 {
            let actions = s.tick();
            assert!(!actions.iter().any(|a| matches!(a, Action::Start(_))));
        }
        assert_eq!(s.active(), std::slice::from_ref(&run));
        s.wait(5 * MIN);
        assert!(s.kills().iter().any(|(id, why)| *id == run && *why == Why::Unknown), "after some minutes it is ended");
    }
}

// ----- from the review: only a clear yes to exactly this opens a hard limit

fn about_money_with_a_planner() -> Sim {
    let mut s = sim().stage("build", 1).step("A");
    s.state.items.entry("A".into()).or_default().hint.money = true;
    s.tick();
    s.tick();
    assert_eq!((s.asks(), s.active().len()), (vec!["Start this? A".to_owned()], 0));
    s
}

/// A step about money, and the question whether it may start.
fn about_money() -> Sim {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.state.items.entry("A".into()).or_default().hint.money = true;
    s.tick();
    s.tick();
    assert_eq!((s.asks(), s.active().len()), (vec!["Start this? A".to_owned()], 0));
    s
}

#[test]
fn not_right_and_free_text_are_no_yes() {
    for (choice, text) in [(Some(1), ""), (None, "stop, do not pay")] {
        let mut s = sim().no_planner().stage("build", 1).step("A");
        let mut report = good();
        report.hint.money = true;
        s.play_report(report);
        assert_eq!(s.asks(), ["A: is this right?"]);
        s.answer(choice, text);
        s.wait(MIN);
        assert_eq!((s.asks(), s.active().len()), (vec!["Start this? A".to_owned()], 0), "{text}");
        s.answer(Some(0), "");
        assert_eq!(s.start().item.as_deref(), Some("A"), "a clear yes starts it");
    }
    let mut s = about_money();
    s.answer(None, "stop, do not pay");
    s.wait(MIN);
    assert!(s.active().is_empty());
}

/// A person's word in the todo book.
fn judge(s: &mut Sim, id: &str, good: bool, words: &str) -> u64 {
    let ms = s.clock.wall_ms;
    let item = s.item(id);
    item.verdict = Some(super::queue::Judged { ms, good, words: words.into() });
    if good {
        let item = item.clone();
        s.facts.items.retain(|i| i.id != id);
        s.facts.judged.push(item);
    } else {
        (item.in_review, item.not_right) = (false, true);
    }
    ms
}

/// A finished step of the kind `draw` that waits for the person's judgement.
fn shown() -> Sim {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.item("A").kind = "draw".into();
    s.play(Outcome::Good);
    s.tick();
    s.item("A").in_review = true;
    let rec = s.state.items.get_mut("A").unwrap();
    (rec.finished, rec.finished_lane) = (Some("end".into()), Some(Lane::Show));
    s.facts.done.insert("end".into());
    s.state.outbox.clear();
    s.tick();
    assert_eq!(s.active().len(), 0);
    s
}

#[test]
fn a_send_back_after_a_clock_rollback_resets_the_good_streak() {
    let mut s = shown();
    // Good while an open pull request still keeps the step in review.
    s.item("A").verdict = Some(super::queue::Judged { ms: s.clock.wall_ms, good: true, words: String::new() });
    s.tick();
    assert_eq!(s.state.learned.kinds["draw"].good, 1);
    s.clock.wall_ms -= DAY;
    judge(&mut s, "A", false, "Too dark");
    s.tick();
    assert_eq!(s.state.learned.kinds["draw"].good, 0);
}

#[test]
fn a_verdict_in_the_todo_book_counts_one_time() {
    let good = |s: &Sim| s.state.learned.kinds.get("draw").map_or(0, |k| k.good);
    let mut s = shown();
    judge(&mut s, "A", true, "");
    s.tick();
    assert_eq!(good(&s), 1);
    s.wait(MIN);
    assert_eq!(good(&s), 1, "a second look");

    let mut s = shown();
    s.state.learned.kinds.entry("draw".into()).or_default().good = 5;
    s.state.items.get_mut("A").unwrap().yes = Some("yes".into());
    let at = judge(&mut s, "A", false, "The blue is too dark");
    s.tick();
    let rec = &s.state.items["A"];
    assert_eq!((good(&s), rec.yes.clone(), rec.finished.clone(), rec.verdict_ms), (0, None, None, at));
    assert!(rec.last.as_ref().is_some_and(|l| l.words().contains("a person says that it is not right")), "{:?}", rec.last);
    s.state.learned.kinds.entry("draw".into()).or_default().good = 5;
    s.wait(MIN);
    assert_eq!((good(&s), s.active().len()), (5, 1), "the same verdict counts no second time, and the work begins again");
}

#[test]
fn a_verdict_from_before_the_factory_teaches_nothing() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.item("A").kind = "draw".into();
    s.state.learned.kinds.entry("draw".into()).or_default().good = 5;
    let at = judge(&mut s, "A", false, "Too dark");
    s.tick();
    assert_eq!((s.state.learned.kinds["draw"].good, s.state.items["A"].verdict_ms), (5, at));
}

#[test]
fn a_question_back_is_asked_one_time_and_its_answer_comes_back() {
    let mut s = about_money_with_a_planner();
    let id = s.facts.asks.list[0].id.clone();
    s.facts.asks.ask_back(&id, "What does it cost?", &crate::todos::Actor::human(), s.clock.wall_ms).unwrap();
    let planner = |s: &mut Sim| {
        for _ in 0..300 {
            s.wait(MIN);
            if let Some(run) = s.active().into_iter().find(|r| s.state.runs[r].role == Role::Planner) {
                return run;
            }
        }
        panic!("the Planner does not read it");
    };
    let run = planner(&mut s);
    assert!(s.state.runs[&run].whys.contains(&super::planner::PlanWhy::Question(format!("{id}#1"))));
    let mut report = Report { result: Word::Done, ..Report::default() };
    report.free.insert("answers".into(), serde_json::json!([{ "question": format!("{id}#1"), "text": "Two euros." }]));
    s.end(&run, Outcome::Good, Some(report));
    s.tick();
    assert_eq!(s.facts.asks.list[0].back[0].answer, "Two euros.");
    assert!(super::asks::is_open(&s.facts.asks.list[0]), "the question of the factory stays open");
    // One without an answer is not asked for ever.
    s.facts.asks.ask_back(&id, "Why?", &crate::todos::Actor::human(), s.clock.wall_ms).unwrap();
    let run = planner(&mut s);
    s.end(&run, Outcome::Good, Some(Report { result: Word::Done, ..Report::default() }));
    s.wait(MIN);
    assert!(s.facts.asks.list[0].back[1].answer.contains("gave no answer") && s.facts.asks.questions().is_empty());
}

#[test]
fn an_agent_cannot_answer_for_the_owner() {
    let mut s = about_money();
    let key = s.state.items["A"].asked.clone().unwrap();
    let hostile = NewAsk { key, kind: crate::works::AskKind::Approve, title: "Start this?".into(), choices: vec!["Yes".into(), "No".into()], default_choice: Some(0), default_after_ms: 30 * MIN, undo: true, ..NewAsk::default() };
    let by = crate::todos::Actor::agent("s1", "");
    assert!(s.facts.asks.add(hostile.clone(), &by, &s.clock).is_err(), "the names of the Keeper are its own");
    // Also when a store has one.
    s.facts.asks.list.push(crate::works::Ask { id: "q99".into(), rev: 1, new: hostile, by: by.label(), at_ms: s.clock.wall_ms, times: 1, ..Default::default() });
    s.wait(2 * HOUR);
    assert_eq!((s.active().len(), s.state.items["A"].asked.is_some()), (0, true));
}

#[test]
fn a_taken_default_never_opens_a_hard_limit() {
    let mut s = about_money();
    let ask = &mut s.facts.asks.list[0];
    ask.answer = Some(crate::works::AskAnswer { choice: Some(0), by: "factory".into(), taken: true, ..Default::default() });
    s.wait(MIN);
    assert!(s.active().is_empty());
    assert_eq!(s.asks(), ["Start this? A"], "it is asked again");
}

#[test]
fn an_approval_is_for_exactly_one_action() {
    let place = |to: &str| Some(super::standing::StandingAction::Publish { place: to.into() });
    let mut s = sim().no_planner().stage("build", 1).stage("release", 1).step("A");
    s.state.items.entry("A".into()).or_default().hint.action = place("site");
    s.tick();
    s.tick();
    s.answer(Some(0), "");
    let mut report = good();
    report.hint.action = place("shop");
    s.play_report(report);
    s.wait(MIN);
    assert_eq!((s.asks(), s.active().len()), (vec!["Start this? A".to_owned()], 0));
    s.answer(Some(0), "");
    assert_eq!(s.start().item.as_deref(), Some("A"));
    // Another text of the todo is another thing, too.
    let mut s = about_money();
    s.item("A").text_hash = "other".into();
    s.answer(Some(0), "");
    s.wait(MIN);
    assert_eq!((s.asks(), s.active().len()), (vec!["Start this? A".to_owned()], 0));
}

#[test]
fn an_action_that_nobody_knows_asks() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.state.items.entry("A".into()).or_default().hint.action = Some(super::standing::StandingAction::Unknown);
    s.wait(MIN);
    assert_eq!((s.asks().len(), s.active().len()), (1, 0));
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.item("A").lane = Some(Lane::Unknown);
    s.wait(MIN);
    assert_eq!((s.asks().len(), s.active().len()), (1, 0));
}

#[test]
fn the_away_default_of_a_merge_needs_its_check_and_is_counted() {
    let merge = super::standing::StandingAction::MergeAfter { target: "main".into(), check: "tests".into() };
    let mut s = sim().no_planner().stage("build", 1).step("A").approve(merge.clone());
    s.auto = true;
    s.state.items.entry("A".into()).or_default().hint.action = Some(merge);
    let new = NewAsk { kind: crate::works::AskKind::Decide, title: "Merge it now?".into(), choices: vec!["Yes".into(), "No".into()], default_choice: Some(0), default_after_ms: HOUR, undo: true, todo: "A".into(), ..NewAsk::default() };
    s.facts.asks.add(new, &crate::todos::Actor::agent("s1", ""), &s.clock).unwrap();
    s.wait(2 * HOUR);
    assert!(s.effects_with("taken:").is_empty(), "its tests did not pass");
    s.facts.passed.push(("A".into(), "tests".into()));
    let before = s.facts.standing[0].used.len();
    s.wait(MIN);
    assert_eq!(s.effects_with("taken:").len(), 1);
    assert!(s.facts.standing[0].used.iter().skip(before).any(|u| u.run.starts_with("away:")), "the use is counted: {:?}", s.facts.standing[0].used);
}

#[test]
fn a_step_that_is_opened_again_keeps_what_is_known() {
    let mut s = about_money();
    let item = s.item("A").clone();
    s.facts.items.clear();
    s.wait(MIN);
    s.facts.items.push(item);
    s.wait(MIN);
    assert_eq!((s.asks(), s.active().len()), (vec!["Start this? A".to_owned()], 0));
    // Put aside stays put aside.
    s.answer(Some(1), "");
    let item = s.item("A").clone();
    s.facts.items.clear();
    s.wait(MIN);
    s.facts.items.push(item);
    s.wait(MIN);
    assert!(s.waits("A").contains("put aside"), "{}", s.waits("A"));
}

#[test]
fn a_handover_keeps_what_needs_a_person() {
    use super::record::Handover;
    let mut s = about_money().step("B").step("C");
    s.state.items.entry("B".into()).or_default().aside = Some("later".into());
    s.state.items.entry("C".into()).or_default().aside = Some("later".into());
    let given = Handover::from_state(&s.state, &s.facts).unwrap();
    let mut old: serde_json::Value = serde_json::to_value(&given).unwrap();
    let mut other = sim().no_planner().stage("build", 3).step("A").step("B").step("C");
    other.state.engine = Engine::Paused { by: "you".into(), why: String::new(), since_ms: 0 };
    let mut later = other.state.clone();
    given.into_state(&mut other.state, &other.facts, &other.clock).unwrap();
    other.control(ControlAct::Resume);
    other.wait(MIN);
    assert_eq!((other.asks(), other.active().len()), (vec!["Start this? A".to_owned()], 0));
    // From a version that did not say what a step does: all of them ask.
    for item in old["items"].as_array_mut().unwrap() {
        ["hint", "aside", "question"].iter().for_each(|k| drop(item.as_object_mut().unwrap().remove(*k)));
    }
    let given: Handover = serde_json::from_value(old).unwrap();
    given.into_state(&mut later, &other.facts, &other.clock).unwrap();
    let mut third = sim().no_planner().stage("build", 3).step("A").step("B").step("C");
    third.state = later;
    third.control(ControlAct::Resume);
    third.wait(MIN);
    assert_eq!((third.asks().len(), third.active().len()), (3, 0), "nobody knows what they do");
}

#[test]
fn an_old_question_that_is_still_open_never_stands_beside_the_new_one() {
    // Another engine takes the factory; the list of asks stays.
    let mut s = about_money();
    s.wait(MIN);
    let given = super::record::Handover::from_state(&s.state, &s.facts).unwrap();
    let engine = Engine::Paused { by: "you".into(), why: String::new(), since_ms: 0 };
    s.state = super::state::KeeperState { engine, seq: s.state.seq, next_run: s.state.next_run, approved: true, ..super::state::KeeperState::default() };
    given.into_state(&mut s.state, &s.facts, &s.clock).unwrap();
    s.control(ControlAct::Resume);
    for _ in 0..20 {
        let (state, _) = super::decide::decide(&s.state, &s.facts, &s.clock);
        let list = super::decide::waits(&state, &s.facts, &s.clock);
        assert!(!list.contains(&("A".into(), super::queue::Waits::Ready)), "it waits for the person, and says so");
        s.tick();
        assert!(s.asks().len() < 2, "two questions about one step, and two answers: {:?}", s.asks());
    }
    assert_eq!(s.asks(), ["Start this? A"]);
    s.answer(Some(0), "");
    assert_eq!(s.active().len(), 1);
}

#[test]
fn live_work_has_its_one_more_place_also_when_a_todo_closes_in_that_moment() {
    let mut s = sim().no_planner().stage("build", 1).steps(["A", "B"]);
    s.tick();
    assert_eq!(s.active().len(), 1);
    s.facts.items.retain(|i| i.id != "B");
    let mut s = s.live("L");
    s.tick();
    assert_eq!(s.active().len(), 2, "one place, and one more for live work");
    s.add("M", ItemClass::Live);
    s.add("C", ItemClass::Request);
    s.wait(MIN);
    assert_eq!(s.active().len(), 2, "and not two more");
}

#[test]
fn a_pool_is_one_limit_for_several_stages() {
    // At most 3 in both stages together, whatever the mix.
    let mut s = sim().no_planner().stage("build", 4).check("look", "build").pool("workers", 3, ["build", "look"]).steps(["A", "B", "C", "D", "E"]);
    s.facts.file.base.stages[1].limit = 3;
    s.tick();
    assert_eq!(s.active().len(), 3);
    assert!(s.waits("D").contains("workers, which several stages share"), "{}", s.waits("D"));
    let mut mixes = std::collections::BTreeSet::new();
    for _ in 0..30 {
        if let Some(id) = s.active().first().cloned() {
            s.end(&id, Outcome::Good, Some(good()));
        }
        s.tick();
        let at = |stage: &str| s.state.runs.values().filter(|r| r.active() && r.stage == stage).count();
        assert!(at("build") + at("look") <= 3);
        mixes.insert((at("build"), at("look")));
    }
    assert!(mixes.len() > 3 && s.facts.items.iter().all(|i| i.in_review), "all came to an end: {mixes:?}");
}

#[test]
fn a_pool_keeps_its_last_place_for_a_goal() {
    let mut s = sim().no_planner().stage("build", 2).stage("write", 2).pool("workers", 2, ["build", "write"]).goal_step("G");
    s.add("A", ItemClass::Request);
    s.add("B", ItemClass::Request);
    s.at_stage("G", "write");
    s.tick();
    assert_eq!(s.active().len(), 2);
    assert!(s.state.runs.values().any(|r| r.item.as_deref() == Some("G")), "the goal's place is in another stage: {:?}", s.state.runs);
    // With one place they take turns: neither waits for ever.
    let mut s = sim().no_planner().stage("build", 1).stage("write", 1).pool("one", 1, ["build", "write"]).goal_step("G").goal_step("H");
    for id in ["A", "B", "C"] {
        s.add(id, ItemClass::Request);
    }
    for id in ["G", "H"] {
        s.at_stage(id, "write");
    }
    let mut had = Vec::new();
    for _ in 0..5 {
        let run = s.start();
        had.push(run.item.clone().unwrap());
        assert_eq!(s.active().len(), 1);
        s.end(&run.id, Outcome::Good, Some(good()));
        s.tick();
    }
    let goals = |list: &[String]| list.iter().filter(|i| *i == "G" || *i == "H").count();
    assert!(goals(&had) == 2 && goals(&had[..2]) == 1 && goals(&had[..4]) == 2, "{had:?}");
}

#[test]
fn live_and_care_work_are_beside_a_pool_as_beside_a_stage() {
    let mut s = sim().no_planner().stage("build", 5).pool("workers", 1, ["build"]).steps(["A", "B"]);
    s.tick();
    let mut s = s.live("L");
    s.tick();
    assert_eq!(s.active().len(), 2);
    s.add("K", ItemClass::Care);
    s.tick();
    assert_eq!(s.active().len(), 3);
    s.wait(MIN);
    assert_eq!(s.active().len(), 3);
}

#[test]
fn an_older_open_copy_of_the_question_cannot_sustain_a_saved_yes() {
    let mut s = about_money();
    let open = s.facts.asks.clone();
    s.control(ControlAct::Pause);
    s.answer(Some(0), "");
    assert!(s.state.items["A"].yes.is_some());
    // Answering closes the question without changing its revision. The
    // previous whole file still has that revision but no answer.
    s.facts.asks = open;
    s.restart();
    s.control(ControlAct::Resume);
    s.wait(MIN);
    assert!(s.active().is_empty(), "a revision without an answer started work");
    assert_eq!(s.asks(), ["Start this? A"]);
}

#[test]
fn a_missing_start_answer_while_paused_needs_a_new_question_on_resume() {
    let mut s = about_money();
    s.control(ControlAct::Pause);
    s.answer(Some(0), "");
    assert!(s.state.items["A"].yes.is_some() && s.active().is_empty());
    // The answer file went back to before the question, or retention took it.
    // A runner would refuse the missing answer on every attempt.
    s.facts.asks.list.clear();
    s.control(ControlAct::Resume);
    s.wait(MIN);
    assert_eq!((s.asks(), s.active().len()), (vec!["Start this? A".to_owned()], 0));
    s.answer(Some(0), "");
    assert_eq!(s.active().len(), 1);
}

#[test]
fn a_yes_that_a_person_takes_back_is_no_yes() {
    let mut s = about_money();
    s.wait(MIN);
    s.control(ControlAct::Pause);
    s.answer(Some(0), "");
    s.tick();
    let id = s.facts.asks.list[0].id.clone();
    s.facts.asks.reopen(&id, &crate::todos::Actor::human()).unwrap();
    s.tick();
    s.control(ControlAct::Resume);
    s.wait(MIN);
    assert_eq!((s.asks(), s.active().len()), (vec!["Start this? A".to_owned()], 0));
    // The person says no at once, before the Keeper looks again.
    s.control(ControlAct::Pause);
    s.answer(Some(0), "");
    s.tick();
    let id = s.facts.asks.list.last().unwrap().id.clone();
    s.facts.asks.reopen(&id, &crate::todos::Actor::human()).unwrap();
    let rev = s.facts.asks.get(&id).unwrap().rev;
    s.facts.asks.answer(&id, rev, super::sim::place(&s.facts.asks.get(&id).unwrap().new.clone(), Some(1)), "", &crate::todos::Actor::human(), s.clock.wall_ms).unwrap();
    s.control(ControlAct::Resume);
    s.wait(MIN);
    assert_eq!((s.asks().len(), s.active().len()), (0, 0));
    assert!(s.waits("A").contains("put aside"), "{}", s.waits("A"));
}

#[test]
fn a_step_and_what_was_made_for_it_do_not_wait_for_each_other() {
    let mut s = sim().stage("build", 1).step("A");
    let blocked = Report { result: Word::Blocked, line: "no colours".into(), ..Report::default() };
    s.play_report(blocked);
    let id = s.start().id;
    assert_eq!(s.state.runs[&id].role, Role::Planner);
    let step = PlannedStep { title: "Buy no colours".into(), parent: "A".into(), needs: vec!["A".into()], ..PlannedStep::default() };
    s.end(&id, Outcome::Good, Some(Report { result: Word::Done, steps: vec![step], ..Report::default() }));
    s.tick();
    assert_eq!(s.start().item.as_deref(), Some("P1"));
    // The same circle from the book: it is shown, and a person is asked.
    let mut s = sim().no_planner().stage("build", 1).step("A").step("B");
    s.state.items.entry("A".into()).or_default().after = vec!["r1:steps#1".into()];
    s.state.steps.insert("r1:steps#1".into(), PlannedStep::default());
    (s.item("B").made_by, s.item("B").parent, s.item("B").needs) = ("r1:steps#1".into(), Some("A".into()), vec![("A".into(), NeedState::Open)]);
    s.tick();
    s.tick();
    assert_eq!(s.asks(), ["B waits for A"]);
    s.answer(Some(0), "");
    assert_eq!(s.start().item.as_deref(), Some("B"));
}

#[test]
fn runs_that_end_before_anybody_sees_them_do_not_start_without_end() {
    use super::budget::HoldRec;
    // A step, the Planner, a loop and a probe; how the end looks.
    for fact in [RunFact::Void, RunFact::Dead, RunFact::Result(Outcome::Interrupted, None, vec![])] {
        for case in 0..5 {
            let mut s = sim().stage("build", 1);
            match case {
                0 => drop(s.add("A", ItemClass::Request)),
                1 => drop(s.unit("R", Level::Request)),
                2 => {
                    // The person is here and waits for the plan.
                    s.unit("R", Level::Request);
                    s.live_request("R");
                }
                3 => drop(s.add_loop("look", Some(10 * MIN))),
                _ => {
                    s.add("A", ItemClass::Request);
                    s.state.budgets.entry("claude".into()).or_default().hold = Some(HoldRec { why: super::budget::HoldWhy::Limit, until_ms: Some(s.clock.wall_ms) });
                }
            }
            let mut starts = 0;
            for _ in 0..3_600 {
                for action in s.tick() {
                    if let Action::Start(id) = action {
                        starts += 1;
                        s.facts.runs.insert(id, fact.clone());
                    }
                }
            }
            assert!((1..=20).contains(&starts), "case {case}, {fact:?}: {starts} starts in an hour");
            if matches!(case, 0 | 1 | 3) {
                assert!(!s.alerts().is_empty(), "case {case}, {fact:?}: a person hears it");
            }
        }
    }
}

#[test]
fn a_run_that_the_state_does_not_know_and_nobody_claimed_causes_nothing() {
    // The engine gives a good worker of an older state so, until it ends.
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.facts.runs.insert("r40".into(), RunFact::Unclaimed);
    let actions = s.tick();
    assert_eq!(actions, [Action::Start("r41".into())], "no act for r40, and a new number");
    s.wait(HOUR);
    assert!(s.kills().iter().all(|(id, _)| id != "r40"));
    assert!(!s.state.runs.contains_key("r40"));
}

#[test]
fn what_a_restart_ends_starts_again_at_once() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.tick();
    for _ in 0..6 {
        // It is an intent: nobody saw it live.
        let id = s.active().pop().expect("it starts");
        s.facts.runs.insert(id, RunFact::Void);
        s.restart();
    }
    assert_eq!((s.active().len(), s.alerts().len()), (1, 0));
}

/// Work about money, that works after a clear yes.
fn yes_and_running() -> (Sim, String) {
    let mut s = about_money();
    s.answer(Some(0), "");
    s.tick();
    let id = s.active().pop().expect("a yes starts it");
    s.beat(5, 5);
    s.wait(3 * MIN);
    assert_eq!(s.state.runs[&id].phase, Phase::Running);
    (s, id)
}

/// The person takes the last yes back, and perhaps says something else at once.
fn take_back(s: &mut Sim, then: Option<u8>) {
    let ask = s.facts.asks.list.iter().rfind(|a| a.answer.is_some()).unwrap();
    let id = ask.id.clone();
    s.facts.asks.reopen(&id, &crate::todos::Actor::human()).unwrap();
    if then.is_some() {
        let rev = s.facts.asks.get(&id).unwrap().rev;
        let then = super::sim::place(&s.facts.asks.get(&id).unwrap().new, then);
        s.facts.asks.answer(&id, rev, then, "", &crate::todos::Actor::human(), s.clock.wall_ms).unwrap();
    }
}

#[test]
fn the_last_word_before_the_start_stops_the_start() {
    for (then, crash) in [(None, false), (Some(1), false), (Some(2), false), (None, true), (Some(1), true), (Some(2), true)] {
        let mut s = about_money();
        let ask = s.facts.asks.list[0].clone();
        s.facts.asks.answer(&ask.id, ask.rev, super::sim::place(&ask.new, Some(0)), "", &crate::todos::Actor::human(), s.clock.wall_ms).unwrap();
        if crash {
            // The start is in the state, and the service falls before it acts.
            let (state, actions) = super::decide::decide(&s.state, &s.facts, &s.clock);
            assert!(actions.iter().any(|a| matches!(a, Action::Start(_))));
            s.state = state;
        }
        take_back(&mut s, then);
        if crash {
            let (id, run) = s.state.runs.iter().next().unwrap();
            assert!(run.active());
            s.facts.runs.insert(id.clone(), RunFact::Unclaimed);
            s.restart();
        }
        s.wait(10 * MIN);
        assert!(s.active().is_empty(), "{then:?} {crash}: {:?}", s.state.runs);
        assert!(s.started().is_empty(), "{then:?} {crash}");
        match then {
            None => assert_eq!(s.asks(), ["Start this? A"]),
            Some(1) => assert!(s.waits("A").contains("put aside") && s.asks().is_empty(), "{}", s.waits("A")),
            _ => assert!(!s.has("A")),
        }
    }
}

#[test]
fn a_cancellation_and_a_result_together_do_not_send_two_ends() {
    let (mut s, id) = yes_and_running();
    take_back(&mut s, Some(2));
    s.end(&id, Outcome::Good, Some(good()));
    let actions = s.tick();
    let ends: Vec<_> = actions.iter().filter_map(|a| match a {
        Action::Apply(e) if matches!(e.what, What::Todo(_)) => Some(e.key.as_str()),
        _ => None,
    }).collect();
    assert!(ends.iter().any(|key| key.starts_with("cancel:A:")), "{ends:?}");
    assert!(!ends.iter().any(|key| key.starts_with("done:A:") || key.starts_with("accepted:A:") || key.starts_with("submit:A:")), "{ends:?}");
}

#[test]
fn the_last_word_after_the_start_stops_the_run_and_says_what_it_did() {
    for (then, crash) in [(None, false), (Some(1), false), (Some(2), false), (None, true), (Some(1), true), (Some(2), true)] {
        let (mut s, id) = yes_and_running();
        take_back(&mut s, then);
        if crash {
            s.restart();
        } else {
            s.tick();
        }
        assert!(s.kills().iter().any(|(run, _)| *run == id), "{then:?} {crash}");
        s.end(&id, Outcome::Stopped, Some(Report { line: "one colour is bought".into(), ..good() }));
        s.wait(10 * MIN);
        assert!(s.active().is_empty(), "{then:?} {crash}");
        assert!(s.alerts().iter().any(|a| a.contains(&id) && a.contains("3 min") && (crash || a.contains("one colour is bought"))), "{then:?} {crash}: {:?}", s.alerts());
        if then.is_none() {
            let ask = s.facts.asks.list.last().unwrap();
            assert!(super::asks::is_open(ask) && ask.new.reason.contains("you took your yes back") && (crash || ask.new.reason.contains("one colour is bought")), "{}", ask.new.reason);
        }
    }
}

#[test]
fn a_late_no_to_the_start_leaves_the_question_about_the_finished_work() {
    for then in [None, Some(1), Some(2)] {
        let (mut s, id) = yes_and_running();
        // It did more than the yes was for.
        let mut report = good();
        report.hint.rights = true;
        s.end(&id, Outcome::Good, Some(report));
        s.tick();
        assert_eq!(s.asks(), ["A: is this right?"]);
        take_back(&mut s, then);
        s.wait(MIN);
        if then == Some(2) {
            assert!(!s.has("A") && s.asks().is_empty(), "cancelled");
            continue;
        }
        s.queue_act("A", QueueAct::Release);
        s.wait(MIN);
        assert_eq!(s.asks(), ["A: is this right?"], "{then:?}");
        s.answer(Some(0), "");
        s.tick();
        assert!(!s.has("A"), "{then:?}: {}", s.waits("A"));
    }
}

#[test]
fn an_approval_that_ends_and_put_aside_stop_the_run_too() {
    let mut s = sim().no_planner().stage("build", 1).step("A").approve(push("origin", "main"));
    s.state.items.entry("A".into()).or_default().hint.action = Some(push("origin", "main"));
    s.tick();
    s.effect_done();
    let id = s.start().id;
    let approval = s.facts.standing[0].id.clone();
    super::standing::end(&mut s.facts.standing, &approval, "no more", s.clock.wall_ms).unwrap();
    s.tick();
    assert!(s.kills().contains(&(id, Why::NoYes)));
    let (mut s, id) = yes_and_running();
    s.queue_act("A", QueueAct::Aside { why: String::new() });
    s.tick();
    assert!(s.kills().contains(&(id, Why::NoYes)));
}

#[test]
fn a_runner_that_never_comes_gives_its_place_back() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    let (mut starts, mut free) = (0, 0);
    for _ in 0..720 {
        s.move_clock(5 * SECOND);
        let (state, actions) = super::decide::decide(&s.state, &s.facts, &s.clock);
        s.state = state;
        for action in &actions {
            match action {
                Action::Start(id) => {
                    starts += 1;
                    s.facts.runs.entry(id.clone()).or_insert(RunFact::Unclaimed);
                }
                Action::Kill(id, _) => drop(s.facts.runs.insert(id.clone(), RunFact::Void)),
                Action::Apply(e) => {
                    s.effects.push((e.key.clone(), e.what.clone()));
                    s.facts.done.insert(e.key.clone());
                }
            }
        }
        free += u32::from(s.active().is_empty());
    }
    assert!(free > 200, "its place is free for others most of the hour: {free}");
    assert!((5..=30).contains(&starts), "{starts}");
    assert!(s.alerts().iter().any(|a| a.contains("does not come")), "{:?}", s.alerts());
}

#[test]
fn a_loop_without_a_pause_does_not_keep_a_thing_from_the_steps() {
    let mut s = sim().no_planner().stage("build", 1).resource("screen").step("A");
    s.stage_more("build").uses = vec!["screen".into()];
    s.add_loop("look", Some(10 * MIN));
    s.loop_more("look").uses = vec!["screen".into()];
    for round in 0..3 {
        s.tick();
        let id = s.active()[0].clone();
        if s.state.runs[&id].item.is_some() {
            // And the loop has its turn after it.
            s.end(&id, Outcome::Good, Some(good()));
            s.wait(11 * MIN);
            assert!(s.active().iter().any(|id| s.state.runs[id].loop_id.is_some()));
            return;
        }
        assert!(round < 2, "the loop always comes first");
        s.busy(10 * MIN);
        s.end(&id, Outcome::Good, Some(Report { result: Word::Nothing, ..Report::default() }));
    }
}

#[test]
fn no_place_waits_for_a_goal_without_a_budget() {
    let mut s = sim().no_planner().stage("build", 2).request("R1");
    s.control(ControlAct::Budget { agent: "claude".into(), mode: BudgetMode::Slow, until_ms: None, until_reset: false, cap: None });
    s.tick();
    assert_eq!(s.active().len(), 1);
    let mut s = s.goal_step("G").request("R2");
    s.tick();
    assert_eq!(s.active().len(), 2, "G: {}, R2: {}", s.waits("G"), s.waits("R2"));
}

#[test]
fn a_step_whose_description_is_lost_asks_first() {
    let mut s = sim().no_planner().stage("build", 1).step("A");
    s.item("A").made_by = "r1:steps#1".into();
    s.wait(MIN);
    assert_eq!((s.asks(), s.active().len()), (vec!["Start this? A".to_owned()], 0));
    assert_eq!(s.facts.asks.list[0].new.stakes, [crate::works::Stake::Unknown]);
}

#[test]
fn an_ask_names_every_stake() {
    use crate::works::Stake;
    let mut s = sim().no_planner().stage("build", 1).step("A");
    let hint = &mut s.state.items.entry("A".into()).or_default().hint;
    (hint.money, hint.rights, hint.action) = (true, true, Some(push("origin", "main")));
    s.tick();
    s.tick();
    let ask = &s.facts.asks.list[0].new;
    assert_eq!(ask.stakes, [Stake::Money, Stake::Rights, Stake::Publish]);
    assert!(ask.reason.contains("money") && ask.reason.contains("rights") && ask.reason.contains("push main to origin"), "{}", ask.reason);
}

#[test]
fn what_code_saw_at_an_earlier_stage_still_counts() {
    let mut s = sim().no_planner().stage("build", 1).stage("polish", 1).step("A");
    let first = s.start().id;
    s.facts.seen.insert(first.clone(), super::lanes::Seen { changed_rules: true, ..Default::default() });
    let mut report = good();
    (report.lane, report.hint.undo, report.hint.restores) = (Some(Lane::Show), Some(true), true);
    s.end(&first, Outcome::Good, Some(report.clone()));
    s.tick();
    s.play_report(report);
    assert_eq!(s.asks(), ["A: is this right?"]);
}

#[test]
fn words_of_a_person_end_an_earlier_yes() {
    let mut s = about_money();
    s.answer(Some(0), "");
    s.play_report(Report { result: Word::Blocked, line: "no card".into(), ..Report::default() });
    assert_eq!(s.asks(), ["A is blocked"]);
    s.answer(None, "stop, do not pay");
    s.wait(MIN);
    assert_eq!((s.asks(), s.active().len()), (vec!["Run this again? A".to_owned()], 0));
}

#[test]
fn a_program_stage_uses_no_agent_and_no_budget() {
    let mut s = sim().stage("build", 1).check("tests", "build").step("A");
    s.facts.file.base.stages[1].agent.clear();
    s.stage_more("tests").commands = vec![super::spec::Program { program: vec!["cargo".into(), "test".into()], limit_ms: 0 }];
    s.play(Outcome::Good);
    // The agent program rests: its limit is no matter for the commands.
    s.state.budgets.entry("claude".into()).or_default().hit(&Fault::Limit { resets_ms: Some(s.clock.wall_ms + 5 * HOUR) }, &s.clock);
    let run = s.start();
    assert_eq!((run.role, run.stage.as_str(), run.program.as_str(), run.agent.as_str()), (Role::Checker, "tests", "", ""));
    // The commands fail: the work goes back to its maker, with their words.
    s.end(&run.id, Outcome::Good, Some(Report { result: Word::Done, verdict: Some(false), line: "the command 1 of 1 ended with 1".into(), ..Report::default() }));
    s.tick();
    assert_eq!((s.state.items["A"].stage.as_str(), s.state.items["A"].tries), ("build", 1));
    // Without approved commands nothing runs there, and it says so.
    s.at_stage("A", "tests");
    s.stage_more("tests").commands.clear();
    s.state.budgets.clear();
    s.tick();
    assert_eq!(s.waits("A"), "what its stage runs is not approved");
}

#[test]
fn only_a_marked_watcher_runs_in_a_pause() {
    let begin = |pause: fn(&mut Sim)| {
        let mut s = sim().stage("build", 1).no_planner().step("A");
        pause(&mut s);
        for id in ["alive", "other"] {
            s.add_loop(id, Some(HOUR));
        }
        s.loop_more("alive").during_pause = true;
        s.wait(MIN);
        s.active().iter().map(|id| s.state.runs[id].loop_id.clone().unwrap_or_default()).collect::<Vec<_>>()
    };
    assert_eq!(begin(|s| s.control(ControlAct::Pause)), ["alive"]);
    assert_eq!(begin(|s| s.facts.stop = Stop::Pause), ["alive"]);
    assert!(begin(|s| s.control(ControlAct::StopNow)).is_empty());
    assert!(begin(|s| s.facts.stop = Stop::Now).is_empty());
    assert!(begin(|s| s.state.emergency = true).is_empty());
}

/// What the worker says of its own work is a question at the end, and not
/// before the check: everything is built then.
#[test]
fn a_check_of_finished_work_asks_nothing_before_it() {
    let hints: [fn(&mut super::lanes::LaneHint); 3] = [|h| h.new_feature = true, |h| h.changes_decision = true, |h| h.large = true];
    for hint in hints {
        for check in [true, false] {
            let mut s = sim().no_planner().stage("build", 1);
            s = if check { s.check("tests", "build") } else { s.stage("tests", 1) };
            s.add("A", ItemClass::Goal);
            let run = s.start();
            let mut report = good();
            hint(&mut report.hint);
            s.end(&run.id, Outcome::Good, Some(report));
            s.wait(MIN);
            // A stage that works on it more still asks.
            assert_eq!((s.active().len(), s.asks().len()), if check { (1, 0) } else { (0, 1) }, "{:?}", s.asks());
            if check {
                let id = s.active()[0].clone();
                s.end(&id, Outcome::Good, Some(good()));
                s.wait(MIN);
                assert_eq!(s.asks().len(), 1, "one question about the result: {:?}", s.asks());
            }
        }
    }
}

#[test]
fn the_clean_up_of_a_closed_request_asks_nothing() {
    for (made_by, asks) in [("live:L:1#1", 0), ("r1:steps#1", 1)] {
        let mut s = sim().no_planner().stage("build", 1).check("tests", "build");
        s.add("A", ItemClass::Finding);
        s.state.items.entry("A".into()).or_default();
        s.item("A").made_by = made_by.into();
        for _ in 0..2 {
            let run = s.start();
            s.end(&run.id, Outcome::Good, Some(good()));
            s.tick();
        }
        s.wait(MIN);
        assert_eq!(s.asks().len(), asks, "{made_by}: {:?}", s.asks());
    }
}

/// While all waits for the person, no agent works for nothing. A goal goes on
/// at long distances: the project can change, and one weak plan is no end.
#[test]
fn what_waits_for_the_person_calls_no_agent() {
    let begin = |level: Level| {
        let mut s = sim().stage("build", 1);
        s.unit("R", level);
        s.tick();
        s.plan(&[("Draw", "R"), ("Paint", "R")]);
        s.tick();
        s.item("P2").needs = vec![("P1".into(), NeedState::Open)];
        s
    };
    let looks = |s: &mut Sim| {
        let run = s.active().into_iter().find(|id| s.state.runs[id].item.as_deref() == Some("P1")).unwrap();
        s.end(&run, Outcome::Good, Some(good()));
        s.item("P1").in_review = true;
        s.tick();
    };
    // All starts of agents in so many hours; a Planner finds nothing.
    let calls = |s: &mut Sim, hours: u64| {
        let mut times = 0;
        for _ in 0..hours * 60 {
            s.wait(MIN);
            for id in s.active() {
                times += 1;
                assert_eq!(s.state.runs[&id].role, Role::Planner, "{:?}", s.state.runs[&id]);
                s.plan(&[]);
            }
        }
        times
    };
    // (what waits, its unit, the calls that are right in the first hour)
    type Wait = fn(&mut Sim);
    let cases: [(&str, Level, Wait, usize); 7] = [
        ("a look", Level::Request, |_| (), 1),
        ("a look of a goal", Level::Goal, |_| (), 1),
        ("a hold", Level::Request, |s| s.queue_act("P1", QueueAct::Hold { why: String::new(), until_ms: None }), 1),
        ("a hold of a goal", Level::Goal, |s| s.queue_act("P1", QueueAct::Hold { why: String::new(), until_ms: None }), 1),
        ("a question", Level::Goal, |s| {
            s.item("P2").needs.clear();
            s.state.items.get_mut("P2").unwrap().hint.publishes = true;
        }, 1),
        ("a pause", Level::Goal, |s| s.facts.stop = Stop::Pause, 0),
        ("a budget on hold", Level::Goal, |s| {
            let until_ms = Some(s.clock.wall_ms + 100 * HOUR);
            s.state.budgets.entry("claude".into()).or_default().hold = Some(super::budget::HoldRec { why: super::budget::HoldWhy::Limit, until_ms });
        }, 0),
    ];
    for (what, level, wait, right) in cases {
        let mut s = begin(level);
        looks(&mut s);
        if what.starts_with("a hold") {
            (s.item("P1").in_review, s.item("P1").not_right) = (false, true);
        }
        wait(&mut s);
        let first = calls(&mut s, 1);
        assert!(first <= right, "{what}: {first} calls in the first hour, {}", s.waits("P1"));
        let night = first + calls(&mut s, 9);
        // At once, after 2 h and after 4 h more: no hour without a reason.
        let expected = if level == Level::Goal && right > 0 { 3 } else { first };
        assert_eq!(night, expected, "{what}: a night of 10 h, {}", s.waits("P1"));
        if expected == 3 {
            let again = super::planner::looks_again_ms(&s.state, &s.facts, &s.clock).unwrap();
            assert!(again > s.clock.wall_ms && again <= s.clock.wall_ms + 8 * HOUR, "{what}");
            assert!((2..=4).contains(&calls(&mut s, 24)), "{what}: each 8 h after it");
        }
        assert!(!s.alerts().iter().any(|text| text.contains("slow")), "{what}: {:?}", s.alerts());
    }
    // The book changed: the Planner comes again.
    for level in [Level::Request, Level::Goal] {
        let mut s = begin(level);
        looks(&mut s);
        calls(&mut s, 2);
        s.item("R").text_hash = "new words".into();
        assert!(calls(&mut s, 1) >= 1, "{level:?}");
    }
    // It changed while the Planner worked: that plan is old, and no rest.
    let mut s = begin(Level::Goal);
    looks(&mut s);
    while !s.state.runs.values().any(|r| r.role == Role::Planner && r.active()) {
        s.wait(10 * SECOND);
    }
    s.item("P1").text_hash = "new words".into();
    s.plan(&[]);
    assert_eq!(calls(&mut s, 1), 1, "one more, and then it rests");
    // Nothing of this goal waits for a person: its plans go on as always.
    let mut s = sim().stage("build", 1);
    s.unit("G", Level::Goal);
    s.add("Z", ItemClass::Finding).in_review = true;
    s.add("X", ItemClass::Goal).parent = Some("G".into());
    s.item("X").needs = vec![("Z".into(), NeedState::Open)];
    s.tick();
    s.tick();
    s.plan(&[]);
    assert!(calls(&mut s, 12) >= 3);
}
