//! Lanes: who decides about a piece of work (design §6).

use std::collections::{BTreeMap, BTreeSet};

use crate::works::{Lane, Stake};

use super::standing::{Standing, StandingAction};

data! {
    /// What an agent says about a piece of work.
    pub struct LaneHint {
        pub kind: String,
        pub new_feature: bool,
        pub changes_decision: bool,
        pub money: bool,
        pub deletes: bool,
        pub publishes: bool,
        pub rights: bool,
        pub rules: bool,
        pub large: bool,
        /// Whether it is easy to undo (`None`: not said).
        pub undo: Option<bool>,
        /// Whether a user of the product sees or notices the change (`None`:
        /// not said, which counts as yes).
        pub visible: Option<bool>,
        /// It restores decided behaviour.
        pub restores: bool,
        pub proof: bool,
        /// The action that a standing approval can cover.
        pub action: Option<StandingAction>,
    }
}

data! {
    /// What an action works on, as the forge says it now: a yes is for exactly
    /// this. Without a pull request nothing is known, and that is no change.
    pub struct Thing {
        /// Open pull requests and the commit at the head of each ("": not known).
        pub pulls: BTreeMap<String, String>,
        /// The branch that they go to.
        pub target: String,
        /// Checks that ended badly.
        pub failed: BTreeSet<String>,
    }
}

/// So many names of changed files are kept.
pub const RULE_FILES: usize = 5;
/// More changed lines than this is large work.
const LARGE_LINES: usize = 600;
/// Equal good answers before the offer.
const OFFER_AFTER: u32 = 10;
const MAX_KINDS: usize = 500;

data! {
    /// What code saw of a finished run.
    pub struct Seen {
        pub changed_rules: bool,
        /// Their first names.
        pub rule_files: Vec<String>,
        pub deleted_files: usize,
        pub changed_lines: usize,
        /// Nobody can say what it changed: always a question.
        pub unknown: bool,
        /// It wrote outside the group's folder.
        pub outside_folder: bool,
        /// Files that changed in a shared folder while it worked, when nobody
        /// can say that it did it: how many, and the first names.
        pub unsure: usize,
        pub unsure_files: Vec<String>,
        /// The same for files that must stay as they are: name and content.
        pub unsure_rules: BTreeMap<String, String>,
    }

    /// What the owner's answers taught, by kind of work.
    pub struct Learned {
        pub kinds: BTreeMap<String, KindRec>,
    }

    pub struct KindRec {
        /// Lanes that the owner accepted, the newest last.
        pub lanes: Vec<Lane>,
        /// The lane of the good answers in a row, and how many.
        pub at: Option<Lane>,
        pub good: u32,
        pub offered: Option<Lane>,
        /// The time of the last good verdict that counted. One press can judge
        /// many todos: they have the same time, and are one answer.
        pub last_ms: u64,
    }
}

/// "Move this kind of work one lane down?"
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Offer {
    pub kind: String,
    pub from: Lane,
    pub to: Lane,
}

impl Learned {
    /// The lane that the owner accepted for a kind.
    pub fn lane(&self, kind: &str) -> Option<Lane> {
        self.kinds.get(kind)?.lanes.last().copied()
    }

    /// A person's answer to work that came in `lane`. The tenth equal good one
    /// gives an offer, once; a bad one takes the kind back.
    pub fn answer(&mut self, kind: &str, lane: Lane, good: bool) -> Option<Offer> {
        if kind.is_empty() {
            return None;
        }
        if !good {
            self.back(kind);
            return None;
        }
        let to = match lane {
            Lane::Ask => Lane::Show,
            Lane::Show => Lane::Do,
            Lane::Do | Lane::Unknown => return None,
        };
        if !self.kinds.contains_key(kind) && self.kinds.len() >= MAX_KINDS {
            return None;
        }
        let rec = self.kinds.entry(kind.to_owned()).or_default();
        if rec.at != Some(lane) {
            (rec.at, rec.good, rec.offered) = (Some(lane), 0, None);
        }
        rec.good = rec.good.saturating_add(1);
        if rec.good < OFFER_AFTER || rec.offered.is_some() {
            return None;
        }
        rec.offered = Some(to);
        Some(Offer { kind: kind.to_owned(), from: lane, to })
    }

