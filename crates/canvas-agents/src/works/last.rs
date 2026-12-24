//! The last look before the program of a run starts that acts outside: the yes
//! or the approval still stands, and the todo still says the same. Between the
//! decision and this moment a person can have taken it back.
//!
//! The runner looks itself, before it claims the run. When something is not
//! the same, or cannot be read, the run becomes void: that proves that it did
//! not start, and the Keeper decides again.

use std::path::Path;

use canvas_model::todos::TodoBook;
use canvas_model::works::keeper::asks::{Asks, meant};
use canvas_model::works::keeper::always::ALWAYS;
use canvas_model::works::keeper::state::{KeeperState, STATE_VERSION};
use serde::{Deserialize, Serialize};

use super::world::{Store, trust};

/// What the decision to start stood on.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LastLook {
    /// The file of the todo book.
    pub book: String,
    pub todo: String,
    /// `WorkItem::text_hash`.
    pub text: String,
    /// The standing approval that it uses.
    pub standing: Option<String>,
    /// When that approval ends.
    pub until_ms: Option<u64>,
    /// The question that the person said yes to, and its revision (`<key>@<rev>`).
    pub yes: Option<String>,
}

/// The runner needs the current decision, never the fallback copy. A question
/// alone does not assign its answer to this run.
pub(super) fn permitted(dir: &Path, spec: &super::spawn::RunSpec) -> Result<(), String> {
    let Some(last) = &spec.last else { return Ok(()) };
    let factory = dir.ancestors().nth(2).ok_or("no factory folder")?;
    let state: KeeperState = super::store::exact(&factory.join("state.json"), STATE_VERSION).ok_or("no saved decision")?;
    let run = state.runs.get(&spec.id).ok_or("no decision for this run")?;
    if !run.active() || run.kill.is_some() || run.item.as_ref() != Some(&last.todo) || run.item != spec.item || run.stage != spec.stage || run.role != spec.role || run.spends != spec.spends || run.standing != last.standing {
        return Err("the saved run is different".into());
    }
    stands(factory, last, super::now_ms())
}

