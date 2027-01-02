//! The rules of asks: who asks, who answers, and when the factory may take the
//! default itself because the owner is away.

use std::collections::BTreeMap;

use crate::todos::Actor;
use crate::works::{Ask, AskAnswer, AskBack, NewAsk, Stake};

use super::lanes::{LaneHint, Seen, hard_limit};
use super::standing::Standing;
use super::{Clock, KEEPER, KEEPER_KEYS, MIN, is_person};

/// A default needs at least this time.
pub const MIN_DEFAULT_MS: u64 = 30 * MIN;
/// Answered and withdrawn asks that are kept.
const MAX_ANSWERED: usize = 200;
/// Questions back about one ask.
const MAX_BACK: usize = 10;
/// Things that only a person decides, however long it takes (`NewAsk::about`,
/// alone or before a `:`).
const NEVER: [&str; 7] = ["trust", "standing", "freedom", "lane", "money", "rights", "rules"];

data! {
    /// The asks of one factory (`asks.json`).
    pub struct Asks {
        /// Oldest first.
        pub list: Vec<Ask>,
        pub next: u64,
        /// Ask → active time when it was first seen.
        pub seen: BTreeMap<String, u64>,
        /// What the person asked the factory, oldest first ([`super::told`]).
        pub told: Vec<super::told::Told>,
        pub next_told: u64,
        pub chat: Vec<crate::works::ChatTurn>,
        pub chat_session: String,
        pub chat_program: String,
        pub rule_day: String,
        pub rule_log: Vec<String>,
    }

    /// What the rules of the absence look at.
    pub struct AwayFacts {
        /// By ask: what its work is about. An ask with work and without an
        /// entry is not taken.
        pub hints: BTreeMap<String, LaneHint>,
        /// By ask: the standing approval that covers its work now (with the
        /// named check passed).
        pub approvals: BTreeMap<String, Standing>,
    }

    /// "Taken by the factory": never an answer of a person.
    pub struct Taken {
        pub ask: String,
        /// The text that the default was for ([`Ask::rev`]).
        pub rev: u64,
        pub choice: u8,
        /// The standing approval that allowed it.
        pub by_approval: Option<String>,
    }
}

/// So many open questions of one kind are one question with a list.
pub const LIST_FROM: usize = 5;
/// The most lines of one list; the others are counted.
pub const LIST_LINES: usize = 20;

data! {
    /// Open questions of the Keeper that are of one kind: a person sees one
    /// question. Each line is an ask of its own, with its own answer, so what
    /// waits for one goes on as soon as that one is answered.
    pub struct AskList {
        /// The kind, the same as in the keys: `finished`, `failed`, `empty`….
        pub kind: String,
        pub title: String,
        /// The choices of every line. All at once: [`Asks::answer_lines`].
        pub choices: Vec<String>,
        /// Oldest first, at most [`LIST_LINES`].
        pub lines: Vec<AskLine>,
        /// So many more are open, and are not shown: no answer is for them.
        pub more: usize,
        /// Nothing else goes on before these answers: it is the first thing
        /// that needs the person.
        pub first: bool,
    }

    pub struct AskLine {
        /// The ask, and the text that the person sees ([`Ask::rev`]): an
        /// answer names both.
        pub ask: String,
        pub rev: u64,
        pub todo: String,
        pub title: String,
        pub reason: String,
        pub proof: Vec<crate::todos::Proof>,
        /// So many open steps wait for this answer.
        pub holds: usize,
    }
}

/// The kind of a question that can stand in a list. A hard limit and a start
/// never can: a yes is for exactly one thing.
fn list_kind(ask: &Ask) -> Option<&str> {
    let kind = ask.new.key.strip_prefix(KEEPER_KEYS)?.split(':').next()?;
    (ask.by == KEEPER && is_open(ask) && ask.new.stakes.is_empty() && !matches!(kind, "" | "start" | "offer")).then_some(kind)
}

/// A revision that never comes again: an answer names it, so it is for this
/// question and this text only, also when a lost file gave the same number to
/// another question, and whatever the clock says. It fits in a JSON number.
fn fresh_rev() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let random = || std::collections::hash_map::RandomState::new().build_hasher().finish();
    ((random() ^ random().rotate_left(32)) >> 12) | 2
}

