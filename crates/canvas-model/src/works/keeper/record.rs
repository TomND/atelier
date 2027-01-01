//! The record of the decisions, its replay, and the handover to another
//! engine.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::works::{AskKind, Lane, NewAsk};

use super::budget::{HoldRec, HoldWhy};
use super::decide::unknown_hint;
use super::lanes::{LaneHint, Seen, Thing};
use super::queue::{Hold, ItemRec, order};
use super::state::{Action, AlertRec, AskWhy, AskedRec, Engine, Facts, KeeperState, What};
use super::talk::StepSettings;
use super::when::{local_minute, slot};
use super::{Clock, KEEPER_KEYS, decide, loops};

data! {
    /// What a decision got.
    pub struct Tick {
        pub clock: Clock,
        pub facts: Facts,
    }
}

/// One line of the record: what changed since the line before it.
#[derive(Serialize, Deserialize)]
struct Line {
    clock: Clock,
    facts: Map<String, Value>,
    /// Facts that are empty now.
    gone: Vec<String>,
}

fn fields(facts: &Facts) -> Map<String, Value> {
    match serde_json::to_value(facts) {
        Ok(Value::Object(map)) => map,
        _ => Map::new(),
    }
}

/// A line of the record (the first one: `before` is `Tick::default()`).
pub fn line(before: &Tick, now: &Tick) -> String {
    let old = fields(&before.facts);
    let mut facts = fields(&now.facts);
    let gone = old.keys().filter(|k| !facts.contains_key(*k)).cloned().collect();
    facts.retain(|key, value| old.get(key) != Some(value));
    serde_json::to_string(&Line { clock: now.clock, facts, gone }).unwrap_or_default()
}

/// One decision, made again.
#[derive(Clone, Debug, PartialEq)]
pub struct Replayed {
    pub at_ms: u64,
    pub actions: Vec<Action>,
    /// (item, why it waits).
    pub waits: Vec<(String, String)>,
}

/// Makes the decisions of a record again. It does nothing else.
pub fn replay(start: KeeperState, lines: impl Iterator<Item = String>) -> Result<Vec<Replayed>, String> {
    let (mut state, mut known, mut all) = (start, Map::new(), Vec::new());
    for (n, text) in lines.enumerate().filter(|(_, l)| !l.trim().is_empty()) {
        let wrong = |e: serde_json::Error| format!("line {} of the record is not readable: {e}", n + 1);
        let line: Line = serde_json::from_str(&text).map_err(wrong)?;
        known.retain(|key, _| !line.gone.contains(key));
        known.extend(line.facts);
        let facts: Facts = serde_json::from_value(Value::Object(known.clone())).map_err(wrong)?;
        let (next, actions) = decide::decide(&state, &facts, &line.clock);
        let waits = decide::waits(&next, &facts, &line.clock).into_iter().map(|(id, w)| (id, w.words())).collect();
        all.push(Replayed { at_ms: line.clock.wall_ms, actions, waits });
        state = next;
    }
    Ok(all)
}

/// The version of [`Handover`].
pub const HANDOVER_FORMAT: u32 = 1;