    /// `false`: this good verdict belongs to a press that counted already.
    pub fn counts(&self, kind: &str, at_ms: u64) -> bool {
        self.kinds.get(kind).is_none_or(|rec| rec.last_ms != at_ms)
    }

    /// Another offer waits for the owner: this one comes with the next good
    /// answer after it.
    pub fn later(&mut self, kind: &str) {
        if let Some(rec) = self.kinds.get_mut(kind) {
            rec.offered = None;
        }
    }

    /// The owner accepts the offer (only then something changes).
    pub fn accept(&mut self, kind: &str) {
        if let Some(rec) = self.kinds.get_mut(kind)
            && let Some(to) = rec.offered.take()
        {
            rec.lanes.push(to);
            (rec.at, rec.good) = (None, 0);
        }
    }

    /// *Not right* or *Undo*: one lane back.
    pub fn back(&mut self, kind: &str) {
        if let Some(rec) = self.kinds.get_mut(kind) {
            rec.lanes.pop();
            (rec.at, rec.good, rec.offered) = (None, 0, None);
        }
    }
}

/// The limits that no learning and no agent can move, all of them: what a yes
/// to this work opens. `approval` is the standing approval that covers it, and
/// it takes away only what it names: its own action, at its own place.
pub fn stakes(hints: &[&LaneHint], seen: &Seen, approval: Option<&Standing>) -> Vec<Stake> {
    let any = |f: fn(&LaneHint) -> bool| hints.iter().any(|h| f(h));
    let approved = approval.map(|a| &a.action);
    let actions: Vec<&StandingAction> = hints.iter().filter_map(|h| h.action.as_ref()).collect();
    // Of one kind: something of it happens, and not only what is approved.
    let open = |said: bool, kind: &dyn Fn(&StandingAction) -> bool| {
        let mut named = actions.iter().filter(|a| kind(a)).peekable();
        (said || named.peek().is_some()) && !(approved.is_some_and(kind) && named.all(|a| Some(*a) == approved))
    };
    let undo = any(|h| h.undo == Some(true)) && hints.iter().all(|h| h.undo != Some(false));
    let all = [
        (Stake::Money, any(|h| h.money)),
        (Stake::Rights, any(|h| h.rights)),
        (Stake::Rules, any(|h| h.rules) || seen.changed_rules),
        (Stake::Publish, open(any(|h| h.publishes), &publishes)),
        (Stake::Delete, open(any(|h| h.deletes) || (seen.deleted_files > 0 && !undo), &deletes)),
        (Stake::Outside, seen.outside_folder),
        (Stake::Unknown, seen.unknown || actions.iter().any(|a| **a == StandingAction::Unknown)),
    ];
    all.into_iter().filter(|(_, is)| *is).map(|(stake, _)| stake).collect()
}

/// Why a stake is a question for a person.
pub fn stake_words(stake: Stake) -> &'static str {
    match stake {
        Stake::Money => "it is about money",
        Stake::Rights => "it changes rights",
        Stake::Rules => "it changes the rules",
        Stake::Publish => "it publishes something",
        Stake::Delete => "it deletes something",
        Stake::Outside => "it changed something outside the factory's folder",
        Stake::Unknown => "nobody can say what it does or changed",
    }
}

/// The first of the [`stakes`]: why this is an ask.
pub fn hard_limit(hints: &[&LaneHint], seen: &Seen, approval: Option<&Standing>) -> Option<&'static str> {
    stakes(hints, seen, approval).first().map(|s| stake_words(*s))
}

/// An action that publishes (a push and a merge do), and one that deletes.
fn publishes(action: &StandingAction) -> bool {
    matches!(action, StandingAction::Publish { .. } | StandingAction::Push { .. } | StandingAction::MergeAfter { .. })
}

fn deletes(action: &StandingAction) -> bool {
    matches!(action, StandingAction::DeleteWithCopy { .. })
}

