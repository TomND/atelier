//! The last look before the program of a run starts that acts outside: the yes
//! or the approval still stands, and the todo still says the same. Between the
//! decision and this moment a person can have taken it back.
//!
//! The runner looks itself, before it claims the run. When something is not
//! the same, or cannot be read, the run becomes void: that proves that it did
//! not start, and the Keeper decides again.

use std::path::Path;

use canvas_model::todos::TodoBook;
use canvas_model::works::keeper::asks::Asks;
use canvas_model::works::keeper::lanes::{is_act, yes_for};
use canvas_model::works::keeper::state::{Engine, KeeperState, Role, STATE_VERSION};
use canvas_model::works::keeper::queue::WorkItem;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::engine::{Starts, Whose};
use super::spawn::{self, Claim, RunSpec};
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

/// Also for programs queued on a background thread before the stop.
pub(super) fn stopped(factory: &Path, folder: &Path) -> bool {
    factory.ancestors().take(2).any(|dir| super::is_there(&dir.join(super::STOP)))
        || super::stop::now_files(factory, folder).iter().any(|p| super::is_there(p))
}

/// Bind the exact program, arguments, working folder, target variables and
/// prompt to the spend. The writer sets the version when saving run.json.
pub(super) fn order(spec: &RunSpec, prompt: &[u8]) -> Result<[u8; 32], String> {
    let bytes = serde_json::to_vec(&RunSpec { v: spawn::VERSION, ..spec.clone() }).map_err(|e| e.to_string())?;
    Ok(Sha256::new().chain_update(bytes).chain_update(prompt).finalize().into())
}

