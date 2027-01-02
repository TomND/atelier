//! What the end of a run means: for its item, its loop, the Planner, its
//! agent program and the standing approval that it used.

use crate::todos::{Level, TodoOp, TodoUpdate};
use crate::works::{AskKind, Lane, LoopResult, LoopRun, LoopWord, NewAsk, Proof};

use super::budget::Fault;
use super::decide::{Core, new_stage, next_stage};
use super::lanes::{LaneHint, PullIs, is_act, settle, since_yes, stakes};
use super::planner::{self, PlanWhy};
use super::queue::{ItemRec, WorkItem};
use super::spec::AlertKind;
use super::standing::{LogLine, Standing, StandingAction, Fits, fits};
use super::state::{AskWhy, Failure, LoopDue, Outcome, Phase, Role, RunFact, RunRec, What, Why};
use super::talk::{Again, Report, Word, accept_plan, accept_steps};
use super::{HOUR, MIN, SECOND, loops, resources};

/// So long after a merge that changed nothing its pull request is looked at
/// again (the forge is asked each minute).
const LOOK_MS: u64 = 3 * super::MIN;

/// How the reason of a run begins that a person's no stopped.
pub(super) const NO_YES: &str = "you took your yes back while it worked";
/// The same when what the yes was for became another thing.
pub(super) const CHANGED: &str = "it was stopped while it worked";
/// What the next run is told when the last one may have acted outside.
const LOOK_FIRST: &str = "It may already have done what it was started for: look first whether that is so, and do not do it a second time";
/// How a question says that its answer is also for the request of the step.
pub(super) const ONLY_START: &str = " It is the only step of your request, so your yes ends the request too when this has happened and no user of the product sees a change.";
pub(super) const ONLY_END: &str = " It is the only step of your request, so \"Accept\" is for the request too.";

pub(super) fn request_mark(request: &WorkItem) -> String {
    format!("request:{}:{}", request.id, request.text_hash)
}

const MAX_SHOWN: usize = 500;
/// So many plans with steps for others and none for a request: then it has none.
const LEFT_OUT: u32 = 3;
/// The title of the question about it.
pub(super) const TOO_LARGE: &str = "its plan has too many steps";
/// A continued conversation that fails so early did not continue.
const EARLY_MS: u64 = 60 * SECOND;
/// Partial results in a row without a new proof, and in all: then it is a try.
const PARTIAL_ROW: u32 = 3;
const PARTIAL_ALL: u32 = 12;
/// From the third interruption in a row on, the next run waits.
const INTERRUPTED: u32 = 3;
const INTERRUPTED_WAIT_MS: u64 = 10 * MIN;
const INTERRUPTED_MAX_MS: u64 = 2 * HOUR;
/// How long a worker can put its step off.
const LATER_MIN_MS: u64 = 5 * MIN;
const LATER_MS: u64 = 30 * MIN;
const LATER_MAX_MS: u64 = 24 * HOUR;
/// So often in a row, or for so long: then a person hears it.
const PUT_OFF: u32 = 8;
const PUT_OFF_MS: u64 = 3 * 24 * HOUR;
/// A run that only says what the report did not say: how long it works, and
/// how long the finished work waits for it.
pub(super) const WORDS_LIMIT_MS: u64 = 5 * MIN;
const WORDS_WAIT_MS: u64 = 10 * MIN;
/// How the key of the line in the history begins that says so.
pub(super) const WORDS_KEY: &str = "unclear:";
/// The Planner, or a loop, fails so often in a row before a person hears it.
const FAILS: u32 = 3;
/// A runner that did not come after so many starts gives its place back.
pub(super) const MAX_ASKED_AGAIN: u32 = 4;

/// The next run of work that acts outside hears it.
fn look_first(rec: &mut ItemRec) {
    if let Some(Again::Interrupted(why) | Again::Failed(why) | Again::Partial(why) | Again::CheckFailed(why)) = &mut rec.last
        && !why.contains(LOOK_FIRST)
    {
        *why = format!("{why}. {LOOK_FIRST}");
    }
    if let Some(Again::Flagged(flags)) = &mut rec.last
        && !flags.iter().any(|flag| flag == LOOK_FIRST)
    {
        flags.push(LOOK_FIRST.into());
    }
}

/// The next run hears of the one that perhaps acted already, also when a
/// person said something else in the meantime.
pub(super) fn tell_of_it(rec: &mut ItemRec) {
    let Some(run) = rec.ran.as_ref().filter(|_| !told_of_it(rec)) else { return };
    if rec.last.is_none() {
        rec.last = Some(Again::Interrupted(if rec.ran_said.is_empty() { "an earlier run of it is not known here any more".into() } else { format!("the run {run} {}", rec.ran_said) }));
    }
    look_first(rec);
}

/// Its next run is told to look first what an earlier one did.
pub(super) fn told_of_it(rec: &ItemRec) -> bool {
    match &rec.last {
        Some(Again::Interrupted(why) | Again::Failed(why) | Again::Partial(why) | Again::CheckFailed(why)) => why.contains(LOOK_FIRST),
        Some(Again::Flagged(flags)) => flags.iter().any(|flag| flag == LOOK_FIRST),
        _ => false,
    }
}

/// How the last run of a step ended, for the question whether it runs again.
pub(super) fn how_it_ended(last: Option<&Again>) -> String {
    let said = |why: &str| super::cut(why.split(LOOK_FIRST).next().unwrap_or_default().trim_end_matches([' ', '.']), 150);
    match last {
        Some(Again::CheckFailed(why)) => format!("was finished, and its check says \"{}\"", said(why)),
        Some(Again::Flagged(flags)) => format!("was finished, and its report has an error ({})", super::cut(&flags.iter().filter(|flag| *flag != LOOK_FIRST).cloned().collect::<Vec<_>>().join(", "), 150)),
        Some(Again::Failed(why) | Again::Interrupted(why) | Again::Partial(why)) => format!("ended (\"{}\")", said(why)),
        _ => "was finished".into(),
    }
}

/// Before what the owner looks at in the round instead of a question.
const NEW_PART: &str = "New, please look: ";

impl<'a> Core<'a> {
    /// A run is over, whoever says it.
    pub fn end_run(&mut self, id: &str, outcome: Outcome, report: Option<&Report>, flags: &[String]) {
        let now = self.now;
        let Some(run) = self.s.runs.get_mut(id) else { return };
        let diagnostic = match &outcome {
            Outcome::Failed(why) | Outcome::Crashed(why) => Some(why.as_str()),
            Outcome::Good => report.filter(|r| r.result == Word::Failed).map(|r| r.line.as_str()),
            _ => None,
        };
        let outcome = if diagnostic.is_some_and(|line| super::budget::fault(&run.program, line, self.c) == Some(Fault::Offline)) {
            Outcome::Fault(Fault::Offline)
        } else { outcome };
        // A run that was finished before the stop reached it is finished.
        let outcome = match run.kill {
            Some(why) if outcome != Outcome::Good || report.is_none() => match why {
                Why::NoProgress => Outcome::NoProgress,
                Why::OverTime => Outcome::OverTime,
                Why::Stop | Why::Emergency | Why::Closed | Why::NoYes => Outcome::Stopped,
                Why::NotStarted | Why::Unknown => Outcome::Interrupted,
            },
            _ => outcome,
        };
        let started = run.phase == Phase::Running;
        run.phase = Phase::Ended(outcome.clone());
        let run = run.clone();
        resources::give_back(&mut self.s.resources, id);
        self.program(id, &run, &outcome);
        self.changed_files(id, &run);
        // However it ended: the next look before a run has these changes in it.
        if let Some(item) = run.item.as_ref().filter(|_| run.role == Role::Maker) {
            self.saw(item, id);
        }
        self.used(id, &run, &outcome, report);
        if let [PlanWhy::Question(turn)] = run.whys.as_slice() && turn.starts_with("chat:") {
            // Only the normal, attributed CLI may change work. Never interpret
            // a chat reply as planner steps, a proposal or an answer to an ask.
            self.s.planner.run = None;
            let text = match (&outcome, report) {
                (Outcome::Good, Some(r)) if r.result != Word::Failed && !r.line.trim().is_empty() => r.line.clone(),
                (Outcome::Good, Some(r)) => format!("! Failed: {}", r.line),
                (Outcome::Good, None) => "! Failed: the agent returned no reply.".into(),
                _ => format!("! Failed: {outcome:?}"),
            };
            self.effect(&format!("back:{turn}"), What::AnswerBack { question: turn.clone(), text });
            return;
        }
        if (run.yes.is_some() || run.standing.is_some()) && matches!(run.kill, Some(Why::NoYes | Why::Closed)) {
            self.tell_what_it_did(id, &run, &outcome, report);
        }
        if outcome == Outcome::Good
            && let Some(report) = report
        {
            self.answers_back(&run, report);
            self.proposed(id, &run, report);
        }
        match run.role {
            Role::Probe => {}
            Role::Planner if super::told::only_answers(&run) => self.told_end(id, &run, &outcome, report),
            Role::Planner if never_came(&run) => {
                // Its reasons are still there; the next one waits longer.
                (self.s.planner.run, self.s.planner.last_ms, self.s.planner.last_active) = (None, self.c.wall_ms, now);
                self.s.planner.failed += 1;
                for why in run.whys {
                    if !self.s.planner.due.contains(&why) {
                        self.s.planner.due.push(why);
                    }
                }
            }
            Role::Planner => self.planner_end(id, &run, &outcome, report),
            Role::Loop => self.loop_end(id, &run, &outcome, report, started),
            Role::Maker | Role::Checker => {
                let item = run.item.clone().unwrap_or_default();
                // A result that comes too late changes nothing.
                if self.s.items.get(&item).is_none_or(|r| r.stage != run.stage || r.finished.is_some()) {
                    return;
                }
                let ran = now.saturating_sub(run.started_active);
                self.item_end(&item, id, &run, outcome, report, flags, started, ran);
            }
        }
    }

