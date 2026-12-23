//! From an equal yes, again and again, to a standing approval: an agent can
//! propose one in its report, and after two equal yeses the question itself
//! offers it, one time for each action. Only a person's own answer in a
//! window grants it ([`super::standing::always`]).

use crate::works::NewAsk;

use super::decide::Core;
use super::lanes::{LaneHint, stakes};
use super::standing::{PER_DAY, Standing, StandingAction};
use super::state::{RunRec, What};
use super::talk::Report;
use super::DAY;

/// How long an "always" is good.
pub const ALWAYS_MS: u64 = 30 * DAY;
/// What this answer to "Start this?" means ([`super::asks::meant`]).
pub const ALWAYS: u8 = 4;
pub const ALWAYS_WORD: &str = "Start it, and always for this kind";
/// So many equal yeses come before the offer.
const EQUAL: u32 = 2;
const MAX_KEPT: usize = 50;

data! {
    /// What the person said to questions about one exact action.
    pub struct Agreed {
        pub action: StandingAction,
        /// Yeses in a row; a no begins again.
        pub times: u32,
        /// The step whose question has the offer, and when it came.
        pub offered: Option<(String, u64)>,
    }
}

/// Only a merge after a check, and a push. Publishing and deletion are asked
/// each time, unless the person makes an approval for them on their own.
fn may_repeat(action: &StandingAction) -> bool {
    matches!(action, StandingAction::MergeAfter { .. } | StandingAction::Push { .. })
}

impl Core<'_> {
    /// The answer to "Start this?" for this action.
    pub fn agreed(&mut self, action: Option<&StandingAction>, yes: bool) {
        let Some(action) = action.filter(|a| may_repeat(a)) else { return };
        if let Some(known) = self.s.agreed.iter_mut().find(|a| a.action == *action) {
            known.times = if yes { known.times.saturating_add(1) } else { 0 };
        } else if yes {
            self.s.agreed.push(Agreed { action: action.clone(), times: 1, offered: None });
            let over = self.s.agreed.len().saturating_sub(MAX_KEPT);
            self.s.agreed.drain(..over);
        }
    }

    /// Puts "always" into the question about the start of `item`, when the
    /// approval would be all that it asks for.
    pub fn offer_always(&mut self, item: &str, hint: &LaneHint, new: &mut NewAsk) {
        let Some(action) = hint.action.as_ref().filter(|a| may_repeat(a)) else { return };
        let covered = Standing { action: action.clone(), ..Standing::default() };
        if !stakes(&[hint], &Default::default(), Some(&covered)).is_empty() || hint.new_feature || hint.changes_decision || hint.large {
            return;
        }
        let (now, known) = (self.c.wall_ms, self.f.standing.iter().filter(|s| s.action == *action).max_by_key(|s| s.granted_ms));
        // One that the person ended is a no. One that is over can come again.
        if known.is_some_and(|s| s.ended_ms.is_some() || s.active(now)) {
            return;
        }
        let over = known.filter(|s| s.granted_ms.is_some()).map(|s| s.until_ms);
        let Some(agreed) = self.s.agreed.iter_mut().find(|a| a.action == *action && a.times >= EQUAL) else { return };
        if agreed.offered.as_ref().is_some_and(|(of, at)| of != item && over.is_none_or(|until| *at >= until)) {
            return;
        }
        agreed.offered = Some((item.to_owned(), now));
        new.reason = format!("You said yes to exactly this {} times. \"Always\" lets the factory {} without a question for {} days, at most {PER_DAY} times a day, until you end it.\n\n{}", agreed.times, super::cut(&action.words(), 150), ALWAYS_MS / DAY, new.reason);
        new.choices.push(ALWAYS_WORD.into());
        new.always = Some(action.clone());
    }

    /// A worker proposes one. An action that has one, open or ended by the
    /// person, is not proposed again.
    pub fn proposed(&mut self, id: &str, run: &RunRec, report: &Report) {
        let Some(action) = report.propose.as_ref().filter(|a| **a != StandingAction::Unknown) else { return };
        if self.f.standing.iter().any(|s| s.action == *action) {
            return;
        }
        let by = if run.agent.is_empty() { "an agent".to_owned() } else { run.agent.clone() };
        self.effect(&format!("{id}:propose"), What::Propose { action: action.clone(), why: super::cut(&report.line, 300), by });
    }
}

#[cfg(test)]
mod tests {
    use super::super::sim::{Sim, good, push, sim};
    use super::super::MIN;
    use super::super::queue::ItemClass;
    use super::super::state::Outcome;
    use super::*;