/// Everything that asks for a yes. A named action says what it does.
fn words_of(hint: &LaneHint) -> Vec<&'static str> {
    let does = |kind: fn(&StandingAction) -> bool| hint.action.as_ref().is_some_and(kind);
    let words = [("money", hint.money), ("rights", hint.rights), ("rules", hint.rules), ("publishes", hint.publishes || does(publishes)), ("deletes", hint.deletes || does(deletes)), ("feature", hint.new_feature), ("decision", hint.changes_decision), ("large", hint.large)];
    words.into_iter().filter(|(_, is)| *is).map(|(word, _)| word).collect()
}

/// What a yes is for: the text of the work, everything that asks for it, and
/// the exact action. Any other text, limit or place needs another yes.
pub fn yes_for(hint: &LaneHint, text_hash: &str) -> String {
    serde_json::json!([text_hash, words_of(hint), hint.action]).to_string()
}

/// The parts of a yes ([`yes_for`]).
#[derive(Default, serde::Deserialize)]
struct Yes(String, Vec<String>, Option<StandingAction>);

/// A yes to something with a hard limit: when it has happened, there is
/// nothing left to decide. (A yes to other work leaves its result to judge.)
pub fn is_act(yes: &str) -> bool {
    let Yes(_, words, action) = serde_json::from_str(yes).unwrap_or_default();
    action.is_some() || words.iter().any(|w| matches!(w.as_str(), "money" | "rights" | "rules" | "publishes" | "deletes"))
}

/// What is there now, and not in the yes; for people. Empty: the yes is for
/// all of it. `ended`: the work is done, and `hint` says what it did: then a
/// place that nobody had named before is only more exact.
pub fn since_yes(yes: &str, hint: &LaneHint, seen: &Seen, text_hash: &str, ended: bool) -> Vec<String> {
    let Ok(Yes(text, said, action)) = serde_json::from_str::<Yes>(yes) else { return vec!["nobody can say what your yes was for".into()] };
    let mut new = Vec::new();
    if text != text_hash {
        new.push("its text is another one".to_owned());
    }
    let mut words = words_of(hint);
    words.extend([("rules", seen.changed_rules), ("deletes", seen.deleted_files > 0 && hint.undo != Some(true))].into_iter().filter(|(word, is)| *is && !words.contains(word)).map(|(word, _)| word).collect::<Vec<_>>());
    for word in words.into_iter().filter(|word| !said.iter().any(|w| w == word)) {
        new.push(match word {
            "money" => stake_words(Stake::Money),
            "rights" => stake_words(Stake::Rights),
            "rules" => stake_words(Stake::Rules),
            "publishes" => stake_words(Stake::Publish),
            "deletes" => stake_words(Stake::Delete),
            "feature" => "it is a new feature",
            "decision" => "it changes an earlier decision",
            _ => "it is large",
        }.to_owned());
    }
    if seen.unknown {
        new.push(stake_words(Stake::Unknown).to_owned());
    }
    if seen.outside_folder {
        new.push(stake_words(Stake::Outside).to_owned());
    }
    if let Some(now) = hint.action.as_ref().filter(|now| action.as_ref() != Some(*now)) {
        let exact = ended && action.is_none() && (publishes(now) || deletes(now));
        if !exact {
            new.push(if *now == StandingAction::Unknown { stake_words(Stake::Unknown).to_owned() } else { format!("it wants to {}", super::cut(&now.words(), 150)) });
        }
    }
    new
}

/// How the check of a `merge_after` is that did not pass.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckIs {
    /// Nobody could read it, or nobody asked yet.
    #[default]
    Unknown,
    /// It runs, or did not begin.
    Pending,
    /// It ended badly, or it can never pass; how, for people ("failed").
    Failed(String),
}

/// What the forge says of all pull requests of a step together.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullIs {
    /// One of them cannot be read, or nobody asked yet.
    #[default]
    Unknown,
    Open,
    /// All of them are merged: into which branch (empty: that is not known).
    Merged(String),
    /// Somebody closed one without a merge.
    Closed,
}

