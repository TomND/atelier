//! The work mix: shares of kinds of work (`mix` of the file), and no new work
//! while too much finished work waits for its check. Both are only about the
//! order: no place stays empty for a kind that has no work.

use std::collections::BTreeMap;

use super::decide::Core;
use super::queue::{ItemClass, Waits, WorkItem};

/// The shares count over so many starts.
pub const STARTS: usize = 20;

/// The order in which these start, as places in `order`: always the kind that
/// is furthest below its share, and of one kind the first. Kinds that the file
/// does not name have together what is left. `history`: (time, kind).
pub fn pick(order: &[&WorkItem], history: &[(u64, String)], spec: &BTreeMap<String, f32>) -> Vec<usize> {
    let kind = |of: &str| if spec.contains_key(of) { of.to_owned() } else { String::new() };
    let rest = (1.0 - spec.values().sum::<f32>()).max(0.0);
    let mut last: Vec<String> = history.iter().skip(history.len().saturating_sub(STARTS)).map(|(_, k)| kind(k)).collect();
    let mut left: Vec<usize> = (0..order.len()).collect();
    let mut picked = Vec::new();
    while !left.is_empty() {
        last.drain(..last.len().saturating_sub(STARTS - 1));
        let gap = |n: usize| {
            let kind = kind(&order[n].kind);
            let share = spec.get(&kind).copied().unwrap_or(rest);
            share * (last.len() + 1) as f32 - last.iter().filter(|k| **k == kind).count() as f32
        };
        // The first of equal ones: the order of work stays.
        let best = left.iter().enumerate().fold((0, f32::MIN), |best, (at, n)| if gap(*n) > best.1 + 1e-4 { (at, gap(*n)) } else { best }).0;
        let n = left.remove(best);
        last.push(kind(&order[n].kind));
        picked.push(n);
    }
    picked
}

/// Live work, repair and the notes of a round are not mixed.
fn mixes(class: ItemClass) -> bool {
    matches!(class, ItemClass::Request | ItemClass::Goal | ItemClass::Finding)
}

