//! The fast lane: a small request of the owner, who is here and waits, starts
//! a worker at once and one time only. The Keeper makes its one step itself,
//! from the owner's own words; after a failure the Planner looks at it, as at
//! all other work. How long such a request takes is measured.

use crate::todos::Level;
use crate::works::Lane;

use super::decide::Core;
use super::planner::{self, PlanWhy};
use super::queue::{ItemClass, ItemRec, WorkItem};
use super::spec::FastSpec;
use super::state::KeeperState;
use super::talk::{PlannedStep, Report, StepSettings};
use super::DAY;

/// More characters than this are not a small request.
pub const SMALL: usize = 400;
/// Measured times that are kept, those that count, and how many it needs.
const MAX_TIMES: usize = 50;
const LAST: usize = 10;
const ENOUGH: usize = 3;

/// The step of the request `id`. The book makes each key one time, also when
/// the state was lost.
pub fn key(id: &str) -> String {
    format!("fast:{id}")
}

/// A step that the fast lane made.
pub fn is_step(item: &WorkItem) -> bool {
    item.made_by.starts_with("fast:")
}

/// The words speak of something that can need a yes, or of a picture. Whoever
/// plans it says what it does; that costs only time.
pub(super) fn careful(text: &str) -> bool {
    const BEGIN: [&str; 21] = ["publish", "releas", "deploy", "upload", "merg", "delet", "remov", "eras", "wip", "purchas", "pay", "invoic", "licen", "permission", "password", "credential", "secret", "token", "revert", "rollback", "uninstall"];
    const WHOLE: [&str; 25] = ["push", "send", "post", "tweet", "mail", "email", "drop", "reset", "clean", "buy", "order", "money", "price", "cost", "rights", "access", "admin", "rule", "rules", "policy", "invite", "share", "account", "sign", "format"];
    const PICTURE: [&str; 9] = ["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg", "screenshot", "attached"];
    let text = text.to_lowercase();
    text.contains("![")
        || text.contains("<img")
        || text.split(|c: char| !c.is_alphanumeric()).any(|word| BEGIN.iter().any(|b| word.starts_with(b)) || WHOLE.contains(&word) || PICTURE.contains(&word))
}

/// Whether a request goes the fast way: it is small, a person waits for it in
/// a window, and nobody worked on it or planned it yet.
pub fn wants(item: &WorkItem, rec: &ItemRec, spec: &FastSpec) -> bool {
    let words = if item.text.trim().is_empty() { &item.title } else { &item.text };
    let new = rec.fast.is_none() && !rec.had_steps && rec.planned.is_none() && item.open_steps == 0 && item.closed_steps == 0 && item.verdict.is_none() && !item.not_right;
    let free = item.needs.is_empty() && !item.in_review && rec.finished.is_none() && rec.aside.is_none() && rec.hold.is_none() && rec.asked.is_none();
    // Only the owner in a window says "Do it now", never a chat or an agent.
    let owner = item.level == Level::Request && item.class == ItemClass::Live && item.owner && item.wanted && !item.by_message && !item.outside;
    let plain = !matches!(item.lane, Some(Lane::Ask | Lane::Unknown)) && rec.hint == Default::default() && item.done_when.is_empty();
    !spec.stage.is_empty() && new && free && owner && plain && words.trim().chars().count() <= SMALL && !careful(&item.title) && !careful(words)
}

/// The middle one of the last times, of this day and enough of them.
pub fn median(state: &KeeperState, now_ms: u64) -> Option<u64> {
    let mut last: Vec<u64> = state.fast_times.iter().rev().take(LAST).filter(|(at, _)| now_ms.saturating_sub(*at) < DAY).map(|(_, took)| *took).collect();
    last.sort_unstable();
    (last.len() >= ENOUGH).then(|| last[last.len() / 2])
}