/// The runner needs the current decision, never the fallback copy. A question
/// alone does not assign its answer to this run.
pub(super) fn permitted(dir: &Path, spec: &RunSpec) -> Result<(), String> {
    let factory = dir.ancestors().nth(2).ok_or("no factory folder")?;
    if super::is_there(&dir.join(super::STOP)) || stopped(factory, Path::new(&spec.cwd)) {
        return Err("the factory stopped".into());
    }
    if dir.file_name().and_then(|s| s.to_str()) != Some(&spec.id) {
        return Err("the claim belongs to a different run".into());
    }
    if dir.parent() == Some(factory.join("helpers").as_path()) {
        return super::keepalive::permitted(factory, dir, spec);
    }
    // Standalone runner tests supply no factory. A damaged order in a
    // managed factory must never turn into a standalone program.
    if spec.role == Role::Maker && spec.item.is_none() && spec.stage.is_empty() && spec.spends.is_empty() && spec.last.is_none()
        && !["state.json", "state.json.prev", "starts.json", "trust.json"].iter().any(|file| super::is_there(&factory.join(file))) {
        return Ok(());
    }
    let state: KeeperState = super::store::exact(&factory.join("state.json"), STATE_VERSION).ok_or("no saved decision")?;
    let run = state.runs.get(&spec.id).ok_or("no decision for this run")?;
    if !run.active() || run.kill.is_some() || run.item != spec.item || run.stage != spec.stage || run.role != spec.role || run.spends != spec.spends {
        return Err("the saved run is different".into());
    }
    if state.emergency || matches!(state.engine, Engine::Stopped { .. } | Engine::HandedOver { .. }) {
        return Err("the engine stopped".into());
    }
    if matches!(state.engine, Engine::Paused { .. }) && run.role != Role::Planner {
        let allowed = run.role == Role::Loop && spec.plain_loop && run.loop_id.as_ref().is_some_and(|id| {
            trust(factory).0.get().ok().flatten().and_then(|a| a.file.more.loops.get(id).map(|l| l.during_pause)) == Some(true)
        });
        if !allowed { return Err("the factory paused".into()); }
    }
    let Some(id) = &spec.item else {
        return if spec.spends.is_empty() && spec.last.is_none() && !matches!(run.role, Role::Maker | Role::Checker) { Ok(()) } else { Err("no step for this run".into()) };
    };
    let item = state.items.get(id).ok_or("the step is gone")?;
    if !state.step_ready(id, run) {
        return Err("the step is no longer ready".into());
    }
    if run.spends.is_empty() {
        if spec.last.is_some() || run.standing.is_some() || run.role == Role::Maker && (run.yes.is_some() || is_act(&yes_for(&item.hint, ""))) {
            return Err("the run has no recorded spend".into());
        }
        return Ok(());
    }
    let last = spec.last.as_ref().ok_or("no last look for this start")?;
    if &last.todo != id || run.standing != last.standing || run.on != item.thing {
        return Err("the target or permission changed".into());
    }
    let (starts, older) = Store::<Starts>::open(factory.join("starts.json"));
    if let Some(why) = older { return Err(why); }
    let whose = Whose { role: spec.role, item: spec.item.clone(), stage: spec.stage.clone(), spends: spec.spends.clone() };
    let starts = starts.get()?;
    let back = starts.back(&spec.id, &whose).ok_or("no saved spend for this run")?;
    let prompt = std::fs::read(dir.join(spawn::PROMPT)).map_err(|e| e.to_string())?;
    if starts.order(&spec.spends) != Some(order(spec, &prompt)?) {
        return Err("the worker order does not match the saved spend".into());
    }
    if back.run.on != run.on || back.run.yes != run.yes || back.run.standing != run.standing || back.item.tries != item.tries || back.item.hint != item.hint {
        return Err("the saved spend is for another try".into());
    }
    let task: WorkItem = spawn::read(&dir.join(spawn::TASK)).map_err(|e| e.to_string())?.ok_or("no task")?;
    if task.id != *id || task.text_hash != last.text || task.thing.pulls != run.on.pulls || task.thing.target != run.on.target {
        return Err("the prepared step changed".into());
    }
    if let Some(by) = &last.standing {
        let approval = trust(factory).0.get()?.ok_or("no approval")?;
        if spec.spends != format!("standing|{}", spec.id) || last.yes.is_some() || !approval.standing.iter().any(|s| {
            s.id == *by && Some(&s.action) == item.hint.action.as_ref() && s.unsaid().is_none() && (s.only.is_empty() || s.only.contains(&run.stage))
                && s.used.iter().any(|u| u.run == spec.id && u.item == *id && u.outcome.is_none())
        }) { return Err("no standing approval use for this step and run".into()); }
    } else if last.yes.as_ref() != Some(&item.yes_id) || run.yes != Some(yes_for(&item.hint, &last.text)) || spec.spends != format!("{id}|{}|{}", item.yes_id, item.yes_free)
        || item.yes_thing.pulls != run.on.pulls || item.yes_thing.target != run.on.target {
        return Err("the yes is for another start".into());
    }
    current(factory, last, super::now_ms(), Some(&state))
}

/// A worker, a command in its list and the check after it all need the same
/// live claim. The record is written exclusively before the first launch.
pub(super) fn launch(dir: &Path, spec: &RunSpec, own: &Claim) -> Result<(), String> {
    permitted(dir, spec)?;
    if !matches!(spawn::holds(dir, own), Ok(spawn::Hold::Mine)) || !matches!(spawn::read::<Claim>(&spawn::record_path(dir)), Ok(Some(record)) if record == *own) {
        return Err("the runner lost its claim".into());
    }
    Ok(())
}

/// Whether all of it is as it was. `factory`: `<home>/works/<key>`.
#[cfg(test)]
fn stands(factory: &Path, last: &LastLook, now_ms: u64) -> Result<(), String> {
    current(factory, last, now_ms, None)
}