    /// What it says to the questions that the person asked back.
    fn answers_back(&mut self, run: &RunRec, report: &Report) {
        let facts = self.f;
        let said = report.answers();
        for (id, ask, _) in facts.asks.questions() {
            let asked = run.whys.contains(&PlanWhy::Question(id.clone()));
            let may = run.role == Role::Planner || run.role == Role::Maker && !ask.new.todo.is_empty() && run.item.as_ref() == Some(&ask.new.todo);
            let text = said.iter().find(|(of, _)| may && *of == id).map(|(_, text)| text.clone());
            // Asked one time: the person sees that there is no answer.
            if let Some(text) = text.or_else(|| (asked && report.result != Word::Failed).then(|| "The Planner read your question and gave no answer.".to_owned())) {
                self.effect(&format!("back:{id}"), What::AnswerBack { question: id, text });
            }
        }
    }

    /// The person's no came while it worked: what is done already?
    fn tell_what_it_did(&mut self, id: &str, run: &RunRec, outcome: &Outcome, report: Option<&Report>) {
        let item = run.item.clone().unwrap_or_default();
        let name = self.item(&item).map_or_else(|| item.clone(), |i| super::cut(&i.title, 80));
        let did = if !run.seen {
            format!("the run {id} had not begun")
        } else {
            let said = report.map(|r| r.line.as_str()).filter(|l| !l.is_empty()).map(|l| format!("; it said: {}", super::cut(l, 150))).unwrap_or_default();
            let minutes = self.now.saturating_sub(run.started_active) / MIN;
            let end = if *outcome == Outcome::Good { "it was finished before the stop reached it" } else { "it can have done a part" };
            format!("it had worked for {minutes} min, and {end}: look at the run {id}{said}")
        };
        let changed = self.s.items.get(&item).map(|rec| rec.changed.clone()).unwrap_or_default();
        if let Some(rec) = self.s.items.get_mut(&item).filter(|_| *outcome != Outcome::Good) {
            rec.last = Some(Again::Interrupted(format!("{}: {did}", if changed.is_empty() { NO_YES } else { CHANGED })));
        }
        let why = if run.standing.is_some() && changed.is_empty() { "its standing approval ended".to_owned() } else if changed.is_empty() { "you said no".to_owned() } else { format!("your yes was for another thing ({changed})") };
        self.alert(&format!("no:{id}"), AlertKind::Wrong, format!("\"{name}\" was stopped, because {why}: {did}"));
    }

    /// What it says about its agent program.
    fn program(&mut self, id: &str, run: &RunRec, outcome: &Outcome) {
        if run.program.is_empty() {
            return;
        }
        let clock = self.c;
        let budget = self.s.budgets.entry(run.program.clone()).or_default();
        let probe = budget.probe.as_deref() == Some(id);
        if probe {
            budget.probe = None;
        }
        match outcome {
            // A run from before the limit says what is known. When the program
            // is to be tried again, only the run that tries it decides.
            Outcome::Fault(Fault::Limit { .. } | Fault::Offline) if !probe && budget.hold.as_ref().is_some_and(|h| h.until_ms.is_none_or(|until| until <= clock.wall_ms)) => {}
            Outcome::Fault(fault) => budget.hit(fault, clock),
            Outcome::Interrupted if probe && (never_came(run) || (run.kill.is_none() && !self.repair)) => {
                budget.hold = None;
                budget.hit(&Fault::Limit { resets_ms: None }, clock);
            }
            Outcome::Good => {
                budget.good += 1;
                if probe {
                    budget.worked();
                }
            }
            // It did not answer: the program does not work yet.
            Outcome::Failed(_) | Outcome::Crashed(_) | Outcome::NoProgress | Outcome::OverTime if probe => {
                budget.hold = None;
                budget.hit(&Fault::Limit { resets_ms: None }, clock);
            }
            _ => {}
        }
    }