impl Core<'_> {
    /// Before the Planner gets its reasons.
    pub fn fast_lane(&mut self) {
        self.fast_failed();
        self.fast_ready();
        let facts = self.f;
        let Some(spec) = facts.file.more.fast.as_ref() else { return };
        // Who takes it over after a failure?
        if self.halted().is_some() || facts.file.planner_agent().is_none() || facts.file.work_stage(&spec.stage).is_none() {
            return;
        }
        let planned = |s: &KeeperState, id: &str| s.planner.run.as_ref().and_then(|r| s.runs.get(r)).is_some_and(|r| r.active() && r.whys.iter().any(|w| w.item() == Some(id)));
        for item in &facts.items {
            if planned(&self.s, &item.id) {
                continue;
            }
            let Some(rec) = self.s.items.get_mut(&item.id).filter(|rec| wants(item, rec, spec)) else { continue };
            rec.fast = Some(self.now);
            // It has its plan: this one step.
            (rec.planned, rec.had_steps, rec.steps) = (Some(item.text_hash.clone()), true, rec.steps + 1);
            self.s.planner.due.retain(|w| w.item() != Some(&item.id));
            let text = if item.text.trim().is_empty() { item.title.clone() } else { item.text.clone() };
            let step = PlannedStep { title: super::cut(&item.title, 200), text, parent: item.id.clone(), settings: StepSettings { limit_ms: Some(spec.limit_ms), ..StepSettings::default() }, ..PlannedStep::default() };
            self.new_steps(&key(&item.id), vec![step], false, "keeper");
        }
    }

    /// One failure is enough: then it goes the usual way.
    fn fast_failed(&mut self) {
        let facts = self.f;
        if facts.file.planner_agent().is_none() {
            return;
        }
        for item in facts.items.iter().filter(|i| is_step(i)) {
            let Some(rec) = self.s.items.get_mut(&item.id).filter(|r| r.tries > 0 && !r.replanned && !r.planning && r.finished.is_none() && r.asked.is_none()) else { continue };
            (rec.replanned, rec.planning, rec.tries, rec.blocked) = (true, true, 0, None);
            planner::add(&mut self.s.planner, PlanWhy::Again(item.id.clone()));
        }
    }

    /// From the words of the owner to "ready for you". Sleep does not count.
    fn fast_ready(&mut self) {
        for rec in self.s.items.values_mut().filter(|r| r.finished.is_some() && !r.fast_ready) {
            if let Some(since) = rec.fast {
                rec.fast_ready = true;
                self.s.fast_times.push((self.c.wall_ms, self.now.saturating_sub(since)));
            }
        }
        let over = self.s.fast_times.len().saturating_sub(MAX_TIMES);
        self.s.fast_times.drain(..over);
    }

    /// The step of the fast lane is open, or on its way to the book, and the
    /// request still has the words that it was made from.
    pub fn fast_works(&self, request: &str) -> bool {
        let same = self.item(request).zip(self.s.items.get(request)).is_some_and(|(item, rec)| rec.planned.as_ref() == Some(&item.text_hash));
        // (With its second key, too, when the book did not take the first one.)
        let coming = |made: &str| made.strip_prefix(key(request).as_str()).is_some_and(|rest| rest.is_empty() || rest.starts_with(':'));
        same && (self.s.outbox.iter().any(|e| coming(&e.key)) || self.f.items.iter().any(|i| is_step(i) && i.parent.as_deref() == Some(request)))
    }

    /// A plan has no more steps for a request that a fast worker has. The
    /// others keep their numbers.
    pub fn without_fast(&self, report: &Report) -> Option<Report> {
        let mine: Vec<bool> = report.steps.iter().map(|s| self.fast_works(&s.parent)).collect();
        if !mine.contains(&true) {
            return None;
        }
        let mut report = report.clone();
        for (step, _) in report.steps.iter_mut().zip(mine).filter(|(_, mine)| *mine) {
            step.parent = format!("{} (a worker has it already)", step.parent);
        }
        Some(report)
    }
}

#[cfg(test)]
mod tests {
    use super::super::sim::{good, sim, Sim};
    use super::super::slow::{Cause, causes};
    use super::super::state::{Outcome, Role, What};
    use super::super::talk::Word;
    use super::super::{HOUR, MIN};
    use super::*;

    fn fast() -> Sim {
        let mut s = sim().stage("build", 1);
        s.facts.file.more.fast = Some(FastSpec { stage: "build".into(), limit_ms: 30 * MIN, target_ms: 20 * MIN });
        s
    }

    /// The owner writes it with "Do it now".
    fn ask(s: &mut Sim, id: &str, text: &str) {
        let item = s.unit(id, Level::Request);
        (item.class, item.title, item.text) = (ItemClass::Live, super::super::cut(text, 120), if text.len() > 120 { text.into() } else { String::new() });
        s.facts.live_request = Some(id.into());
    }