/// Whether all of it is as it was. `factory`: `<home>/works/<key>`.
pub fn stands(factory: &Path, last: &LastLook, now_ms: u64) -> Result<(), String> {
    let approval = trust(factory).0.get()?.ok_or("the factory is not approved any more")?;
    if let Some(id) = &last.standing
        && (last.until_ms.is_some_and(|until| now_ms >= until) || !approval.standing.iter().any(|one| one.id == *id && one.active(now_ms)))
    {
        return Err(format!("the standing approval {id} has ended"));
    }
    if let Some(yes) = &last.yes {
        let (key, rev) = yes.rsplit_once('@').ok_or("the yes has no revision")?;
        let (asks, older) = Store::<Asks>::open(factory.join("asks.json"));
        if let Some(why) = older {
            return Err(why);
        }
        let asks = asks.get()?;
        let ask = asks.keepers(key).ok_or("the yes cannot be found")?;
        if ask.withdrawn || ask.rev.to_string() != rev || ask.new.todo != last.todo || !key.starts_with(&format!("ask:start:{}:", last.todo))
            || !ask.answer.as_ref().is_some_and(|a| !a.taken && matches!(meant(&ask.new, a.choice), Some(0 | ALWAYS)))
        {
            return Err("the yes was taken back".into());
        }
    }
    if !last.book.is_empty() {
        let text = std::fs::read(&last.book).map_err(|e| format!("the todo book cannot be read: {e}"))?;
        let book: TodoBook = serde_json::from_slice(&text).map_err(|e| format!("the todo book cannot be read: {e}"))?;
        let todo = book.todo(&last.todo).filter(|todo| todo.status.open()).ok_or("its todo is closed")?;
        if super::book::text_hash(todo) != last.text {
            return Err("the text of its todo is another one now".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use canvas_model::todos::{Actor, Ctx, NewTodo, Status, TodoOp, TodoUpdate};
    use canvas_model::works::{AskKind, NewAsk};
    use canvas_model::works::keeper::standing::Standing;
    use canvas_model::works::keeper::trust::Approval;
    use canvas_model::works::keeper::{Clock, KEEPER};

    use super::*;
    use crate::works::testing::Temp;

    fn start_answer(temp: &Temp, choice: u8) -> LastLook {
        trust(temp).0.change(None, |kept| *kept = Some(Approval::default())).unwrap();
        let key = "ask:start:PNT-001:1-a";
        let rev = Store::<Asks>::open(temp.join("asks.json")).0.change(None, |asks| {
            let new = NewAsk { kind: AskKind::Approve, title: "Start this?".into(), todo: "PNT-001".into(), key: key.into(), choices: vec!["Not now".into(), "Start it".into()], ..NewAsk::default() };
            let id = asks.add(new, &Actor::bot(KEEPER), &Clock { wall_ms: 1, ..Clock::default() }).unwrap();
            let rev = asks.get(&id).unwrap().rev;
            asks.answer(&id, rev, Some(choice), "", &Actor::human(), 2).unwrap();
            rev
        }).unwrap().unwrap();
        LastLook { todo: "PNT-001".into(), yes: Some(format!("{key}@{rev}")), ..LastLook::default() }
    }

    #[test]
    fn the_right_revision_with_a_negative_answer_is_not_permission() {
        let temp = Temp::new("last-no");
        let last = start_answer(&temp, 0);
        assert!(stands(&temp, &last, 3).is_err());
    }

    #[test]
    fn an_unverifiable_question_does_not_prove_a_yes() {
        let temp = Temp::new("last-missing");
        let mut last = start_answer(&temp, 1);
        stands(&temp, &last, 3).unwrap();
        let mut accepted = Vec::new();
        for word in ["ask:start:PNT-002:1-a@1", "broken", ""] {
            last.yes = Some(word.into());
            if stands(&temp, &last, 3).is_ok() {
                accepted.push(word);
            }
        }
        assert!(accepted.is_empty(), "accepted {accepted:?}");
    }

    #[test]
    fn a_yes_taken_back_between_claim_and_worker_launch_holds_immediately() {
        let temp = Temp::new("last-reopen");
        let last = start_answer(&temp, 1);
        stands(&temp, &last, 3).unwrap();
        Store::<Asks>::open(temp.join("asks.json")).0.change(None, |asks| {
            let id = asks.keepers("ask:start:PNT-001:1-a").unwrap().id.clone();
            asks.reopen(&id, &Actor::human()).unwrap();
        }).unwrap();
        assert!(stands(&temp, &last, 4).is_err());
    }

    #[test]
    fn a_real_yes_without_a_saved_run_must_not_reach_the_program() {
        use crate::works::spawn;
        let temp = Temp::new("last-orphan");
        let last = start_answer(&temp, 1);
        stands(&temp, &last, 3).unwrap();
        let dir = temp.join("runs").join("r1");
        // A missing executable makes an attempted launch observable without running a worker.
        let spec = spawn::RunSpec { id: "r1".into(), program: temp.join("nothing").display().to_string(), last: Some(last), ..spawn::RunSpec::default() };
        spawn::prepare(&dir, &spec, "").unwrap();
        // The runner sets up process containment, so give it its own process.
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["works::last::tests::orphan_runner", "--ignored", "--exact"]).env("TEST_ORPHAN_RUN", &dir).status().unwrap();
        assert!(status.success());
        assert!(matches!(spawn::look(&dir), canvas_model::works::keeper::state::RunFact::Void), "{:?}", spawn::look(&dir));
    }

    #[test]
    #[ignore]
    fn orphan_runner() {
        if let Some(dir) = canvas_common::env::var_os("TEST_ORPHAN_RUN") {
            assert_eq!(crate::works::runner::run(Path::new(&dir), false), 0);
        }
    }

    #[test]
    fn what_ended_or_changed_before_the_start_stops_it() {
        let temp = Temp::new("last-look");
        let you = Actor::human();
        let path = temp.join("book.json");
        let mut book = TodoBook::default();
        book.apply(TodoOp::AddBoard { name: "Paint".into(), prefix: Some("PNT".into()), parent: None, groups: vec![], x: None, y: None }, &you, &Ctx::at(1)).unwrap();
        book.apply(TodoOp::Add(Box::new(NewTodo { board: "PNT".into(), title: "Merge it".into(), status: Some(Status::Todo), ..NewTodo::default() })), &you, &Ctx::at(1)).unwrap();
        let save = |book: &TodoBook| std::fs::write(&path, serde_json::to_vec(book).unwrap()).unwrap();
        save(&book);
        let trusted = trust(&temp).0;
        trusted.change(None, |kept| *kept = Some(Approval { standing: vec![Standing { id: "s1".into(), granted_ms: Some(1), until_ms: 100, ..Standing::default() }], ..Approval::default() })).unwrap();
        let asks = Store::<Asks>::open(temp.join("asks.json")).0;
        let ask = asks.change(None, |asks| {
            let id = asks.add(NewAsk { kind: AskKind::Approve, title: "Start this?".into(), todo: book.todos[0].id.clone(), key: format!("ask:start:{}:1-a", book.todos[0].id), choices: vec!["Not now".into(), "Start it".into()], ..NewAsk::default() }, &Actor::bot(KEEPER), &Clock { wall_ms: 1, ..Clock::default() }).unwrap();
            let rev = asks.get(&id).unwrap().rev;
            asks.answer(&id, rev, Some(1), "", &you, 2).unwrap();
            (id, rev)
        }).unwrap().unwrap();
        let todo = &book.todos[0];
        let last = LastLook { until_ms: None, book: path.display().to_string(), todo: todo.id.clone(), text: super::super::book::text_hash(todo), standing: Some("s1".into()), yes: Some(format!("ask:start:{}:1-a@{}", todo.id, ask.1)) };
        stands(&temp, &last, 50).unwrap();
        assert!(stands(&temp, &last, 100).unwrap_err().contains("has ended"), "its time is over");
        // A fresh look used to excuse an expired grant for one minute. The
        // file can change even in the same millisecond, so it never does.
        stands(&temp, &last, 99).unwrap();
        assert!(stands(&temp, &last, 101).unwrap_err().contains("has ended"));
        assert!(stands(&temp, &last, 99 + 60_001).unwrap_err().contains("has ended"));
        let known = LastLook { until_ms: Some(100), ..last.clone() };
        stands(&temp, &known, 99).unwrap();
        assert!(stands(&temp, &known, 100).unwrap_err().contains("has ended"), "also after a look of this second");
        // The words change.
        let id = todo.id.clone();
        book.apply(TodoOp::Update(Box::new(TodoUpdate { id, title: Some("Merge another one".into()), ..TodoUpdate::default() })), &you, &Ctx::at(3)).unwrap();
        save(&book);
        assert!(stands(&temp, &last, 50).unwrap_err().contains("another one now"));
        std::fs::write(&path, "{").unwrap();
        assert!(stands(&temp, &last, 50).is_err(), "nobody can say it");
        // The yes and the approval are taken back.
        let last = LastLook { book: String::new(), ..last };
        stands(&temp, &last, 50).unwrap();
        asks.change(None, |asks| asks.reopen(&ask.0, &you).unwrap()).unwrap();
        assert!(stands(&temp, &last, 50).unwrap_err().contains("taken back"));
        let last = LastLook { yes: None, ..last };
        stands(&temp, &last, 50).unwrap();
        trusted.change(None, |kept| *kept = None).unwrap();
        assert!(stands(&temp, &last, 50).is_err());
    }
}