    /// The outcome of a use of a standing approval.
    fn used(&mut self, id: &str, run: &RunRec, outcome: &Outcome, report: Option<&Report>) {
        let Some(approval) = &run.standing else { return };
        let Some(it) = self.f.standing.iter().find(|s| s.id == *approval) else { return };
        let good = *outcome == Outcome::Good && report.is_some_and(|r| r.result == Word::Done);
        let fit = fits(&it.action, good, report.and_then(|r| r.hint.action.as_ref()));
        let line = LogLine { at_ms: self.c.wall_ms, approval: it.id.clone(), item: run.item.clone().unwrap_or_default(), run: id.to_owned(), action: it.action.clone(), place: it.action.place(), outcome: Some(good && fit == Fits::Yes), unsaid: fit == Fits::Unsaid, said_by: String::new() };
        self.effect(&format!("{id}:used"), What::StandingLog(line));
        if let Fits::No(why) = fit {
            self.alert(&format!("standing:{approval}"), AlertKind::Wrong, format!("a standing approval ended: {why}"));
            self.effect(&format!("{id}:standing-end"), What::StandingEnd { id: approval.clone(), why });
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn item_end(&mut self, item: &str, id: &str, run: &RunRec, outcome: Outcome, report: Option<&Report>, flags: &[String], started: bool, ran: u64) {
        let wall = self.c.wall_ms;
        let good_runs = self.s.budgets.get(&run.program).map_or(0, |b| b.good);
        let limit_name = run.program.clone();
        let mut often = 0;
        if matches!(run.again, Some(Again::Unclear(_))) && flags.is_empty() && run.kill != Some(Why::NoYes) && !(outcome == Outcome::Good && report.is_some_and(|r| matches!(r.result, Word::Done | Word::Partial | Word::Blocked | Word::Failed))) {
            // The work was done before: only the words are missing.
            self.no_words(item);
            return;
        }
        let Some(rec) = self.s.items.get_mut(item) else { return };
        if outcome != Outcome::Interrupted {
            rec.interrupted = 0;
        }
        // Only evidence that the worker never began can preserve a yes.
        let began = !matches!(outcome, Outcome::Failed(_)) && (run.seen || self.f.spent.contains_key(&run.spends)) && self.f.runs.get(id) != Some(&RunFact::Void);
        let acts = run.role == Role::Maker && run.kill != Some(Why::NoYes) && !run.spends.is_empty();
        let said = |how: &str| report.map_or_else(|| how.to_owned(), |r| format!("{how} (\"{}\")", super::cut(&r.line, 150)));
        let used_up = (acts && began && report.is_none_or(|r| r.result != Word::Done)).then(|| match (&outcome, report.map(|r| r.result)) {
            (Outcome::Stopped, _) => "was stopped".to_owned(),
            (Outcome::NoProgress, _) if run.same.is_empty() => "gave no sign of life and was ended".into(),
            (Outcome::NoProgress, _) => "did the same again and again and was ended".into(),
            (Outcome::OverTime, _) => "took too long and was ended".into(),
            (Outcome::Fault(_), _) => "could not go on".into(),
            (Outcome::Good, None) => "left no report".into(),
            (Outcome::Good, Some(Word::Partial)) => said("did only a part"),
            (Outcome::Good, Some(Word::Blocked)) => said("was blocked"),
            (Outcome::Good, Some(Word::Deferred)) => said("put the step off"),
            (Outcome::Good, _) => said("failed"),
            (Outcome::Crashed(_), _) => "crashed".into(),
            _ => "was interrupted".into(),
        });
        if acts && !began {
            rec.yes_free = rec.yes_free.saturating_add(1);
        }
        match outcome {
            Outcome::Fault(Fault::Offline) => rec.last = Some(Again::Interrupted(format!("{limit_name} is offline; retry after the connection recovers"))),
            Outcome::Fault(Fault::Login) => rec.last = Some(Again::Interrupted(format!("{limit_name} is not signed in"))),
            Outcome::Fault(Fault::Limit { .. }) => {
                // Others work with the same program: then the step is the reason.
                rec.limits = if good_runs > rec.limit_good { rec.limits + 1 } else { 1 };
                rec.limit_good = good_runs;
                rec.last = Some(Again::Interrupted(format!("the limit of {limit_name} was reached")));
                if rec.limits >= 3 {
                    rec.limits = 0;
                    self.try_failed(item, Again::Failed(format!("{limit_name} reached its limit three times on this step, and not on others")));
                }
            }
            // What it did is told already.
            Outcome::Stopped if run.kill == Some(Why::NoYes) => {}
            Outcome::Stopped => rec.last = Some(Again::Interrupted("it was stopped".into())),
            Outcome::Interrupted => {
                if never_came(run) {
                    rec.interrupted += 1;
                    rec.deferred = Some((wall, wall + lost_wait(rec.interrupted)));
                } else if (started || !self.repair) && run.kill.is_none() {
                    // Also when nobody saw it live: else it starts without end.
                    rec.interrupted += 1;
                    if rec.interrupted >= INTERRUPTED {
                        rec.deferred = Some((wall, wall + lost_wait(rec.interrupted - INTERRUPTED + 1)));
                        often = rec.interrupted;
                    }
                }
                if started {
                    rec.last = Some(Again::Interrupted("the computer or the runner stopped".into()));
                }
            }
            Outcome::Crashed(why) => self.crashed(item, run, why, ran),
            Outcome::Failed(why) => self.try_failed(item, Again::Failed(why)),
            Outcome::NoProgress => self.try_failed(item, Again::Failed(run.no_progress())),
            Outcome::OverTime => self.try_failed(item, Again::Failed("it took longer than its time limit".into())),
            Outcome::Good => match report {
                None => self.crashed(item, run, "it left no report".into(), ran),
                Some(report) => {
                    rec.limits = 0;
                    self.reported(item, id, run, report, flags);
                }
            },
        }
        if let Some(how) = used_up
            && let Some(rec) = self.s.items.get_mut(item)
        {
            let at = super::when::slot(i64::from(self.c.offset_min) + (wall / MIN) as i64).replace('T', " ");
            (rec.yes, rec.logged, rec.ran, rec.ran_said) = (None, None, Some(id.to_owned()), format!("{how} at {at}"));
            look_first(rec);
        }
        if often > 0 {
            let name = self.item(item).map_or_else(|| item.to_owned(), |i| super::cut(&i.title, 80));
            self.alert(&format!("interrupted:{item}"), AlertKind::Wrong, format!("the work on \"{name}\" ended {often} times without a result: its runner stops; the next start waits"));
        }
    }

    fn crashed(&mut self, item: &str, run: &RunRec, why: String, ran: u64) {
        if let Some(rec) = self.s.items.get_mut(item)
            && run.resume.is_some()
            && ran < EARLY_MS
            && !rec.crashed_resume
        {
            // The conversation could not be continued: begin a new one.
            (rec.crashed_resume, rec.session) = (true, None);
            return;
        }
        self.try_failed(item, Again::Failed(why));
    }

    /// One try less. After the last one: a new plan, once; then a person.
    pub fn try_failed(&mut self, item: &str, why: Again) {
        let limit = self.file().base.limits.tries.max(1);
        let planner = self.file().planner_agent().is_some();
        let Some(rec) = self.s.items.get_mut(item) else { return };
        rec.tries = rec.tries.saturating_add(1).min(limit);
        (rec.partial, rec.partial_all) = (0, 0);
        self.s.failures.push(Failure { active_ms: self.now, item: item.to_owned(), text: why.words() });
        if rec.tries == 1 { rec.errors.clear(); }
        rec.errors.push(super::cut(&why.words(), 120));
        if rec.errors.len() > 3 { rec.errors.remove(0); }
        rec.last = Some(why);
        if rec.tries < limit {
            return;
        }
        if planner && !rec.replanned {
            (rec.replanned, rec.planning, rec.tries) = (true, true, 0);
            rec.blocked = None;
            planner::add(&mut self.s.planner, PlanWhy::Again(item.to_owned()));
            return;
        }
        let (tries, replanned) = (rec.tries, rec.replanned);
        let summary = if !planner { "No planner is configured to diagnose this step.".to_owned() }
            else if rec.diagnosis.is_empty() { "The new plan did not fix the failure.".to_owned() }
            else { format!("The new plan failed. Planner: {}", rec.diagnosis) };
        let mut last = summary;
        for (index, error) in rec.errors.iter().enumerate() {
            last.push_str(&format!("\n{}. {error}", index + 1));
        }
        let title = self.item(item).map(|i| super::cut(&i.title, 80)).unwrap_or_default();
        let new = NewAsk { kind: AskKind::Decide, title: format!("{title} failed {tries} times{}", if replanned { ", also after a new plan" } else { "" }), reason: last, choices: vec!["Put aside".into(), "Try again".into(), "Cancel it".into()], recommended: Some(1), no_answer: "It waits.".into(), undo: true, todo: item.to_owned(), ..NewAsk::default() };
        self.ask_item(AskWhy::Failed, item, new);
    }

    /// Merges that changed nothing, after a new look at their pull request. It
    /// is another one now: that needs its own check, and its own yes. It is the
    /// same after the time of a look: the run failed like each other.
    pub fn looks(&mut self) {
        let ids: Vec<String> = self.s.items.iter().filter(|(_, rec)| rec.look.is_some()).map(|(id, _)| id.clone()).collect();
        for id in ids {
            let (now, open) = (self.now, self.item(&id).is_some_and(|item| item.forge == PullIs::Unknown && !item.thing.known()));
            let Some(rec) = self.s.items.get_mut(&id) else { continue };
            let Some((on, why, since)) = rec.look.clone() else { continue };
            let waited = now.saturating_sub(since);
            if on.changed(&rec.thing).is_some() {
                rec.look = None;
            } else if waited >= if open { super::starts::LATE_CHECK_MS } else { LOOK_MS } {
                rec.look = None;
                self.try_failed(&id, Again::Failed(why));
                if let Some(rec) = self.s.items.get_mut(&id).filter(|r| !r.ran_said.is_empty()) {
                    look_first(rec);
                }
            }
        }
    }

    /// An ask that an item waits for.
    pub fn ask_item(&mut self, why: AskWhy, item: &str, mut new: NewAsk) -> String {
        new.goal = self.item(item).and_then(|i| i.goal.clone()).unwrap_or_default();
        let key = self.ask(why, item, new);
        if let Some(rec) = self.s.items.get_mut(item) {
            rec.asked = Some(key.clone());
        }
        key
    }

    /// The worker said something about its step.
    fn reported(&mut self, item: &str, id: &str, run: &RunRec, report: &Report, flags: &[String]) {
        let wall = self.c.wall_ms;
        let line = if report.line.is_empty() { "it said nothing more".to_owned() } else { report.line.clone() };
        let planner = self.file().planner_agent().is_some();
        let limit = self.file().more.limits.put_back;
        let Some(rec) = self.s.items.get_mut(item) else { return };
        if report.result != Word::Deferred {
            (rec.put_off, rec.put_off_since) = (0, None);
        }
        let new_proof = report.proof.iter().any(|p| !rec.proofs.iter().any(|old| old.target == p.target));
        for proof in &report.proof {
            if !rec.proofs.iter().any(|old| old.target == proof.target) && rec.proofs.len() < 100 {
                rec.proofs.push(proof.clone());
            }
        }
        match report.result {
            Word::Done if run.role == Role::Checker => self.checked(item, run, report, flags, line),
            Word::Done if !flags.is_empty() => self.try_failed(item, Again::Flagged(flags.to_vec())),
            Word::Done => self.made(item, id, run, report, line),
            Word::Partial => {
                rec.partial = if new_proof { 0 } else { rec.partial + 1 };
                rec.partial_all += 1;
                if rec.partial >= PARTIAL_ROW || rec.partial_all >= PARTIAL_ALL {
                    self.try_failed(item, Again::Failed(format!("it is still not finished: {line}")));
                } else {
                    rec.last = Some(Again::Partial(line));
                }
            }
            Word::Blocked => {
                // The same reason again, after the Planner looked at it.
                if rec.blocked.as_ref() == Some(&line) || !planner {
                    rec.blocked = Some(line.clone());
                    rec.last = Some(Again::Failed(format!("it was blocked: {line}")));
                    let title = self.item(item).map(|i| super::cut(&i.title, 80)).unwrap_or_default();
                    let new = NewAsk { kind: AskKind::Decide, title: format!("{title} is blocked"), reason: line, choices: vec!["Put aside".into(), "Try again".into(), "Cancel it".into()], no_answer: "It waits.".into(), undo: true, todo: item.to_owned(), ..NewAsk::default() };
                    self.ask_item(AskWhy::Blocked, item, new);
                    return;
                }
                let other = rec.blocked.is_some();
                if other {
                    // Always another reason: that ends too.
                    self.try_failed(item, Again::Failed(format!("it is blocked: {line}")));
                }
                if let Some(rec) = self.s.items.get_mut(item)
                    && rec.asked.is_none()
                {
                    rec.last = Some(Again::Failed(format!("it was blocked: {line}")));
                    (rec.blocked, rec.planning) = (Some(line), true);
                    planner::add(&mut self.s.planner, PlanWhy::Blocked(item.to_owned()));
                }
            }
            Word::Deferred => {
                // Later is no failure and no try.
                rec.last = Some(Again::Interrupted(format!("it put the step off: {line}")));
                let more = put_off(&mut rec.put_off, &mut rec.put_off_since, wall);
                if limit.map_or(more, |limit| rec.put_off <= limit) {
                    rec.deferred = Some((wall, comes_again(report, wall)));
                    return;
                }
                (rec.put_off, rec.put_off_since, rec.deferred) = (0, None, None);
                if let Some(limit) = limit {
                    return self.try_failed(item, Again::Failed(format!("it put the step off more than {limit} times in a row: {line}")));
                }
                let title = self.item(item).map(|i| super::cut(&i.title, 80)).unwrap_or_default();
                let new = NewAsk { kind: AskKind::Decide, title: format!("{title} puts itself off again and again"), reason: line, choices: vec!["Put aside".into(), "Try again".into(), "Cancel it".into()], no_answer: "It waits.".into(), undo: true, todo: item.to_owned(), ..NewAsk::default() };
                self.ask_item(AskWhy::Blocked, item, new);
            }
            Word::Failed if report.nothing_outside && !run.spends.is_empty() && run.on.known() => {
                // The forge can have refused it, because somebody pushed: that is
                // no failure of the worker. The next look says so ([`Core::looks`]).
                rec.last = Some(Again::Failed(line.clone()));
                rec.look = Some((run.on.clone(), line, self.now));
            }
            Word::Failed => self.try_failed(item, Again::Failed(line)),
            Word::Found | Word::Nothing | Word::Unknown => self.try_failed(item, Again::Failed("its report has a result that is only for loops".into())),
        }
    }

    /// A maker is ready: its check stage comes, or the next stage.
    fn made(&mut self, item: &str, id: &str, run: &RunRec, report: &Report, line: String) {
        let facts = self.f;
        let words_only = matches!(run.again, Some(Again::Unclear(_)));
        let last = facts.file.check_of(&run.stage).is_some() || self.item(item).is_some_and(|i| next_stage(facts, i, &run.stage).is_none());
        let now = self.now;
        let program = facts.file.runs_commands(&run.stage);
        let Some(rec) = self.s.items.get_mut(item) else { return };
        // A person's yes was for what was known then: `yes` holds what that was.
        let before = rec.hint.proof;
        let mut result = report.hint.clone();
        // A past publication reported as evidence is not a request to publish
        // in the next stage. Keep every declared action and pre-existing limit.
        if result.publishes && result.action.is_none() && !report.proof.is_empty()
            && facts.items.iter().find(|i| i.id == item).is_some_and(|i| super::decide::local_goal(facts, i, rec))
        {
            result.publishes = false;
        }
        rec.hint = join(&rec.hint, &result);
        if report.hint.visible.is_none() && !words_only {
            // An earlier "no user sees it" was not about this work.
            rec.hint.visible = rec.hint.visible.filter(|sees| *sees);
        }
        rec.hint.proof = !report.proof.is_empty() || words_only && before;
        rec.suggested = report.lane.or(rec.suggested);
        rec.blocked = None;
        if !words_only {
            rec.programs = program && (rec.maker_run.is_none() || rec.programs);
            (rec.maker_run, rec.said, rec.used) = (Some(id.to_owned()), line, run.standing.clone());
        }
        (rec.last, rec.partial, rec.partial_all) = (None, 0, 0);
        // What cannot be done twice is never sent back; nor is work whose
        // conversation is gone: it would be done again.
        let acts = run.standing.is_some() || run.yes.is_some() || rec.hint.action.is_some() || !stakes(&[&rec.hint], &rec.seen, None).is_empty();
        // Nobody is there to ask: the approved program did what it does.
        let missing = if rec.programs { vec![] } else { missing(rec) };
        let known = rec.clone();
        if last && !words_only && !acts && !missing.is_empty() && known.unclear.is_none() && self.can_go_on(&known) {
            let Some(rec) = self.s.items.get_mut(item) else { return };
            (rec.last, rec.unclear) = (Some(Again::Unclear(missing.join(", and "))), Some(now));
            self.effect(&format!("{WORDS_KEY}{id}"), What::Todo(vec![TodoOp::Note { id: item.to_owned(), text: format!("asked for proof: the report of the run {id} does not say {}", missing.join(", and ")) }]));
            return;
        }
        self.after_maker(item, &run.stage);
    }

    /// What code saw of its work. What nobody can say of a shared folder is a
    /// line in the history.
    fn saw(&mut self, item: &str, id: &str) {
        let Some(seen) = self.f.seen.get(id) else { return };
        if let Some(rec) = self.s.items.get_mut(item) {
            rec.seen = rec.seen.and(seen);
        }
        if seen.unsure > 0 {
            let more = if seen.unsure > seen.unsure_files.len() { ", …" } else { "" };
            let text = format!("{} files changed in a shared folder while the run {id} worked, and nobody can say that it did it. They do not count for it: {}{more}", seen.unsure, seen.unsure_files.join(", "));
            self.effect(&format!("{id}:others"), What::Todo(vec![TodoOp::Note { id: item.to_owned(), text }]));
        }
    }

    /// Files that must stay as they are, in a shared folder, that somebody
    /// changed: one question for each new content, and never two for one file.
    fn changed_files(&mut self, id: &str, run: &RunRec) {
        let Some(seen) = self.f.seen.get(id) else { return };
        for (name, content) in &seen.unsure_rules {
            // Others that worked at that time saw the same change. A run that
            // began later saw the file change to it again.
            if self.s.told_files.get(name).is_some_and(|told| told.content == *content && run.started_active <= told.active_ms) {
                continue;
            }
            self.s.told_files.insert(name.clone(), super::state::ToldFile { content: content.clone(), active_ms: self.now });
            let old: Vec<String> = self.s.asked.iter().filter(|(_, a)| a.why == AskWhy::File && a.of == *name).map(|(key, _)| key.clone()).collect();
            for key in old {
                self.take_question_back(key, "the file changed again");
            }
            let what = if content.is_empty() { "it was deleted" } else { "it changed" };
            let new = NewAsk { kind: AskKind::Decide, title: format!("{}: is this change right?", super::cut(name, 90)), reason: format!("This file must stay as it is, and {what} in a shared folder while the run {id} worked. Nobody can say who did it. Look at the file; the version {} is meant.", if content.is_empty() { "without it" } else { content.get(..8).unwrap_or(content) }), choices: vec!["It is right".into(), "Not right, I correct it".into()], no_answer: "Work goes on, and the file stays as it is now.".into(), stakes: vec![crate::works::Stake::Rules], ..NewAsk::default() };
            self.ask(AskWhy::File, name, new);
        }
    }

    /// The work of a maker's stage is done: its check comes, or the next stage.
    fn after_maker(&mut self, item: &str, stage: &str) {
        match self.file().check_of(stage).map(str::to_owned) {
            Some(check) => {
                if let Some(rec) = self.s.items.get_mut(item) {
                    (rec.stage, rec.crashed_resume) = (check, false);
                }
            }
            None => self.go_on(item, stage, None),
        }
    }

    /// Its worker was asked what shows the work, and did not say it: the
    /// finished work goes on without.
    pub fn no_words(&mut self, item: &str) {
        let Some(rec) = self.s.items.get_mut(item) else { return };
        rec.last = None;
        let stage = rec.stage.clone();
        self.after_maker(item, &stage);
    }

    /// The next run of this step can continue the last conversation: it did
    /// not fail at its start, and the same agent would have it.
    fn can_go_on(&self, rec: &ItemRec) -> bool {
        let next = super::queue::chosen(&rec.settings, &rec.stage, self.file(), &self.modes());
        !rec.crashed_resume && rec.session.as_ref().zip(next).is_some_and(|((agent, _), next)| *agent == next.agent)
    }

    /// Nobody waits long for words: the worker had no place, or its program
    /// rests. Nobody waits at all when the conversation cannot go on any more.
    pub fn late_words(&mut self) {
        let late: Vec<String> = self.s.items.iter().filter(|(_, r)| matches!(r.last, Some(Again::Unclear(_))) && r.finished.is_none() && (r.unclear.is_none_or(|at| self.now.saturating_sub(at) >= WORDS_WAIT_MS) || !self.can_go_on(r))).map(|(id, _)| id.clone()).collect();
        for item in late {
            if !self.s.runs.values().any(|r| r.active() && r.item.as_ref() == Some(&item)) {
                self.no_words(&item);
            }
        }
    }

    /// Whether it is a part of an open request: the person judges that one.
    fn in_request(&self, step: &WorkItem) -> bool {
        let above = |item: &WorkItem| item.parent.as_deref().and_then(|id| self.item(id));
        std::iter::successors(above(step), |item| above(item)).take(10).any(|item| item.level == Level::Request)
    }

    /// The open request that a step belongs to, also through other steps. A
    /// person judges it at its end.
    fn request_of(&self, step: &WorkItem) -> Option<&'a WorkItem> {
        self.file().planner_agent()?;
        let mut at = self.item(step.parent.as_deref()?)?;
        for _ in 0..10 {
            if at.level == Level::Request {
                return (!at.in_review && self.s.items.get(&at.id).is_none_or(|r| r.finished.is_none())).then_some(at);
            }
            at = self.item(at.parent.as_deref()?)?;
        }
        None
    }

    /// A checker looked at the work.
    fn checked(&mut self, item: &str, run: &RunRec, report: &Report, flags: &[String], line: String) {
        let facts = self.f;
        let maker = facts.file.stage(&run.stage).and_then(|s| s.checks.clone()).unwrap_or_default();
        let bad = if !flags.is_empty() {
            Some(Again::Flagged(flags.to_vec()))
        } else if report.verdict != Some(true) {
            Some(Again::CheckFailed(line.clone()))
        } else {
            None
        };
        if let Some(why) = bad {
            let mut acted = false;
            if let Some(rec) = self.s.items.get_mut(item) {
                rec.stage = maker;
                acted = rec.used.is_some() || rec.yes.as_deref().is_some_and(is_act);
            }
            self.try_failed(item, why);
            if let Some(rec) = self.s.items.get_mut(item).filter(|_| acted) {
                look_first(rec);
            }
            return;
        }
        if report.proof.is_empty() {
            self.try_failed(item, Again::Failed("the check names nothing that shows its result".into()));
            return;
        }
        let hash = self.item(item).map(|i| i.text_hash.clone()).unwrap_or_default();
        if let Some(rec) = self.s.items.get_mut(item) {
            rec.passed.insert(run.stage.clone(), hash);
            rec.last = None;
        }
        self.go_on(item, &maker, Some(&report.hint));
    }

    /// The next stage, or the end.
    fn go_on(&mut self, item: &str, stage: &str, checker: Option<&LaneHint>) {
        let facts = self.f;
        let Some(todo) = self.item(item) else { return };
        let next = next_stage(facts, todo, stage);
        let (in_request, open_request, was_shown) = (self.in_request(todo), self.request_of(todo).is_some(), self.was_shown(todo));
        let Some(rec) = self.s.items.get_mut(item) else { return };
        if checker.is_some_and(|c| c.visible == Some(true)) {
            rec.hint.visible = Some(true);
        }
        if let Some(next) = next {
            rec.stage = next;
            new_stage(rec);
            return;
        }
        let approval = rec.used.as_ref().and_then(|id| facts.standing.iter().find(|s| s.id == *id));
        // The owner wanted it, and the file says that new features wait for the
        // round. That it is new, and so large, is no question then; all else is.
        let mut looked = rec.clone();
        let mut checked = checker.cloned();
        // A line of the list runs only after the owner accepted its proposal.
        let inside = todo.made_by.starts_with(super::live::CLEAN_UP) || super::checklist::is_step(todo) || todo.goal.is_some() || todo.owner || rec.programs || in_request;
        if rec.programs {
            // The person approved exactly these programs, and their end is the
            // check: nobody has to say it. What was said, and each limit, counts.
            looked.hint.undo.get_or_insert(true);
            looked.suggested.get_or_insert(Lane::Do);
            looked.hint.visible.get_or_insert(false);
            checked.get_or_insert_default().visible.get_or_insert(false);
        }
        let for_round = facts.file.more.features_round && todo.wanted && !rec.seen.unknown && (rec.hint.new_feature || checker.is_some_and(|c| c.new_feature));
        if for_round {
            for hint in std::iter::once(&mut looked.hint).chain(checked.as_mut()) {
                (hint.new_feature, hint.large) = (false, false);
            }
            looked.seen.changed_lines = 0;
        }
        // With the words that are missing it would be no question.
        let said_all = ItemRec { hint: LaneHint { undo: rec.hint.undo.or(Some(true)), proof: true, ..looked.hint.clone() }, ..looked.clone() };
        let rec_hint = LaneHint { undo: rec.hint.undo.or(looked.hint.undo), ..rec.hint.clone() };
        let mut clear = !matches!(lane(&said_all, checked.as_ref(), inside, &self.s.learned, approval).0, Lane::Ask | Lane::Unknown);
        let (mut lane, why) = lane(&looked, checked.as_ref(), inside, &self.s.learned, approval);
        if for_round && lane == Lane::Do {
            lane = Lane::Show;
        }
        let mut why = why.to_owned();
        // One unchanged action is one question: what a person said yes to, or
        // what a standing approval covers, has happened now.
        let all = checker.map_or_else(|| rec.hint.clone(), |c| join(&rec.hint, c));
        let mut happened = approval.is_some_and(|by| all.action.as_ref() == Some(&by.action) && stakes(&[&all], &rec.seen, approval).is_empty() && !all.new_feature && !all.changes_decision && !all.large);
        if let Some(yes) = &rec.yes {
            let new = since_yes(yes, &all, &rec.seen, &todo.text_hash, true);
            if new.is_empty() {
                happened |= is_act(yes);
                // The result of other work is still to judge.
                lane = if lane == Lane::Do { lane } else { Lane::Show };
            } else if lane != Lane::Do {
                clear = false;
                why = format!("this is new since your yes to the start: {}", new.join(", and "));
            }
        } else if !rec.changed.is_empty() {
            clear = false;
            why = format!("{why}, and this changed since your yes: {}", rec.changed);
        }
        // What a user sees, and what the owner asked for by name, waits for
        // their look: here, or with the open request that it belongs to. Not
        // when they said themselves that this kind of work needs none.
        let by_name = !rec.programs && todo.owner && !todo.by_agent && todo.made_by.is_empty() && !in_request;
        if lane == Lane::Do && (by_name || !super::lanes::unseen(&looked.hint, checked.as_ref())) && self.s.learned.lane(&looked.hint.kind) != Some(Lane::Do) && !open_request {
            lane = Lane::Show;
        }
        // A yes to an action is no look at its result: what a user sees comes
        // to the owner one time, alone or with its request.
        let sees = self.s.learned.lane(&looked.hint.kind) != Some(Lane::Do) && (looked.hint.visible != Some(false) || checked.as_ref().is_some_and(|c| c.visible != Some(false))) && !was_shown;
        if happened {
            lane = if sees && !open_request { Lane::Show } else { Lane::Do };
        }
        // A completed merge is evidence, not another permission to publish.
        // The checker has already had its turn. Only visible results go to review.
        let maintenance = todo.made_by.starts_with(super::live::CLEAN_UP) || matches!(todo.kind.as_str(), "turbo" | "pace" | "cleanup" | "clean-up");
        if (maintenance || (checker.is_some() || all.publishes) && all.proof && all.undo.is_some() && super::decide::local_goal(facts, todo, rec))
            && stakes(&[&all], &rec.seen, approval).iter().all(|s| *s == crate::works::Stake::Publish)
        {
            let visible = for_round || all.visible == Some(true) || todo.lane == Some(Lane::Show) || todo.class == super::queue::ItemClass::RoundNote;
            lane = if visible && !maintenance && !open_request { Lane::Show } else { Lane::Do };
        }
        let in_round = |lane: Lane, said: &str| if for_round && lane == Lane::Show { format!("{NEW_PART}{said}") } else { said.to_owned() };
        let (said, proofs, yes_ends) = (super::cut(&rec.said, 300), rec.proofs.clone(), rec.yes.is_some() && rec.yes_ends);
        let (kind, limits) = (rec.hint.kind.clone(), !stakes(&[&all], &rec.seen, approval).is_empty());
        // The person judges the request: its only step is not judged before.
        let request = self.only_step(todo);
        let mut only = "";
        if let Some(request) = request {
            if happened {
                if yes_ends && !sees && looked.yes_request == request_mark(request) {
                    self.accepted(request);
                }
            } else if matches!(lane, Lane::Ask | Lane::Unknown) && limits {
                only = ONLY_END;
            }
            if only.is_empty() && let Some(rec) = self.s.items.get_mut(&request.id) {
                (rec.said, rec.proofs) = (in_round(lane, &said), proofs.clone());
                rec.judge_why = if happened || lane == Lane::Show { String::new() } else { why.clone() };
                if lane == Lane::Show {
                    // Its verdict teaches about this kind of work.
                    rec.hint.kind = kind;
                }
                lane = Lane::Do;
            }
        }
        // Only a word is missing: the person judges it with the whole request.
        let (undo, proof) = (rec_hint.undo, rec_hint.proof);
        if (undo.is_none() || !proof)
            && !happened
            && let Some(request) = self.request_of(todo)
        {
            if lane != Lane::Do && clear {
                lane = Lane::Do;
            }
            if lane == Lane::Do
                && let Some(rec) = self.s.items.get_mut(&request.id)
            {
                (rec.unproven, rec.unsaid) = (rec.unproven + u32::from(!proof), rec.unsaid + u32::from(undo.is_none()));
                rec.new_part |= for_round;
            }
        }
        if lane != Lane::Do || request.is_some() || open_request {
            self.is_shown(todo);
        }
        let title = super::cut(&todo.title, 90);
        let said = in_round(lane, &said);
        let key = match lane {
            Lane::Do => self.close(todo, said, ""),
            Lane::Ask | Lane::Unknown => {
                let new = NewAsk { kind: AskKind::Decide, title: format!("{title}: is this right?"), reason: format!("{said}\n\nYou decide, because {why}.{only}"), choices: vec!["Accept".into(), "Not right".into(), "Cancel it".into()], no_answer: "It waits.".into(), todo: item.to_owned(), proof: proofs.into_iter().rev().take(20).collect(), ..NewAsk::default() };
                self.ask_item(AskWhy::Finished, item, new)
            }
            Lane::Show => self.submit(item, said),
        };
        if let Some(rec) = self.s.items.get_mut(item) {
            (rec.finished, rec.finished_lane) = (Some(key), Some(if lane == Lane::Unknown { Lane::Ask } else { lane }));
        }
        planner::add(&mut self.s.planner, PlanWhy::Result(item.to_owned()));
    }

    /// The request of a step, when it never had another step.
    pub fn only_step(&self, step: &WorkItem) -> Option<&'a WorkItem> {
        let request = self.item(step.parent.as_deref()?).filter(|i| i.level == Level::Request && !i.in_review)?;
        let rec = self.s.items.get(&request.id).filter(|r| r.finished.is_none())?;
        let alone = !self.f.items.iter().any(|i| i.id != step.id && i.parent.as_ref() == Some(&request.id));
        (alone && rec.steps.max(request.closed_steps.saturating_sub(rec.steps_before) + 1) == 1).then_some(request)
    }