    fn roles(s: &Sim) -> Vec<Role> {
        let mut all: Vec<_> = s.state.runs.iter().map(|(id, r)| (KeeperState::run_number(id), r.role)).collect();
        all.sort_by_key(|(n, _)| *n);
        all.into_iter().map(|(_, role)| role).collect()
    }

    #[test]
    fn a_small_request_starts_at_once_one_time() {
        let mut s = fast();
        // A place more is no reason for a plan.
        s.facts.file.base.stages[0].limit = 2;
        ask(&mut s, "R", "Make the brush round");
        s.tick();
        s.tick();
        assert_eq!(roles(&s), [Role::Maker]);
        let run = s.start();
        assert_eq!((run.role, run.stage.as_str(), run.limit_ms), (Role::Maker, "build", 30 * MIN), "no Planner before it");
        let step = run.item.clone().unwrap();
        let made = s.item(&step).clone();
        assert_eq!((made.title.as_str(), made.parent.as_deref()), ("Make the brush round", Some("R")));
        // It fails: the usual way, and never the fast way again.
        s.end(&run.id, Outcome::Failed("tests".into()), None);
        s.tick();
        s.wait(3 * MIN);
        assert_eq!(s.start().role, Role::Planner);
        assert!(s.state.runs.values().any(|r| r.role == Role::Planner && r.whys.contains(&PlanWhy::Again(step.clone()))));
        assert_eq!(s.effects_with("fast:").len(), 1);
    }

    #[test]
    fn a_restart_or_a_lost_state_makes_no_second_step() {
        let mut s = fast();
        ask(&mut s, "R", "Make the brush round");
        s.tick();
        s.restart();
        s.tick();
        s.state = KeeperState { next_run: 100, ..KeeperState::default() };
        for _ in 0..5 {
            s.tick();
        }
        assert_eq!(s.facts.items.iter().filter(|i| i.parent.as_deref() == Some("R")).count(), 1);
    }

    #[test]
    fn a_plan_for_an_already_busy_fast_worker_is_not_an_empty_plan_for_others() {
        let mut s = fast();
        s.unit("R", Level::Request);
        assert_eq!(s.start().role, Role::Planner);
        ask(&mut s, "F", "Make the brush round");
        s.tick();
        assert_eq!(s.effects_with("fast:").len(), 1);
        s.plan(&[("The round brush", "F")]);
        assert!(s.asks().is_empty(), "the Planner spent this plan on F: {:?}", s.asks());
        assert_eq!(s.state.items["R"].left_out, 1);
    }

    #[test]
    fn the_planner_does_not_plan_it_too() {
        // It runs already, for something else, and has a step for the request.
        // The same when the book took the fast step only the second time.
        for refused in [false, true] {
            let mut s = fast();
            s.unit("AIM", Level::Goal);
            assert_eq!(s.start().role, Role::Planner);
            s.auto = false;
            ask(&mut s, "R", "Make the brush round");
            s.tick();
            assert_eq!(s.effects_with("fast:").len(), 1);
            if refused {
                s.facts.refused.insert(key("R"), "the board is locked".into());
                s.tick();
                assert_eq!(s.effects_with("fast:R:again:").len(), 1);
            }
            s.plan(&[("The round brush", "R"), ("The other", "AIM")]);
            s.effect_done();
            s.tick();
            let of = |s: &Sim, id: &str| s.facts.items.iter().filter(|i| i.parent.as_deref() == Some(id)).count();
            assert!(s.state.planner.said[0].contains("a worker has it already"), "{refused} {:?}", s.state.planner.said);
            assert_eq!((of(&s, "R"), of(&s, "AIM")), (1, 1));
        }
        // It read the request before the fast lane saw it: then it plans it.
        let mut s = fast();
        s.facts.stop = super::super::state::Stop::Pause;
        ask(&mut s, "R", "Make the brush round");
        assert_eq!(s.start().role, Role::Planner);
        s.facts.stop = Default::default();
        s.tick();
        assert!(s.effects_with("fast:").is_empty());
    }