data! {
    /// What another engine must know to go on. It has no approval and no
    /// answer: those a person gives to each engine.
    pub struct Handover {
        pub format: u32,
        pub factory: String,
        pub at_ms: u64,
        /// The engine that ran it.
        pub from: String,
        pub items: Vec<HandItem>,
        pub loops: Vec<HandLoop>,
        /// (fold key, when it was told).
        pub alerts: Vec<(String, u64)>,
        /// Agent programs that do not work now: (program, until).
        pub budgets: Vec<(String, Option<u64>)>,
        /// Item ids in the order of work.
        pub order: Vec<String>,
    }

    pub struct HandItem {
        pub id: String,
        pub stage: String,
        pub tries: u32,
        pub queued_ms: Option<u64>,
        pub hold: Option<Hold>,
        pub not_before_ms: Option<u64>,
        /// What it does, as far as it is known. `None` (an engine that does
        /// not say it): it is asked first.
        pub hint: Option<LaneHint>,
        pub seen: Seen,
        /// What its action works on, as it was last known.
        pub thing: Thing,
        pub settings: StepSettings,
        pub aside: Option<String>,
        /// The question that it waits for. (Whether it may start is asked anew.)
        pub question: Option<HandAsk>,
        /// The text for which a person heard that it has no step
        /// ([`ItemRec::no_step`]).
        pub no_step: Option<String>,
        /// The end of its pull request by hand that a person was asked about.
        pub hand_told: String,
        /// The last verdict that counted ([`ItemRec::verdict_ms`]).
        pub verdict_ms: u64,
        /// A run of it that nobody knows here can have acted outside already
        /// ([`ItemRec::ran`]): it asks before it runs again.
        pub ran: bool,
    }

    /// A question without its answer.
    pub struct HandAsk {
        pub why: AskWhy,
        pub title: String,
        pub reason: String,
        pub choices: Vec<String>,
    }

    pub struct HandLoop {
        pub id: String,
        pub last_ms: Option<u64>,
        pub last_slot: String,
        pub paused: bool,
        pub freedom: u8,
    }
}

impl HandItem {
    pub fn of(id: &str, rec: &ItemRec, asked: &BTreeMap<String, AskedRec>) -> HandItem {
        let question = rec.asked.as_ref().and_then(|key| asked.get(key)).filter(|a| !matches!(a.why, AskWhy::Start | AskWhy::Need));
        HandItem {
            id: id.to_owned(),
            stage: rec.stage.clone(),
            tries: rec.tries,
            queued_ms: rec.queued_ms,
            hold: rec.hold.clone(),
            not_before_ms: rec.not_before_ms,
            hint: Some(rec.hint.clone()),
            seen: rec.seen.clone(),
            thing: rec.thing.clone(),
            // That a step ignores the slow mode is a person's choice here.
            settings: StepSettings { exempt: false, ..rec.settings.clone() },
            aside: rec.aside.clone(),
            question: question.map(|a| HandAsk { why: a.why, title: a.new.title.clone(), reason: a.new.reason.clone(), choices: a.new.choices.clone() }),
            no_step: rec.no_step.clone(),
            hand_told: rec.hand_told.clone(),
            verdict_ms: rec.verdict_ms,
            ran: rec.ran.is_some() || super::ends::told_of_it(rec),
        }
    }

    /// Something that a new record of the item would not have.
    pub fn says_something(&self) -> bool {
        self.hint != Some(LaneHint::default()) || self.seen != Seen::default() || self.settings != StepSettings::default() || self.no_step.is_some() || !self.hand_told.is_empty() || self.aside.is_some() || self.hold.is_some() || self.not_before_ms.is_some() || self.ran
    }
}

/// Gives the factory away: the new state starts nothing any more.
pub fn hand_over(state: &KeeperState, facts: &Facts, to: &str, clock: &Clock) -> Result<(KeeperState, Handover), String> {
    let given = Handover { at_ms: clock.wall_ms, ..Handover::from_state(state, facts)? };
    let engine = Engine::HandedOver { to: to.to_owned(), since_ms: clock.wall_ms };
    Ok((KeeperState { engine, seq: state.seq + 1, ..state.clone() }, given))
}