    /// A person's answer about the only step was for its request too.
    pub fn accepted(&mut self, request: &WorkItem) {
        if let Some(rec) = self.s.items.get_mut(&request.id) {
            rec.accepted = Some(request.text_hash.clone());
        }
    }

    /// The owner saw this change already: the step that made it, or its pull
    /// request.
    fn was_shown(&self, todo: &WorkItem) -> bool {
        let pulls = |thing: &super::lanes::Thing| thing.pulls.keys().map(|pull| format!("pull:{pull}")).collect::<Vec<_>>();
        let rec = self.s.items.get(&todo.id);
        let known = todo.needs.iter().map(|(id, _)| id.clone()).chain(pulls(&todo.thing)).chain(rec.map(|rec| pulls(&rec.thing)).unwrap_or_default());
        known.into_iter().any(|one| self.s.shown.contains(&one))
    }

    fn is_shown(&mut self, todo: &WorkItem) {
        let thing = if todo.thing.known() { todo.thing.clone() } else { self.s.items.get(&todo.id).map(|rec| rec.thing.clone()).unwrap_or_default() };
        for one in std::iter::once(todo.id.clone()).chain(thing.pulls.keys().map(|pull| format!("pull:{pull}"))) {
            self.s.shown.retain(|old| *old != one);
            self.s.shown.push(one);
        }
        let over = self.s.shown.len().saturating_sub(MAX_SHOWN);
        self.s.shown.drain(..over);
    }