    #[test]
    fn only_an_owner_request_is_fast() {
        let spec = FastSpec { stage: "build".into(), ..FastSpec::default() };
        let good = || WorkItem { id: "R".into(), title: "Make the brush round".into(), level: Level::Request, class: ItemClass::Live, owner: true, wanted: true, ..WorkItem::default() };
        let rec = ItemRec::default();
        assert!(wants(&good(), &rec, &spec));
        for (why, item) in [
            ("an agent", WorkItem { owner: false, ..good() }),
            ("an agent, below a live request", WorkItem { wanted: false, ..good() }),
            ("a chat", WorkItem { by_message: true, ..good() }),
            ("outside", WorkItem { outside: true, ..good() }),
            ("not now", WorkItem { class: ItemClass::Request, ..good() }),
            ("a goal", WorkItem { level: Level::Goal, ..good() }),
            ("ask first", WorkItem { lane: Some(Lane::Ask), ..good() }),
            ("long", WorkItem { text: "x".repeat(SMALL + 1), ..good() }),
            ("a picture", WorkItem { text: "Like ![this](a)".into(), ..good() }),
            ("a file with a picture", WorkItem { text: "See shot.PNG".into(), ..good() }),
            ("it publishes", WorkItem { title: "Publish the new page".into(), ..good() }),
            ("it deletes", WorkItem { text: "deleting old notes".into(), ..good() }),
            ("it had a step", WorkItem { closed_steps: 1, ..good() }),
            ("not right", WorkItem { not_right: true, ..good() }),
        ] {
            assert!(!wants(&item, &rec, &spec), "{why}");
        }
        assert!(!wants(&good(), &ItemRec { fast: Some(0), ..rec.clone() }, &spec), "one time");
        assert!(!wants(&good(), &ItemRec { planned: Some(String::new()), ..rec }, &spec));
        // Without the key nothing is another way.
        let mut s = sim().stage("build", 1);
        ask(&mut s, "R", "Make the brush round");
        assert_eq!(s.start().role, Role::Planner);
    }

    #[test]
    fn it_uses_a_free_place_or_the_live_place_and_never_a_held_resource() {
        let mut s = fast().step("A");
        s.start();
        ask(&mut s, "R", "Make the brush round");
        s.tick();
        s.tick();
        assert_eq!(roles(&s), [Role::Maker, Role::Maker], "the live place");
        let mut s = fast().resource("screen").step("A");
        s.stage_more("build").uses = vec!["screen".into()];
        s.start();
        ask(&mut s, "R", "Make the brush round");
        s.wait(MIN);
        assert_eq!(roles(&s), [Role::Maker], "A has the screen");
    }

    #[test]
    fn the_time_to_ready_is_measured_from_the_words_of_the_owner() {
        let mut s = fast();
        ask(&mut s, "R", "Make the brush round");
        s.tick();
        s.tick();
        s.start();
        s.sleep(9 * HOUR);
        s.busy(10 * MIN);
        s.play(Outcome::Good);
        // The Planner looks whether that was all.
        for _ in 0..40 {
            if s.active().iter().any(|id| s.state.runs[id].role == Role::Planner) {
                let id = s.active().pop().unwrap();
                s.end(&id, Outcome::Good, Some(Report { result: Word::Done, ..good() }));
            }
            s.wait(MIN);
        }
        assert_eq!(s.state.fast_times.len(), 1, "one time: {:?}", s.state.items);
        let took = s.state.fast_times[0].1;
        assert!((10 * MIN..20 * MIN).contains(&took), "{} min", took / MIN);
    }

    #[test]
    fn over_the_target_is_a_cause_of_slowness() {
        let mut s = fast();
        let now = s.clock.wall_ms;
        let late = |s: &Sim| causes(&s.state, &s.facts, &s.clock).into_iter().find(|c| matches!(c, Cause::FastLate { .. }));
        s.state.fast_times = vec![(now, 60 * MIN); 2];
        assert_eq!(late(&s), None, "two say nothing");
        s.state.fast_times = [vec![(now, 60 * MIN); 20], vec![(now, 5 * MIN); 6], vec![(now, 60 * MIN); 4]].concat();
        assert_eq!(late(&s), None, "the last ten count");
        s.state.fast_times.extend([(now, 25 * MIN); 6]);
        let cause = late(&s).unwrap();
        assert_eq!(cause.words(), "small requests take 25 min, and the target is 20 min");
        s.clock.wall_ms += DAY;
        assert_eq!(late(&s), None, "yesterday is over");
    }

    #[test]
    fn the_step_has_the_words_of_the_request() {
        let mut s = fast();
        let long = "Make the brush round. ".repeat(10);
        ask(&mut s, "R", &long);
        s.tick();
        let Some((_, What::Steps { steps, by, propose: false })) = s.effects_with("fast:").first() else { panic!() };
        assert_eq!((steps[0].text.as_str(), by.as_str()), (long.as_str(), "keeper"));
    }
}