impl Handover {
    /// Not while a run lives: two engines would have it.
    pub fn from_state(state: &KeeperState, facts: &Facts) -> Result<Handover, String> {
        if let Some((id, _)) = state.runs.iter().find(|(_, r)| r.active()) {
            return Err(format!("the run {id} still works: pause the factory and wait for its end, or stop it"));
        }
        // An end that is not in the todo book, or steps that are on their way
        // to it, would be lost.
        if let Some(effect) = state.outbox.iter().find(|e| matches!(e.what, What::Todo(_) | What::Steps { .. } | What::StandingLog(_) | What::Taken(_))) {
            return Err(format!("the todo book does not have everything yet ({}): try again in a moment", effect.key));
        }
        Ok(Handover {
            format: HANDOVER_FORMAT,
            factory: facts.file.base.name.clone(),
            at_ms: 0,
            from: state.owner.clone(),
            items: state.items.iter().map(|(id, r)| {
                let item = HandItem::of(id, r, &state.asked);
                HandItem { ran: item.ran || r.used.is_some(), ..item }
            }).collect(),
            loops: state.loops.iter().map(|(id, r)| HandLoop { id: id.clone(), last_ms: r.last_ms, last_slot: r.last_slot.clone(), paused: r.paused, freedom: loops::freedom(r) }).collect(),
            alerts: state.alerts.iter().map(|(fold, a)| (fold.clone(), a.told_ms)).collect(),
            budgets: state.budgets.iter().filter_map(|(p, b)| Some((p.clone(), b.hold.as_ref()?.until_ms))).collect(),
            order: order(&facts.items, &state.items, false).into_iter().map(|n| facts.items[n].id.clone()).collect(),
        })
    }

    /// Takes a factory over. The answer says what was not taken. The factory
    /// is paused after it: a person starts it.
    pub fn into_state(self, state: &mut KeeperState, facts: &Facts, clock: &Clock) -> Result<Vec<String>, String> {
        if self.format == 0 || self.format > HANDOVER_FORMAT {
            return Err(format!("this handover has the format {}, and this version knows {HANDOVER_FORMAT}", self.format));
        }
        if !matches!(state.engine, Engine::Paused { .. } | Engine::HandedOver { .. }) {
            return Err("pause the factory first".into());
        }
        if state.runs.values().any(|r| r.active()) {
            return Err("a run still works: wait for its end, or stop it".into());
        }
        let mut ids = std::collections::BTreeSet::new();
        for item in &self.items {
            if !ids.insert(&item.id) {
                return Err(format!("the handover lists {} twice: export it again", item.id));
            }
        }
        // A paused destination can still hold a yes or a reserved use from
        // before the handover. Neither applies to the incoming queue.
        state.asked.retain(|_, ask| ask.why != AskWhy::Start);
        for rec in state.items.values_mut() {
            rec.yes = None;
            rec.yes_id.clear();
            rec.yes_ends = false;
            rec.yes_request.clear();
            rec.logged = None;
            rec.asked = rec.asked.take().filter(|key| state.asked.contains_key(key));
        }
        let now = clock.wall_ms;
        let mut said = Vec::new();
        let tries = facts.file.base.limits.tries.max(1);
        for item in self.items {
            if !facts.items.iter().any(|i| i.id == item.id) {
                said.push(format!("the todo {} is not open here", item.id));
                continue;
            }
            let rec = state.items.entry(item.id.clone()).or_default();
            if facts.file.stage(&item.stage).is_some() {
                rec.stage = item.stage;
            } else if !item.stage.is_empty() {
                said.push(format!("{}: the stage {} does not exist here", item.id, item.stage));
            }
            (rec.no_step, rec.hand_told) = (item.no_step, item.hand_told);
            rec.verdict_ms = item.verdict_ms;
            if item.ran || rec.used.is_some() || rec.yes_by.is_some() {
                rec.ran.get_or_insert_with(|| super::starts::SOME_RUN.to_owned());
            }
            (rec.tries, rec.hold, rec.not_before_ms) = (item.tries.min(tries - 1), item.hold, item.not_before_ms);
            rec.queued_ms = item.queued_ms.map(|q| q.min(now));
            (rec.hint, rec.seen, rec.thing, rec.aside) = (item.hint.unwrap_or_else(unknown_hint), item.seen, item.thing, item.aside);
            rec.settings = StepSettings { exempt: false, ..item.settings };
            if let Some(ask) = item.question {
                // A key that no ask has: so it is asked here, and only an
                // answer that comes after that counts.
                let key = format!("{KEEPER_KEYS}handover:{}:{}", item.id, state.seq);
                rec.asked = Some(key.clone());
                if ask.why == AskWhy::Finished {
                    (rec.finished, rec.finished_lane) = (Some(key.clone()), Some(Lane::Ask));
                }
                let new = NewAsk { key: key.clone(), kind: AskKind::Decide, title: ask.title, reason: ask.reason, choices: ask.choices, no_answer: "It waits.".into(), todo: item.id.clone(), ..NewAsk::default() };
                state.asked.insert(key, AskedRec { new, why: ask.why, of: item.id, active_ms: state.active_ms, yes_for: String::new(), ..AskedRec::default() });
            }
        }
        let all = self.order.len() as i64;
        for (n, id) in self.order.iter().enumerate() {
            if let Some(rec) = state.items.get_mut(id) {
                // All before 0: a new item comes after them.
                rec.place = Some(n as i64 - all);
            }
        }
        for one in self.loops {
            if facts.file.loop_spec(&one.id).is_none() {
                said.push(format!("the loop {} does not exist here", one.id));
                continue;
            }
            let rec = state.loops.entry(one.id.clone()).or_default();
            let may = loops::freedom(rec);
            if one.freedom > may {
                said.push(format!("the loop {} keeps the freedom {may}, not {}: only a person gives more", one.id, one.freedom));
            }
            rec.freedom = one.freedom.clamp(1, may);
            rec.last_ms = one.last_ms.map(|ms| ms.min(now));
            rec.last_slot = one.last_slot.min(slot(local_minute(clock)));
            rec.paused = one.paused;
        }
        for (fold, told_ms) in self.alerts {
            let told_ms = told_ms.min(now);
            state.alerts.entry(fold).or_insert(AlertRec { since_ms: told_ms, told_ms, ..AlertRec::default() });
        }
        for (program, until_ms) in self.budgets {
            state.budgets.entry(program).or_default().hold = Some(HoldRec { why: HoldWhy::Limit, until_ms });
        }
        state.engine = Engine::Paused { by: "the handover".into(), why: format!("it came from {}; look at it and start it", if self.from.is_empty() { "another engine" } else { &self.from }), since_ms: now };
        Ok(said)
    }
}