    /// The Keeper closes a step itself.
    pub(super) fn close(&mut self, item: &WorkItem, said: String, suffix: &str) -> String {
        let key = format!("done:{}:{}{suffix}", item.id, self.s.seq);
        let rec = self.s.items.get(&item.id);
        let mut proof: Vec<Proof> = rec.map(|rec| rec.proofs.iter().rev().take(20).cloned().collect()).unwrap_or_default();
        if proof.is_empty() {
            // The book wants something that shows it: the words of the run.
            let run = rec.and_then(|rec| rec.maker_run.clone()).unwrap_or_default();
            proof.push(Proof { kind: "report".into(), target: super::cut(&format!("the run {run}: {}", said.replace(char::is_control, " ")), 300), ..Proof::default() });
        }
        let mut ops = Vec::new();
        if item.lane == Some(Lane::Show) {
            // Else the book still waits for a person's judgement.
            ops.push(TodoOp::Update(Box::new(TodoUpdate { id: item.id.clone(), lane: Some(Lane::Do), ..TodoUpdate::default() })));
        }
        ops.push(TodoOp::Done { id: item.id.clone(), note: Some(said), proof });
        self.effect(&key, What::Todo(ops));
        key
    }

    /// The person said that the work is right, or done. That is no merge: a step
    /// whose proof is a pull request is closed by the merge, as without a
    /// question.
    pub fn close_accepted(&mut self, id: &str, said: String) -> String {
        let proof: Vec<Proof> = self.s.items.get(id).map(|rec| rec.proofs.iter().rev().take(20).cloned().collect()).unwrap_or_default();
        let pull = |p: &Proof| matches!(p.kind.as_str(), "pr" | "link") && crate::prs::PrRef::parse(&p.target).is_ok();
        if let Some(item) = self.item(id).filter(|item| item.level == Level::Step && proof.iter().any(pull)) {
            return self.close(item, said, "");
        }
        // The todo book takes this key, and `cancel:`, as the person's own act;
        // every other key is the Keeper's.
        let key = format!("accepted:{id}:{}", self.s.seq);
        self.effect(&key, What::Todo(vec![TodoOp::Done { id: id.to_owned(), note: Some(said), proof }]));
        key
    }

