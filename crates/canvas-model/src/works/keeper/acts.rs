//! What people do, and what their answers mean.

use crate::todos::{Actor, Resolution, TodoOp};
use crate::works::{AskKind, BudgetMode, ControlAct, Lane, LoopAct, NewAsk, QueueAct};

use super::budget::Override;
use super::decide::{Core, again};
use super::ends::{ONLY_END, ONLY_START, kind_of};
use super::lanes::Offer;
use super::planner::{self, PlanWhy};
use super::state::{Act, AskWhy, AskedRec, Engine, LoopDue, Stop, What};
use super::talk::Again;
use super::{KEEPER_KEYS, is_person, live, queue};

/// So long the owner is not asked for a place that a run can find.
const PLACE_WAIT_MS: u64 = 15 * super::MIN;
/// Why a yes does not count any more ([`queue::ItemRec::changed`]).
pub(super) const OLDER_ANSWER: &str = "an older question about it was answered too";

impl Core<'_> {
    pub fn acts(&mut self) {
        let facts = self.f;
        for one in &facts.acts {
            if self.s.acts.contains(&one.id) {
                continue;
            }
            self.s.acts.push(one.id.clone());
            let person = is_person(&one.by);
            match &one.act {
                Act::Control(act) => self.control(act, &one.by, person),
                Act::Queue { item, act } => self.queue_act(item, act, &one.by, person),
                Act::QueueMany { items, act } => items.iter().for_each(|item| self.queue_act(item, act, &one.by, person)),
                _ if !person => {}
                Act::Loop { id, act } => self.loop_act(id, *act),
                Act::Verdict { item, good, comment } => self.verdict(item, *good, comment),
                Act::Offer { kind, accept } => self.offer_answer(kind, *accept),
                Act::TryNow { program } => {
                    if let Some(budget) = self.s.budgets.get_mut(program) {
                        budget.try_now();
                    }
                }
                Act::Nothing => {}
            }
        }
    }

    fn queue_act(&mut self, item: &str, act: &QueueAct, by: &Actor, person: bool) {
        let now = self.c.wall_ms;
        if let Some(rec) = self.s.items.get_mut(item) {
            // What is not allowed changes nothing: the service told it.
            let _ = queue::act(rec, act, by, now);
            if person && matches!(act, QueueAct::Aside { .. }) {
                // "Not now" is no yes.
                rec.yes = None;
            }
        }
    }

    fn control(&mut self, act: &ControlAct, by: &Actor, person: bool) {
        let since_ms = self.c.wall_ms;
        let handed = matches!(self.s.engine, Engine::HandedOver { .. });
        match act {
            // Less work is always allowed.
            ControlAct::Pause if self.s.engine == Engine::Running => self.s.engine = Engine::Paused { by: by.label(), why: String::new(), since_ms },
            ControlAct::StopNow if !handed => self.s.engine = Engine::Stopped { by: by.label(), since_ms },
            _ if !person => {}
            ControlAct::CloseAlert { run } => {
                self.s.alerts.remove(&format!("stray:{run}"));
            }
            ControlAct::Resume if !handed => {
                self.s.engine = Engine::Running;
                // The person knows what failed.
                self.s.failures.clear();
                self.s.alerts.remove("storm");
            }
            ControlAct::EndLive => {
                let ended = live::end(&mut self.s, self.f);
                self.clean_up(ended);
            }
            ControlAct::EndEmergency if self.s.emergency => {
                self.s.emergency = false;
                self.s.emergency_ended = self.f.stop == Stop::Emergency;
            }
            ControlAct::Budget { agent, mode, until_ms, until_reset, cap } if *mode != BudgetMode::Unknown => {
                self.set_mode(agent, Override { mode: *mode, until_ms: *until_ms, until_reset: *until_reset, reset_ms: None, cap: *cap, by: by.label() });
            }
            ControlAct::Claim { resource, until_ms } if self.file().more.resources.contains_key(resource) => {
                let rec = self.s.resources.entry(resource.clone()).or_default();
                // Another end is no other claim.
                let had = rec.owner_until_ms.is_some_and(|until| until > since_ms);
                rec.owner_since_ms = rec.owner_since_ms.filter(|_| had).or(Some(since_ms));
                rec.owner_until_ms = Some(*until_ms);
            }
            ControlAct::ClaimNow { resources } if resources.iter().all(|id| self.file().more.resources.contains_key(id)) => {
                for resource in resources {
                    let rec = self.s.resources.entry(resource.clone()).or_default();
                    rec.owner_since_ms.get_or_insert(since_ms);
                    rec.owner_until_ms = Some(u64::MAX);
                }
            }
            ControlAct::Release { resource } => {
                if let Some(rec) = self.s.resources.get_mut(resource) {
                    (rec.owner_until_ms, rec.owner_since_ms) = (None, None);
                }
            }
            _ => {}
        }
    }

    fn loop_act(&mut self, id: &str, act: LoopAct) {
        if self.file().loop_spec(id).is_none() {
            return;
        }
        let rec = self.s.loops.entry(id.to_owned()).or_default();
        match act {
            LoopAct::Run => {
                // Also when it is paused.
                let since_ms = self.c.wall_ms;
                let due = self.s.due.entry(id.to_owned()).or_insert(LoopDue { since_ms, ..LoopDue::default() });
                // Also when it put itself off.
                due.later = None;
            }
            LoopAct::Pause => {
                rec.paused = true;
                self.s.due.remove(id);
            }
            LoopAct::Resume => rec.paused = false,
            LoopAct::Retire => {
                self.s.retired.insert(id.to_owned());
                self.s.due.remove(id);
            }
            LoopAct::Keep => (rec.keep_asked, rec.nothing_in_a_row, rec.nothing_since_ms) = (false, 0, None),
            LoopAct::Up => rec.freedom = (super::loops::freedom(rec) + 1).min(3),
            LoopAct::Down => rec.freedom = super::loops::freedom(rec).saturating_sub(1).max(1),
            LoopAct::Unknown => {}
        }
    }

    /// *Good* or *Not right* about finished work.
    fn verdict(&mut self, id: &str, good: bool, comment: &str) {
        let Some(rec) = self.s.items.get(id) else { return };
        let (kind, lane) = (kind_of(rec, self.item(id)), rec.finished_lane.unwrap_or(Lane::Show));
        self.learn(&kind, lane, good);
        if !good {
            self.begin_again(id, comment);
        }
    }

    fn begin_again(&mut self, id: &str, comment: &str) {
        let facts = self.f;
        let why = if comment.trim().is_empty() { "a person says that it is not right".to_owned() } else { format!("a person says: {comment}") };
        if let (Some(item), Some(rec)) = (self.item(id), self.s.items.get_mut(id)) {
            // An end that is on its way to the todo book does not go there.
            let stale = rec.finished.take();
            // It is not a yes to what it does: that is asked again.
            again(rec, item, facts, &why);
            self.s.outbox.retain(|e| Some(&e.key) != stale.as_ref());
        }
    }

    /// A verdict about the finished work of `rec`, from the todo book.
    pub(super) fn learn_from(&mut self, rec: &queue::ItemRec, item: &queue::WorkItem, good: bool) {
        // Without a result of the factory it says nothing about its work.
        if rec.finished.is_some() {
            let (kind, at) = (kind_of(rec, Some(item)), item.verdict.as_ref().map_or(0, |v| v.ms));
            if good && at > 0 && !self.s.learned.counts(&kind, at) {
                return;
            }
            self.learn(&kind, rec.finished_lane.unwrap_or(Lane::Show), good);
            if let Some(known) = self.s.learned.kinds.get_mut(&kind).filter(|_| good) {
                known.last_ms = at;
            }
        }
    }

    pub(super) fn learn(&mut self, kind: &str, lane: Lane, good: bool) {
        if let Some(Offer { kind, from, to }) = self.s.learned.answer(kind, lane, good) {
            if self.s.asked.values().any(|a| a.why == AskWhy::Offer) {
                return self.s.learned.later(&kind);
            }
            let word = |lane: Lane| match lane {
                Lane::Do => "done without you",
                Lane::Show => "shown to you",
                _ => "asked first",
            };
            let new = NewAsk { kind: AskKind::Approve, title: format!("Work of the kind {}: {} from now on?", super::cut(&kind, 40), word(to)), reason: format!("The last results were all good. Until now this work is {}.", word(from)), choices: vec!["Yes".into(), "No".into()], no_answer: "It stays as it is.".into(), undo: true, about: format!("lane:{kind}"), ..NewAsk::default() };
            self.ask(AskWhy::Offer, &kind, new);
        }
    }

    fn offer_answer(&mut self, kind: &str, accept: bool) {
        if accept {
            self.s.learned.accept(kind);
        } else if let Some(rec) = self.s.learned.kinds.get_mut(kind) {
            // Not now: the next ten good answers may ask again.
            (rec.offered, rec.good) = (None, 0);
        }
    }

    /// A run with a standing approval is done and did not say where: a person
    /// says it, and until then the approval starts nothing more. The mark is in
    /// the approval itself, so a lost state asks again.
    pub fn unsaid_places(&mut self) {
        let list = self.standing();
        let now = self.c.wall_ms;
        let open: Vec<(String, &super::standing::Standing, &super::standing::Use)> = list.iter().filter(|s| s.active(now)).flat_map(|s| s.used.iter().filter(|u| u.unsaid).map(move |u| (format!("{}|{}", s.id, u.run), s, u))).collect();
        let old: Vec<String> = self.s.asked.iter().filter(|(_, a)| a.why == AskWhy::Place && !open.iter().any(|(of, ..)| *of == a.of)).map(|(key, _)| key.clone()).collect();
        for key in old {
            self.take_question_back(key, "the standing approval no longer needs a place");
        }
        self.s.places.retain(|of, _| open.iter().any(|(o, ..)| o == of));
        for (of, it, used) in open {
            if self.s.asked.values().any(|a| a.why == AskWhy::Place && a.of == of) {
                continue;
            }
            // First a run that only reads looks for it, one time.
            let (first, looked) = self.s.places.entry(of.clone()).or_insert((self.now, String::new())).clone();
            if looked.is_empty() && self.file().planner_agent().is_some() && (self.looks_for(&of) || self.now.saturating_sub(first) < PLACE_WAIT_MS) {
                continue;
            }
            let looked = if looked.is_empty() { looked } else { format!(" {looked}") };
            let (words, title) = (super::cut(&it.action.words(), 300), self.item(&used.item).map_or_else(|| used.item.clone(), |i| super::cut(&i.title, 90)));
            let new = NewAsk {
                kind: AskKind::Decide,
                title: format!("Did it {}?", super::cut(&words, 90)),
                reason: format!("The run {} ({title}) is done with your standing approval, and its report does not say where it did it.{looked} Approved is only: {words}. Your approval stays, and starts nothing more until you answer. Something else ends it. Choose one of the answers: words alone do not say it.", used.run),
                choices: vec![super::asks::NOT_AS_APPROVED.into(), super::asks::AS_APPROVED.into()],
                no_answer: "The standing approval starts nothing more.".into(),
                todo: used.item.clone(),
                ..NewAsk::default()
            };
            self.ask(AskWhy::Place, &of, new);
        }
    }

    /// A run works on it now.
    pub fn looks_for(&self, of: &str) -> bool {
        self.s.runs.values().any(|run| run.active() && run.whys.iter().any(|why| matches!(why, PlanWhy::Place(one) if one == of)))
    }

    /// The end of the run that looked where another one acted. Only the exact
    /// approved action with a proof counts; all else is for the person.
    pub fn place_said(&mut self, id: &str, of: &str, report: Option<&super::talk::Report>) {
        let Some((approval, _)) = of.split_once('|') else { return };
        let Some(it) = self.f.standing.iter().find(|s| s.id == approval) else { return };
        let action = report.and_then(|r| r.hint.action.as_ref()).filter(|a| **a != super::standing::StandingAction::Unknown);
        let said = match (report, action) {
            (Some(report), Some(action)) if *action == it.action && !report.proof.is_empty() => return self.settle_place(of, true, false, id),
            (_, Some(action)) if *action != it.action => format!("The run {id} looked for it and says: {}.", super::cut(&action.words(), 200)),
            (Some(report), _) if !report.line.trim().is_empty() => format!("The run {id} looked for it and could not show it: {}.", super::cut(report.line.trim_end_matches('.'), 200)),
            _ => format!("The run {id} looked for it and found no answer."),
        };
        if let Some(place) = self.s.places.get_mut(of) {
            place.1 = said;
        }
    }

    /// Words without a choice, and a question that went away, say nothing: it
    /// is asked again.
    fn place_answer(&mut self, of: &str, choice: Option<u8>, todo: &str, answered: bool) {
        if answered && choice != Some(0) {
            self.yes_in_doubt(todo, of);
        }
        match choice {
            Some(0) => self.settle_place(of, true, false, ""),
            Some(1) => {
                let Some((approval, run)) = of.split_once('|') else { return };
                self.effect(&format!("place:{of}:{}:end", self.s.seq), What::StandingEnd { id: approval.to_owned(), why: format!("you said that the run {run} did something else") });
            }
            _ => {}
        }
    }

    /// "It was something else" is said after the yes to the next start of the
    /// same step: that yes counted on a run that did what is approved.
    fn yes_in_doubt(&mut self, todo: &str, of: &str) {
        let run = of.split_once('|').map_or(of, |(_, run)| run);
        if let Some(rec) = self.s.items.get_mut(todo)
            && rec.yes.take().is_some()
        {
            rec.changed = format!("your answer about the run {run} was not \"{}\"", super::asks::AS_APPROVED);
        }
    }

    /// Writes what is known now of the place of a run.
    fn settle_place(&mut self, of: &str, good: bool, unsaid: bool, by: &str) {
        let Some((approval, run)) = of.split_once('|') else { return };
        let Some(it) = self.f.standing.iter().find(|s| s.id == approval) else { return };
        let Some(used) = it.used.iter().find(|u| u.run == run) else { return };
        let line = super::standing::LogLine { at_ms: self.c.wall_ms, approval: approval.to_owned(), item: used.item.clone(), run: run.to_owned(), action: it.action.clone(), place: it.action.place(), outcome: Some(good), unsaid, said_by: by.to_owned() };
        self.effect(&format!("place:{of}:{}", self.s.seq), What::StandingLog(line));
    }

    /// The Keeper's open questions that nothing waits for: another engine had
    /// the factory, or a person took an answer back. They are withdrawn.
    fn old_questions(&mut self) {
        let facts = self.f;
        for ask in facts.asks.old_questions(&self.s.asked) {
            self.effect(&format!("withdraw:{}:{}", ask.new.key, ask.rev), What::Withdraw(ask.new.key.clone()));
        }
    }

    /// A person took an answer back, or gave another one after it, or answered
    /// a question that nothing waits for: what the step may do is not sure any
    /// more, and is asked again.
    fn other_answers(&mut self) {
        let facts = self.f;
        let ours = facts.asks.of_the_keeper();
        // An answer can disappear through retention or a lost file. Do not
        // keep sending an unprovable yes to a runner that must refuse it.
        for (id, rec) in &mut self.s.items {
            if rec.yes.is_some()
                && !self.s.runs.values().any(|run| run.active() && run.item.as_ref() == Some(id))
                && !facts.asks.permits_start(id, &rec.yes_id)
                && rec.yes_id.rsplit_once('@').is_none_or(|(key, rev)| facts.asks.keepers(key).is_none_or(|ask| ask.rev.to_string() == rev))
            {
                rec.yes = None;
                rec.changed = "the earlier answer cannot be found".into();
            }
        }
        self.s.heard.retain(|key, _| ours.iter().any(|a| a.new.key == *key));
        let mut last_words = Vec::new();
        for ask in ours {
            let heard = self.s.heard.get(&ask.new.key);
            // One that is withdrawn says something only when its answer was
            // taken back, and the state that knew it was lost.
            if ask.withdrawn && heard.is_none() || self.s.asked.contains_key(&ask.new.key) || heard == Some(&ask.rev) {
                continue;
            }
            let known = self.s.heard.insert(ask.new.key.clone(), ask.rev).is_some();
            if let Some(of) = ask.new.key.strip_prefix("ask:place:").and_then(|key| key.rsplit_once(':')) {
                if known && !ask.withdrawn {
                    self.s.places.insert(of.0.to_owned(), (self.now, "You took your answer back.".into()));
                    self.settle_place(of.0, false, true, "");
                }
                let good = ask.answer.as_ref().is_some_and(|a| super::asks::meant(&ask.new, a.choice) == Some(0));
                if !ask.withdrawn && !good && (known || ask.answer.is_some()) {
                    self.yes_in_doubt(&ask.new.todo, of.0);
                }
                continue;
            }
            // Its withdrawal is on the way, and nobody said anything there: a yes
            // to another question stays.
            if !known
                && super::asks::is_open(ask)
                && self.s.items.get(&ask.new.todo).and_then(|rec| rec.yes_id.rsplit_once('@')).is_some_and(|(of, _)| of != ask.new.key)
            {
                continue;
            }
            let used = self.yes_used(&ask.new.todo);
            if let Some(rec) = self.s.items.get_mut(&ask.new.todo)
                && rec.yes.take().is_some()
                && !known
                && !used
            {
                // The next question says why the yes to this one is not enough.
                rec.changed = OLDER_ANSWER.into();
            }
            // "Not now" is too late for work that is finished: its own
            // question ("is this right?") waits for the person.
            let finished = self.s.items.get(&ask.new.todo).is_some_and(|r| r.finished.is_some());
            // "Not now" and "Cancel it" need no new question; a yes does.
            // "It is done" is no yes to the run that began in the meantime.
            let said = super::asks::meant(&ask.new, ask.answer.as_ref().and_then(|a| a.choice)).map(|said| if said == 3 { 1 } else { said });
            if known
                && ask.new.key.starts_with(&format!("{KEEPER_KEYS}start:"))
                && let Some(answer) = ask.answer.as_ref().filter(|_| said == Some(2) || (said == Some(1) && !finished))
            {
                last_words.push((AskedRec { new: ask.new.clone(), why: AskWhy::Start, of: ask.new.todo.clone(), ..AskedRec::default() }, said, answer.text.trim().to_owned()));
            }
        }
        for (asked, choice, text) in last_words {
            self.answer_item(&asked, choice, &text, "", false);
        }
    }

    /// Answers to the asks that something waits for.
    pub fn answers(&mut self) {
        self.old_questions();
        let facts = self.f;
        let mut asked: Vec<(String, AskedRec)> = self.s.asked.iter().map(|(k, a)| (k.clone(), a.clone())).collect();
        // The last word comes last; of two in one moment, what is no yes.
        asked.sort_by_key(|(key, _)| facts.asks.keepers(key).and_then(|ask| ask.answer.as_ref().map(|a| (a.at_ms, super::asks::meant(&ask.new, a.choice) != Some(0)))));
        for (key, rec) in asked {
            let Some(ask) = facts.asks.keepers(&key) else {
                if !self.s.waits_for(&key) {
                    // It got lost: ask again, with a new key.
                    self.s.asked.remove(&key);
                    self.ask_once_more(&key, &rec);
                }
                continue;
            };
            if super::asks::is_open(ask) {
                continue;
            }
            self.s.asked.remove(&key);
            self.s.heard.insert(key.clone(), ask.rev);
            if !rec.new.start_rule.is_empty() && rec.why == AskWhy::Start && ask.answer.as_ref().is_some_and(|a| a.by.starts_with("rule: ")) {
                let valid = self.item(&rec.of).zip(self.s.items.get(&rec.of)).is_some_and(|(item, state)| {
                    rec.yes_for == super::lanes::yes_for(&state.hint, &item.text_hash)
                        && super::policy::rule(facts, item, state).as_ref() == Some(&rec.new.start_rule)
                });
                if !valid { self.ask_once_more(&key, &rec); continue; }
            }
            if ask.answer.as_ref().is_some_and(|a| a.taken) {
                // Nobody but a person answers a question of the Keeper.
                self.ask_once_more(&key, &rec);
                continue;
            }
            let (choice, text) = ask.answer.as_ref().map_or((Some(1), String::new()), |a| (super::asks::meant(&ask.new, a.choice), a.text.trim().to_owned()));
            match rec.why {
                AskWhy::Keep => match choice {
                    Some(0) => self.loop_act(&rec.of, LoopAct::Keep),
                    Some(1) if ask.answer.is_some() => self.loop_act(&rec.of, LoopAct::Retire),
                    _ => {}
                },
                AskWhy::File => {}
                AskWhy::Place => self.place_answer(&rec.of, choice.filter(|_| ask.answer.is_some()), &rec.new.todo, ask.answer.is_some()),
                AskWhy::Offer => self.offer_answer(&rec.of, choice == Some(0) && ask.answer.is_some()),
                _ if self.s.items.get(&rec.of).is_some_and(|r| r.asked.as_ref() == Some(&key)) => self.answer_item(&rec, choice, &text, &format!("{key}@{}", ask.rev), ask.answer.is_none()),
                _ => {
                    if let Some(item) = self.s.items.get_mut(&rec.of).filter(|_| choice != Some(0)) {
                        item.yes = None;
                    }
                }
            }
        }
        self.other_answers();
        // An item never waits for an ask that nobody knows.
        let known = &self.s.asked;
        for rec in self.s.items.values_mut() {
            if rec.asked.as_ref().is_some_and(|key| !known.contains_key(key)) {
                rec.asked = None;
            }
        }
    }

    fn ask_once_more(&mut self, old: &str, rec: &AskedRec) {
        if matches!(rec.why, AskWhy::Start | AskWhy::Need) {
            // The queue asks it anew, with what is true now.
            if let Some(item) = self.s.items.get_mut(&rec.of).filter(|i| i.asked.as_deref() == Some(old)) {
                item.asked = None;
            }
            return;
        }
        let key = self.ask(rec.why, &rec.of, rec.new.clone());
        if let Some(item) = self.s.items.get_mut(&rec.of)
            && item.asked.as_deref() == Some(old)
        {
            if item.finished.as_deref() == Some(old) {
                item.finished = Some(key.clone());
            }
            item.asked = Some(key);
        }
    }

    /// The person knows that a lost run did the work of this stage.
    fn is_done(&mut self, id: &str, said: String) {
        let facts = self.f;
        let Some(item) = self.item(id) else { return };
        let Some(rec) = self.s.items.get_mut(id) else { return };
        (rec.last, rec.ran, rec.ran_said, rec.logged) = (None, None, String::new(), None);
        if let Some(next) = super::decide::next_stage(facts, item, &rec.stage) {
            rec.stage = next;
            super::decide::new_stage(rec);
            return;
        }
        let key = self.close_accepted(id, said);
        if let Some(rec) = self.s.items.get_mut(id) {
            (rec.finished, rec.finished_lane) = (Some(key), Some(Lane::Do));
        }
    }

    /// `answer`: which answer it is, of all; `choice`: what it means.
    fn answer_item(&mut self, asked: &AskedRec, choice: Option<u8>, text: &str, answer: &str, withdrawn: bool) {
        let id = asked.of.clone();
        let planner = self.file().planner_agent().is_some();
        // Its request, when the question said that the answer is for both.
        let always = asked.why == AskWhy::Start && choice == Some(super::always::ALWAYS);
        let choice = if always { Some(0) } else { choice };
        if asked.why == AskWhy::Finished && choice == Some(0)
            && let Some(item) = self.item(&id)
            && let Some(rec) = self.s.items.get(&id)
            && asked.yes_for != super::lanes::yes_for(&rec.hint, &item.text_hash)
        {
            let mut again = asked.clone();
            again.new.title = format!("{}: is this right?", super::cut(&item.title, 90));
            again.new.reason = format!("The step changed after this result. Check it against the current step.\n\n{}", asked.new.reason);
            self.ask_once_more(&asked.new.key, &again);
            return;
        }
        if asked.why == AskWhy::Start && !withdrawn && choice.is_some() {
            let action = self.s.items.get(&id).and_then(|r| r.hint.action.clone());
            self.agreed(action.as_ref(), choice == Some(0));
        }
        let request = (asked.why == AskWhy::Finished && choice == Some(0) && !withdrawn && asked.new.reason.contains(ONLY_END)).then(|| self.item(&id).and_then(|i| self.only_step(i))).flatten();
        let seq = self.s.seq;
        let Some(rec) = self.s.items.get_mut(&id) else { return };
        rec.asked = None;
        if choice != Some(0) {
            // No, or the person's own words: an earlier yes is over too.
            rec.yes = None;
            rec.changed.clear();
        }
        let finished = asked.why == AskWhy::Finished;
        let kind = kind_of(rec, self.f.items.iter().find(|i| i.id == id));
        let note = |start: &str| if text.is_empty() { start.to_owned() } else { format!("a person says: {text}") };
        if asked.why == AskWhy::Blocked && choice == Some(3) && !withdrawn {
            // It was merged by hand: that is the whole step.
            if let Some(last) = self.item(&id).map(|item| self.acts_at(item)) && let Some(rec) = self.s.items.get_mut(&id) {
                rec.stage = last;
            }
            self.is_done(&id, note("You said that it is done."));
            return;
        }
        if asked.why == AskWhy::Start && choice == Some(3) && !withdrawn {
            self.is_done(&id, note("You said that it is done."));
            return;
        }
        match (asked.why, choice) {
            _ if withdrawn && !finished => rec.aside = Some("its question was taken back".into()),
            // Without a question the work goes to the person's review.
            (AskWhy::Finished, _) if withdrawn => {
                let said = rec.said.clone();
                let key = self.submit(&id, said);
                if let Some(rec) = self.s.items.get_mut(&id) {
                    (rec.finished, rec.finished_lane) = (Some(key), Some(Lane::Show));
                }
            }
            (AskWhy::Finished, Some(0)) => {
                rec.seen = Default::default();
                let said = note(&format!("Accepted: {}", super::cut(&rec.said, 300)));
                let key = self.close_accepted(&id, said);
                if let Some(rec) = self.s.items.get_mut(&id) {
                    (rec.finished, rec.finished_lane) = (Some(key), Some(Lane::Do));
                }
                if let Some(request) = request.filter(|r| asked.new.about == super::ends::request_mark(r)) {
                    self.accepted(request);
                }
                self.learn(&kind, Lane::Ask, true);
            }
            (AskWhy::Finished, Some(1) | None) => {
                self.learn(&kind, Lane::Ask, false);
                self.begin_again(&id, text);
            }
            (_, Some(2)) => {
                // The worker may have finished in this same decision. Only the
                // cancellation goes to the book, even if the end was held.
                if let Some(end) = rec.finished.take() {
                    self.s.outbox.retain(|effect| effect.key != end);
                }
                let key = format!("cancel:{id}:{seq}");
                (rec.finished, rec.finished_lane) = (Some(key.clone()), Some(Lane::Do));
                self.effect(&key, What::Todo(vec![TodoOp::Cancel { id, reason: Some(note("You cancelled it.")), resolution: None::<Resolution> }]));
            }
            (_, Some(1)) => {
                let look = rec.ran.as_ref().filter(|_| asked.new.choices.iter().any(|word| word == super::asks::LOOK_FIRST)).map(|run| if run == super::starts::SOME_RUN { "you look first if it ran already".into() } else { format!("you look first what the run {run} did (the folder runs/{run} of this factory)") });
                rec.aside = Some(look.unwrap_or_else(|| note("by you")));
            }
            (AskWhy::Start, Some(0)) => {
                (rec.yes, rec.yes_thing) = (Some(asked.yes_for.clone()), asked.thing.clone());
                (rec.yes_id, rec.yes_free) = (answer.to_owned(), 0);
                rec.yes_ends = asked.new.reason.contains(ONLY_START);
                rec.yes_request = asked.new.about.clone();
                rec.changed.clear();
            }
            (AskWhy::Need, Some(0)) => {
                // An older question without the dependency id must be asked again.
                if let Some(need) = asked.new.about.strip_prefix("need:")
                    && self.f.items.iter().any(|i| i.id == id && i.needs.iter().any(|(n, _)| n == need))
                {
                    rec.waived.push(need.to_owned());
                }
            }
            // Its pull request was closed by hand: a new one, from the start.
            (AskWhy::Blocked, Some(0)) if asked.new.choices.iter().any(|word| word == super::asks::BUILD_AGAIN) => {
                let words = note("its pull request was closed by hand, and you want it built again: it needs a new one");
                if planner {
                    (rec.planning, rec.blocked) = (true, Some(words));
                    planner::add(&mut self.s.planner, PlanWhy::Blocked(id));
                } else if let Some(item) = self.f.items.iter().find(|i| i.id == id) {
                    super::decide::again(rec, item, self.f, &words);
                }
                if let Some(rec) = self.s.items.get_mut(&asked.of) {
                    (rec.thing, rec.yes_thing, rec.check_since) = Default::default();
                }
            }
            // The person's own words, and no choice: they are not a yes.
            (AskWhy::Start | AskWhy::Need, _) => {
                rec.last = Some(Again::Failed(note("")));
                if planner {
                    (rec.planning, rec.blocked) = (true, Some(note("")));
                    planner::add(&mut self.s.planner, PlanWhy::Blocked(id));
                } else {
                    rec.aside = Some(super::cut(&note(""), 200));
                }
            }
            (_, _) => {
                // Try again, or plan it again, with what the person said.
                (rec.tries, rec.replanned, rec.partial, rec.partial_all, rec.planned) = (0, false, 0, 0, None);
                if !text.is_empty() {
                    rec.last = Some(Again::Failed(note("")));
                }
            }
        }
    }
}
