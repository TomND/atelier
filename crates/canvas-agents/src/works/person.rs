//! What a person keeps beside the engine: the rounds of a group, the tiles on
//! its calm view, and what was said to its loops. Also of a group without a
//! factory. Only the thread of the factories writes it, so an operation is
//! never half of two.

use std::path::Path;

use canvas_model::todos::{Actor, Ctx, Level, LogKind, NewTodo, Status, Todo, TodoBook, TodoOp, TodoUpdate, Via};
use canvas_model::works::keeper::KEEPER;
use canvas_model::works::keeper::asks::Asks;
use canvas_model::works::keeper::rounds::Rounds;
use canvas_model::works::keeper::spec::EngineFile;
use canvas_model::works::keeper::state::Act;
use canvas_model::works::{LoopRun, Op, tiles};
use serde::{Deserialize, Serialize};

use super::world::{BookError, Change, Outside, Store, is_person};
use super::{Registration, dir, make_dir};

/// Tiles on the calm view.
const MAX_PINNED: usize = 2;
/// What was said to one loop, and to all (the newest).
const MAX_TOLD: usize = 5;
const MAX_TOLD_ALL: usize = 200;
const MAX_WORDS: usize = 1_000;
/// Ids of what was handled without the person.
pub const TODO: &str = "todo:";
pub const ASK: &str = "ask:";

/// `<home>/works/<key>/person.json`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Person {
    pub rounds: Rounds,
    /// Ids of tiles.
    pub pinned: Vec<String>,
    /// Oldest first.
    pub told: Vec<Told>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Told {
    /// Its id in the factory's file.
    pub to: String,
    pub text: String,
    pub at_ms: u64,
}

fn store(home: &Path, key: &str) -> Store<Person> {
    Store::open(dir(home, key).join("person.json")).0
}

/// An error is not "nothing".
pub fn read(home: &Path, key: &str) -> Result<Person, String> {
    store(home, key).get()
}

/// The questions of a group without a factory.
pub fn asks(home: &Path, key: &str) -> Result<Vec<canvas_model::works::Ask>, String> {
    Store::<Asks>::open(dir(home, key).join("asks.json")).0.get().map(|asks| asks.list)
}

/// What the person said to a loop, for its next run.
pub fn told(home: &Path, key: &str, id: &str) -> Vec<String> {
    let mut notes = read(home, key).unwrap_or_default().told;
    notes.retain(|one| one.to == id);
    notes.extend(super::feedback::memory(home, key, id));
    notes.sort_by_key(|one| one.at_ms);
    let skip = notes.len().saturating_sub(MAX_TOLD);
    notes.into_iter().skip(skip).map(|one| one.text.chars().take(MAX_WORDS).collect()).collect()
}

/// Whether the factory closed it, and no person.
pub fn by_factory(todo: &Todo) -> bool {
    todo.status == Status::Done && todo.log.iter().rev().find(|line| line.kind == LogKind::History).is_some_and(|line| line.by == Actor::bot(KEEPER))
}

/// One operation of a person, and what it needs.
pub(super) struct Doing<'a> {
    pub home: &'a Path,
    pub key: &'a str,
    pub group: &'a str,
    /// The approved file (`None`: there is no factory).
    pub file: Option<&'a EngineFile>,
    pub asks: &'a Store<Asks>,
    pub outside: &'a dyn Outside,
    pub by: &'a Actor,
    pub now_ms: u64,
}