    /// The merge that it was for has happened: nothing is left to do or to ask.
    pub fn merged_by_hand(&mut self, item: &WorkItem, rec: &ItemRec, said: String) {
        let previous = rec.proofs.len();
        if let Some(key) = &rec.asked {
            self.take_question_back(key.clone(), "the pull request was merged by hand");
        }
        if let Some(rec) = self.s.items.get_mut(&item.id) {
            // The forge has the addresses; the names alone do not say its server.
            for target in if item.links.is_empty() { rec.thing.pulls.keys().cloned().collect() } else { item.links.clone() } {
                if !rec.proofs.iter().any(|p| p.target == target) {
                    rec.proofs.push(Proof { kind: if crate::prs::PrRef::parse(&target).is_ok() { "pr" } else { "merge" }.into(), target, ..Proof::default() });
                }
            }
            (rec.yes, rec.logged, rec.asked, rec.planning) = (None, None, None, false);
        }
        let key = self.close(item, said, &format!(":hand:{}", super::sha(&self.as_it_is(&item.id))));
        if let Some(rec) = self.s.items.get_mut(&item.id) {
            // The pending effect owns these proofs. A replacement PR must not inherit them.
            rec.proofs.truncate(previous);
            (rec.finished, rec.finished_lane) = (Some(key), Some(Lane::Do));
        }
        planner::add(&mut self.s.planner, PlanWhy::Result(item.id.clone()));
    }

    pub fn submit(&mut self, item: &str, said: String) -> String {
        let key = format!("submit:{item}:{}", self.s.seq);
        let said = match self.s.items.get(item) {
            Some(rec) if rec.unproven + rec.unsaid > 0 => format!("{said}\n\n{}", missing_words(rec)),
            _ => said,
        };
        let said = if self.s.items.get(item).is_some_and(|rec| rec.new_part) && !said.starts_with(NEW_PART) { format!("{NEW_PART}{said}") } else { said };
        let proof = self.s.items.get(item).map(|rec| rec.proofs.iter().rev().take(20).cloned().collect()).unwrap_or_default();
        self.effect(&key, What::Todo(vec![TodoOp::Submit { id: item.to_owned(), pr: None, summary: Some(said), proof }]));
        key
    }