    fn hint(action: &StandingAction) -> LaneHint {
        LaneHint { publishes: true, action: Some(action.clone()), ..LaneHint::default() }
    }

    fn step(s: &mut Sim, id: &str, hint: LaneHint) {
        s.add(id, ItemClass::Goal);
        s.at_stage(id, "build");
        s.state.items.get_mut(id).unwrap().hint = hint;
    }

    /// Asks for one step with this action, and answers.
    fn ask(s: &mut Sim, id: &str, hint: LaneHint, choice: u8) -> NewAsk {
        step(s, id, hint);
        s.wait(MIN);
        let ask = s.facts.asks.list.iter().find(|a| super::super::asks::is_open(a)).unwrap().new.clone();
        s.answer(Some(choice), "");
        ask
    }

    fn world() -> Sim {
        sim().stage("build", 9).no_planner()
    }

    #[test]
    fn the_third_equal_question_offers_it_one_time() {
        let (mut s, main) = (world(), push("origin", "main"));
        for id in ["A", "B"] {
            assert_eq!(ask(&mut s, id, hint(&main), 0).choices.len(), 3);
        }
        assert_eq!(ask(&mut s, "O", hint(&push("origin", "other")), 0).choices.len(), 3, "another branch is another kind");
        let third = ask(&mut s, "C", hint(&main), 0);
        assert_eq!((third.choices.len(), third.always.as_ref()), (4, Some(&main)));
        assert!(third.reason.contains("push main to origin") && third.reason.contains("30 days"), "{}", third.reason);
        assert_eq!(ask(&mut s, "D", hint(&main), 0).choices.len(), 3, "one time for each kind");
    }

    #[test]
    fn a_no_begins_again() {
        let (mut s, main) = (world(), push("origin", "main"));
        ask(&mut s, "A", hint(&main), 0);
        ask(&mut s, "B", hint(&main), 1);
        ask(&mut s, "C", hint(&main), 0);
        assert_eq!(ask(&mut s, "D", hint(&main), 0).choices.len(), 3);
        assert_eq!(ask(&mut s, "E", hint(&main), 0).choices.len(), 4);
    }

    #[test]
    fn always_is_a_yes_to_this_step_too() {
        let (mut s, main) = (world(), push("origin", "main"));
        for id in ["A", "B"] {
            ask(&mut s, id, hint(&main), 0);
        }
        ask(&mut s, "C", hint(&main), ALWAYS);
        assert!(s.state.items["C"].yes.is_some());
    }

    #[test]
    fn it_is_never_offered_for_a_limit_that_no_approval_opens() {
        let main = push("origin", "main");
        let publish = StandingAction::Publish { place: "site".into() };
        let delete = StandingAction::DeleteWithCopy { folder: "old".into(), copy_to: "copy".into() };
        let more = [
            LaneHint { money: true, ..hint(&main) },
            LaneHint { rights: true, ..hint(&main) },
            LaneHint { rules: true, ..hint(&main) },
            LaneHint { deletes: true, ..hint(&main) },
            hint(&StandingAction::Unknown),
            hint(&publish),
            hint(&delete),
        ];
        for hint in more {
            let mut s = world();
            for id in ["A", "B", "C", "D"] {
                assert_eq!(ask(&mut s, id, hint.clone(), 0).choices.len(), 3, "{hint:?}");
            }
        }
    }

    #[test]
    fn one_that_the_person_ended_does_not_come_back() {
        let (mut s, main) = (world(), push("origin", "main"));
        s = s.approve(main.clone());
        s.auto = true;
        super::super::standing::end(&mut s.facts.standing, "s1", "a person ended it", s.clock.wall_ms).unwrap();
        for id in ["A", "B", "C"] {
            assert_eq!(ask(&mut s, id, hint(&main), 0).choices.len(), 3);
        }
        let run = s.start();
        s.end(&run.id, Outcome::Good, Some(Report { propose: Some(main), ..good() }));
        s.tick();
        assert_eq!(s.facts.standing.len(), 1);
    }

    #[test]
    fn a_worker_can_propose_and_nothing_more() {
        let mut s = world().step("A");
        let run = s.start();
        s.end(&run.id, Outcome::Good, Some(Report { propose: Some(push("origin", "main")), line: "Pushed again.".into(), ..good() }));
        s.tick();
        let it = &s.facts.standing[0];
        assert_eq!((it.granted_ms, it.why.as_str(), it.action.clone()), (None, "Pushed again.", push("origin", "main")));
        assert_eq!(ask(&mut s, "B", hint(&push("origin", "main")), 0).choices.len(), 3, "a proposal opens nothing");
    }
}