impl Asks {
    /// The questions that a person sees as one, by kind; every other open ask
    /// stands alone. [`super::decide::ask_lists`] also knows what they hold up.
    pub fn lists(&self) -> Vec<AskList> {
        let mut kinds: BTreeMap<(&str, &[String]), Vec<&Ask>> = BTreeMap::new();
        for ask in &self.list {
            if let Some(kind) = list_kind(ask) {
                kinds.entry((kind, &ask.new.choices)).or_default().push(ask);
            }
        }
        let line = |a: &&Ask| AskLine { ask: a.id.clone(), rev: a.rev, todo: a.new.todo.clone(), title: a.new.title.clone(), reason: a.new.reason.clone(), proof: a.new.proof.clone(), holds: 0 };
        let title = |kind: &str, n: usize| match kind {
            "finished" => format!("{n} finished steps: are they right?"),
            "failed" => format!("{n} steps failed: what now?"),
            "blocked" => format!("{n} steps are blocked: what now?"),
            "empty" => format!("The Planner found no step for {n} requests"),
            "need" => format!("{n} steps wait for something that will not come"),
            "keep" => format!("Keep these {n} loops?"),
            _ => format!("{n} questions of one kind"),
        };
        kinds.into_iter().filter(|(_, asks)| asks.len() >= LIST_FROM).map(|((kind, choices), asks)| AskList { kind: kind.to_owned(), title: title(kind, asks.len()), choices: choices.to_vec(), lines: asks.iter().take(LIST_LINES).map(line).collect(), more: asks.len().saturating_sub(LIST_LINES), first: false }).collect()
    }

    /// One answer for the lines that the person saw: (ask, rev). Each gets its
    /// own answer in the book. A line that changed, has an answer already, is
    /// of another kind or cannot stand in a list is refused alone.
    pub fn answer_lines(&mut self, lines: &[(String, u64)], choice: u8, note: &str, by: &Actor, now_ms: u64) -> Vec<(String, Result<AskAnswer, String>)> {
        let kind_of = |asks: &Asks, id: &str| asks.get(id).and_then(|a| list_kind(a).map(|kind| (kind.to_owned(), a.new.choices.clone())));
        let first = lines.iter().find_map(|(id, _)| kind_of(self, id));
        let mut all = Vec::new();
        for (id, rev) in lines {
            let kind = kind_of(self, id);
            let answer = if kind.is_some() && kind != first {
                Err("it is a question of another kind: answer it alone".into())
            } else if kind.is_none() && self.get(id).is_some_and(is_open) {
                Err("this one is for exactly one thing: answer it alone".into())
            } else {
                self.answer(id, *rev, Some(choice), note, by, now_ms)
            };
            all.push((id.clone(), answer));
        }
        all
    }

    pub fn get(&self, id: &str) -> Option<&Ask> {
        self.list.iter().find(|a| a.id == id)
    }

    fn open_mut(&mut self, id: &str) -> Result<&mut Ask, String> {
        let ask = self.list.iter_mut().find(|a| a.id == id).ok_or_else(|| format!("there is no ask {id}"))?;
        if ask.withdrawn {
            return Err("the ask was taken back".into());
        }
        if ask.answer.is_some() {
            return Err("it has an answer already".into());
        }
        Ok(ask)
    }

    /// The newest ask of the Keeper with this key. Another asker can have an
    /// equal key: that is not its question.
    pub fn keepers(&self, key: &str) -> Option<&Ask> {
        self.list.iter().rev().find(|a| a.new.key == key && a.by == KEEPER)
    }

    /// Both the saved question and its actual answer are needed: the open
    /// copy just before an answer has exactly the same revision.
    pub fn permits_start(&self, item: &str, yes: &str) -> bool {
        let Some((key, rev)) = yes.rsplit_once('@') else { return false };
        let Some(ask) = self.keepers(key) else { return false };
        !ask.withdrawn && ask.rev.to_string() == rev && ask.new.todo == item && key.starts_with(&format!("ask:start:{item}:"))
            && ask.answer.as_ref().is_some_and(|a| !a.taken && matches!(meant(&ask.new, a.choice), Some(0 | super::always::ALWAYS)))
    }

    /// The decision must have heard the latest revision of every answer
    /// for the step, including an older question that was reopened since.
    pub fn changed_since(&self, item: &str, heard: &BTreeMap<String, u64>) -> bool {
        self.of_the_keeper().into_iter().any(|ask| ask.new.todo == item && match heard.get(&ask.new.key) {
            Some(rev) => *rev != ask.rev,
            None => !ask.withdrawn && ask.answer.is_some(),
        })
    }

    /// Open questions of the Keeper that it does not know (any more).
    pub fn old_questions(&self, known: &BTreeMap<String, super::state::AskedRec>) -> Vec<&Ask> {
        self.of_the_keeper().into_iter().filter(|a| is_open(a) && !known.contains_key(&a.new.key)).collect()
    }

