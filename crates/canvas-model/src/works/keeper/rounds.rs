//! Rounds: a person tries the work and notes what is not right. A note is a
//! request; where it is comes from that request and is not stored here.

use crate::todos::Actor;
use crate::works::NoteState;

use super::queue::WorkItem;
use super::{cut, is_person};

/// Open rounds at the same time.
const MAX_OPEN: usize = 2;
const MAX_ROUNDS: usize = 50;
const MAX_NOTES: usize = 500;

data! {
    /// The rounds of one factory (`rounds.json`).
    pub struct Rounds {
        /// Oldest first.
        pub list: Vec<Round>,
        pub next: u64,
    }

    pub struct Round {
        pub id: String,
        pub title: String,
        /// What the person tries (a version, a commit).
        pub build: String,
        pub started_ms: u64,
        pub ended_ms: Option<u64>,
        pub notes: Vec<RoundNote>,
    }

    pub struct RoundNote {
        pub id: String,
        /// The person's own words.
        pub words: String,
        pub picture: String,
        pub build: String,
        /// The request that was made from it.
        pub todo: String,
    }
}

/// A new round, and the requests that left the oldest one for it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Started {
    pub id: String,
    /// The old round can leave history during this same operation.
    pub ended: Option<String>,
    /// Todo ids: no notes of an open round any more, but requests.
    pub moved: Vec<String>,
}

impl Rounds {
    fn open(&mut self, id: &str) -> Result<&mut Round, String> {
        self.list.iter_mut().find(|r| r.id == id && r.ended_ms.is_none()).ok_or_else(|| format!("there is no open round {}", cut(id, 40)))
    }

    /// Only a person starts a round. A third one ends the oldest.
    pub fn start(&mut self, title: &str, build: &str, by: &Actor, now_ms: u64) -> Result<Started, String> {
        if !is_person(by) {
            return Err("only a person starts a round".into());
        }
        let next = self.next.checked_add(1).ok_or("no round ids left: check the rounds store")?;
        let id = format!("round{next}");
        if self.list.iter().any(|round| round.id == id) { return Err("round id already in use: check the rounds store".into()); }
        self.next = next;
        self.list.push(Round { id: id.clone(), title: cut(title, 120), build: cut(build, 120), started_ms: now_ms, ..Round::default() });
        let mut moved = Vec::new();
        let mut ended = None;
        while self.list.iter().filter(|r| r.ended_ms.is_none()).count() > MAX_OPEN {
            if let Some(oldest) = self.list.iter_mut().find(|r| r.ended_ms.is_none()) {
                oldest.ended_ms = Some(now_ms);
                ended = Some(oldest.id.clone());
                moved.extend(oldest.notes.iter().map(|n| n.todo.clone()));
            }
        }
        while self.list.len() > MAX_ROUNDS {
            let Some(old) = self.list.iter().position(|r| r.ended_ms.is_some()) else { break };
            self.list.remove(old);
        }
        Ok(Started { id, moved, ended })
    }

    /// Adds a note whose request `todo` exists already.
    pub fn note(&mut self, round: &str, words: &str, picture: &str, build: &str, todo: &str) -> Result<String, String> {
        if words.trim().is_empty() && picture.is_empty() {
            return Err("a note needs words or a picture".into());
        }
        if todo.is_empty() {
            return Err("a note needs its request".into());
        }
        let round = self.open(round)?;
        if let Some(old) = round.notes.iter().find(|n| n.todo == todo) {
            return Ok(old.id.clone());
        }
        if round.notes.len() >= MAX_NOTES {
            return Err(format!("a round has at most {MAX_NOTES} notes"));
        }
        let id = format!("n{}", round.notes.len() + 1);
        let build = if build.is_empty() { round.build.clone() } else { cut(build, 120) };
        round.notes.push(RoundNote { id: id.clone(), words: cut(words, 4_000), picture: picture.to_owned(), build, todo: todo.to_owned() });
        Ok(id)
    }

    pub fn end(&mut self, id: &str, by: &Actor, now_ms: u64) -> Result<(), String> {
        if !is_person(by) {
            return Err("only a person ends a round".into());
        }
        self.open(id)?.ended_ms = Some(now_ms);
        Ok(())
    }

    /// Whether a todo is a note of an open round (its class in the queue).
    pub fn is_note(&self, todo: &str) -> bool {
        self.list.iter().any(|r| r.ended_ms.is_none() && r.notes.iter().any(|n| n.todo == todo))
    }
}

/// Where a note is. `item`: its request while it is open; `open_ask`: an ask
/// about it waits for the person.
pub fn note_state(_note: &RoundNote, item: Option<&WorkItem>, open_ask: bool) -> NoteState {
    match item {
        None => NoteState::Accepted,
        Some(_) if open_ask => NoteState::Question,
        Some(item) if item.in_review => NoteState::Ready,
        Some(item) if item.open_steps > 0 => NoteState::InWork,
        Some(item) if item.not_right => NoteState::NotRight,
        Some(_) => NoteState::Received,
    }
}