impl Thing {
    /// Its pull requests, for people.
    pub fn names(&self) -> String {
        if self.known() { self.pulls.keys().cloned().collect::<Vec<_>>().join(", ") } else { "its pull request".into() }
    }

    /// Somebody can say what it is.
    pub fn known(&self) -> bool {
        !self.pulls.is_empty()
    }

    /// What is another thing `now`, for people. What is not known, and checks
    /// that are not at their end, are no change.
    pub fn changed(&self, now: &Thing) -> Option<String> {
        if !self.known() || !now.known() {
            return None;
        }
        let names = |thing: &Thing| thing.pulls.keys().cloned().collect::<Vec<_>>().join(", ");
        if !self.pulls.keys().eq(now.pulls.keys()) {
            return Some(format!("it is about {} now, and was about {}", names(now), names(self)));
        }
        if let Some((pull, _)) = self.pulls.iter().find(|(pull, head)| !head.is_empty() && now.pulls.get(*pull).is_some_and(|new| !new.is_empty() && new != *head)) {
            return Some(format!("{pull} has new commits"));
        }
        if !self.target.is_empty() && !now.target.is_empty() && self.target != now.target {
            return Some(format!("it goes to {} now, and not to {}", now.target, self.target));
        }
        let failed: Vec<&str> = now.failed.difference(&self.failed).map(String::as_str).collect();
        (!failed.is_empty()).then(|| format!("a check failed: {}", failed.join(", ")))
    }
}

impl Seen {
    /// What two runs of one work did.
    pub fn and(&self, other: &Seen) -> Seen {
        let mut rule_files = self.rule_files.clone();
        rule_files.extend(other.rule_files.iter().filter(|name| !self.rule_files.contains(name)).cloned());
        rule_files.truncate(RULE_FILES);
        Seen { rule_files, changed_rules: self.changed_rules || other.changed_rules, deleted_files: self.deleted_files.max(other.deleted_files), changed_lines: self.changed_lines.max(other.changed_lines), outside_folder: self.outside_folder || other.outside_folder, unknown: self.unknown || other.unknown, ..self.clone() }
    }
}

/// The worker says that no user sees the change, and the checker says it too.
pub fn unseen(maker: &LaneHint, checker: Option<&LaneHint>) -> bool {
    maker.visible == Some(false) && checker.is_some_and(|c| c.visible == Some(false))
}