    /// The questions that the Keeper asked itself.
    pub fn of_the_keeper(&self) -> Vec<&Ask> {
        self.list.iter().filter(|a| a.by == KEEPER && a.new.key.starts_with(KEEPER_KEYS)).collect()
    }

    /// Adds an ask, or counts an equal one of the same asker. Returns its id.
    /// The stakes only grow: those of the earlier text and of `about` stay.
    pub fn add(&mut self, mut new: NewAsk, by: &Actor, clock: &Clock) -> Result<String, String> {
        new.validate()?;
        let keeper = *by == Actor::bot(KEEPER);
        let by = by.label();
        if !keeper {
            new.always = None;
            new.start_rule.clear();
        }
        if !keeper && (by == KEEPER || new.key.starts_with(KEEPER_KEYS)) {
            return Err(format!("the name `{KEEPER}` and the keys that begin with `{KEEPER_KEYS}` are the Keeper's own"));
        }
        let old = self.list.iter().find(|a| !new.key.is_empty() && a.new.key == new.key && a.by == by && is_open(a));
        let mut stakes = old.map(|a| a.new.stakes.clone()).unwrap_or_default();
        for stake in new.stakes.into_iter().chain(about_stake(&new.about)) {
            if !stakes.contains(&stake) {
                stakes.push(stake);
            }
        }
        if !stakes.is_empty() {
            (new.default_choice, new.default_after_ms) = (None, 0);
        }
        new.stakes = stakes;
        if !new.key.is_empty()
            && let Some(old) = self.list.iter_mut().find(|a| a.new.key == new.key && a.by == by && is_open(a))
        {
            old.times = old.times.saturating_add(1);
            // Its author gave the default when it asked, or not at all.
            let same = NewAsk { default_choice: old.new.default_choice, default_after_ms: old.new.default_after_ms, ..new };
            if same != old.new {
                // Another text: the default was for the old one.
                old.new = NewAsk { default_choice: None, default_after_ms: 0, ..same };
                old.rev = fresh_rev();
            }
            return Ok(old.id.clone());
        }
        let next = self.next.checked_add(1).ok_or("no question ids left: check asks.json")?;
        let id = format!("q{next}");
        if self.get(&id).is_some() { return Err("question id already in use: check asks.json".into()); }
        self.next = next;
        let mut answer = None;
        if keeper && !new.start_rule.is_empty() && new.key.starts_with(&format!("ask:start:{}:", new.todo)) && new.kind == crate::works::AskKind::Approve
            && let Some(choice) = new.choices.iter().position(|c| c == "Start it")
        {
            let day = super::when::local_day(clock);
            if self.rule_day != day { self.rule_day = day; self.rule_log.clear(); }
            self.rule_log.push(format!("{} · {} · {}", new.todo, crate::works::need_text(&new.title), new.start_rule));
            answer = Some(AskAnswer { choice: Some(choice as u8), by: format!("rule: {}", new.start_rule), at_ms: clock.wall_ms, ..Default::default() });
        }
        self.list.push(Ask { id: id.clone(), rev: fresh_rev(), new, by, at_ms: clock.wall_ms, times: 1, answer, withdrawn: false, back: Vec::new() });
        self.prune();
        Ok(id)
    }

    fn prune(&mut self) {
        let mut over = self.list.iter().filter(|a| !is_open(a)).count().saturating_sub(MAX_ANSWERED);
        self.list.retain(|a| {
            let drop = over > 0 && !is_open(a);
            over -= usize::from(drop);
            !drop
        });
        let Asks { list, seen, .. } = self;
        seen.retain(|id, _| list.iter().any(|a| a.id == *id && is_open(a)));
    }

    /// Only a person answers, once, and what the person saw (`rev`).
    pub fn answer(&mut self, id: &str, rev: u64, choice: Option<u8>, note: &str, by: &Actor, now_ms: u64) -> Result<AskAnswer, String> {
        if !is_person(by) {
            return Err("only a person answers an ask".into());
        }
        let ask = self.open_mut(id)?;
        if ask.rev != rev {
            return Err("the ask changed after you saw it: look at it again".into());
        }
        let implicit = ask.new.kind == crate::works::AskKind::Do && ask.new.choices.is_empty();
        let count = if implicit { 2 } else { ask.new.choices.len().max(1) };
        if choice.is_some_and(|c| usize::from(c) >= count) {
            return Err("that is not one of the choices".into());
        }
        if choice.is_none() && note.trim().is_empty() {
            return Err("an answer needs a choice or a text".into());
        }
        let note = if implicit && note.is_empty() { if choice == Some(1) { "Not now" } else { "Done" } } else { note };
        let answer = AskAnswer { choice, text: super::cut(note, 2_000), by: by.label(), at_ms: now_ms, taken: false };
        ask.answer = Some(answer.clone());
        let key = if ask.by == KEEPER { ask.new.key.clone() } else { String::new() };
        self.cleared(&key, choice, note, now_ms);
        self.prune();
        Ok(answer)
    }