impl Core<'_> {
    fn checks_stage(&self, stage: &str) -> bool {
        self.file().stage(stage).is_some_and(|s| s.checks.is_some())
    }

    /// Its place in the order: the mix changes nothing beyond it.
    fn part(&self, item: &WorkItem) -> (ItemClass, bool, bool, i64) {
        let class = self.helps.get(&item.id).map_or(item.class, |helps| item.class.min(*helps));
        let class = if class == ItemClass::Live && self.s.live.is_none() { ItemClass::Request } else { class };
        (class, item.owner_request.is_none(), !item.not_right, self.s.items.get(&item.id).and_then(|r| r.place).unwrap_or(0))
    }

    /// Sorts what can start now, inside each class of the order.
    pub fn mix(&self, list: &mut [(String, Waits)]) {
        let spec = &self.file().more.mix;
        if spec.is_empty() {
            return;
        }
        let mut parts: BTreeMap<_, Vec<(usize, &WorkItem)>> = BTreeMap::new();
        for (at, (id, wait)) in list.iter().enumerate() {
            if *wait == Waits::Ready
                && let (Some(item), Some(rec)) = (self.item(id), self.s.items.get(id))
                && !self.checks_stage(&rec.stage)
                && mixes(self.part(item).0)
            {
                parts.entry(self.part(item)).or_default().push((at, item));
            }
        }
        for part in parts.into_values() {
            let items: Vec<&WorkItem> = part.iter().map(|(_, item)| *item).collect();
            let order = pick(&items, &self.s.mix_starts, spec);
            for ((at, _), n) in part.iter().zip(order) {
                list[*at] = (items[n].id.clone(), Waits::Ready);
            }
        }
    }

    /// One more start counts for the shares.
    pub fn mixed(&mut self, item: &WorkItem, stage: &str) {
        if self.file().more.mix.is_empty() || self.checks_stage(stage) || !mixes(self.part(item).0) {
            return;
        }
        self.s.mix_starts.push((self.c.wall_ms, item.kind.clone()));
        let over = self.s.mix_starts.len().saturating_sub(STARTS);
        self.s.mix_starts.drain(..over);
    }

    /// No new work of the factory while too many wait for a place of their
    /// check. What waits for something else than a place is not counted: new
    /// work can be what it waits for. The person's work never waits for this.
    pub fn checks_full(&self, list: &mut [(String, Waits)]) {
        let Some(limit) = self.file().more.limits.waiting_checks else { return };
        let waiting = list.iter().filter(|(id, wait)| wait.for_a_place() && self.s.items.get(id).is_some_and(|r| self.checks_stage(&r.stage))).count() as u32;
        if waiting <= limit {
            return;
        }
        for (id, wait) in list.iter_mut().filter(|(_, wait)| *wait == Waits::Ready) {
            let (Some(item), Some(rec)) = (self.item(id), self.s.items.get(id)) else { continue };
            let person = item.owner || self.helps.contains_key(id) || !matches!(item.class, ItemClass::Goal | ItemClass::Finding | ItemClass::Request);
            // Work that began goes on: its end makes room.
            let new = rec.maker_run.is_none() && rec.last.is_none() && rec.session.is_none() && !self.checks_stage(&rec.stage);
            if new && !person {
                *wait = Waits::ChecksFull(waiting);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::sim::{Sim, sim};
    use super::super::state::Outcome;
    use super::super::MIN;
    use super::*;

    fn mix(parts: &[(&str, f32)]) -> BTreeMap<String, f32> {
        parts.iter().map(|(kind, share)| ((*kind).to_owned(), *share)).collect()
    }

    fn of(kinds: &[&str]) -> Vec<WorkItem> {
        kinds.iter().map(|kind| WorkItem { kind: (*kind).into(), ..WorkItem::default() }).collect()
    }

    fn add(s: &mut Sim, id: &str, class: ItemClass, kind: &str) {
        s.add(id, class).kind = kind.into();
    }

    #[test]
    fn shares_hold_over_the_last_20_starts() {
        let mut s = sim().stage("build", 1).no_planner();
        s.facts.file.more.mix = mix(&[("repair", 0.3), ("feature", 0.7)]);
        for n in 0..40 {
            add(&mut s, &format!("F{n}"), ItemClass::Goal, "feature");
        }
        for n in 0..40 {
            add(&mut s, &format!("R{n}"), ItemClass::Goal, "repair");
        }
        let mut order: Vec<bool> = Vec::new();
        for _ in 0..40 {
            let run = s.start();
            order.push(run.item.as_deref().unwrap().starts_with('R'));
            s.play(Outcome::Good);
        }
        for part in order.windows(20) {
            let repairs = part.iter().filter(|r| **r).count();
            assert!((5..=7).contains(&repairs), "{repairs} of 20: {order:?}");
        }
        assert_eq!(s.state.mix_starts.len(), STARTS);
    }

    #[test]
    fn an_empty_kind_gives_its_share_away() {
        let items = of(&["feature", "feature", "feature"]);
        assert_eq!(pick(&items.iter().collect::<Vec<_>>(), &vec![(0, "feature".into()); 20], &mix(&[("repair", 0.9), ("feature", 0.1)])), [0, 1, 2], "in their order");
        let items = of(&["feature", "chore", "repair"]);
        let first = |history: &str| pick(&items.iter().collect::<Vec<_>>(), &vec![(0, history.into()); 20], &mix(&[("repair", 0.3), ("feature", 0.3)]))[0];
        assert_eq!((first("feature"), first("repair"), first("chore")), (1, 1, 0), "kinds without a share have the rest together");
        assert!(pick(&[], &[], &mix(&[("repair", 0.3)])).is_empty());
    }

    #[test]
    fn live_care_and_round_notes_ignore_the_mix() {
        let play = |spec: BTreeMap<String, f32>| {
            let mut s = sim().stage("build", 1).no_planner();
            s.facts.file.more.mix = spec;
            add(&mut s, "G", ItemClass::Goal, "repair");
            add(&mut s, "N1", ItemClass::RoundNote, "feature");
            add(&mut s, "N2", ItemClass::RoundNote, "repair");
            add(&mut s, "C", ItemClass::Care, "feature");
            add(&mut s, "R", ItemClass::Request, "feature");
            (s.play_all(), s.state.mix_starts.len())
        };
        let (order, counted) = play(mix(&[("repair", 1.0)]));
        // With one place, a goal has its turn before the request.
        assert_eq!(order, ["C", "N1", "N2", "G", "R"], "the classes stay in their order, and notes in theirs");
        assert_eq!((order, counted), (play(BTreeMap::new()).0, 2), "as without a mix, and only the last two count");
    }

    #[test]
    fn the_order_of_a_person_wins_over_the_mix() {
        let mut s = sim().stage("build", 1).no_planner();
        s.facts.file.more.mix = mix(&[("repair", 1.0)]);
        add(&mut s, "R", ItemClass::Goal, "repair");
        add(&mut s, "F", ItemClass::Goal, "feature");
        s.facts.stop = super::super::state::Stop::Pause;
        s.queue_act("F", crate::works::QueueAct::First);
        s.tick();
        s.facts.stop = Default::default();
        assert_eq!(s.play_all(), ["F", "R"]);
    }

    #[test]
    fn the_place_for_goals_stays() {
        let mut s = sim().stage("build", 2).no_planner();
        s.facts.file.more.mix = mix(&[("repair", 1.0)]);
        for id in ["R1", "R2", "R3"] {
            add(&mut s, id, ItemClass::Request, "repair");
        }
        add(&mut s, "G", ItemClass::Goal, "feature");
        assert_eq!(s.started(), ["R1", "G"]);
    }

    #[test]
    fn no_new_work_while_too_many_wait_for_a_check() {
        let mut s = sim().stage("build", 1).check("check", "build").no_planner();
        s.facts.file.more.limits.waiting_checks = Some(1);
        for id in ["A", "B", "C", "D"] {
            add(&mut s, id, ItemClass::Goal, "");
        }
        s.tick();
        for id in ["A", "B", "C"] {
            s.at_stage(id, "check");
            s.state.items.get_mut(id).unwrap().maker_run = Some("r0".into());
        }
        // (What ran for them before does not count here.)
        for id in s.active() {
            s.end(&id, Outcome::Interrupted, None);
        }
        s.tick();
        assert_eq!(s.started_at("check").len(), 1, "checks still start");
        assert_eq!(s.waits("D"), "no new work: 2 finished steps wait for their check");
        s.add("MINE", ItemClass::Request);
        assert_eq!(s.started_at("build"), ["MINE"], "the person's work starts");
        // One check less: one waits, and that is not too many.
        let id = s.active().into_iter().find(|id| s.state.runs[id].stage == "check").unwrap();
        s.end(&id, Outcome::Good, Some(super::super::sim::good()));
        s.wait(MIN);
        assert_ne!(s.waits("D"), "no new work: 2 finished steps wait for their check");
        let mut s = sim().stage("build", 1).step("A");
        s.facts.file.more.limits.waiting_checks = Some(0);
        assert_eq!(s.start().item.as_deref(), Some("A"));
    }
}
