//! Lanes: who decides about a piece of work (design §6).

use std::collections::BTreeMap;

use crate::works::Lane;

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
        /// It restores decided behaviour.
        pub restores: bool,
        pub proof: bool,
        /// The action that a standing approval can cover.
        pub action: Option<StandingAction>,
    }
}

/// More changed lines than this is large work.
const LARGE_LINES: usize = 600;
/// Equal good answers before the offer.
const OFFER_AFTER: u32 = 10;
const MAX_KINDS: usize = 500;

data! {
    /// What code saw of a finished run.
    pub struct Seen {
        pub changed_rules: bool,
        pub deleted_files: usize,
        pub changed_lines: usize,
        /// It wrote outside the group's folder.
        pub outside_folder: bool,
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

/// The limits that no learning and no agent can move: why this is an ask.
/// `approval` must be the one that covers the action of this work.
pub fn hard_limit(hints: &[&LaneHint], seen: &Seen, approval: Option<&Standing>) -> Option<&'static str> {
    let any = |f: fn(&LaneHint) -> bool| hints.iter().any(|h| f(h));
    if any(|h| h.money) {
        return Some("it is about money");
    }
    if any(|h| h.rights) {
        return Some("it changes rights");
    }
    if any(|h| h.rules) || seen.changed_rules {
        return Some("it changes the rules");
    }
    let action = approval.map(|a| &a.action);
    let publishes = any(|h| h.publishes) || hints.iter().any(|h| matches!(h.action, Some(StandingAction::Publish { .. } | StandingAction::Push { .. } | StandingAction::MergeAfter { .. })));
    if publishes && !matches!(action, Some(StandingAction::Publish { .. } | StandingAction::Push { .. } | StandingAction::MergeAfter { .. })) {
        return Some("it publishes something");
    }
    let undo = hints.iter().any(|h| h.undo == Some(true)) && hints.iter().all(|h| h.undo != Some(false));
    let deletes = any(|h| h.deletes) || hints.iter().any(|h| matches!(h.action, Some(StandingAction::DeleteWithCopy { .. }))) || (seen.deleted_files > 0 && !undo);
    if deletes && !matches!(action, Some(StandingAction::DeleteWithCopy { .. })) {
        return Some("it deletes something");
    }
    if seen.outside_folder {
        return Some("it changed something outside the factory's folder");
    }
    None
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
}