impl Doing<'_> {
    /// The text is the answer; an act is for the core.
    pub fn op(&self, op: &Op) -> Result<(String, Option<Act>), String> {
        if !is_person(self.by) {
            return Err("only a person does this".into());
        }
        let told = |text: String| Ok((text, None));
        match op {
            Op::RoundStart { title, build, .. } => {
                let (started, person) = self.rounds(|rounds| rounds.start(title, build, self.by, self.now_ms))?;
                if let Some(old) = started.ended { self.leave(&started.moved, &old)?; }
                self.save(person)?;
                told("The round is open.".into())
            }
            Op::RoundNote { round, words, picture, build, .. } => self.note(round, words, picture, build).and_then(told),
            Op::RoundEnd { round, .. } => {
                let ((), person) = self.rounds(|rounds| rounds.end(round, self.by, self.now_ms))?;
                let notes: Vec<String> = person.rounds.list.iter().filter(|one| one.id == *round).flat_map(|one| one.notes.iter().map(|note| note.todo.clone())).collect();
                self.leave(&notes, round)?;
                self.save(person)?;
                self.outside.event("works.round.ended", serde_json::json!({ "factory": self.key, "round": round }));
                told("The round has ended.".into())
            }
            Op::PinTile { tile, on, .. } => self.pin(tile, *on).and_then(told),
            Op::LoopFeedback { id, text, .. } => self.tell_loop(id, text).and_then(told),
            Op::AskBack { need, text, .. } => self.ask_back(need, text).and_then(told),
            Op::Undo { handled, .. } => self.undo(handled),
            _ => Err("this version cannot do that yet".into()),
        }
    }

    fn save(&self, person: Person) -> Result<(), String> {
        make_dir(&dir(self.home, self.key)).map_err(|e| e.to_string())?;
        store(self.home, self.key).change(None, |kept| *kept = person).map(drop)
    }

    /// Tries a change of the rounds; the caller saves it when the rest is done.
    fn rounds<R>(&self, change: impl FnOnce(&mut Rounds) -> Result<R, String>) -> Result<(R, Person), String> {
        let mut person = read(self.home, self.key)?;
        change(&mut person.rounds).map(|done| (done, person))
    }

    fn book(&self, change: &mut Change) -> Result<(), String> {
        self.outside.change(change).map_err(|e| match e {
            BookError::Now(why) | BookError::Refused(why) => why,
        })
    }

    fn ctx(&self) -> Ctx {
        Ctx { group: Some(self.group.to_owned()), via: Via::Window, ..Ctx::at(self.now_ms) }
    }

    /// Open notes of a round that has ended are requests like the others.
    fn leave(&self, todos: &[String], round: &str) -> Result<(), String> {
        if todos.is_empty() {
            return Ok(());
        }
        self.book(&mut |book: &mut TodoBook| {
            let mut events = Vec::new();
            for id in todos {
                if book.todo(id).is_some_and(|todo| todo.status.open() && todo.round.as_deref() == Some(round)) {
                    let update = TodoUpdate { id: id.clone(), round: Some(String::new()), ..TodoUpdate::default() };
                    events.extend(book.apply(TodoOp::Update(Box::new(update)), self.by, &self.ctx())?.events);
                }
            }
            Ok(events)
        })
    }

    /// First the request, then the note that names it. When the second does
    /// not work, the next try finds the request and makes no other one.
    fn note(&self, round: &str, words: &str, picture: &str, build: &str) -> Result<String, String> {
        let (words, picture) = (words.trim(), picture.trim());
        // Refuses what is wrong before there is a request.
        let (_, person) = self.rounds(|rounds| rounds.note(round, words, picture, build, "a new one"))?;
        let known: Vec<&str> = person.rounds.list.iter().flat_map(|one| &one.notes).map(|note| note.todo.as_str()).collect();
        let title: String = words.lines().next().filter(|line| !line.trim().is_empty()).unwrap_or("A picture").split_whitespace().collect::<Vec<_>>().join(" ").chars().take(120).collect();
        let mut body: Vec<String> = Vec::new();
        if words != title && !words.is_empty() {
            body.push(words.to_owned());
        }
        body.extend((!picture.is_empty()).then(|| format!("Picture: {picture}")));
        body.extend((!build.trim().is_empty()).then(|| format!("Build: {}", build.trim())));
        let body = body.join("\n\n");
        let mut made = None;
        self.book(&mut |book: &mut TodoBook| {
            let board = book.default_board(Some(self.group)).ok_or("the group has no todo board")?.id.clone();
            if let Some(there) = book.todos.iter().find(|todo| todo.board == board && todo.level == Level::Request && todo.round.as_deref() == Some(round) && todo.title == title.trim_end() && todo.body == body && todo.status.open() && !known.contains(&todo.id.as_str())) {
                made = Some(there.id.clone());
                return Ok(Vec::new());
            }
            let new = NewTodo { board, title: title.clone(), body: body.clone(), level: Some(Level::Request), round: Some(round.to_owned()), ..NewTodo::default() };
            let applied = book.apply(TodoOp::Add(Box::new(new)), self.by, &self.ctx())?;
            made = applied.created;
            Ok(applied.events)
        })?;
        let todo = made.ok_or("the todo book gave the note no id")?;
        let (_, person) = self.rounds(|rounds| rounds.note(round, words, picture, build, &todo))?;
        self.save(person)?;
        Ok(format!("The note is {todo}."))
    }

    fn pin(&self, tile: &str, on: bool) -> Result<String, String> {
        let known = self.file.map(|file| tiles::ids(&file.base.tiles)).unwrap_or_default();
        let mut person = read(self.home, self.key)?;
        // One that the file does not have any more takes no place.
        person.pinned.retain(|id| known.contains(id) && id != tile);
        if on {
            if !known.iter().any(|id| id == tile) {
                return Err("there is no such tile".into());
            }
            if person.pinned.len() >= MAX_PINNED {
                return Err(format!("{MAX_PINNED} tiles are on the calm view: take one off first"));
            }
            person.pinned.push(tile.to_owned());
        }
        self.save(person)?;
        Ok(if on { "The tile is on the calm view." } else { "The tile is off the calm view." }.into())
    }

    fn tell_loop(&self, id: &str, text: &str) -> Result<String, String> {
        let text: String = text.trim().chars().take(MAX_WORDS).collect();
        if text.is_empty() {
            return Err("there are no words for the loop".into());
        }
        let spec = self.file.and_then(|file| file.loop_spec(id)).ok_or("only a loop of the factory's file takes words")?;
        if !matches!(spec.run, LoopRun::Agent { .. }) {
            return Err("this loop is a program and no agent: it cannot read words".into());
        }
        let mut person = read(self.home, self.key)?;
        person.told.push(Told { to: id.to_owned(), text, at_ms: self.now_ms });
        let mut of_this = person.told.iter().filter(|one| one.to == id).count();
        person.told.retain(|one| {
            let drop = one.to == id && of_this > MAX_TOLD;
            of_this -= usize::from(drop);
            !drop
        });
        let over = person.told.len().saturating_sub(MAX_TOLD_ALL);
        person.told.drain(..over);
        self.save(person)?;
        Ok("Its next run reads it.".into())
    }

    /// The question stays open. Its asker, or whoever works on its todo, reads it.
    fn ask_back(&self, need: &str, text: &str) -> Result<String, String> {
        let text: String = text.trim().chars().take(MAX_WORDS).collect();
        if text.is_empty() {
            return Err("there is no question".into());
        }
        let asks = self.asks.get()?;
        let ask = asks.get(need).filter(|ask| ask.answer.is_none() && !ask.withdrawn).ok_or("that question is not open any more")?;
        let todo = ask.new.todo.as_str();
        if ask.by == KEEPER && todo.is_empty() {
            return Err("the factory itself asks this, and it cannot say more".into());
        }
        // First the ask: it brings the question to an agent, and its answer back.
        self.asks.change(None, |asks| asks.ask_back(need, &text, self.by, self.now_ms))?.ok_or("nothing was changed")??;
        if !todo.is_empty() {
            let note = format!("About “{}”: {text}", ask.new.title);
            self.book(&mut |book: &mut TodoBook| book.apply(TodoOp::Note { id: todo.to_owned(), text: note.clone() }, self.by, &self.ctx()).map(|applied| applied.events))?;
        }
        self.outside.event("works.asked_back", serde_json::json!({ "factory": self.key, "ask": need, "by": ask.by, "title": ask.new.title, "todo": todo, "text": text }));
        let planner = self.file.is_some_and(|file| file.planner_agent().is_some());
        Ok(match (planner, self.file.is_some() && !todo.is_empty()) {
            (true, _) => "The Planner reads your question in its next run, and its answer comes here. This one stays open.".into(),
            (_, true) => format!("The next agent that works on {todo} reads your question, and its answer comes here. This one stays open."),
            _ if todo.is_empty() => "Your question is with this one, which stays open. No agent of a factory reads it by itself.".into(),
            _ => format!("Your question is a note in {todo}. No agent of a factory reads it by itself. This one stays open."),
        })
    }

    /// Takes back what the factory did, or chose, without the person.
    fn undo(&self, handled: &str) -> Result<(String, Option<Act>), String> {
        if let Some(ask) = handled.strip_prefix(ASK) {
            if !self.asks.get()?.get(ask).and_then(|ask| ask.answer.as_ref()).is_some_and(|answer| answer.taken) {
                return Err("the factory did not choose this".into());
            }
            self.asks.change(None, |asks| asks.reopen(ask, self.by))?.ok_or("nothing was changed")??;
            return Ok(("The question is open again.".into(), None));
        }
        let id = handled.strip_prefix(TODO).ok_or("there is no such line any more")?;
        self.book(&mut |book: &mut TodoBook| {
            if !book.todo(id).is_some_and(by_factory) {
                return Err(format!("{id} is not something that the factory finished alone"));
            }
            let mut next = book.clone();
            let mut events = next.apply(TodoOp::Reopen { id: id.to_owned() }, self.by, &self.ctx())?.events;
            events.extend(next.apply(TodoOp::Note { id: id.to_owned(), text: "Take this change back.".into() }, self.by, &self.ctx())?.events);
            *book = next;
            Ok(events)
        })?;
        Ok((format!("{id} is open again, so that its change is taken back."), Some(Act::Verdict { item: id.to_owned(), good: false, comment: "take this change back".into() })))
    }
}