    /// The person asks something about an open ask. It stays open, and its
    /// text is the same: an answer that is on its way still fits.
    pub fn ask_back(&mut self, id: &str, text: &str, by: &Actor, now_ms: u64) -> Result<(), String> {
        if !is_person(by) {
            return Err("only a person asks back".into());
        }
        let ask = self.open_mut(id)?;
        if ask.back.len() >= MAX_BACK {
            return Err(format!("{MAX_BACK} questions about it are enough: answer it, or say what you need in a note"));
        }
        ask.back.push(AskBack { text: super::cut(text, 1_000), at_ms: now_ms, ..AskBack::default() });
        Ok(())
    }

    /// What the person asked back about open asks, and nobody answered:
    /// (`<ask>#<n>`, the ask, the question).
    pub fn questions(&self) -> Vec<(String, &Ask, &AskBack)> {
        self.list.iter().filter(|a| is_open(a)).flat_map(|ask| ask.back.iter().enumerate().filter(|(_, b)| b.answered_ms == 0).map(move |(n, b)| (format!("{}#{}", ask.id, n + 1), ask, b))).collect()
    }

    /// Writes what an agent said to one question; `false`: nobody waits for it.
    pub fn answer_back(&mut self, question: &str, text: &str, now_ms: u64) -> bool {
        if question.starts_with("chat:") {
            let Some(turn) = self.chat.iter_mut().find(|t| t.id == question && t.answer.is_empty()) else { return false };
            turn.answer = super::cut(text, 16_000);
            return true;
        }
        if !question.contains('#') {
            return self.answer_told(question, text, now_ms);
        }
        let Some((id, n)) = question.split_once('#').and_then(|(id, n)| Some((id, n.parse::<usize>().ok()?.checked_sub(1)?))) else { return false };
        let Some(one) = self.list.iter_mut().find(|a| a.id == id).and_then(|a| a.back.get_mut(n)).filter(|b| b.answered_ms == 0) else { return false };
        (one.answer, one.answered_ms) = (super::cut(text, 1_000), now_ms.max(1));
        true
    }

    /// The asker takes it back.
    pub fn withdraw(&mut self, id: &str, by: &Actor) -> Result<(), String> {
        let ask = self.open_mut(id)?;
        if ask.by != by.label() && !is_person(by) {
            return Err("only the asker takes an ask back".into());
        }
        ask.withdrawn = true;
        Ok(())
    }

    /// A person takes an answer back, also one that the factory took. The
    /// factory never takes it a second time.
    pub fn reopen(&mut self, id: &str, by: &Actor) -> Result<(), String> {
        if !is_person(by) {
            return Err("only a person opens an ask again".into());
        }
        let ask = self.list.iter_mut().find(|a| a.id == id && a.answer.is_some()).ok_or("there is no answer to take back")?;
        ask.answer = None;
        ask.rev = fresh_rev();
        (ask.new.default_choice, ask.new.default_after_ms) = (None, 0);
        Ok(())
    }

    /// Takes the defaults that may be taken now. The time counts on the wall
    /// clock and on active time, so neither sleep nor a clock change is the
    /// owner's time.
    pub fn take_defaults(&mut self, away: &AwayFacts, clock: &Clock, active_ms: u64) -> Vec<Taken> {
        let mut taken = Vec::new();
        for n in 0..self.list.len() {
            if !is_open(&self.list[n]) {
                continue;
            }
            let ask = &self.list[n];
            let since = *self.seen.entry(ask.id.clone()).or_insert(active_ms);
            let (Some(choice), after) = (ask.new.default_choice, ask.new.default_after_ms) else { continue };
            let waited = after >= MIN_DEFAULT_MS && clock.wall_ms >= ask.at_ms.saturating_add(after) && active_ms.saturating_sub(since) >= after;
            let about = ask.new.about.split(':').next().unwrap_or_default().trim().to_lowercase();
            // Its own questions wait for a person, whatever a store says.
            if !waited || ask.by == KEEPER || !ask.new.stakes.is_empty() || NEVER.contains(&about.as_str()) || usize::from(choice) >= ask.new.choices.len() {
                continue;
            }
            let hint = match away.hints.get(&ask.id) {
                Some(hint) => hint.clone(),
                None if ask.new.todo.is_empty() => LaneHint::default(),
                None => continue,
            };
            let approval = away.approvals.get(&ask.id);
            if hard_limit(&[&hint], &Seen::default(), approval).is_some() || !(ask.new.undo || approval.is_some()) {
                continue;
            }
            let taken_one = Taken { ask: ask.id.clone(), rev: ask.rev, choice, by_approval: approval.map(|a| a.id.clone()) };
            self.apply(&taken_one, clock.wall_ms);
            taken.push(taken_one);
        }
        taken
    }