#[cfg(test)]
mod tests {
    use super::super::queue::Until;
    use super::super::sim::{NOW, Sim, good, sim};
    use super::super::state::{Outcome, Phase, RunRec};
    use super::super::{DAY, HOUR};
    use super::*;

    /// 500 decisions with their record.
    fn recorded() -> (KeeperState, Vec<String>, Vec<Vec<Action>>) {
        let mut s = sim().stage("build", 2).check("check", "build").steps(["A", "B", "C", "D", "E", "F"]).request("R");
        s.add_loop("look", Some(HOUR));
        let start = s.state.clone();
        let (mut before, mut lines, mut actions) = (Tick::default(), Vec::new(), Vec::new());
        for n in 0..500u32 {
            if n % 7 == 3
                && let Some(id) = s.active().first().cloned()
            {
                let bad = n % 5 == 0;
                s.end(&id, if bad { Outcome::Failed("tests".into()) } else { Outcome::Good }, (!bad).then(good));
            }
            s.beat(u64::from(n % 3), 0);
            s.move_clock(4_000);
            let now = Tick { clock: s.clock, facts: s.facts.clone() };
            // `tick` moves the clock by a second more.
            let now = Tick { clock: Clock { wall_ms: now.clock.wall_ms + 1_000, mono_ms: now.clock.mono_ms + 1_000, ..now.clock }, ..now };
            lines.push(line(&before, &now));
            before = now;
            actions.push(s.tick());
        }
        (start, lines, actions)
    }