/// The operations of a group that has no factory: its questions and rounds.
pub(super) fn without_factory(home: &Path, reg: &Registration, outside: &dyn Outside, op: &Op, by: &Actor, now_ms: u64) -> Result<String, String> {
    let asks = Store::<Asks>::open(dir(home, &reg.key).join("asks.json")).0;
    match op {
        Op::Answer { need, rev, choice, note, .. } => {
            let answer = asks.change(None, |asks| asks.answer(need, *rev, Some(*choice), note, by, now_ms))?.ok_or("nothing was changed")??;
            outside.event("works.answer", serde_json::json!({ "factory": reg.key, "ask": need, "answer": answer }));
            Ok("Answered.".into())
        }
        Op::Reopen { need, .. } => {
            asks.change(None, |asks| asks.reopen(need, by))?.ok_or("nothing was changed")??;
            Ok("The question is open again.".into())
        }
        Op::RoundStart { .. } | Op::RoundNote { .. } | Op::RoundEnd { .. } | Op::AskBack { .. } => Doing { home, key: &reg.key, group: &reg.group, file: None, asks: &asks, outside, by, now_ms }.op(op).map(|(text, _)| text),
        _ => Err("this group has no factory".into()),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Mutex;

    use canvas_model::works::keeper::Clock;
    use canvas_model::works::keeper::file;
    use canvas_model::works::{AskKind, NewAsk};

    use super::*;
    use crate::works::testing::Temp;

    #[derive(Default)]
    struct Desk {
        book: Mutex<TodoBook>,
        away: bool,
        events: Mutex<Vec<String>>,
    }

    impl Outside for Desk {
        fn book(&self) -> Result<std::sync::Arc<TodoBook>, String> {
            Ok(std::sync::Arc::new(self.book.lock().unwrap().clone()))
        }
        fn change(&self, change: &mut Change) -> Result<(), BookError> {
            if self.away {
                return Err(BookError::Now("the todo book cannot be read".into()));
            }
            change(&mut self.book.lock().unwrap()).map(drop).map_err(BookError::Refused)
        }
        fn event(&self, kind: &str, _: serde_json::Value) {
            self.events.lock().unwrap().push(kind.into());
        }
    }

    struct Test {
        _temp: Temp,
        home: PathBuf,
        desk: Desk,
        file: EngineFile,
        asks: Store<Asks>,
    }

    const FILE: &str = "name: Paint app\nagents:\n  builder: { program: claude }\nloops:\n  - { id: ideas, kind: maker, why: New ideas., every: 24h, run: { agent: builder, prompt: ideas.md } }\n  - { id: clean, kind: maker, why: The disk was full., every: 24h, run: { program: [python, clean.py] } }\ntiles:\n  - { type: graph, title: One, data: a.csv }\n  - { type: graph, title: Two, data: b.csv }\n  - { type: graph, title: Three, data: c.csv }\n";

    fn test(name: &str) -> Test {
        let temp = Temp::new(name);
        let home = temp.join("home");
        std::fs::create_dir_all(dir(&home, "k")).unwrap();
        let desk = Desk::default();
        let board = TodoOp::AddBoard { name: "Paint".into(), prefix: Some("PNT".into()), parent: None, groups: vec!["g1".into()], x: None, y: None };
        desk.book.lock().unwrap().apply(board, &Actor::human(), &Ctx::at(1)).unwrap();
        let parsed = file::parse(FILE);
        let file = parsed.file.unwrap_or_else(|| panic!("{:?}", parsed.findings));
        Test { asks: Store::open(dir(&home, "k").join("asks.json")).0, _temp: temp, home, desk, file }
    }

    impl Test {
        fn by(&self, op: Op, by: &Actor) -> Result<(String, Option<Act>), String> {
            Doing { home: &self.home, key: "k", group: "g1", file: Some(&self.file), asks: &self.asks, outside: &self.desk, by, now_ms: 100 }.op(&op)
        }
        fn does(&self, op: Op) -> Result<String, String> {
            self.by(op, &Actor::human()).map(|(text, _)| text)
        }
        fn kept(&self) -> Person {
            read(&self.home, "k").unwrap()
        }
        fn todo(&self, id: &str) -> Todo {
            self.desk.book.lock().unwrap().todo(id).unwrap().clone()
        }
        fn start(&self) -> String {
            self.does(Op::RoundStart { factory: "k".into(), title: String::new(), build: "7".into() }).unwrap();
            self.kept().rounds.list.iter().find(|round| round.ended_ms.is_none()).unwrap().id.clone()
        }
        fn note(&self, round: &str, words: &str, picture: &str) -> Result<String, String> {
            self.does(Op::RoundNote { factory: "k".into(), round: round.into(), words: words.into(), picture: picture.into(), build: "7".into() })
        }
    }

    #[test]
    fn a_note_retry_cannot_adopt_another_factorys_request_or_clear_its_new_round() {
        let t = test("person-round-scope");
        let round = t.start();
        {
            let mut book = t.desk.book.lock().unwrap();
            let other = TodoOp::AddBoard { name: "Other".into(), prefix: Some("OTH".into()), parent: None, groups: vec!["g2".into()], x: None, y: None };
            book.apply(other, &Actor::human(), &Ctx::at(2)).unwrap();
            let note = NewTodo { board: "Other".into(), title: "Red".into(), body: "Build: 7".into(), level: Some(Level::Request), round: Some(round.clone()), ..Default::default() };
            book.apply(TodoOp::Add(Box::new(note)), &Actor::human(), &Ctx::at(3)).unwrap();
        }
        t.note(&round, "Red", "").unwrap();
        assert_eq!(t.kept().rounds.list[0].notes[0].todo, "PNT-001");
        let update = TodoUpdate { id: "PNT-001".into(), round: Some("round2".into()), ..Default::default() };
        t.desk.book.lock().unwrap().apply(TodoOp::Update(Box::new(update)), &Actor::human(), &Ctx::at(105)).unwrap();
        t.does(Op::RoundEnd { factory: "k".into(), round }).unwrap();
        assert_eq!(t.todo("PNT-001").round.as_deref(), Some("round2"));
    }

    #[test]
    fn a_note_makes_one_request_and_the_end_of_the_round_lets_it_go() {
        let t = test("person-round");
        let round = t.start();
        t.note(&round, "The  door is stuck\nIt is the red one.", "C:/pictures/door.png").unwrap();
        let todo = t.todo("PNT-001");
        assert_eq!((todo.title.as_str(), todo.level, todo.round.as_deref()), ("The door is stuck", Level::Request, Some(round.as_str())));
        assert!(todo.body.contains("It is the red one.") && todo.body.contains("Picture: C:/pictures/door.png") && todo.body.contains("Build: 7"), "{}", todo.body);
        assert_eq!(t.kept().rounds.list[0].notes[0].todo, "PNT-001");
        // The same words again are a second note; an empty one is none.
        t.note(&round, "The  door is stuck\nIt is the red one.", "C:/pictures/door.png").unwrap();
        assert_eq!(t.desk.book.lock().unwrap().todos.len(), 2);
        assert!(t.note(&round, " ", "").is_err() && t.note("other", "Words", "").is_err());
        assert_eq!(t.desk.book.lock().unwrap().todos.len(), 2);
        t.does(Op::RoundEnd { factory: "k".into(), round: round.clone() }).unwrap();
        assert_eq!(t.todo("PNT-001").round, None);
        assert_eq!(*t.desk.events.lock().unwrap(), ["works.round.ended"]);
        assert!(t.does(Op::RoundEnd { factory: "k".into(), round }).is_err());
    }

    #[test]
    fn a_note_without_a_todo_book_says_so_and_keeps_nothing() {
        let mut t = test("person-away");
        let round = t.start();
        t.desk.away = true;
        assert!(t.note(&round, "Red", "").unwrap_err().contains("cannot be read"));
        assert!(t.kept().rounds.list[0].notes.is_empty());
    }

    #[test]
    fn only_a_person_and_only_what_is_known() {
        let t = test("person-who");
        let pin = |tile: &str, on: bool| Op::PinTile { factory: "k".into(), tile: tile.into(), on };
        for by in [Actor::agent("s1", "A worker"), Actor::bot(KEEPER)] {
            assert!(t.by(pin("one", true), &by).unwrap_err().contains("only a person"));
        }
        assert!(t.does(pin("four", true)).is_err());
        for tile in ["one", "two", "one"] {
            t.does(pin(tile, true)).unwrap();
        }
        assert_eq!(t.kept().pinned, ["two", "one"]);
        assert!(t.does(pin("three", true)).unwrap_err().contains("take one off"));
        t.does(pin("two", false)).unwrap();
        t.does(pin("three", true)).unwrap();
        assert_eq!(t.kept().pinned, ["one", "three"]);
    }

    #[test]
    fn a_loop_with_an_agent_reads_the_last_words() {
        let t = test("person-loop");
        let say = |id: &str, text: &str| t.does(Op::LoopFeedback { factory: "k".into(), id: id.into(), text: text.into() });
        for n in 0..7 {
            say("ideas", &format!("Less of this, {n}")).unwrap();
        }
        assert_eq!(told(&t.home, "k", "ideas"), (2..7).map(|n| format!("Less of this, {n}")).collect::<Vec<_>>());
        assert!(say("clean", "Less").unwrap_err().contains("no agent"));
        assert!(say("other", "Less").is_err() && say("ideas", "  ").is_err());
        assert!(told(&t.home, "k", "clean").is_empty());
    }

    #[test]
    fn a_question_back_goes_to_the_todo_and_the_ask_stays_open() {
        let t = test("person-back");
        t.desk.book.lock().unwrap().apply(TodoOp::Add(Box::new(NewTodo { board: "PNT".into(), title: "Paint".into(), ..NewTodo::default() })), &Actor::human(), &Ctx::at(1)).unwrap();
        let add = |title: &str, todo: &str, by: Actor| {
            let new = NewAsk { kind: AskKind::Decide, title: title.into(), reason: "Two are left.".into(), choices: vec!["Light".into(), "Dark".into()], no_answer: "It waits.".into(), todo: todo.into(), key: title.into(), ..NewAsk::default() };
            t.asks.change(None, |asks| asks.add(new, &by, &Clock { wall_ms: 5, ..Clock::default() })).unwrap().unwrap().unwrap()
        };
        let (one, own) = (add("Which blue?", "PNT-001", Actor::agent("s1", "A worker")), add("Keep the loop?", "", Actor::bot(KEEPER)));
        let back = |need: &str, text: &str| t.does(Op::AskBack { factory: "k".into(), need: need.into(), text: text.into() });
        assert!(back(&one, "What do they cost?").unwrap().contains("The Planner reads your question"));
        assert!(t.todo("PNT-001").log.iter().any(|line| line.text.contains("What do they cost?")));
        assert!(t.asks.get().unwrap().get(&one).unwrap().answer.is_none());
        assert_eq!(t.asks.get().unwrap().questions().iter().map(|(id, _, q)| (id.clone(), q.text.clone())).collect::<Vec<_>>(), [(format!("{one}#1"), "What do they cost?".to_owned())]);
        assert!(back(&own, "Why?").unwrap_err().contains("cannot say more"));
        assert!(back("nothing", "Why?").is_err() && back(&one, " ").is_err());
    }

    #[test]
    fn only_what_the_factory_did_alone_is_undone() {
        let t = test("person-undo");
        let keeper = Actor::bot(KEEPER);
        for title in ["One", "Two"] {
            t.desk.book.lock().unwrap().apply(TodoOp::Add(Box::new(NewTodo { board: "PNT".into(), title: title.into(), ..NewTodo::default() })), &Actor::human(), &Ctx::at(1)).unwrap();
        }
        for (id, by) in [("PNT-001", &keeper), ("PNT-002", &Actor::human())] {
            let mut book = t.desk.book.lock().unwrap();
            let todo = book.todos.iter_mut().find(|todo| todo.id == id).unwrap();
            todo.status = Status::Done;
            todo.log.push(canvas_model::todos::LogEntry { ms: 2, by: by.clone(), kind: LogKind::History, text: "Todo → Done".into() });
        }
        let undo = |id: &str| t.by(Op::Undo { factory: "k".into(), handled: id.into() }, &Actor::human());
        let (text, act) = undo("todo:PNT-001").unwrap();
        assert!(text.contains("PNT-001") && matches!(act, Some(Act::Verdict { good: false, .. })), "{act:?}");
        assert!(t.todo("PNT-001").status.open());
        assert!(undo("todo:PNT-002").is_err() && undo("PNT-001").is_err() && undo("ask:none").is_err());
        assert!(!t.todo("PNT-002").status.open());
    }

    #[test]
    fn a_group_without_a_factory_has_questions_and_rounds_and_no_more() {
        let t = test("person-plain");
        let reg = Registration { key: "k".into(), group: "g1".into(), ..Registration::default() };
        let does = |op: Op| without_factory(&t.home, &reg, &t.desk, &op, &Actor::human(), 100);
        let new = NewAsk { kind: AskKind::Decide, title: "Which blue?".into(), reason: "Two are left.".into(), choices: vec!["Light".into(), "Dark".into()], no_answer: "It waits.".into(), ..NewAsk::default() };
        let id = t.asks.change(None, |asks| asks.add(new, &Actor::agent("s1", "A worker"), &Clock { wall_ms: 5, ..Clock::default() })).unwrap().unwrap().unwrap();
        let rev = asks(&t.home, "k").unwrap()[0].rev;
        assert!(does(Op::Answer { factory: "k".into(), need: id.clone(), rev: rev + 1, choice: 1, note: String::new() }).is_err(), "it changed since");
        does(Op::Answer { factory: "k".into(), need: id, rev, choice: 1, note: String::new() }).unwrap();
        assert_eq!(asks(&t.home, "k").unwrap()[0].answer.as_ref().unwrap().choice, Some(1));
        does(Op::RoundStart { factory: "k".into(), title: String::new(), build: String::new() }).unwrap();
        assert_eq!(t.kept().rounds.list.len(), 1);
        assert_eq!(does(Op::PinTile { factory: "k".into(), tile: "one".into(), on: true }).unwrap_err(), "this group has no factory");
    }

    /// Where each operation's result is kept. A new one without a row does
    /// not compile.
    fn owner(op: &Op) -> &'static str {
        match op {
            Op::Answer { .. } | Op::AnswerLines { .. } | Op::Reopen { .. } => "asks.json",
            Op::AskBack { .. } | Op::Tell { .. } => "the todo book",
            Op::RoundStart { .. } | Op::RoundNote { .. } | Op::RoundEnd { .. } | Op::PinTile { .. } | Op::LoopFeedback { .. } => "person.json",
            // The todo book, or asks.json for a choice; then the engine.
            Op::Undo { .. } => "the todo book",
            Op::Loop { .. } | Op::Control { .. } | Op::Offer { .. } | Op::Queue { .. } | Op::QueueMany { .. } | Op::TakeOver { .. } => "state.json",
            Op::Connect { .. } | Op::Disconnect { .. } => "factories.json",
            Op::Approve { .. } => "approval.json",
            Op::Standing { .. } => "standing.json",
            Op::Feedback { .. } | Op::FeedbackAnswer { .. } | Op::FeedbackRead { .. } => "feedback.json",
            // No window sends it yet, and the service refuses it.
            Op::ConnectTask { .. } => "nothing",
            Op::Example { .. } => "the folder of the group",
        }
    }

    #[test]
    fn each_op_has_an_owner() {
        let t = test("person-owner");
        let pin = Op::PinTile { factory: "k".into(), tile: "one".into(), on: true };
        assert_eq!(owner(&pin), "person.json");
        t.does(pin).unwrap();
        assert!(dir(&t.home, "k").join(owner(&Op::PinTile { factory: String::new(), tile: String::new(), on: false })).is_file());
        assert!(t.does(Op::Disconnect { factory: "k".into() }).is_err(), "it belongs to another store");
    }
}