    /// Writes a default as taken; `false`: a person was faster, or the ask
    /// changed in the meantime.
    pub fn apply(&mut self, taken: &Taken, now_ms: u64) -> bool {
        match self.open_mut(&taken.ask) {
            Ok(ask) if ask.rev == taken.rev => {
                ask.answer = Some(AskAnswer { choice: Some(taken.choice), text: "taken by the factory".into(), by: "factory".into(), at_ms: now_ms, taken: true });
                true
            }
            _ => false,
        }
    }
}

/// What the kind of an ask says about its stake.
fn about_stake(about: &str) -> Option<Stake> {
    match about.split(':').next().unwrap_or_default().trim().to_lowercase().as_str() {
        "money" => Some(Stake::Money),
        "rights" | "trust" | "standing" | "freedom" => Some(Stake::Rights),
        "rules" | "lane" => Some(Stake::Rules),
        _ => None,
    }
}

/// What an answer to a question of the Keeper means, by its words and not by
/// its place: 0 goes on, 1 does not, 2 cancels, 3 is done already, 4
/// goes on now and always for this kind. An answer
/// that can start something that acts outside never stands first.
pub fn meant(ask: &NewAsk, choice: Option<u8>) -> Option<u8> {
    let word = ask.choices.get(usize::from(choice?))?;
    Some(match word.as_str() {
        "Start it" | "Run it again" | "Start it anyway" | "Try again" | BUILD_AGAIN | "Go on with it" => 0,
        AS_APPROVED => 0,
        "Not now" | "Put aside" | LOOK_FIRST | NOT_AS_APPROVED => 1,
        "Cancel it" | "End it" => 2,
        IS_DONE => 3,
        super::always::ALWAYS_WORD => super::always::ALWAYS,
        _ => return choice,
    })
}

/// Its pull request was closed by hand.
pub const BUILD_AGAIN: &str = "Build it again";
/// A lost or interrupted run did it already.
pub const IS_DONE: &str = "It is done";
/// A run with a standing approval did not say where it acted.
pub const AS_APPROVED: &str = "It was there";
pub const NOT_AS_APPROVED: &str = "It was something else";
/// The step waits until the person knows what that run did.
pub const LOOK_FIRST: &str = "Look first";

pub fn is_open(ask: &Ask) -> bool {
    ask.answer.is_none() && !ask.withdrawn
}

#[cfg(test)]
mod tests {
    use super::super::standing::{StandingAction, covers, grant, propose};
    use super::super::{DAY, HOUR};
    use super::*;
    use crate::works::AskKind;

    const NOW: u64 = 1_800_000_000_000;

    fn at(wall_ms: u64) -> Clock {
        Clock { wall_ms, ..Clock::default() }
    }

    fn new(key: &str, title: &str) -> NewAsk {
        NewAsk { key: key.into(), kind: AskKind::Decide, title: title.into(), choices: vec!["Yes".into(), "No".into()], ..NewAsk::default() }
    }

    fn publish(place: &str) -> StandingAction {
        StandingAction::Publish { place: place.into() }
    }

    #[derive(Clone)]
    struct Case {
        default: Option<u8>,
        after: u64,
        undo: bool,
        hint: LaneHint,
        approval: Option<StandingAction>,
        wall: u64,
        active: u64,
        about: &'static str,
        answered: bool,
    }

    /// For the text that is there now.
    fn answer(asks: &mut Asks, id: &str, choice: Option<u8>, note: &str, by: &Actor, now_ms: u64) -> Result<AskAnswer, String> {
        let rev = asks.get(id).unwrap().rev;
        asks.answer(id, rev, choice, note, by, now_ms)
    }