fn current(factory: &Path, last: &LastLook, now_ms: u64, state: Option<&KeeperState>) -> Result<(), String> {
    let approval = trust(factory).0.get()?.ok_or("the factory is not approved any more")?;
    if let Some(id) = &last.standing
        && (last.until_ms.is_some_and(|until| now_ms >= until) || !approval.standing.iter().any(|one| one.id == *id && one.active(now_ms)))
    {
        return Err(format!("the standing approval {id} has ended"));
    }
    if last.yes.is_some() || state.is_some() {
        let (asks, older) = Store::<Asks>::open(factory.join("asks.json"));
        if let Some(why) = older {
            return Err(why);
        }
        let asks = asks.get()?;
        if let Some((key, _)) = last.yes.as_ref().and_then(|yes| yes.rsplit_once('@'))
            && let Some(right) = asks.keepers(key).and_then(|a| a.new.start_rule.strip_prefix("may: "))
            && !approval.file.more.rights.iter().any(|r| r == right)
        {
            return Err("the factory no longer has this right".into());
        }
        if last.yes.as_ref().is_some_and(|yes| !asks.permits_start(&last.todo, yes)) || state.is_some_and(|s| asks.changed_since(&last.todo, &s.heard)) {
            return Err("the yes was taken back".into());
        }
    }
    if !last.book.is_empty() {
        let text = std::fs::read(&last.book).map_err(|e| format!("the todo book cannot be read: {e}"))?;
        let book: TodoBook = serde_json::from_slice(&text).map_err(|e| format!("the todo book cannot be read: {e}"))?;
        let todo = book.todo(&last.todo).filter(|todo| todo.status.open()).ok_or("its todo is closed")?;
        if todo.archived_ms.is_some() || todo.later_ms.is_some_and(|until| until > now_ms) || todo.status == canvas_model::todos::Status::InReview || todo.blocked.is_some() || todo.claimed_by.is_some() {
            return Err("the todo is no longer ready".into());
        }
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
    fn the_last_look_checks_that_the_factory_still_has_the_right() {
        let temp = Temp::new("last-right");
        let last = start_answer(&temp, 1);
        Store::<Asks>::open(temp.join("asks.json")).0.change(None, |asks| asks.list[0].new.start_rule = "may: post-devlog".into()).unwrap();
        assert!(stands(&temp, &last, 3).is_err());
        trust(&temp).0.change(None, |a| a.as_mut().unwrap().file.more.rights.push("post-devlog".into())).unwrap();
        stands(&temp, &last, 3).unwrap();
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
    fn a_late_book_hold_is_seen_even_when_the_words_did_not_change() {
        let temp = Temp::new("last-book-hold");
        let mut last = start_answer(&temp, 1);
        let path = temp.join("book.json");
        let mut book = TodoBook::default();
        book.apply(TodoOp::AddBoard { name: "Paint".into(), prefix: Some("PNT".into()), parent: None, groups: vec![], x: None, y: None }, &Actor::human(), &Ctx::at(1)).unwrap();
        book.apply(TodoOp::Add(Box::new(NewTodo { board: "PNT".into(), title: "Publish".into(), status: Some(Status::Todo), ..Default::default() })), &Actor::human(), &Ctx::at(1)).unwrap();
        last.book = path.display().to_string();
        last.text = crate::works::book::text_hash(&book.todos[0]);
        let allowed = |book: &TodoBook| {
            std::fs::write(&path, serde_json::to_vec(book).unwrap()).unwrap();
            stands(&temp, &last, 50).is_ok()
        };
        assert!(allowed(&book));
        let mut accepted = Vec::new();
        for why in ["later", "blocked", "claimed", "archived", "review"] {
            let mut changed = book.clone();
            let todo = &mut changed.todos[0];
            match why {
                "later" => todo.later_ms = Some(100),
                "blocked" => todo.blocked = Some("wait".into()),
                "claimed" => todo.claimed_by = Some(canvas_model::todos::Claim { by: Actor::human(), ..Default::default() }),
                "archived" => todo.archived_ms = Some(49),
                "review" => todo.status = Status::InReview,
                _ => unreachable!(),
            }
            if allowed(&changed) { accepted.push(why); }
        }
        assert!(accepted.is_empty(), "ignored late changes: {accepted:?}");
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