    fn planner_end(&mut self, id: &str, run: &RunRec, outcome: &Outcome, report: Option<&Report>) {
        let facts = self.f;
        (self.s.planner.run, self.s.planner.last_ms, self.s.planner.last_active) = (None, self.c.wall_ms, self.now);
        let report = report.filter(|r| *outcome == Outcome::Good && r.result != Word::Failed);
        let Some(report) = report else {
            // Its reasons are still there.
            for why in &run.whys {
                if !self.s.planner.due.contains(why) {
                    self.s.planner.due.push(why.clone());
                }
            }
            let lost = *outcome == Outcome::Interrupted && (run.kill.is_some() || self.repair);
            if !lost && !matches!(outcome, Outcome::Fault(_) | Outcome::Stopped) {
                self.s.planner.failed += 1;
            }
            if self.s.planner.failed >= FAILS {
                self.alert("planner", AlertKind::Wrong, format!("the Planner failed {} times", self.s.planner.failed));
            }
            return;
        };
        // A fast worker can take all the valid steps while the Planner is
        // working. Other requests were still left out of a nonempty plan.
        let less = self.without_fast(report);
        let taken_fast = less.is_some() && !accept_plan(report, &facts.items, &facts.file).0.is_empty();
        let report = less.as_ref().unwrap_or(report);
        // An order ranks existing findings only. It cannot create steps, clear
        // holds, change permissions, or override an owner's manual placement.
        let order = report.free.get("order").and_then(|v| v.as_array());
        for item in facts.items.iter().filter(|i| i.discovery && run.whys.contains(&PlanWhy::Again(i.goal.clone().unwrap_or_else(|| i.id.clone())))) {
            let Some(rec) = self.s.items.get_mut(&item.id).filter(|r| r.planning && r.planned.is_none()) else { continue };
            rec.planned = Some(item.text_hash.clone());
            rec.planning = false;
            if let Some(index) = order.and_then(|ids| ids.iter().position(|id| id.as_str() == Some(&item.id))) {
                rec.settings.priority = i8::MAX.saturating_sub(index.min(126) as i8);
            }
        }
        self.bring_back(&format!("{id}:steps"), report);
        let (steps, said) = accept_plan(report, &facts.items, &facts.file);
        self.s.planner.failed = 0;
        self.s.planner.said = said;
        self.s.planner.empty = if steps.is_empty() { self.s.planner.empty.saturating_add(1) } else { 0 };
        let key = format!("{id}:steps");
        for (n, step) in steps.iter().enumerate() {
            let unit = self.item(&step.parent).is_some_and(planner::is_unit);
            if let Some(rec) = self.s.items.get_mut(&step.parent) {
                rec.had_steps |= unit;
                rec.steps += u32::from(unit);
                // What a person accepted was not all.
                rec.accepted = None;
                if !unit {
                    // The step goes on when what was made for it is there.
                    rec.after.push(format!("{key}#{}", n + 1));
                }
            }
        }
        let most = facts.file.more.planner.steps as usize;
        let full = report.steps.len() >= most;
        let too_many = super::talk::too_many(&report.steps, most);
        let mut counted = std::collections::BTreeSet::new();
        for why in &run.whys {
            let Some(item) = why.item().and_then(|i| self.item(i)) else { continue };
            let mine = steps.iter().any(|s| s.parent == item.id);
            let Some(rec) = self.s.items.get_mut(&item.id) else { continue };
            if too_many.contains(&item.id) {
                // None of its steps is taken, and the next call names it.
                // One plan counts one time, also with two reasons for it.
                let first = counted.insert(item.id.clone());
                if !first && rec.left_out == 0 {
                    continue;
                }
                if !first || rec.left_out < LEFT_OUT {
                    rec.left_out += u32::from(first);
                    if !self.s.planner.due.contains(why) {
                        self.s.planner.due.push(why.clone());
                    }
                    continue;
                }
                let said = format!("The Planner makes {} steps in one plan, and a plan has at most {most}. So nothing of its plan for this was taken.", report.steps.len());
                (rec.left_out, rec.planning, rec.planned) = (0, false, Some(item.text_hash.clone()));
                if item.level == Level::Step || item.open_steps > 0 || item.in_review || rec.finished.is_some() {
                    self.alert(&format!("plan:{}", item.id), AlertKind::Wrong, format!("\"{}\" is not planned to its end: {said}", super::cut(&item.title, 80)));
                } else {
                    let new = NewAsk { kind: AskKind::Decide, title: format!("{}: {TOO_LARGE}", super::cut(&item.title, 80)), reason: said, choices: vec!["Plan it again".into(), "Put aside".into(), "Cancel it".into()], no_answer: "It waits.".into(), undo: true, todo: item.id.clone(), ..NewAsk::default() };
                    self.ask_item(AskWhy::Empty, &item.id, new);
                }
                continue;
            }
            match why {
                PlanWhy::Again(_) => {
                    rec.planning = false;
                    rec.diagnosis = super::cut(&report.line, 150);
                }
                PlanWhy::Blocked(_) | PlanWhy::BadNeed(_) => rec.planning = false,
                PlanWhy::Request(_) => {
                    let quiet = mine || item.open_steps > 0 || rec.finished.is_some() || item.in_review;
                    // The book knows it too, when the state was lost.
                    let had = rec.had_steps || item.closed_steps > 0 || facts.judged.iter().any(|i| i.parent.as_ref() == Some(&item.id));
                    let hash = Some(item.text_hash.clone());
                    // A plan with steps for others can leave a new request for the
                    // next one, because its steps have not all room any more.
                    let later = (!steps.is_empty() || taken_fast) && !had && rec.no_step != hash;
                    if (full || later) && !quiet && rec.left_out < LEFT_OUT {
                        // There was no room for it: it stays a reason.
                        rec.left_out += 1;
                        continue;
                    }
                    (rec.planned, rec.left_out) = (Some(item.text_hash.clone()), 0);
                    if quiet {
                        continue;
                    }
                    if rec.accepted == hash && rec.steps.max(item.closed_steps.saturating_sub(rec.steps_before)) == 1 {
                        // The person accepted all that was done for it.
                        let key = format!("accepted:{}:{}", item.id, self.s.seq);
                        (rec.finished, rec.finished_lane) = (Some(key.clone()), Some(Lane::Do));
                        let note = Some(super::cut(&format!("You accepted its only step: {}", rec.said), 400));
                        self.effect(&key, What::Todo(vec![TodoOp::Done { id: item.id.clone(), note, proof: Vec::new() }]));
                    } else if had || rec.no_step == hash {
                        // All its steps are closed and nothing is missing; or
                        // the person knows already that it has no step.
                        let said = if !had {
                            format!("The Planner looked again and found no step: {}", super::cut(&report.line, 300))
                        } else if rec.steps == 1 && !rec.said.is_empty() {
                            format!("{}{}", rec.said, if rec.judge_why.is_empty() { String::new() } else { format!("\n\nYou decide, because {}.", rec.judge_why) })
                        } else {
                            "Every step is done.".into()
                        };
                        let key = self.submit(&item.id, said);
                        if let Some(rec) = self.s.items.get_mut(&item.id) {
                            (rec.finished, rec.finished_lane) = (Some(key), Some(Lane::Show));
                        }
                    } else {
                        rec.no_step = hash;
                        let new = NewAsk { kind: AskKind::Decide, title: format!("{}: the Planner found no step", super::cut(&item.title, 80)), reason: report.line.clone(), choices: vec!["Plan it again".into(), "Put aside".into(), "Cancel it".into()], no_answer: "It waits.".into(), undo: true, todo: item.id.clone(), ..NewAsk::default() };
                        self.ask_item(AskWhy::Empty, &item.id, new);
                    }
                }
                _ => {}
            }
        }
        self.new_steps(&key, steps, false, "planner");
    }

    /// The todo book has the steps of this plan already, and the state does not
    /// know it: the last one was damaged. What the plan says of its steps
    /// counts, when nobody was asked about them yet; else they stay unknown.
    fn bring_back(&mut self, key: &str, report: &Report) {
        let made = |item: &WorkItem| item.made_by.strip_prefix(key).is_some_and(|n| n.starts_with('#'));
        let before: Vec<WorkItem> = self.f.items.iter().filter(|i| !made(i)).cloned().collect();
        for (n, step) in accept_plan(report, &before, &self.f.file).0.into_iter().enumerate() {
            let Some(item) = self.f.items.iter().find(|i| i.made_by == format!("{key}#{}", n + 1) && i.title == step.title && i.parent.as_ref() == Some(&step.parent)) else { continue };
            if let Some(rec) = self.s.items.get_mut(&item.id).filter(|r| r.hint == super::decide::unknown_hint() && r.yes.is_none() && r.asked.is_none()) {
                (rec.settings, rec.hint, rec.not_before_ms, rec.suggested) = (step.settings, step.hint, step.not_before_ms, step.lane);
            }
        }
    }