    impl Case {
        fn run(&self) -> (Vec<Taken>, Asks) {
            let mut asks = Asks::default();
            let ask = NewAsk { default_choice: self.default, default_after_ms: self.default.map_or(0, |_| self.after), undo: self.undo, about: self.about.into(), todo: "A".into(), ..new("", "Which one?") };
            let id = asks.add(ask, &Actor::agent("s1", ""), &at(NOW)).unwrap();
            let mut standing = Vec::new();
            if let Some(action) = &self.approval {
                propose(&mut standing, action.clone(), vec![], "", &Actor::human()).unwrap();
                grant(&mut standing, "s1", 1, NOW + 9 * DAY, &Actor::human(), NOW).unwrap();
            }
            let approvals = self.hint.action.as_ref().and_then(|a| covers(&standing, a, "", &at(NOW))).map(|s| (id.clone(), s.clone())).into_iter().collect();
            let away = AwayFacts { hints: [(id.clone(), self.hint.clone())].into(), approvals };
            assert_eq!(asks.take_defaults(&away, &at(NOW), 1_000), []);
            if self.answered {
                answer(&mut asks, &id, Some(1), "", &Actor::human(), NOW).unwrap();
            }
            let wall = if self.wall == 0 { NOW - DAY } else { NOW + self.wall };
            (asks.take_defaults(&away, &at(wall), 1_000 + self.active), asks)
        }

        fn taken(&self) -> bool {
            self.run().0.len() == 1
        }
    }

    fn ok() -> Case {
        Case { default: Some(0), after: 30 * MIN, undo: true, hint: LaneHint::default(), approval: None, wall: 30 * MIN, active: 30 * MIN, about: "", answered: false }
    }

    #[test]
    fn only_the_keeper_offers_always() {
        let mut asks = Asks::default();
        for (by, offered) in [(Actor::bot(super::super::KEEPER), true), (Actor::agent("s1", ""), false), (Actor::human(), false), (Actor::bot("links"), false)] {
            let id = asks.add(NewAsk { always: Some(publish("site")), ..new("", &format!("For {}?", by.label())) }, &by, &at(NOW)).unwrap();
            assert_eq!(asks.get(&id).unwrap().new.always.is_some(), offered, "{by:?}");
        }
    }

    #[test]
    fn a_default_is_taken_only_when_all_conditions_are_true() {
        assert!(ok().taken());
        for (why, case) in [
            ("no default of the author", Case { default: None, ..ok() }),
            ("too short", Case { after: 29 * MIN, ..ok() }),
            ("cannot be undone", Case { undo: false, ..ok() }),
            ("publishes, with no approval", Case { hint: LaneHint { publishes: true, ..LaneHint::default() }, ..ok() }),
            ("money, with an approval of something", Case { hint: LaneHint { money: true, action: Some(publish("site")), ..LaneHint::default() }, approval: Some(publish("site")), ..ok() }),
            ("about trust", Case { about: "trust", ..ok() }),
            ("about a standing approval", Case { about: "standing:s1", ..ok() }),
            ("about freedom", Case { about: "freedom:links", ..ok() }),
            ("the computer slept", Case { wall: 9 * HOUR, active: MIN, ..ok() }),
            ("the clock went back", Case { wall: 0, active: HOUR, ..ok() }),
            ("answered", Case { answered: true, ..ok() }),
        ] {
            assert!(!case.taken(), "{why}");
        }
    }

    #[test]
    fn an_approval_of_the_place_allows_what_cannot_be_undone() {
        let hint = |place: &str| LaneHint { publishes: true, action: Some(publish(place)), ..LaneHint::default() };
        let case = Case { undo: false, hint: hint("site"), approval: Some(publish("site")), ..ok() };
        assert_eq!(case.run().0[0].by_approval.as_deref(), Some("s1"));
        assert!(!Case { hint: hint("shop"), ..case }.taken(), "another place");
    }

    #[test]
    fn taken_is_not_answered() {
        let (_, asks) = ok().run();
        let answer = asks.list[0].answer.clone().unwrap();
        assert_eq!((answer.taken, answer.by.as_str(), answer.text.as_str()), (true, "factory", "taken by the factory"));
    }

    #[test]
    fn the_owner_wins_in_the_same_tick() {
        let (taken, mut asks) = ok().run();
        asks.list[0].answer = None;
        answer(&mut asks, "q1", Some(1), "", &Actor::human(), NOW).unwrap();
        assert!(!asks.apply(&taken[0], NOW));
        assert_eq!(asks.list[0].answer.as_ref().unwrap().choice, Some(1));
    }