/// The lane of finished work, and why.
pub fn settle(suggested: Option<Lane>, maker: &LaneHint, checker: Option<&LaneHint>, seen: &Seen, inside_goal: bool, learned: &Learned, approval: Option<&Standing>) -> (Lane, &'static str) {
    let hints: Vec<&LaneHint> = std::iter::once(maker).chain(checker).collect();
    if let Some(why) = hard_limit(&hints, seen, approval) {
        return (Lane::Ask, why);
    }
    let any = |f: fn(&LaneHint) -> bool| hints.iter().any(|h| f(h));
    if any(|h| h.new_feature) {
        return (Lane::Ask, "it is a new feature");
    }
    if any(|h| h.changes_decision) {
        return (Lane::Ask, "it changes an earlier decision");
    }
    if any(|h| h.large) || seen.changed_lines > LARGE_LINES {
        return (Lane::Ask, "it is large");
    }
    if !inside_goal && !(maker.restores && checker.is_none_or(|c| c.restores)) {
        return (Lane::Ask, "it belongs to no goal");
    }
    let undo = if any(|h| h.undo == Some(false)) { Some(false) } else { maker.undo };
    if undo == Some(false) {
        return (Lane::Ask, "it is not easy to undo");
    }
    match learned.lane(&maker.kind).or(suggested) {
        None if undo == Some(true) && maker.proof && unseen(maker, checker) => (Lane::Do, "it is proven, checked and easy to undo, and no user sees it"),
        Some(Lane::Do) if undo == Some(true) && maker.proof && checker.is_some() => (Lane::Do, "it is proven, checked and easy to undo"),
        Some(Lane::Do) if undo == Some(true) => (Lane::Show, "it has no proof or no check"),
        Some(Lane::Show) => (Lane::Show, "you judge the result"),
        Some(Lane::Ask) => (Lane::Ask, "the worker asks for it"),
        _ if undo == Some(true) => (Lane::Show, "it is not clear, and easy to undo"),
        _ => (Lane::Ask, "it is not clear, and nobody says that it is easy to undo"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn safe(kind: &str) -> LaneHint {
        LaneHint { kind: kind.into(), undo: Some(true), restores: true, proof: true, ..LaneHint::default() }
    }

    fn learned_down(kind: &str, lane: Lane) -> Learned {
        let mut l = Learned::default();
        l.kinds.insert(kind.into(), KindRec { lanes: vec![lane], ..KindRec::default() });
        l
    }

    fn approval(action: StandingAction) -> Standing {
        Standing { id: "s1".into(), action, ..Standing::default() }
    }

    #[test]
    fn hard_limits_win_over_everything() {
        let learned = learned_down("export", Lane::Do);
        let sets: [fn(&mut LaneHint); 5] = [|h| h.money = true, |h| h.publishes = true, |h| h.deletes = true, |h| h.rights = true, |h| h.rules = true];
        for set in sets {
            let mut hint = safe("export");
            set(&mut hint);
            assert_eq!(settle(Some(Lane::Do), &hint, Some(&safe("export")), &Seen::default(), true, &learned, None).0, Lane::Ask, "one of the two says so");
            assert_eq!(settle(Some(Lane::Do), &safe("export"), Some(&hint), &Seen::default(), true, &learned, None).0, Lane::Ask);
        }
        for seen in [Seen { changed_rules: true, ..Seen::default() }, Seen { outside_folder: true, ..Seen::default() }, Seen { changed_lines: 601, ..Seen::default() }] {
            assert_eq!(settle(Some(Lane::Do), &safe("x"), Some(&safe("x")), &seen, true, &learned, None).0, Lane::Ask, "code saw it");
        }
        assert_eq!(settle(Some(Lane::Do), &safe("export"), Some(&safe("export")), &Seen::default(), true, &learned, None).0, Lane::Do);
    }

    #[test]
    fn unclear_work() {
        let hint = |undo| LaneHint { undo, restores: false, ..safe("x") };
        assert_eq!(settle(None, &hint(Some(true)), None, &Seen::default(), true, &Learned::default(), None).0, Lane::Show);
        assert_eq!(settle(None, &hint(None), None, &Seen::default(), true, &Learned::default(), None).0, Lane::Ask);
        assert_eq!(settle(Some(Lane::Show), &hint(Some(true)), None, &Seen::default(), false, &Learned::default(), None).0, Lane::Ask, "outside a goal");
        assert_eq!(settle(Some(Lane::Unknown), &hint(None), None, &Seen::default(), true, &Learned::default(), None).0, Lane::Ask, "a word of a newer version");
    }

    #[test]
    fn do_needs_proof_and_a_check() {
        // Nobody suggested a lane: only what no user sees closes by itself.
        let hidden = |visible| LaneHint { visible, ..safe("export") };
        for (maker, checker, lane) in [(Some(false), Some(false), Lane::Do), (Some(false), None, Lane::Show), (None, Some(false), Lane::Show), (Some(true), Some(false), Lane::Show), (Some(false), Some(true), Lane::Show), (None, None, Lane::Show)] {
            assert_eq!(settle(None, &hidden(maker), Some(&hidden(checker)), &Seen::default(), true, &Learned::default(), None).0, lane, "{maker:?} {checker:?}");
        }
        assert_eq!(settle(None, &hidden(Some(false)), None, &Seen::default(), true, &Learned::default(), None).0, Lane::Show, "nobody checked it");
        let go = |maker: &LaneHint, checker: Option<&LaneHint>| settle(Some(Lane::Do), maker, checker, &Seen::default(), true, &Learned::default(), None).0;
        assert_eq!(go(&safe("x"), Some(&safe("x"))), Lane::Do);
        assert_eq!(go(&safe("x"), None), Lane::Show);
        assert_eq!(go(&LaneHint { proof: false, ..safe("x") }, Some(&safe("x"))), Lane::Show);
        assert_eq!(go(&safe("x"), Some(&LaneHint { undo: Some(false), ..safe("x") })), Lane::Ask, "the checker sees that it cannot be undone");
    }

    #[test]
    fn a_standing_approval_opens_only_its_own_limit() {
        let publish = approval(StandingAction::Publish { place: "site".into() });
        let go = |set: fn(&mut LaneHint), checker: bool| {
            let mut hint = LaneHint { publishes: true, ..safe("x") };
            set(&mut hint);
            settle(None, &hint, checker.then_some(&safe("x")), &Seen::default(), true, &learned_down("x", Lane::Do), Some(&publish)).0
        };
        assert_eq!((go(|_| (), true), go(|_| (), false), go(|h| h.proof = false, true)), (Lane::Do, Lane::Show, Lane::Show));
        let others: [fn(&mut LaneHint); 4] = [|h| h.money = true, |h| h.rights = true, |h| h.rules = true, |h| h.deletes = true];
        for set in others {
            assert_eq!(go(set, true), Lane::Ask);
        }
    }

    #[test]
    fn ten_equal_answers_offer_and_one_bad_answer_takes_back() {
        let mut l = Learned::default();
        assert!((0..9).all(|_| l.answer("spacing", Lane::Show, true).is_none()));
        assert_eq!(l.answer("spacing", Lane::Show, true), Some(Offer { kind: "spacing".into(), from: Lane::Show, to: Lane::Do }));
        assert_eq!(l.lane("spacing"), None, "an offer changes nothing");
        l.accept("spacing");
        assert_eq!(l.lane("spacing"), Some(Lane::Do));
        l.back("spacing");
        assert_eq!(l.lane("spacing"), None);
        l.accept("spacing");
        assert_eq!(l.lane("spacing"), None, "no offer, nothing to accept");
    }

    #[test]
    fn an_offer_is_made_once_until_a_bad_answer() {
        let mut l = Learned::default();
        let offers = |l: &mut Learned, n: u32| (0..n).filter(|_| l.answer("spacing", Lane::Show, true).is_some()).count();
        assert_eq!(offers(&mut l, 40), 1);
        assert_eq!(l.answer("spacing", Lane::Show, false), None);
        assert_eq!(offers(&mut l, 9), 0);
        assert_eq!(offers(&mut l, 1), 1);
        assert_eq!((0..40).filter(|_| l.answer("", Lane::Show, true).is_some()).count(), 0, "work without a kind");
    }

    #[test]
    fn every_limit_is_a_stake_and_an_approval_takes_one_away() {
        let publish = |place: &str| StandingAction::Publish { place: place.into() };
        let hint = LaneHint { money: true, publishes: true, deletes: true, action: Some(publish("site")), ..LaneHint::default() };
        let seen = Seen { outside_folder: true, ..Seen::default() };
        assert_eq!(stakes(&[&hint], &seen, None), [Stake::Money, Stake::Publish, Stake::Delete, Stake::Outside]);
        assert_eq!(stakes(&[&hint], &seen, Some(&approval(publish("site")))), [Stake::Money, Stake::Delete, Stake::Outside]);
        // Of the same kind, and another place.
        assert_eq!(stakes(&[&hint], &Seen::default(), Some(&approval(publish("shop")))), [Stake::Money, Stake::Publish, Stake::Delete]);
        let checker = LaneHint { action: Some(publish("shop")), ..LaneHint::default() };
        let maker = LaneHint { action: Some(publish("site")), ..LaneHint::default() };
        assert_eq!(stakes(&[&maker, &checker], &Seen::default(), Some(&approval(publish("site")))), [Stake::Publish]);
        let unknown = LaneHint { action: Some(StandingAction::Unknown), ..LaneHint::default() };
        assert_eq!(stakes(&[&unknown], &Seen::default(), Some(&approval(StandingAction::Unknown))), [Stake::Unknown]);
    }
}