/// The rounds of the page: the open ones, newest first.
pub fn shown(rounds: &[Round]) -> Vec<&Round> {
    rounds.iter().rev().filter(|r| r.ended_ms.is_none()).take(MAX_OPEN).collect()
}

/// Each note was judged good: the round can end.
pub fn all_judged(round: &Round, state: impl Fn(&RoundNote) -> NoteState) -> bool {
    !round.notes.is_empty() && round.notes.iter().all(|n| state(n) == NoteState::Accepted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn you() -> Actor {
        Actor::human()
    }

    #[test]
    fn history_pruning_preserves_an_open_round_and_a_full_round_recognizes_a_retry() {
        let mut rounds = Rounds::default();
        let first = rounds.start("First", "", &you(), 1).unwrap().id;
        for i in 0..MAX_ROUNDS {
            let other = rounds.start("Other", "", &you(), i as u64 + 2).unwrap().id;
            rounds.end(&other, &you(), i as u64 + 2).unwrap();
        }
        for i in 0..MAX_NOTES {
            rounds.note(&first, "Check", "", "", &format!("P-{i}")).unwrap();
        }
        assert_eq!(rounds.note(&first, "Check", "", "", "P-0").unwrap(), "n1");
        assert!(rounds.note(&first, "Check", "", "", "extra").is_err());
        rounds.next = u64::MAX;
        assert!(rounds.start("New", "", &you(), 99).is_err());
    }

    #[test]
    fn only_a_person_starts_and_ends_a_round() {
        let mut r = Rounds::default();
        for by in [Actor::agent("s1", ""), Actor::bot("factory")] {
            assert!(r.start("", "", &by, 1).is_err());
        }
        let id = r.start("Brushes", "b1", &you(), 1).unwrap().id;
        assert!(r.end(&id, &Actor::agent("s1", ""), 2).is_err());
        assert!(r.end(&id, &you(), 2).is_ok() && r.end(&id, &you(), 3).is_err());
    }

    #[test]
    fn a_note_is_a_request_and_its_state_comes_from_it() {
        let mut r = Rounds::default();
        let id = r.start("Brushes", "b1", &you(), 1).unwrap().id;
        assert!(r.note(&id, "Too thin", "", "", "").is_err(), "no request, no note");
        assert_eq!(r.note(&id, "Too thin", "", "", "APP-1"), Ok("n1".into()));
        assert_eq!(r.note(&id, "Too thin", "", "", "APP-1"), Ok("n1".into()), "a repeat after a crash is the same note");
        let note = &r.list[0].notes[0];
        assert_eq!(note.build, "b1");
        let item = |f: fn(&mut WorkItem)| {
            let mut item = WorkItem::default();
            f(&mut item);
            note_state(note, Some(&item), false)
        };
        assert_eq!([item(|_| ()), item(|i| i.open_steps = 1), item(|i| i.in_review = true), item(|i| i.not_right = true)], [NoteState::Received, NoteState::InWork, NoteState::Ready, NoteState::NotRight]);
        assert_eq!((note_state(note, Some(&WorkItem::default()), true), note_state(note, None, false)), (NoteState::Question, NoteState::Accepted));
    }

    #[test]
    fn a_third_round_moves_open_notes_of_the_oldest_to_requests() {
        let mut r = Rounds::default();
        let first = r.start("1", "", &you(), 1).unwrap().id;
        r.note(&first, "Too thin", "", "", "APP-1").unwrap();
        assert_eq!(r.start("2", "", &you(), 2).unwrap().moved, Vec::<String>::new());
        assert!(r.is_note("APP-1"));
        assert_eq!(r.start("3", "", &you(), 3).unwrap().moved, ["APP-1"]);
        assert!(!r.is_note("APP-1"), "a request like the others now");
        assert_eq!(shown(&r.list).iter().map(|r| r.title.as_str()).collect::<Vec<_>>(), ["3", "2"]);
    }

    #[test]
    fn a_round_ends_when_each_note_has_a_verdict() {
        let mut r = Rounds::default();
        let id = r.start("1", "", &you(), 1).unwrap().id;
        assert!(!all_judged(&r.list[0], |_| NoteState::Accepted), "a round without notes goes on");
        r.note(&id, "a", "", "", "APP-1").unwrap();
        r.note(&id, "b", "", "", "APP-2").unwrap();
        assert!(!all_judged(&r.list[0], |n| if n.todo == "APP-1" { NoteState::Accepted } else { NoteState::NotRight }));
        assert!(all_judged(&r.list[0], |_| NoteState::Accepted));
    }
}