    #[test]
    fn only_the_author_gives_a_default_and_only_at_the_start() {
        let mut asks = Asks::default();
        let agent = Actor::agent("s1", "");
        asks.add(new("k", "Which?"), &agent, &at(NOW)).unwrap();
        let first = asks.list[0].rev;
        let with = |title: &str| NewAsk { default_choice: Some(0), default_after_ms: HOUR, ..new("k", title) };
        asks.add(with("Which?"), &agent, &at(NOW)).unwrap();
        assert_eq!((asks.list[0].new.default_choice, asks.list[0].rev, asks.list[0].times), (None, first, 2));
        asks.add(with("Which?"), &Actor::agent("s2", ""), &at(NOW)).unwrap();
        assert_eq!((asks.list.len(), asks.list[0].new.default_choice), (2, None), "another asker has its own ask");
        let first = asks.list[1].rev;
        asks.add(NewAsk { title: "Other?".into(), ..with("") }, &Actor::agent("s2", ""), &at(NOW)).unwrap();
        assert_eq!((asks.list[1].rev != first, asks.list[1].new.default_choice), (true, None), "a new text loses the default of the old one");
    }

    #[test]
    fn a_taken_default_can_be_taken_back() {
        let (_, mut asks) = ok().run();
        assert!(asks.reopen("q1", &Actor::bot("factory")).is_err());
        asks.reopen("q1", &Actor::human()).unwrap();
        assert!(is_open(&asks.list[0]));
        assert_eq!(asks.take_defaults(&AwayFacts::default(), &at(NOW + DAY), 9 * DAY), [], "and it is not taken again");
    }

    #[test]
    fn only_a_person_answers() {
        let mut asks = Asks::default();
        asks.add(new("", "Which?"), &Actor::agent("s1", ""), &at(NOW)).unwrap();
        for by in [Actor::agent("s1", ""), Actor::bot("factory"), Actor { session: Some("s1".into()), ..Actor::human() }] {
            assert!(answer(&mut asks, "q1", Some(0), "", &by, NOW).unwrap_err().contains("person"));
        }
        assert!(answer(&mut asks, "q1", Some(2), "", &Actor::human(), NOW).is_err(), "not a choice");
        assert!(answer(&mut asks, "q1", None, " ", &Actor::human(), NOW).is_err(), "nothing");
        assert!(answer(&mut asks, "q1", None, "Neither: wait.", &Actor::human(), NOW).is_ok());
    }

    #[test]
    fn a_damaged_counter_never_reuses_a_question_id() {
        let mut asks = Asks::default();
        let by = Actor::bot("reader");
        let first = asks.add(new("", "First"), &by, &at(1)).unwrap();
        for next in [0, u64::MAX] {
            asks.next = next;
            assert!(asks.add(new("", "Second"), &by, &at(2)).is_err());
            assert_eq!(asks.get(&first).unwrap().new.title, "First");
            assert_eq!(asks.list.len(), 1);
        }
    }

    #[test]
    fn an_answer_to_an_old_revision_is_refused() {
        let mut asks = Asks::default();
        asks.add(new("k", "Which?"), &Actor::agent("s1", ""), &at(NOW)).unwrap();
        let old = asks.list[0].rev;
        asks.add(new("k", "Which one?"), &Actor::agent("s1", ""), &at(NOW)).unwrap();
        assert!(asks.answer("q1", old, Some(0), "", &Actor::human(), NOW).is_err());
        assert!(answer(&mut asks, "q1", Some(0), "", &Actor::human(), NOW).is_ok());
    }

    #[test]
    fn the_second_answer_is_refused_and_the_first_stays() {
        let mut asks = Asks::default();
        asks.add(new("", "Which?"), &Actor::agent("s1", ""), &at(NOW)).unwrap();
        answer(&mut asks, "q1", Some(0), "", &Actor::human(), NOW).unwrap();
        assert!(answer(&mut asks, "q1", Some(1), "", &Actor::human(), NOW).is_err());
        assert_eq!(asks.list[0].answer.as_ref().unwrap().choice, Some(0));
    }

    #[test]
    fn an_equal_key_folds() {
        let mut asks = Asks::default();
        let agent = Actor::agent("s1", "");
        let add = |asks: &mut Asks, key: &str, title: &str| asks.add(new(key, title), &agent, &at(NOW)).unwrap();
        assert_eq!((add(&mut asks, "k", "A?"), add(&mut asks, "k", "A?")), ("q1".into(), "q1".into()));
        let first = asks.list[0].rev;
        assert_eq!(asks.list[0].times, 2);
        add(&mut asks, "k", "B?");
        assert_eq!((asks.list[0].times, asks.list[0].rev != first), (3, true), "another text");
        assert_ne!(add(&mut asks, "", "A?"), add(&mut asks, "", "A?"), "an empty key never folds");
        answer(&mut asks, "q1", Some(0), "", &Actor::human(), NOW).unwrap();
        assert_eq!(add(&mut asks, "k", "B?"), "q4", "an answered ask is another one");
        assert_eq!(asks.list.last().unwrap().id, "q4");
    }