    #[test]
    fn a_replay_gives_the_same_actions() {
        let (start, lines, actions) = recorded();
        let again = replay(start, lines.iter().cloned()).unwrap();
        assert_eq!(again.iter().map(|r| r.actions.clone()).collect::<Vec<_>>(), actions);
        assert!(actions.iter().flatten().count() > 20 && again.iter().any(|r| !r.waits.is_empty()));
        assert!(lines[1].len() < lines[0].len() / 2, "only what changed");
    }

    #[test]
    fn a_replay_needs_no_file_and_no_clock() {
        let (start, lines, _) = recorded();
        assert_eq!(replay(start.clone(), lines.iter().cloned()).unwrap(), replay(start.clone(), lines.into_iter()).unwrap());
        assert!(replay(start, ["{".to_owned()].into_iter()).unwrap_err().contains("line 1"));
    }

    fn worked() -> Sim {
        let mut s = sim().stage("build", 1).stage("polish", 1).steps(["A", "B", "C"]);
        s.add_loop("look", Some(HOUR));
        s.tick();
        s.state.engine = Engine::Paused { by: "you".into(), why: String::new(), since_ms: 1 };
        for run in s.state.runs.values_mut() {
            run.phase = Phase::Ended(Outcome::Stopped);
        }
        s.facts.runs.clear();
        let a = s.state.items.get_mut("A").unwrap();
        (a.stage, a.tries, a.queued_ms, a.place, a.ran) = ("polish".into(), 2, Some(NOW - 5), Some(1), Some("r7".into()));
        let b = s.state.items.get_mut("B").unwrap();
        (b.hold, b.not_before_ms) = (Some(Hold { why: "wait".into(), by: String::new(), until: Until::Time(NOW + 9) }), Some(NOW + 7));
        let look = s.state.loops.entry("look".into()).or_default();
        (look.last_ms, look.last_slot, look.paused) = (Some(NOW - HOUR), "2027-01-15T07:00".into(), true);
        s.state.alerts.insert("guard:disk".into(), AlertRec { told_ms: NOW - 3, ..AlertRec::default() });
        s.state.budgets.entry("claude".into()).or_default().hold = Some(HoldRec { why: HoldWhy::Limit, until_ms: Some(NOW + HOUR) });
        s
    }

    fn paused() -> KeeperState {
        KeeperState { engine: Engine::Paused { by: "you".into(), why: String::new(), since_ms: 1 }, ..KeeperState::default() }
    }

    #[test]
    fn there_and_back_loses_nothing() {
        let s = worked();
        let (gone, given) = hand_over(&s.state, &s.facts, "the old engine", &s.clock).unwrap();
        assert!(matches!(gone.engine, Engine::HandedOver { .. }));
        assert_eq!(given.order, ["B", "C", "A"]);
        let text = serde_json::to_string(&given).unwrap();
        let read: Handover = serde_json::from_str(&text).unwrap();
        let mut empty = paused();
        assert!(read.into_state(&mut empty, &s.facts, &s.clock).unwrap().is_empty());
        assert!(matches!(empty.engine, Engine::Paused { .. }), "a person starts it");
        assert_eq!((empty.items["A"].ran.as_deref(), empty.items["B"].ran.as_deref()), (Some(super::super::starts::SOME_RUN), None), "it can have acted already");
        assert_eq!(Handover { at_ms: given.at_ms, ..Handover::from_state(&empty, &s.facts).unwrap() }, given);
    }