    fn loop_end(&mut self, id: &str, run: &RunRec, outcome: &Outcome, report: Option<&Report>, started: bool) {
        let facts = self.f;
        let name = run.loop_id.clone().unwrap_or_default();
        let Some(spec) = facts.file.loop_spec(&name).filter(|_| !self.s.retired.contains(&name)) else { return };
        let once = run.due.as_ref().is_some_and(|d| d.again);
        let since_ms = run.due.as_ref().map_or(self.c.wall_ms, |d| d.since_ms);
        if never_came(run) {
            let lost = run.due.as_ref().map_or(0, |d| d.lost) + 1;
            self.s.due.insert(name, LoopDue { since_ms, again: once, lost, not_before: self.now + lost_wait(lost), ..run.due.clone().unwrap_or_default() });
            return;
        }
        if !started && *outcome == Outcome::Interrupted && run.kill.is_none() && !self.repair {
            // Nobody saw it live: a few times at once, then it waits.
            let lost = run.due.as_ref().map_or(0, |d| d.lost) + 1;
            let wait = if lost >= INTERRUPTED { lost_wait(lost - INTERRUPTED + 1) } else { 0 };
            self.s.due.insert(name.clone(), LoopDue { since_ms, again: once, lost, not_before: self.now + wait, ..run.due.clone().unwrap_or_default() });
            if lost >= INTERRUPTED {
                self.alert(&format!("interrupted:{name}"), AlertKind::Wrong, format!("the loop {} ended {lost} times before it began: its runner stops; the next start waits", spec.name));
            }
            return;
        }
        // Its program does not work now: it runs when that is over.
        let later = match outcome {
            Outcome::Fault(_) => Some(once),
            _ if !started => Some(once),
            // Once more, and not for ever.
            Outcome::Interrupted | Outcome::Stopped if !once => Some(true),
            _ => None,
        };
        if let Some(again) = later {
            self.s.due.insert(name, LoopDue { since_ms, again, ..LoopDue::default() });
            return;
        }
        // Later is no failure: it runs again at its time.
        let deferred = report.filter(|r| *outcome == Outcome::Good && r.result == Word::Deferred);
        if let Some(report) = deferred {
            let wall = self.c.wall_ms;
            let mut due = LoopDue { since_ms, again: once, later: Some((wall, comes_again(report, wall))), ..run.due.clone().unwrap_or_default() };
            (due.lost, due.not_before) = (0, 0);
            if put_off(&mut due.put_off, &mut due.put_off_since, wall) {
                self.s.due.insert(name, due);
                return;
            }
            self.alert(&format!("later:{name}"), AlertKind::Wrong, format!("the loop {} puts itself off again and again: {}", spec.name, report.line));
        }
        let program = matches!(spec.run, LoopRun::Program(_));
        let (word, line) = match (outcome, report) {
            (Outcome::Good, Some(r)) => (
                match r.result {
                    Word::Found | Word::Done | Word::Partial => LoopWord::Found,
                    Word::Nothing | Word::Deferred => LoopWord::Nothing,
                    _ => LoopWord::Failed,
                },
                r.line.clone(),
            ),
            (Outcome::Good, None) if program => (LoopWord::Nothing, String::new()),
            (Outcome::Good, None) => (LoopWord::Failed, "it left no report".into()),
            (Outcome::Failed(why) | Outcome::Crashed(why), _) => (LoopWord::Failed, why.clone()),
            (Outcome::NoProgress, _) => (LoopWord::Failed, "it gave no sign of life for a long time".into()),
            (Outcome::OverTime, _) => (LoopWord::Failed, "it took longer than its time limit".into()),
            _ => (LoopWord::Failed, "it was interrupted two times".into()),
        };
        let result = LoopResult { at_ms: run.started_ms, took_ms: self.now.saturating_sub(run.started_active), word, line, number: report.and_then(|r| r.number) };
        let rec = self.s.loops.entry(name.clone()).or_default();
        loops::record(rec, result.clone());
        loops::freedom_after(rec, word == LoopWord::Failed);
        let freedom = loops::freedom(rec);
        let fails = rec.results.iter().rev().take_while(|r| r.word == LoopWord::Failed).count();
        let keep = loops::keep_it(rec, spec.kind, self.c.wall_ms);
        rec.keep_asked |= keep;
        self.effect(&format!("{id}:loop"), What::LoopEvent { id: name.clone(), result });
        if fails >= FAILS as usize {
            self.alert(&format!("loop:{name}"), AlertKind::Wrong, format!("the loop {} failed {fails} times", spec.name));
        }
        if let Some(report) = report.filter(|_| word == LoopWord::Found) {
            let (steps, _) = accept_steps(&report.steps, &facts.items, &facts.file, false);
            self.new_steps(&format!("{id}:steps"), steps, freedom == 1, &name);
        }
        if keep {
            let new = NewAsk { kind: AskKind::Decide, title: format!("Keep the loop {}?", super::cut(&spec.name, 60)), reason: format!("It found nothing for a long time. Its reason was: {}", super::cut(&spec.why, 300)), choices: vec!["Keep it".into(), "End it".into()], no_answer: "It goes on.".into(), about: format!("loop:{name}"), ..NewAsk::default() };
            self.ask(AskWhy::Keep, &name, new);
        }
    }
}

/// What the report of a maker does not say, in words for the maker.
fn missing(rec: &ItemRec) -> Vec<&'static str> {
    [(rec.hint.undo.is_none(), "if the change is easy to undo (`hint.undo`: true or false)"), (!rec.hint.proof, "what shows the result (`proof`)")].into_iter().filter(|(is, _)| *is).map(|(_, what)| what).collect()
}

/// For the person who judges a request: what its steps did not say.
fn missing_words(rec: &ItemRec) -> String {
    let steps = |n: u32| if n == 1 { "1 step".to_owned() } else { format!("{n} steps") };
    let mut lines = Vec::new();
    if rec.unproven > 0 {
        lines.push(format!("No proof given for {}.", steps(rec.unproven)));
    }
    if rec.unsaid > 0 {
        lines.push(format!("Nobody said if {} can be undone easily.", steps(rec.unsaid)));
    }
    lines.join("\n")
}

/// Counts one more "later" of a worker; `false`: that was too often.
fn put_off(times: &mut u32, since: &mut Option<u64>, now_ms: u64) -> bool {
    *times += 1;
    // A clock that went back begins again.
    let since = since.insert(since.unwrap_or(now_ms).min(now_ms));
    *times < PUT_OFF && now_ms - *since < PUT_OFF_MS
}

/// When it comes again: what it says, within limits.
fn comes_again(report: &Report, now_ms: u64) -> u64 {
    report.until_ms.map_or(now_ms + LATER_MS, |u| u.clamp(now_ms + LATER_MIN_MS, now_ms + LATER_MAX_MS))
}

/// Its runner did not come, however often it was asked for.
pub(super) fn never_came(run: &RunRec) -> bool {
    run.kill == Some(Why::NotStarted) && run.asked_again >= MAX_ASKED_AGAIN
}

/// The wait after the nth run in a row whose runner did not come.
fn lost_wait(times: u32) -> u64 {
    (INTERRUPTED_WAIT_MS << times.saturating_sub(1).min(8)).min(INTERRUPTED_MAX_MS)
}

/// What two people of the work say: a warning of one is enough.
fn join(a: &LaneHint, b: &LaneHint) -> LaneHint {
    // An action that nobody knows stays one, whatever else is said.
    let unknown = [a, b].iter().any(|h| h.action == Some(StandingAction::Unknown));
    let undo = if a.undo == Some(false) || b.undo == Some(false) { Some(false) } else { b.undo.or(a.undo) };
    LaneHint {
        kind: if b.kind.is_empty() { a.kind.clone() } else { b.kind.clone() },
        new_feature: a.new_feature || b.new_feature,
        changes_decision: a.changes_decision || b.changes_decision,
        money: a.money || b.money,
        deletes: a.deletes || b.deletes,
        publishes: a.publishes || b.publishes,
        rights: a.rights || b.rights,
        rules: a.rules || b.rules,
        large: a.large || b.large,
        undo,
        visible: if a.visible == Some(true) { a.visible } else { b.visible.or(a.visible) },
        restores: b.restores,
        proof: b.proof,
        action: if unknown { Some(StandingAction::Unknown) } else { b.action.clone().or_else(|| a.action.clone()) },
    }
}

/// The lane of a finished step.
fn lane(rec: &ItemRec, checker: Option<&LaneHint>, inside: bool, learned: &super::lanes::Learned, approval: Option<&Standing>) -> (Lane, &'static str) {
    settle(rec.suggested, &rec.hint, checker, &rec.seen, inside, learned, approval)
}

/// What an item is, for the learning of lanes.
pub(super) fn kind_of(rec: &ItemRec, item: Option<&WorkItem>) -> String {
    if rec.hint.kind.is_empty() { item.filter(|i| i.level == Level::Step).map(|i| i.kind.clone()).unwrap_or_default() } else { rec.hint.kind.clone() }
}