    #[test]
    fn answered_asks_have_a_limit_and_open_ones_stay() {
        let mut asks = Asks::default();
        for n in 1..=250 {
            let id = asks.add(new("", "Which?"), &Actor::agent("s1", ""), &at(NOW)).unwrap();
            if n > 1 {
                answer(&mut asks, &id, Some(0), "", &Actor::human(), NOW).unwrap();
            }
        }
        assert_eq!((asks.list.len(), asks.list[0].id.as_str()), (201, "q1"), "the ask of an ended run stays");
    }

    #[test]
    fn a_default_of_an_old_text_is_not_taken() {
        let (taken, _) = ok().run();
        let mut asks = Asks::default();
        for title in ["Which one?", "Delete all of them?"] {
            asks.add(NewAsk { todo: "A".into(), ..new("k", title) }, &Actor::agent("s1", ""), &at(NOW)).unwrap();
        }
        assert_eq!((taken[0].ask.as_str(), asks.list[0].id.as_str(), taken[0].rev == asks.list[0].rev), ("q1", "q1", false));
        // The service fell over before it wrote the default.
        assert!(!asks.apply(&taken[0], NOW));
        assert!(is_open(&asks.list[0]));
    }

    #[test]
    fn no_agent_can_attach_a_factory_rule_to_its_question() {
        let mut asks = Asks::default();
        let ask = NewAsk { start_rule: "owner request R".into(), ..new("design", "Decide: Which brush?") };
        let id = asks.add(ask, &Actor::agent("worker", "Worker"), &at(NOW)).unwrap();
        assert!(asks.get(&id).unwrap().new.start_rule.is_empty());
        assert!(asks.rule_log.is_empty() && is_open(asks.get(&id).unwrap()));
    }

    #[test]
    fn an_asker_adds_a_stake_and_never_takes_one_away() {
        use crate::works::Stake;
        let agent = Actor::agent("s1", "");
        let mut asks = Asks::default();
        asks.add(NewAsk { stakes: vec![Stake::Money], ..new("k", "Pay?") }, &agent, &at(NOW)).unwrap();
        asks.add(NewAsk { stakes: vec![Stake::Publish], ..new("k", "Pay?") }, &agent, &at(NOW)).unwrap();
        asks.add(new("k", "It is nothing"), &agent, &at(NOW)).unwrap();
        assert_eq!(asks.list[0].new.stakes, [Stake::Money, Stake::Publish]);
        // Also a store that has a default beside a stake gives none.
        let mut old = ok().run().1;
        (old.list[0].answer, old.list[0].new.stakes) = (None, vec![Stake::Unknown]);
        let away = AwayFacts { hints: [("q1".into(), LaneHint::default())].into(), ..AwayFacts::default() };
        old.seen.insert("q1".into(), 1);
        assert_eq!(old.take_defaults(&away, &at(NOW + DAY), DAY), []);
    }

    #[test]
    fn the_keepers_name_and_keys_are_its_own() {
        let mut asks = Asks::default();
        for (by, key) in [(Actor::agent("s1", ""), "ask:start:A:12"), (Actor::agent("s1", "factory"), "k"), (Actor::bot("Factory "), "ask:x"), (Actor::human(), "ask:start:A:12")] {
            assert!(asks.add(new(key, "Which?"), &by, &at(NOW)).is_err(), "{by:?}");
        }
        asks.add(new("ask:start:A:12", "Which?"), &Actor::bot(KEEPER), &at(NOW)).unwrap();
        asks.list.push(Ask { id: "q9".into(), by: "session s1".into(), ..asks.list[0].clone() });
        assert_eq!(asks.keepers("ask:start:A:12").unwrap().id, "q1");
        assert!(asks.add(NewAsk { about: "money: a font".into(), default_choice: Some(0), default_after_ms: HOUR, ..new("", "Buy it?") }, &Actor::agent("s1", ""), &at(NOW)).is_ok());
        let last = &asks.list.last().unwrap().new;
        assert_eq!((last.stakes.as_slice(), last.default_choice), ([Stake::Money].as_slice(), None));
    }
}