    #[test]
    fn taking_back_a_factory_cannot_reuse_local_start_permission_or_count_a_verdict_twice() {
        let s = worked();
        let mut given = Handover::from_state(&s.state, &s.facts).unwrap();
        let a = given.items.iter_mut().find(|i| i.id == "A").unwrap();
        a.verdict_ms = NOW - 7;
        a.ran = false;
        let mut state = paused();
        let local = state.items.entry("A".into()).or_default();
        local.yes = Some("old".into());
        local.yes_id = "ask:start:A:old@1".into();
        local.logged = Some(("s1".into(), "r1".into(), "r1:standing".into()));
        local.asked = Some("old".into());
        local.ran = Some("r9".into());
        given.clone().into_state(&mut state, &s.facts, &s.clock).unwrap();
        let rec = &state.items["A"];
        assert!(rec.yes.is_none() && rec.yes_id.is_empty() && rec.logged.is_none() && rec.asked.is_none());
        assert_eq!(rec.verdict_ms, NOW - 7);
        assert!(rec.ran.is_some(), "the import cannot erase uncertainty about a local run");
        given.items.push(given.items[0].clone());
        let before = state.clone();
        assert!(given.into_state(&mut state, &s.facts, &s.clock).unwrap_err().contains("twice"));
        assert_eq!(state, before);
    }

    #[test]
    fn no_handover_while_a_run_lives() {
        let mut s = worked();
        s.state.runs.insert("r9".into(), RunRec { phase: Phase::Running, ..RunRec::default() });
        assert!(Handover::from_state(&s.state, &s.facts).unwrap_err().contains("r9"));
        let mut state = s.state.clone();
        assert!(Handover { format: 1, ..Handover::default() }.into_state(&mut state, &s.facts, &s.clock).is_err());
        assert!(Handover { format: 1, ..Handover::default() }.into_state(&mut KeeperState::default(), &s.facts, &s.clock).is_err(), "not while it works");
    }

    #[test]
    fn an_import_never_gives_power() {
        let s = worked();
        let mut given = Handover::from_state(&s.state, &s.facts).unwrap();
        given.loops[0].freedom = 3;
        let mut state = paused();
        let said = given.clone().into_state(&mut state, &s.facts, &s.clock).unwrap();
        assert_eq!((loops::freedom(&state.loops["look"]), said.len()), (1, 1));
        let text = serde_json::to_string(&given).unwrap();
        assert!(!["approv", "standing", "answer", "granted"].iter().any(|w| text.contains(w)), "{text}");
        assert!(!state.approved);
    }

    #[test]
    fn an_import_for_unknown_items_and_loops_names_them_and_goes_on() {
        let s = worked();
        let mut given = Handover::from_state(&s.state, &s.facts).unwrap();
        given.items.insert(0, HandItem { id: "Z".into(), ..HandItem::default() });
        given.loops.insert(0, HandLoop { id: "old".into(), ..HandLoop::default() });
        given.items[1].stage = "paint".into();
        let mut state = paused();
        let said = given.into_state(&mut state, &s.facts, &s.clock).unwrap();
        assert_eq!(said, ["the todo Z is not open here", "A: the stage paint does not exist here", "the loop old does not exist here"]);
        assert_eq!((state.items["A"].tries, state.loops.len()), (2, 1));
    }

    #[test]
    fn a_newer_format_is_refused() {
        let s = worked();
        for format in [0, HANDOVER_FORMAT + 1] {
            assert!(Handover { format, ..Handover::default() }.into_state(&mut paused(), &s.facts, &s.clock).is_err());
        }
    }

    #[test]
    fn loop_times_in_the_future_are_cut_to_now() {
        let s = worked();
        let mut given = Handover::from_state(&s.state, &s.facts).unwrap();
        (given.loops[0].last_ms, given.loops[0].last_slot) = (Some(NOW + 90 * DAY), "2031-01-01T00:00".into());
        given.alerts[0].1 = NOW + 90 * DAY;
        let mut state = paused();
        given.into_state(&mut state, &s.facts, &s.clock).unwrap();
        assert_eq!((state.loops["look"].last_ms, state.loops["look"].last_slot.as_str()), (Some(s.clock.wall_ms), "2027-01-15T08:00"));
        assert_eq!(state.alerts["guard:disk"].told_ms, s.clock.wall_ms);
    }
}
