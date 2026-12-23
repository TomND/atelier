# Factory 1: goals, requests, steps and the Tasks screen Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Status (2026-12-22):** built. The boxes below were not ticked during the work. Known limits: section "Known limits" of the spec.

**Goal:** The todo book has three levels (goal, request, step), the service keeps every actor that is not a person out of the people's list, and Tasks opens on what people asked for.

**Architecture:** The rules live in `canvas-model` (`TodoOp` + `TodoBook::apply`), in new files next to `ops.rs`. The service tells the model where an operation came from (`Via`) and what it verified (`Facts`), migrates an old book after a dated copy, and does a small daily upkeep. `canvas-core/src/tasks` gets a view switch (People, Agents, Intake, Sources) in front of the existing board, so the TUI, the GUI and remote windows get it together.

**Tech Stack:** Rust 2024 workspace; serde JSON; ratatui `Buffer` cells; existing bus inbox and `bus::Snapshot`.

**Spec:** `docs/superpowers/specs/2026-12-21-factory-design.md` (section 3, last line of section 9, section 12)

**Depends on:** plan 0 (contracts), see *Needs from plan 0*. Line numbers are those of branch `factory` before plan 0; find the named function when they moved.

## Global Constraints

- "Person" = `ActorKind::Human`. Every other kind (agent, bot, automation) obeys the same rules.
- One writer: only the service changes `book.json`. Clients apply optimistically and get the service's book back.
- New JSON fields: `#[serde(default, skip_serializing_if = …)]` (except `Todo.level`, always written). New enum variants go at the END. No new `NodeKind`, no new `ClientMsg`.
- `Submission::version` and `SCHEMA_VERSION` do not change. `todos::VERSION` becomes 2 in Task 7 only.
- `canvas-model`, `-common`, `-termview`, `-mobile`, `-mock`, `-push` stay portable: no Windows API, no file access in `canvas-model`.
- UI only in canvas-core cells. Glyphs one cell wide (`≡`, never `☰`), no emojis. State is never red against green only: always a letter, glyph or word.
- Showing a view never starts an agent, a poll or a write.
- Tests use temp homes and fakes (`ATELIER_GH` or an injected probe). No network, no paid model.
- No rustfmt. Clippy clean with `-D warnings`. Match the long-line style.
- One commit per task: one subject line, then `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`.
- Old texts change with the rule that makes them wrong (help, prime, skill, menu, details).

## Review Focus

- An actor that drops its identity (a session's process that clears `ATELIER_SESSION`, or a file put in the inbox without `via`): it must not close, accept or lift a goal or request. Test in Task 8.
- An old book in unusual states: no `version` key, a second start on the same day, a full disk during the copy, a book from a newer version. Test in Task 7.
- Parent chains that become illegal later: parent deleted, a loop of parents, a parent that is gone (tests in Task 1), a goal with requests lowered to a step (test in Task 4).
- The same merge reported twice, or for a request and its step together. Test in Task 9.
- A new window with an older service (book version 1): test in Task 12. An empty People view and a narrow window: tests in Task 13.

---

## File structure

| File | Job |
|---|---|
| Create `crates/canvas-model/src/todos/levels.rs` | default level, legal parents, `goal_of`, goals and requests in order |
| Create `crates/canvas-model/src/todos/rules.rs` | who may do what (one place), proof checks |
| Create `crates/canvas-model/src/todos/people.rs` | the new operations: verdict, set level, merge, not now, proof, done lines, candidates |
| Create `crates/canvas-model/src/todos/upkeep.rs` | `archive`, `migrate`, in-review steps with a pull request |
| Create `crates/canvas-model/src/todos/tests/levels.rs` | tests of the four files above |
| Create `crates/canvas-agents/src/service/todos/migrate.rs` | dated copy, then migrate |
| Create `crates/canvas-agents/src/service/todos/upkeep.rs` | daily archive, merge probe in small batches |
| Create `crates/canvas-core/src/tasks/views.rs` | `View`, tab bar, dispatch of draw, key, mouse, scroll |
| Create `crates/canvas-core/src/tasks/people.rs`, `intake.rs`, `sources.rs` | the three new views |
| Create `crates/canvas-core/src/tasks/tests/views.rs` | their tests |

`mod.rs`-style parents stay where they are (`todos.rs` + `todos/`, as today). `tests/levels.rs` is declared as `mod levels;` at the end of `todos/tests.rs`, `tests/views.rs` the same way in `tasks/tests.rs`: child modules see the parents' private helpers.

---

### Task 1: Levels, default level and legal parents

**Files:**
- Create: `crates/canvas-model/src/todos/levels.rs`, `crates/canvas-model/src/todos/tests/levels.rs`
- Modify: `crates/canvas-model/src/todos.rs:26-30` (modules), `crates/canvas-model/src/todos/ops.rs:13` (`Ctx`), `:937-1019` (`add`), `:1032-1106` (`update`), `:922` (`remove_todos`), `crates/canvas-model/src/todos/tests.rs` (helper `new`: `level: Some(Level::Step)`)

**Interfaces:**
- Consumes: `Level`, `Todo.level`, `NewTodo.level` (plan 0).
- Produces:
  - `#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)] pub enum Via { #[default] Window, Command { as_me: bool }, Service }` and `Ctx.via: Via`
  - `pub fn default_level(actor: &Actor, via: Via, parent: Option<Level>) -> Level`
  - `pub fn parent_allowed(child: Level, parent: Level) -> bool`
  - `TodoBook::check_parent(&self, id: &str, level: Level, parent: &str) -> Result<(), String>`
  - `TodoBook::goal_of(&self, id: &str) -> Option<&Todo>`; `TodoBook::children(&self, id: &str) -> Vec<&Todo>`

- [ ] **Step 1: Write the failing tests** in `tests/levels.rs`

```rust
use super::*;

fn at(level: Level, title: &str, parent: Option<&str>) -> NewTodo {
    NewTodo { level: Some(level), parent: parent.map(str::to_owned), ..new("Decomps", title) }
}

#[test]
fn a_window_adds_requests_and_everything_else_steps() {
    assert_eq!(default_level(&you(), Via::Window, None), Level::Request);
    assert_eq!(default_level(&you(), Via::Window, Some(Level::Goal)), Level::Request);
    assert_eq!(default_level(&you(), Via::Window, Some(Level::Request)), Level::Step, "a child of a request is a step");
    assert_eq!(default_level(&you(), Via::Command { as_me: true }, None), Level::Step);
    assert_eq!(default_level(&agent("s1"), Via::Window, None), Level::Step);
    assert_eq!(serde_json::from_str::<Todo>("{}").unwrap().level, Level::Step, "missing: step");
}

#[test]
fn parents_make_the_chain() {
    let mut book = book();
    add(&mut book, at(Level::Goal, "Goal", None), &you()).unwrap(); // DEC-001
    add(&mut book, at(Level::Request, "Request", Some("DEC-001")), &you()).unwrap(); // DEC-002
    add(&mut book, at(Level::Step, "Step", Some("DEC-002")), &you()).unwrap(); // DEC-003
    add(&mut book, at(Level::Step, "Sub-step", Some("DEC-003")), &you()).unwrap(); // DEC-004
    assert_eq!(book.goal_of("DEC-004").map(|t| t.id.as_str()), Some("DEC-001"));
    assert_eq!(book.goal_of("DEC-001").map(|t| t.id.as_str()), Some("DEC-001"));
    for (level, parent) in [(Level::Goal, "DEC-001"), (Level::Request, "DEC-002"), (Level::Request, "DEC-003")] {
        let before = book.clone();
        assert!(add(&mut book, at(level, "No", Some(parent)), &you()).unwrap_err().contains("parent"));
        assert_eq!(book, before);
    }
}

#[test]
fn a_damaged_chain_never_hangs() {
    let mut book = book();
    add(&mut book, at(Level::Step, "A", None), &you()).unwrap();
    add(&mut book, at(Level::Step, "B", Some("DEC-001")), &you()).unwrap();
    book.todos[0].parent = Some("DEC-002".into()); // a loop, as a hand-edited file could have
    assert_eq!(book.goal_of("DEC-002"), None);
    book.todos[0].parent = Some("DEC-099".into()); // a parent that is gone
    assert_eq!(book.goal_of("DEC-002"), None);
}

#[test]
fn deleting_a_parent_leaves_steps_with_no_parent() {
    let mut book = book();
    add(&mut book, at(Level::Request, "R", None), &you()).unwrap();
    add(&mut book, at(Level::Step, "S", Some("DEC-001")), &you()).unwrap();
    book.apply(TodoOp::Delete { id: "DEC-001".into() }, &you(), &ctx()).unwrap();
    assert_eq!(book.todo("DEC-002").unwrap().parent, None);
}
```

- [ ] **Step 2: Run** `cargo test -p canvas-model todos::tests::levels`. Expected: FAIL (`Via`, `default_level` not found).
- [ ] **Step 3: Implement** the signatures above in `levels.rs`. `goal_of` walks parents with a visited set. `parent_allowed`: request under goal; step under goal, request, step; nothing else. `add` sets `todo.level = new.level.unwrap_or_else(|| default_level(…))` and calls `check_parent`; `update` calls it when the parent changes (keep `descends_from`, line 699). Refusals name both ids and levels: `"DEC-002 is a request: a request's parent is a goal"`. A parent that is done or canceled is refused for a new step.
- [ ] **Step 4: Run** `cargo test -p canvas-model`. Expected: PASS. Existing tests that build `NewTodo` as a person without the `new` helper get `level: Some(Level::Step)` where they are about the board.
- [ ] **Step 5: Commit** `Todos have a level: goal, request or step, with checked parents`

### Task 2: One set of rules for every actor that is not a person

**Files:**
- Create: `crates/canvas-model/src/todos/rules.rs`
- Modify: `crates/canvas-model/src/todos/ops.rs`: the `is_agent()` sites 366, 756, 787, 879, 951, 955, 960, 1117, 1411, 1437, 1440, 1457, 1477, 1484; `:656` (`agent_may_move`); `crates/canvas-model/src/todos.rs:389` (add `is_person`)
- Test: `crates/canvas-model/src/todos/tests/levels.rs`, `tests.rs:121`, `:157`, `:793`

**Interfaces:**
- Consumes: Task 1; `Todo.requested_by: Option<RequestedBy>`, `NewTodo.requested_by`.
- Produces: `Actor::is_person(&self) -> bool`; `rules::Ask { Close, Cancel, Reopen, Move(Status), Edit, Decide }`; `rules::may(todo: &Todo, actor: &Actor, ctx: &Ctx, ask: Ask) -> Result<(), String>`; `rules::entry(new: &NewTodo, level: Level, parent: Option<&Todo>, actor: &Actor, ctx: &Ctx) -> Result<Entry, String>` with `enum Entry { Direct, Recorded, Proposal(String) }` (the text is the automatic reason).

Settled here:
- `requested_by` needs a person's name, their words and a link that starts with `https://` or `http://`. The todo enters Backlog, never a later status.
- A bot keeps its claim exemptions (`ops.rs:373`, `:674`, `:1243`, `:1278`): it assigns todos to sessions and closes a step another session holds. Nothing else.
- A step under a proposal is itself a proposal. A board whose policy is `AddPolicy::Proposed` still makes proposals.
- `settings.agents_may_close` stays in the file and is read by nothing.

- [ ] **Step 1: Write the failing tests**

```rust
fn bot() -> Actor {
    Actor::bot("Triage")
}

fn asked() -> RequestedBy {
    RequestedBy { person: "Sam".into(), source: "chat".into(), link: "https://chat.example/1".into(), words: "Make it blue".into() }
}

#[test]
fn nobody_but_a_person_adds_goals_and_requests() {
    for actor in [agent("s1"), bot()] {
        let mut book = book();
        for level in [Level::Goal, Level::Request] {
            let id = add(&mut book, at(level, "Mine", None), &actor).unwrap().created.unwrap();
            assert_eq!(status(&book, &id), Status::Proposed, "{actor:?} {level:?}");
            assert!(!book.todo(&id).unwrap().proposal.as_ref().unwrap().why.is_empty());
        }
        let recorded = add(&mut book, NewTodo { requested_by: Some(asked()), status: Some(Status::InProgress), ..at(Level::Request, "Blue", None) }, &actor);
        assert!(recorded.is_err(), "a recorded request starts in the backlog");
        let id = add(&mut book, NewTodo { requested_by: Some(asked()), ..at(Level::Request, "Blue", None) }, &actor).unwrap().created.unwrap();
        assert_eq!((status(&book, &id), book.todo(&id).unwrap().created_by.clone()), (Status::Backlog, actor.clone()));
        for link in ["", "chat", "javascript:x"] {
            let no = NewTodo { requested_by: Some(RequestedBy { link: link.into(), ..asked() }), ..at(Level::Request, "Blue", None) };
            assert!(add(&mut book, no, &actor).unwrap_err().contains("link"));
        }
    }
}

#[test]
fn a_step_needs_a_parent_or_becomes_a_proposal() {
    for actor in [agent("s1"), bot()] {
        let mut book = book();
        add(&mut book, at(Level::Request, "R", None), &you()).unwrap();
        let child = add(&mut book, at(Level::Step, "S", Some("DEC-001")), &actor).unwrap().created.unwrap();
        let alone = add(&mut book, at(Level::Step, "Alone", None), &actor).unwrap().created.unwrap();
        assert_eq!((status(&book, &child), status(&book, &alone)), (Status::Backlog, Status::Proposed));
        let under = add(&mut book, at(Level::Step, "Under", Some(&alone)), &actor).unwrap().created.unwrap();
        assert_eq!(status(&book, &under), Status::Proposed);
    }
}

#[test]
fn only_a_person_ends_or_changes_the_people_list() {
    for actor in [agent("s1"), bot()] {
        let mut book = book();
        book.settings.agents_may_close = true; // an old switch: it changes nothing now
        add(&mut book, at(Level::Request, "R", None), &you()).unwrap();
        let id = || "DEC-001".to_owned();
        let title = TodoUpdate { id: id(), title: Some("Other".into()), ..Default::default() };
        for op in [
            TodoOp::Done { id: id(), note: None, proof: vec![] },
            TodoOp::Cancel { id: id(), reason: Some("no".into()), resolution: None },
            TodoOp::Move { id: id(), status: Some(Status::Done), board: None, after: None, before: None, rank: None },
            TodoOp::Delete { id: id() },
            TodoOp::Update(Box::new(title)),
        ] {
            let before = book.clone();
            assert!(book.apply(op.clone(), &actor, &ctx()).is_err(), "{actor:?} {op:?}");
            assert_eq!(book, before);
        }
        book.apply(TodoOp::Submit { id: id(), pr: None, summary: Some("Ready".into()) }, &actor, &ctx()).unwrap();
        assert_eq!(status(&book, "DEC-001"), Status::InReview);
    }
}

#[test]
fn a_step_is_canceled_with_a_reason() {
    let mut book = book();
    add(&mut book, at(Level::Step, "S", None), &you()).unwrap();
    let cancel = |reason: Option<&str>| TodoOp::Cancel { id: "DEC-001".into(), reason: reason.map(str::to_owned), resolution: None };
    assert!(book.apply(cancel(None), &agent("s1"), &ctx()).unwrap_err().contains("reason"));
    assert!(book.apply(cancel(Some("  ")), &bot(), &ctx()).unwrap_err().contains("reason"));
    book.apply(cancel(Some("Not needed")), &agent("s1"), &ctx()).unwrap();
    assert_eq!(status(&book, "DEC-001"), Status::Canceled);
    assert!(book.apply(TodoOp::Reopen { id: "DEC-001".into() }, &bot(), &ctx()).is_err(), "only a person reopens");
}
```

- [ ] **Step 2: Run** `cargo test -p canvas-model todos::tests`. Expected: the new tests FAIL (a bot is let through, no reason asked).
- [ ] **Step 3: Implement** `rules.rs` and replace the listed sites by calls of `may` and `entry`. `only_people` (365) refuses every non-person. Import, mirror, accept, decline and delete stay behind it. Rewrite the three old tests: `people_add_anywhere_…` (agents now need a parent), `agents_never_accept_…`, `agents_leave_proposals_…`.
- [ ] **Step 4: Run** `cargo test -p canvas-model`. Expected: PASS.
- [ ] **Step 5: Commit** `Bots and agents obey the same todo rules; only people own goals and requests`

### Task 3: Proof closes a step

**Files:**
- Modify: `crates/canvas-model/src/todos/rules.rs`, `crates/canvas-model/src/todos/ops.rs:13` (`Ctx`), `:1177` (`move_todo`), `:1436` (`Done`)
- Create: `crates/canvas-model/src/todos/people.rs` (`add_proof`)
- Test: `tests/levels.rs`

**Interfaces:**
- Consumes: `Proof { kind, target, checked_ms, checked_by }`, `TodoOp::Done { id, note, proof: Vec<Proof> }`, `TodoOp::AddProof { id, proof }`, `prs::PrRef::{parse, key}`.
- Produces: `#[derive(Clone, Debug, Default, PartialEq)] pub struct Facts { pub merged: BTreeSet<String>, pub unmerged: BTreeSet<String>, pub files: BTreeMap<String, bool> }`, `Ctx.facts: Facts`; `Proof::parse(text: &str) -> Result<Proof, String>`; `Proof::checked(&self) -> bool`; `rules::check_proof(proof: Proof, facts: &Facts, now: u64) -> Result<Checked, String>` with `enum Checked { Verified(Proof), Unchecked(Proof), Wait(Proof) }`.

Settled here: `pr` known as merged → verified (stamp `Atelier`); known as open or closed unmerged → refused; unknown → `Wait`: the proof is kept and the step goes to In review, not Done, until the merge check (Task 9) sees the merge. `file` that exists → verified, that does not → refused, unknown (a VM's file) → unchecked. Other kinds → unchecked. A caller's own `checked_ms` and `checked_by` are thrown away.

- [ ] **Step 1: Write the failing tests**

```rust
const PR: &str = "https://github.com/o/r/pull/4";

fn proof(text: &str) -> Proof {
    Proof::parse(text).unwrap()
}

#[test]
fn proof_text_is_read_on_both_systems() {
    let read = |t: &str| Proof::parse(t).map(|p| (p.kind, p.target)).unwrap();
    assert_eq!(read("test:cargo test -p x"), ("test".into(), "cargo test -p x".into()));
    assert_eq!(read(PR), ("pr".into(), PR.into()));
    assert_eq!(read("https://example.com/a"), ("link".into(), "https://example.com/a".into()));
    assert_eq!(read(r"C:\out\a.png"), ("file".into(), r"C:\out\a.png".into()), "a drive letter is no kind");
    assert_eq!(read("/tmp/a.png"), ("file".into(), "/tmp/a.png".into()));
    assert!(Proof::parse("test:").is_err() && Proof::parse("").is_err());
}

#[test]
fn a_step_closes_with_proof_only() {
    let key = crate::prs::PrRef::parse(PR).unwrap().key();
    let close = |facts: Facts, proofs: Vec<Proof>, actor: &Actor| {
        let mut book = book();
        add(&mut book, at(Level::Step, "S", None), &you()).unwrap();
        let done = book.apply(TodoOp::Done { id: "DEC-001".into(), note: None, proof: proofs }, actor, &Ctx { facts, ..ctx() });
        (done, book.todo("DEC-001").unwrap().clone())
    };
    let (merged, open) = (Facts { merged: [key.clone()].into(), ..Default::default() }, Facts { unmerged: [key].into(), ..Default::default() });
    for actor in [agent("s1"), bot()] {
        assert!(close(Facts::default(), vec![], &actor).0.unwrap_err().contains("--proof"));
        let (_, todo) = close(merged.clone(), vec![proof(PR)], &actor);
        assert_eq!((todo.status, todo.proof[0].checked_ms), (Status::Done, Some(NOW)));
        assert!(close(open.clone(), vec![proof(PR)], &actor).0.unwrap_err().contains("not merged"));
        let (_, todo) = close(Facts::default(), vec![proof(PR)], &actor);
        assert_eq!((todo.status, todo.proof[0].checked()), (Status::InReview, false), "unknown: it waits for the merge check");
        let forged = Proof { checked_ms: Some(1), checked_by: Some("me".into()), ..proof("test:cargo test") };
        let (_, todo) = close(Facts::default(), vec![forged], &actor);
        assert_eq!((todo.status, todo.proof[0].checked()), (Status::Done, false));
        let gone = Facts { files: [("/tmp/a.png".to_owned(), false)].into(), ..Default::default() };
        assert!(close(gone, vec![proof("/tmp/a.png")], &actor).0.is_err());
    }
    assert_eq!(close(Facts::default(), vec![], &you()).1.status, Status::Done, "a person needs none");
}
```

- [ ] **Step 2: Run** `cargo test -p canvas-model todos::tests::levels`. Expected: FAIL (`Proof::parse`, `Facts`).
- [ ] **Step 3: Implement.** `Move` to Done by a non-person: refused with `"close DEC-001 with proof: atelier todo done DEC-001 --proof KIND:TARGET"`. `AddProof` runs the same check and adds a log line; a target already in the list is updated, not doubled. At most `MAX_LINKS` proofs.
- [ ] **Step 4: Run** `cargo test -p canvas-model`. Expected: PASS.
- [ ] **Step 5: Commit** `Agents and bots close a step only with proof`

### Task 4: Verdict, lift, merge, not now, done lines

**Files:**
- Modify: `crates/canvas-model/src/todos/people.rs`, `ops.rs:334` (`todo_id` gets the new variants), `:1498` (the catch-all calls `people::run`), `:639` (`status_event`)
- Modify: `crates/canvas-model/src/bus.rs` (`DEFAULT_CATALOG`: event `todo.verdict`, data `id, title, verdict, comment, round`)
- Test: `tests/levels.rs`

**Interfaces:**
- Consumes: `TodoOp::{Verdict, SetLevel, Merge, NotNow, SetDone}` (plan 0), `rules::may`.
- Produces: `people::run(book: &mut TodoBook, op: TodoOp, actor: &Actor, ctx: &Ctx) -> Result<Applied, String>`; event `todo.verdict` (consumed by plan 2).

Settled here:
- Verdict: persons only; on goals, requests, and steps of lane `show`. `good` → Done. `not_right` needs a comment → In progress while a live claim holds it, else Todo. The comment is also a log note, so the agent reads it in `todo show`.
- `Merge { id, into }`: the item in Intake ends as Canceled with `Resolution::Duplicate` and a `duplicate_of` relation; its words, links and `requested_by` are added to `into` as a note. Its steps move to `into` when that chain is legal, else the merge is refused.
- `NotNow { id, until_ms }`: proposals only, persons only. It hides the proposal until then; nothing else changes.
- `SetLevel`: persons only. A parent the new level cannot have is cleared; children the new level cannot have refuse the change.
- `SetDone { id, index, state, proof }`: goals only. A non-person needs a proof to set `partly` or `proven`; the line's text changes only through `Update.done_when` (persons).

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn a_verdict_is_the_persons() {
    let mut book = book();
    add(&mut book, at(Level::Request, "R", None), &you()).unwrap();
    let verdict = |verdict, comment: Option<&str>| TodoOp::Verdict { id: "DEC-001".into(), verdict, comment: comment.map(str::to_owned) };
    for actor in [agent("s1"), bot()] {
        assert!(book.apply(verdict(VerdictKind::Good, None), &actor, &ctx()).is_err());
    }
    assert!(book.apply(verdict(VerdictKind::NotRight, Some(" ")), &you(), &ctx()).unwrap_err().contains("what is not right"));
    book.apply(TodoOp::Claim { id: "DEC-001".into(), force: false, session: None }, &agent("s1"), &ctx()).unwrap();
    book.apply(TodoOp::Submit { id: "DEC-001".into(), pr: None, summary: None }, &agent("s1"), &ctx()).unwrap();
    let live = |ids: &[&str]| Ctx { live: Some(ids.iter().map(|s| s.to_string()).collect()), ..ctx() };
    let mut gone = book.clone();
    let applied = book.apply(verdict(VerdictKind::NotRight, Some("Too dark")), &you(), &live(&["s1"])).unwrap();
    assert_eq!(status(&book, "DEC-001"), Status::InProgress);
    assert!(applied.events.iter().any(|e| e.kind == "todo.verdict" && e.data["comment"] == "Too dark"));
    gone.apply(verdict(VerdictKind::NotRight, Some("Too dark")), &you(), &live(&[])).unwrap();
    assert_eq!(status(&gone, "DEC-001"), Status::Todo, "nobody works on it");
    book.apply(verdict(VerdictKind::Good, None), &you(), &ctx()).unwrap();
    assert_eq!((status(&book, "DEC-001"), book.todo("DEC-001").unwrap().verdict.as_ref().unwrap().kind), (Status::Done, VerdictKind::Good));
}

#[test]
fn merging_keeps_the_words() {
    let mut book = book();
    add(&mut book, at(Level::Request, "Blue button", None), &you()).unwrap();
    add(&mut book, NewTodo { propose: true, why: Some("Asked in chat".into()), requested_by: Some(asked()), ..at(Level::Request, "Make it blue", None) }, &bot()).unwrap();
    let merge = TodoOp::Merge { id: "DEC-002".into(), into: "DEC-001".into() };
    assert!(book.apply(merge.clone(), &agent("s1"), &ctx()).is_err());
    book.apply(merge, &you(), &ctx()).unwrap();
    assert_eq!((status(&book, "DEC-002"), book.todo("DEC-002").unwrap().resolution), (Status::Canceled, Some(Resolution::Duplicate)));
    assert!(book.todo("DEC-001").unwrap().log.iter().any(|l| l.text.contains("Make it blue") && l.text.contains("https://chat.example/1")));
    assert!(book.apply(TodoOp::Merge { id: "DEC-001".into(), into: "DEC-001".into() }, &you(), &ctx()).is_err());
}

#[test]
fn not_now_and_lift() {
    let mut book = book();
    add(&mut book, at(Level::Step, "Idea", None), &agent("s1")).unwrap();
    book.apply(TodoOp::NotNow { id: "DEC-001".into(), until_ms: NOW + 10 }, &you(), &ctx()).unwrap();
    assert_eq!((status(&book, "DEC-001"), book.todo("DEC-001").unwrap().later_ms), (Status::Proposed, Some(NOW + 10)));
    assert!(book.apply(TodoOp::SetLevel { id: "DEC-001".into(), level: Level::Request }, &agent("s1"), &ctx()).is_err());
    book.apply(TodoOp::SetLevel { id: "DEC-001".into(), level: Level::Goal }, &you(), &ctx()).unwrap();
    add(&mut book, at(Level::Request, "R", Some("DEC-001")), &you()).unwrap();
    assert!(book.apply(TodoOp::SetLevel { id: "DEC-001".into(), level: Level::Step }, &you(), &ctx()).unwrap_err().contains("DEC-002"));
}

#[test]
fn a_goal_line_is_proven_with_proof() {
    let mut book = book();
    add(&mut book, NewTodo { done_when: vec!["Runs at 60".into()], ..at(Level::Goal, "Fast", None) }, &you()).unwrap();
    let set = |proof| TodoOp::SetDone { id: "DEC-001".into(), index: 0, state: DoneState::Proven, proof };
    assert!(book.apply(set(None), &bot(), &ctx()).unwrap_err().contains("proof"));
    book.apply(set(Some(proof("report:r1"))), &bot(), &ctx()).unwrap();
    assert_eq!((book.todo("DEC-001").unwrap().done_when[0].state, status(&book, "DEC-001")), (DoneState::Proven, Status::Backlog), "the goal stays open");
    assert!(book.apply(TodoOp::SetDone { id: "DEC-001".into(), index: 9, state: DoneState::Open, proof: None }, &you(), &ctx()).is_err());
}
```

- [ ] **Step 2: Run** `cargo test -p canvas-model todos::tests::levels`. Expected: FAIL (`"… is not a todo operation"`).
- [ ] **Step 3: Implement** `people::run` with the rules above. A `Done` by a person on a goal or request stores the verdict `good` as well. The new catalog event goes last in the `todo.*` family; `upgrade_catalog` (985) leaves catalogs that already have `todo.*` alone, as documented there.
- [ ] **Step 4: Run** `cargo test -p canvas-model`. Expected: PASS.
- [ ] **Step 5: Commit** `People judge, lift, merge and postpone todos`

### Task 5: What each list holds

**Files:**
- Modify: `crates/canvas-model/src/todos.rs:971-990` (`is_ready`, `ready`), `:1007` (`group_counts`), `:1038` (`board_view`), `:1076` (`needs_you`); `ops.rs:580` (`tidy_ranks`), `:598` (`set_status`); `crates/canvas-model/src/todos/levels.rs`
- Modify: `crates/canvas-model/src/todos/export.rs` (`demo_book`, `group_summary`), `markdown.rs:236-292`, `:455-499` (level word in the `(canvas: …)` note)
- Modify: `crates/canvas-mobile/src/todos.rs:137` (`ctx`), `:225` (`overview`), `crates/canvas-core/src/tasks/layout.rs:274`
- Test: `tests/levels.rs`, `tests.rs:696`, `crates/canvas-mobile/src/todos.rs:442`

**Interfaces:**
- Produces:
  - `TodoBook::goals(&self) -> Vec<&Todo>` (open goals in the person's order), `requests(&self, goal: Option<&str>) -> Vec<&Todo>`
  - `TodoBook::intake(&self, now: u64) -> Vec<&Todo>` (proposals not postponed, oldest first)
  - `TodoBook::orphans(&self) -> Vec<&Todo>` (open steps, no parent, not archived)
  - `TodoBook::needs_you(&self, now: u64, gone: impl Fn(&str) -> bool) -> Vec<NeedsYou<'_>>` (**new first argument**)
  - `pub enum Shown { Steps, All }`, `TodoBook::board_view(&self, board: &str, shown: Shown) -> Option<BoardView<'_>>`

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn each_list_holds_its_own() {
    let mut book = book();
    add(&mut book, at(Level::Goal, "G1", None), &you()).unwrap(); // 1
    add(&mut book, at(Level::Goal, "G2", None), &you()).unwrap(); // 2
    let todo = |level, title: &str, parent| NewTodo { status: Some(Status::Todo), ..at(level, title, parent) };
    add(&mut book, todo(Level::Request, "R", Some("DEC-001")), &you()).unwrap(); // 3
    add(&mut book, todo(Level::Step, "S", Some("DEC-003")), &you()).unwrap(); // 4
    add(&mut book, todo(Level::Step, "Alone", None), &you()).unwrap(); // 5
    add(&mut book, todo(Level::Request, "Whole", None), &you()).unwrap(); // 6
    add(&mut book, at(Level::Step, "Idea", None), &agent("s1")).unwrap(); // 7
    let ids = |todos: Vec<&Todo>| todos.iter().map(|t| t.id.clone()).collect::<Vec<_>>();
    // The order of goals is the person's and survives a change of status.
    book.apply(TodoOp::Move { id: "DEC-002".into(), status: None, board: None, after: None, before: Some("DEC-001".into()), rank: None }, &you(), &ctx()).unwrap();
    book.apply(TodoOp::Move { id: "DEC-001".into(), status: Some(Status::InProgress), board: None, after: None, before: None, rank: None }, &you(), &ctx()).unwrap();
    assert_eq!(ids(book.goals()), ["DEC-002", "DEC-001"]);
    assert_eq!((ids(book.requests(Some("DEC-001"))), ids(book.requests(None))), (vec!["DEC-003".to_owned()], vec!["DEC-006".to_owned()]));
    // Ready: steps, and a request nobody split into steps. Never a goal.
    assert_eq!(ids(book.ready(None)), ["DEC-004", "DEC-005", "DEC-006"]);
    assert_eq!(ids(book.orphans()), ["DEC-005"]);
    assert_eq!(ids(book.intake(NOW)), ["DEC-007"]);
    book.apply(TodoOp::NotNow { id: "DEC-007".into(), until_ms: NOW + 10 }, &you(), &ctx()).unwrap();
    assert_eq!((ids(book.intake(NOW)).len(), ids(book.intake(NOW + 10)).len()), (0, 1));
    // A step in review is the agents' business, unless it is one to show.
    for id in ["DEC-003", "DEC-004"] {
        book.apply(TodoOp::Submit { id: id.into(), pr: None, summary: None }, &agent("s1"), &ctx()).unwrap();
    }
    let waits = |book: &TodoBook| book.needs_you(NOW, |_| false).iter().map(|n| n.todo.id.clone()).collect::<Vec<_>>();
    assert_eq!(waits(&book), ["DEC-003"]);
    book.apply(TodoOp::Update(Box::new(TodoUpdate { id: "DEC-004".into(), lane: Some(Lane::Show), ..Default::default() })), &you(), &ctx()).unwrap();
    assert_eq!(waits(&book).len(), 2);
    let cards = |shown| book.board_view("decomps", shown).unwrap().columns.iter().map(|c| c.count).sum::<usize>();
    assert!(cards(Shown::Steps) < cards(Shown::All));
    // The Markdown mirror keeps the level.
    let mut copy = TodoBook::default();
    add_board(&mut copy, "Decomps", None, None, &[]);
    copy.apply(TodoOp::Import { board: "decomps".into(), prefix: None, text: mirror_markdown(&book) }, &you(), &ctx()).unwrap();
    assert_eq!(copy.todo("DEC-003").unwrap().level, Level::Request);
}
```

- [ ] **Step 2: Run** `cargo test -p canvas-model`. Expected: FAIL.
- [ ] **Step 3: Implement.** Goals share one rank list per board: `Move` with `after`/`before` compares goals whatever their status, `set_status` keeps a goal's rank, `tidy_ranks` leaves goals out of the status columns and spreads them as a column of their own. Archived todos are in no list, count, board or `ready`; `todo()` and search still find them. `demo_book()` gets one goal, two requests and explicit steps, one step without a parent.
- [ ] **Step 4: Fix the callers.** Core passes `Shown::Steps`, the phone `Shown::All` (its screens do not change); both pass `via: Via::Window`. Update the expected counts in the two demo tests. Run `cargo test -p canvas-model -p canvas-mobile -p canvas-mock -p canvas-core`. Expected: PASS after reading each `.snap` diff (`UPDATE_SNAPSHOTS=1`).
- [ ] **Step 5: Commit** `Goals, requests, steps and proposals each have their list`

### Task 6: The archive

**Files:**
- Create: `crates/canvas-model/src/todos/upkeep.rs`
- Modify: `ops.rs:514-535` (`apply_checked`: a changed todo leaves the archive)
- Test: `tests/levels.rs`

**Interfaces:**
- Produces: `TodoBook::archive(&mut self, now: u64, days: impl Fn(&str) -> u32) -> usize` (board id → days; the number archived); `pub const ARCHIVE_DAYS: u32 = 14`.

- [ ] **Step 1: Write the failing test**

```rust
#[test]
fn quiet_steps_go_to_the_archive() {
    const DAY: u64 = 86_400_000;
    let mut book = book();
    add(&mut book, at(Level::Request, "R", None), &you()).unwrap(); // 1: a request
    for title in ["Quiet", "Claimed", "Blocked", "Parent", "Started"] {
        add(&mut book, at(Level::Step, title, None), &you()).unwrap(); // 2 to 6
    }
    add(&mut book, at(Level::Step, "Child", Some("DEC-005")), &you()).unwrap(); // 7
    book.apply(TodoOp::Claim { id: "DEC-003".into(), force: false, session: None }, &agent("s1"), &ctx()).unwrap();
    book.apply(TodoOp::Move { id: "DEC-003".into(), status: Some(Status::Todo), board: None, after: None, before: None, rank: None }, &you(), &ctx()).unwrap();
    book.apply(TodoOp::Update(Box::new(TodoUpdate { id: "DEC-004".into(), blocked: Some("waits".into()), ..Default::default() })), &you(), &ctx()).unwrap();
    book.apply(TodoOp::Move { id: "DEC-006".into(), status: Some(Status::InProgress), board: None, after: None, before: None, rank: None }, &you(), &ctx()).unwrap();
    let (rev, updated) = (book.rev, book.todo("DEC-002").unwrap().updated_ms);
    assert_eq!(book.archive(NOW + 14 * DAY - 1, |_| ARCHIVE_DAYS), 0);
    assert_eq!(book.rev, rev, "nothing to do: no new book");
    assert_eq!(book.archive(NOW + 14 * DAY, |_| ARCHIVE_DAYS), 2);
    let archived: Vec<&str> = book.todos.iter().filter(|t| t.archived_ms.is_some()).map(|t| t.id.as_str()).collect();
    assert_eq!(archived, ["DEC-002", "DEC-007"], "the parent of an open child stays");
    assert_eq!((book.rev, book.todo("DEC-002").unwrap().updated_ms), (rev + 1, updated));
    assert_eq!(book.archive(NOW + 14 * DAY, |_| ARCHIVE_DAYS), 1, "then the parent, whose child is archived");
    book.apply(TodoOp::Note { id: "DEC-002".into(), text: "Still wanted".into() }, &you(), &ctx()).unwrap();
    assert_eq!(book.todo("DEC-002").unwrap().archived_ms, None, "a change brings it back");
}
```

- [ ] **Step 2: Run** `cargo test -p canvas-model quiet_steps`. Expected: FAIL (`archive` not found).
- [ ] **Step 3: Implement.** The clock is `max(updated_ms, migration.ms)`. Level step, Backlog or Todo, no claim, no `blocked` text and no open blocker, no open child that is not archived. It is no `TodoOp`: no actor can ask for it. `rev` goes up once, only when something was archived.
- [ ] **Step 4: Run** `cargo test -p canvas-model`. Expected: PASS.
- [ ] **Step 5: Commit** `Steps nobody touched for 14 days go to the archive`

### Task 7: Migration to book version 2, with a dated copy

**Files:**
- Modify: `crates/canvas-model/src/todos.rs:39` (`VERSION = 2`), `:691-712` (version default), `ops.rs:523` (remove `next.version = VERSION`), `todos/upkeep.rs`, `todos/people.rs` (`Candidates`, `KeepSteps`)
- Create: `crates/canvas-agents/src/service/todos/migrate.rs`
- Modify: `crates/canvas-agents/src/service/todos.rs:188-216` (`Hub::open`)
- Test: `tests/levels.rs`, `tests.rs:715`, `service/todos.rs` tests

**Interfaces:**
- Consumes: `TodoBook.migration: Option<Migration>` (plan 0).
- Produces: `TodoBook::migrate(&mut self, now: u64)`; `TodoBook::candidates(&self) -> Vec<&Todo>`; `migrate::copy_and_migrate(path: &Path, bytes: &[u8], book: &mut TodoBook, now: u64) -> Result<PathBuf, String>` (the copy's path).

Settled here: a JSON book without `version` is version 1 (`#[serde(default = "first_version")]` on the field; `TodoBook::default()` stays `VERSION`). The copy is `book.v1.<YYYY-MM-DD>.json` next to the book, written durably from the original bytes **before** the change. An existing `book.v1.*.json` with the same bytes counts as the copy; if the name exists with other bytes, the ms of `now` is added to the new name. If the copy fails, the hub refuses changes (as for a newer book), shows the old book and tries again at the next open. Restore = put the copy back as `book.json` while the service is stopped; the next start migrates it again.

- [ ] **Step 1: Write the failing tests**

In `tests/levels.rs`:

```rust
#[test]
fn an_old_book_becomes_steps_and_the_person_lifts_some() {
    let mut book: TodoBook = serde_json::from_str(r#"{"boards":[{"id":"b","name":"B","prefix":"BB"}],"todos":[
        {"id":"BB-001","board":"b","title":"Old","status":"backlog","labels":["owner"],"updated_ms":5,"created_by":{"kind":"human"}},
        {"id":"BB-002","board":"b","title":"Done","status":"done","labels":["owner"]},
        {"id":"BB-003","board":"b","title":"Other","status":"todo","labels":["owner"]}]}"#).unwrap();
    assert_eq!(book.version, 1, "no version: the first one");
    let created = book.todos[0].created_by.clone();
    book.migrate(NOW);
    assert_eq!((book.version, book.todos[0].level, &book.todos[0].created_by, book.todos[0].updated_ms), (2, Level::Step, &created, 5));
    assert_eq!(book.archive(NOW + 1, |_| ARCHIVE_DAYS), 0, "the clock starts at the migration");
    assert!(book.candidates().is_empty(), "none before the person gives labels");
    let labels = TodoOp::Candidates { labels: vec!["Owner".into()] };
    assert!(book.apply(labels.clone(), &agent("s1"), &ctx()).is_err());
    book.apply(labels, &you(), &ctx()).unwrap();
    assert_eq!(book.candidates().len(), 2, "open ones only");
    book.apply(TodoOp::SetLevel { id: "BB-001".into(), level: Level::Request }, &you(), &ctx()).unwrap();
    book.apply(TodoOp::KeepSteps { ids: vec!["BB-003".into()] }, &you(), &ctx()).unwrap();
    assert!(book.candidates().is_empty());
    let once = book.clone();
    book.migrate(NOW + 9);
    assert_eq!(book, once, "a migrated book stays as it is");
}
```

In `service/todos.rs` tests:

```rust
const OLD: &str = r#"{"version":1,"boards":[{"id":"b","name":"B","prefix":"BB"}],"todos":[{"id":"BB-001","board":"b","title":"Old","status":"todo"}]}"#;

fn copies(home: &Path) -> Vec<PathBuf> {
    let dir = std::fs::read_dir(crate::todos_cli::todos_dir(home, "c1")).unwrap();
    dir.flatten().map(|f| f.path()).filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("book.v1."))).collect()
}

#[test]
fn an_old_book_is_copied_then_migrated_and_restores() {
    let home = temp_home();
    let path = crate::todos_cli::book_path(&home, "c1");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    for round in 1..=2 {
        std::fs::write(&path, OLD).unwrap(); // the second time: the copy put back
        let mut hub = Hub::default();
        hub.open(&home, "c1");
        assert_eq!((hub.book.version, hub.newer.is_none()), (2, true));
        let copies = copies(&home);
        assert_eq!(copies.len(), 1, "round {round}: the same bytes are not copied twice");
        assert_eq!(std::fs::read_to_string(&copies[0]).unwrap(), OLD);
        assert_eq!(crate::todos_cli::load(&home, "c1").version, 2, "stored at once");
    }
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn without_a_copy_the_old_book_is_not_touched() {
    let home = temp_home();
    std::fs::write(home.join("file"), "").unwrap();
    let blocked = home.join("file").join("book.json"); // a file where the folder should be: the copy cannot be written
    let mut book: TodoBook = serde_json::from_str(OLD).unwrap();
    assert!(migrate::copy_and_migrate(&blocked, OLD.as_bytes(), &mut book, NOW).is_err());
    assert_eq!(book.version, 1);
    let _ = std::fs::remove_dir_all(home);
}
```

- [ ] **Step 2: Run** `cargo test -p canvas-model an_old_book` and `cargo test -p canvas-agents service::todos`. Expected: FAIL.
- [ ] **Step 3: Implement.** Labels match in any case; `Candidates` replaces the earlier list and `decided` becomes true when the list is empty. `Hub::open` reads the bytes once and gives them to `copy_and_migrate` when `book.version < todos::VERSION` (not for a missing file or a newer book); the hub stores the result through `save` and `write_durable` (255). On a failed copy `self.newer = Some(why)`. Dates: UTC, with `date(ms)` (`ops.rs:500`; make it `pub` and re-export it from `todos`). Change the test at `tests.rs:715`: a JSON book without a version reads as 1. The damaged-book test (980) writes `{"boards": []}`: it now migrates.
- [ ] **Step 4: Run** `cargo test -p canvas-model -p canvas-agents`. Expected: PASS, with the existing "written by a newer atelier" test unchanged (it is what stops an older service).
- [ ] **Step 5: Commit** `Old todo books are copied, then get levels (book version 2)`

### Task 8: The service says where an operation came from and what is true

**Files:**
- Modify: `crates/canvas-agents/src/service/todos.rs:350` (`append_log`), `:409` (`Run`), `:417-470` (`apply`), `:511` (`serve_held`), `:543` (`request`), `:566` (`window_op`), `:579` (`action`)
- Modify: `crates/canvas-agents/src/service/prs.rs` (next to `ended`, 136), `crates/canvas-model/src/todos/rules.rs`
- Modify: `crates/canvas-core/src/tasks/book.rs:146-158`, `crates/canvas-mobile/src/todos.rs:137` (say `via: Via::Window`)
- Test: `service/todos.rs` tests

**Interfaces:**
- Consumes: `Via`, `Facts` (Tasks 1, 3).
- Produces: `Run { now, hop, live, via: Via, facts: Facts }`; `prs::facts(shared: &Shared, routing: &Routing) -> (BTreeSet<String>, BTreeSet<String>)` (merged, not merged); request data `"via": {"as_me": bool, "cwd": text, "terminal": bool}` written by the CLI (Task 10); `log.jsonl` lines gain `"via"`.

Settled here: `via` is `Window` for `window_op`, `Command { as_me }` for every inbox request (a missing `via` = `as_me: false`), `Service` for the service's own changes. With `Command { as_me: false }` and no session and no bot name: a goal or request is added as Proposed; and accept, decline, delete, verdict, set level, close, merge, not now on a **goal, request or proposal** are refused with `"… is the owner's: say so with --as-me, or use the Tasks screen"`. Steps stay as they are for such a command. `as_me` together with a session or a bot name is refused. `--as-me` is a declaration, not a lock: a process of the same user can lie, so the log line keeps it.

- [ ] **Step 1: Write the failing tests**

```rust
fn unnamed(op: serde_json::Value, id: &str, as_me: Option<bool>) -> Event {
    let mut event = request("", op, id);
    if let Some(as_me) = as_me {
        event.data["via"] = serde_json::json!({"as_me": as_me, "cwd": "/work", "terminal": false});
    }
    event
}

#[test]
fn a_command_without_a_name_is_not_the_owner() {
    let (home, routing, mut hub) = (temp_home(), routing(), Hub::default());
    let mut n = 0;
    let mut ask = |op: serde_json::Value, as_me| {
        n += 1;
        serve(&mut hub, &home, &routing, &unnamed(op, &format!("r{n}"), as_me), None, NOW).0
    };
    let add = |title: &str| serde_json::json!({"op": "add", "board": "Board", "title": title, "level": "request"});
    assert!(ask(serde_json::json!({"op": "add_board", "name": "Board", "prefix": "BRD"}), None).ok);
    for as_me in [None, Some(false)] {
        assert!(ask(add("Quiet"), as_me).ok);
    }
    assert!(ask(add("Mine"), Some(true)).ok);
    for op in [serde_json::json!({"op": "accept", "id": "BRD-001"}), serde_json::json!({"op": "set_level", "id": "BRD-001", "level": "step"}), serde_json::json!({"op": "verdict", "id": "BRD-003", "verdict": "good"}), serde_json::json!({"op": "done", "id": "BRD-003"})] {
        let answer = ask(op.clone(), None);
        assert!(!answer.ok && answer.message.contains("--as-me"), "{op}: {}", answer.message);
    }
    let statuses: Vec<Status> = hub.book.todos.iter().map(|t| t.status).collect();
    assert_eq!(statuses, [Status::Proposed, Status::Proposed, Status::Backlog]);
    assert_eq!(log_lines(&home).last().unwrap()["via"]["as_me"], false);
    let mut lie = request("s1", add("Lie"), "r99");
    lie.data["via"] = serde_json::json!({"as_me": true});
    assert!(!serve(&mut hub, &home, &routing, &lie, None, NOW).0.ok, "a session is never the owner");
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn a_file_is_looked_at_on_the_services_machine() {
    let home = temp_home();
    std::fs::write(home.join("a.txt"), "x").unwrap();
    let there = home.join("a.txt").display().to_string();
    let not = home.join("b.txt").display().to_string();
    let facts = file_facts([there.as_str(), not.as_str(), "relative.txt"].into_iter(), false);
    assert_eq!((facts.get(&there), facts.get(&not), facts.get("relative.txt")), (Some(&true), Some(&false), None));
    assert!(file_facts([there.as_str()].into_iter(), true).is_empty(), "a VM's files are not on this machine");
    let _ = std::fs::remove_dir_all(home);
}
```

- [ ] **Step 2: Run** `cargo test -p canvas-agents service::todos`. Expected: FAIL.
- [ ] **Step 3: Implement** `file_facts<'a>(targets: impl Iterator<Item = &'a str>, vm: bool) -> BTreeMap<String, bool>` and collect the facts for the proofs of the one operation only, before the hub's lock is taken (a slow network drive must not hold the book). `vm` = `shared.docs.placement_of(source).is_some_and(|p| p.is_vm())` (as in `service/mod.rs:587`). Relative paths are made absolute by the CLI, so a relative one is unchecked. The refusal for a command without a name lives in `rules::may`, so the model tests can reach it.
- [ ] **Step 4: Run** `cargo test -p canvas-agents -p canvas-model -p canvas-core -p canvas-mobile`. Expected: PASS. Existing tests that act through `Caller::default()` or an empty source on steps stay green.
- [ ] **Step 5: Commit** `The service records where a todo change came from and checks its proof`

### Task 9: Merge check and daily upkeep

**Files:**
- Create: `crates/canvas-agents/src/service/todos/upkeep.rs`
- Modify: `crates/canvas-agents/src/service/todos.rs:611-650` (`finish_merged`, `merged`), `crates/canvas-agents/src/service/passive.rs:1060` (one call next to `prs::tick`), `crates/canvas-agents/src/service/mod.rs:353`, `:455` (one field `todo_upkeep`)
- Modify: `crates/canvas-model/src/todos/ops.rs:538` (`todos_for_pr`)
- Test: `service/todos.rs:844`, tests in `upkeep.rs`

**Interfaces:**
- Consumes: `prs::poll(&PrRef) -> Result<Poll, PollError>` (548), `prs::facts`, `TodoBook::archive`.
- Produces:
  - `pub(super) type Probe = dyn Fn(&PrRef) -> Result<PrState, PollError> + Send + Sync`
  - `#[derive(Default)] pub(super) struct Upkeep { … }` with `fn due(&mut self, book: &TodoBook, known: &(BTreeSet<String>, BTreeSet<String>), now: u64) -> Vec<PrRef>` `fn answered(&mut self, pr: &PrRef, state: &Result<PrState, PollError>, now: u64)` and `fn archive_due(&mut self, now: u64) -> bool` (true once a day)
  - `pub(super) fn tick(shared: &Shared, routing: &Routing, now: u64) -> Vec<Event>`
  - `pub(super) fn archive_pass(hub: &mut Hub, home: &Path, now: u64, days: &dyn Fn(&str) -> u32) -> Option<String>` (the log line). Plan 2 passes the `archive_days` of a factory file; until then `|_| ARCHIVE_DAYS`.

Settled here: a merge closes a **step** (In progress or In review) with a verified `pr` proof, checked by "Atelier". A **goal or request** gets the proof and moves to In review; when it is there already only the proof is added; the same event again changes nothing and sends no event. `tick` first uses what the PR monitor knows, then asks the host for steps in review with an unknown pull request: at most 5 a minute, on one thread, never under a lock; not merged → again after 6 hours; an error → after 1, 2, 4 … hours, at most 24; `Unavailable` (no `gh`, not signed in) stops the pass for an hour. At most 20 todos change in one pass, so old books drain in small batches.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn a_merge_closes_the_step_and_shows_the_request() {
    // A request and a step of it, both In review, both linked to PR 4.
    let (home, routing, mut hub) = in_review(&[Level::Request, Level::Step], "https://github.com/o/r/pull/4");
    let event = Event { kind: "pr.merged".into(), data: serde_json::json!({"url": "https://github.com/o/r/pull/4"}), ..Default::default() };
    let events = finish_merged(&mut hub, &home, &routing, &event, NOW);
    let of = |hub: &Hub, i: usize| (hub.book.todos[i].status, hub.book.todos[i].proof.iter().filter(|p| p.checked()).count());
    assert_eq!((of(&hub, 0), of(&hub, 1)), ((Status::InReview, 1), (Status::Done, 1)));
    assert_eq!(events.iter().filter(|e| e.kind == "todo.done").count(), 1);
    let rev = hub.book.rev;
    assert!(finish_merged(&mut hub, &home, &routing, &event, NOW + 1).is_empty(), "the same merge again");
    assert_eq!(hub.book.rev, rev);
    let _ = std::fs::remove_dir_all(home);
}

#[test]
fn old_steps_in_review_are_asked_about_slowly() {
    let mut book = TodoBook::default();
    // 12 steps in review, PR 1 to 12, applied as a person with links.
    fill_in_review(&mut book, 12);
    let (mut upkeep, none) = (Upkeep::default(), Default::default());
    let first = upkeep.due(&book, &none, NOW);
    assert_eq!(first.len(), 5);
    assert!(upkeep.due(&book, &none, NOW + 1_000).is_empty(), "5 a minute");
    for pr in &first {
        upkeep.answered(pr, &Ok(PrState::Active), NOW);
    }
    let second = upkeep.due(&book, &none, NOW + 60_000);
    assert!(second.len() == 5 && second.iter().all(|pr| !first.contains(pr)));
    upkeep.answered(&second[0], &Err(PollError::Unavailable("not signed in".into())), NOW + 60_000);
    assert!(upkeep.due(&book, &none, NOW + 120_000).is_empty(), "no gh: an hour of rest");
    assert_eq!(upkeep.due(&book, &none, NOW + 60_000 + 3_600_000).len(), 5);
}

#[test]
fn the_archive_runs_once_a_day_with_one_log_line() {
    let (home, _, mut hub) = in_review(&[Level::Step], "https://github.com/o/r/pull/4");
    hub.book.todos[0].status = Status::Todo;
    let later = NOW + 15 * 86_400_000;
    let mut upkeep = Upkeep::default();
    assert!(upkeep.archive_due(later));
    assert_eq!(archive_pass(&mut hub, &home, later, &|_| 14).as_deref(), Some("1 step nobody touched for 14 days went to the archive"));
    assert!(!upkeep.archive_due(later + 3_600_000));
    assert_eq!(archive_pass(&mut hub, &home, later, &|_| 14), None, "after a restart on the same day: nothing to say");
    let _ = std::fs::remove_dir_all(home);
}
```

`in_review(levels, pr) -> (PathBuf, Routing, Hub)` and `fill_in_review(book, n)` are test helpers built with `AddBoard`, `Add`, `Submit` through `apply`.

- [ ] **Step 2: Run** `cargo test -p canvas-agents service::todos`. Expected: FAIL.
- [ ] **Step 3: Implement.** `finish_merged` applies `Done { proof }` to steps and `AddProof` plus `Submit` to goals and requests, with `via: Via::Service` and the key in `facts.merged`. `todos_for_pr` still returns todos In progress and In review only, and now matches `pr` proofs as well as links. `archive_pass` stores the book through `Hub::save`, writes the line to `log.jsonl` and the service log, and does nothing while `newer` or `unreadable` is set. `tick` runs with no client connected and starts no agent.
- [ ] **Step 4: Run** `cargo test -p canvas-agents`. Expected: PASS, no `gh` started.
- [ ] **Step 5: Commit** `Merged pull requests close steps and bring requests to review; quiet steps are archived daily`

### Task 10: The command, its skill and `prime`

**Files:**
- Modify: `crates/canvas-agents/src/todos_cli.rs:32-65` (`SKILL`), `:67-95` (`USAGE`), `:125` (`Caller`), `:406` (`line`), `:443` (`todo_json`), `:462` (`policy_words`), `:469` (`prime`), `:593` (`list`), `:637` (`show`), `:761` (`send`), `:783-1059` (`write`)
- Modify: `src/main.rs:223-251` (usage), `:367` (add `"--as-me"` and `"--archived"` to the flags without a value)
- Test: `todos_cli.rs` tests 1128, 1210, 1294

**Interfaces:**
- Consumes: Tasks 1 to 8.
- Produces (command line, used by plan 2's prompts and plan 4's sources):

```text
atelier todo add TITLE --type T [--level goal|request|step] [--parent ID] [--requested-by NAME --source KIND --link URL --words TEXT]
                 [--done-when TEXT]… [--round ID] [--lane do|show|ask] [--try-it TEXT] [--as-me] …
atelier todo update ID [--parent ID] [--lane L] [--try-it TEXT] [--round ID] [--done-when TEXT]… …
atelier todo done ID [--proof KIND:TARGET]… [--note TEXT]     atelier todo proof ID KIND:TARGET
atelier todo cancel ID --reason TEXT                          atelier todo verdict ID good|not-right [--comment TEXT] [--as-me]
atelier todo level ID goal|request|step [--as-me]             atelier todo merge ID --into ID [--as-me]
atelier todo later ID [--days N] [--as-me]                    atelier todo line ID N open|partly|proven [--proof KIND:TARGET]
atelier todo list [--level L] [--archived]
```

- [ ] **Step 1: Write the failing test** (it uses the existing helpers `home`, `agent`, `run`, `posted`)

```rust
#[test]
fn levels_proof_and_as_me_travel() {
    let home = home();
    let (you, me) = (Caller::default(), agent("s1"));
    let one = |words: &[&str], options: &[(&str, &str)], flag_names: &[&str], caller: &Caller| -> Event {
        run(&home, words, options, flag_names, caller).unwrap();
        posted(&home).remove(0)
    };
    let asked = one(&["add", "Blue"], &[("type", "feature"), ("level", "request"), ("requested-by", "Sam"), ("source", "chat"), ("link", "https://chat.example/1"), ("words", "Make it blue")], &[], &me);
    let TodoOp::Add(new) = serde_json::from_value(asked.data.clone()).unwrap() else { panic!() };
    assert_eq!((new.level, new.requested_by.unwrap().words.as_str()), (Some(Level::Request), "Make it blue"));
    assert_eq!(asked.data["via"]["as_me"], false);
    let mine = one(&["verdict", "DEC-1", "not-right"], &[("comment", "Too dark")], &["as-me"], &you);
    assert_eq!(mine.data["via"]["as_me"], true);
    assert!(matches!(serde_json::from_value(mine.data).unwrap(), TodoOp::Verdict { verdict: VerdictKind::NotRight, .. }));
    assert!(run(&home, &["add", "X"], &[("type", "bug")], &["as-me"], &me).unwrap_err().to_string().contains("--as-me"));
    let done = one(&["done", "DEC-1"], &[("proof", "test:cargo test"), ("proof", "https://github.com/o/r/pull/4")], &[], &me);
    assert!(matches!(serde_json::from_value(done.data).unwrap(), TodoOp::Done { proof, .. } if proof.len() == 2 && proof[1].kind == "pr"));
    let file = one(&["proof", "DEC-1", "file:out.png"], &[], &[], &me);
    assert!(matches!(serde_json::from_value(file.data).unwrap(), TodoOp::AddProof { proof, .. } if Path::new(&proof.target).is_absolute()));
    for (words, options) in [(&["add", "X"][..], &[("type", "bug"), ("requested-by", "Sam")][..]), (&["cancel", "DEC-1"], &[]), (&["done", "DEC-1"], &[])] {
        assert!(run(&home, words, options, &[], &me).is_err(), "{words:?} says what is missing before it asks the service");
    }
    assert!(posted(&home).is_empty());
    let prime = run(&home, &["prime"], &[], &[], &me).unwrap();
    assert!(prime.contains("--proof") && prime.contains("--parent") && !prime.contains("may close"));
    let _ = std::fs::remove_dir_all(home);
}
```

- [ ] **Step 2: Run** `cargo test -p canvas-agents todos_cli`. Expected: FAIL (unknown options).
- [ ] **Step 3: Implement.** `send` adds `via` with the working folder and `std::io::IsTerminal` of standard input. A `file` proof is made absolute with the command's folder, as `link --note` does. `prime` shows the goals and requests of the caller's boards first, then ready steps, then the rules in five lines: steps need a parent; close with proof; cancel with a reason; goals and requests are the owner's (submit them); record a person's words with `--requested-by` and `--link`. `show` prints level, chain (`goal DEC-001 > request DEC-002`), who asked and who recorded it, done lines with `[ ]`, `[~]`, `[x]`, proofs with `checked` or `not checked by Atelier`, `try it`. A board policy line no longer says who may close.
- [ ] **Step 4: Run** `cargo test -p canvas-agents todos_cli`, then `cargo run -- todo list --archived` with `ATELIER_HOME` on a temp folder (the flag takes no value; reads need no service). Expected: PASS and "No todos".
- [ ] **Step 5: Commit** `atelier todo: levels, proof, verdicts and --as-me`

### Task 11: Goal, round and loop on notes and reports

**Files:**
- Modify: `crates/canvas-model/src/notebook.rs:210` (`Provenance`), `:264-300` (`classify`); `crates/canvas-model/src/reports.rs:87` (`Submission`), `:120` (`Report`)
- Modify: `crates/canvas-agents/src/notes_cli.rs:87` (`USAGE`), `:95` (`Caller`), `:186` (options), `:245` (`new_note`); `crates/canvas-agents/src/reports.rs:403` (`stored_report`), `:446` (`file_report`), `:476` (`PublishArgs`), `:553` (`Identity`), `:572` (`publish`), `:680` (`notice`); `src/main.rs:682-698`
- Create: `crates/canvas-agents/src/work_context.rs`
- Test: in the three files

**Interfaces:**
- Consumes: `TodoBook::goal_of`, `claimed_by_session`; `WorkRefs { goal, round, loop_id }` (plan 0).
- Produces: `work_context::resolve(home: &Path, given: WorkRefs, env: &dyn Fn(&str) -> Option<String>) -> WorkRefs`; front matter keys `goal`, `round`, `loop` (HTML: `canvas-goal`, …).

Order for each value: the option (`--goal`, `--round`, `--loop`; `none` = leave it empty); then the step named by `ATELIER_STEP` (its goal and its `round`) and `ATELIER_LOOP`; then the newest step that `ATELIER_SESSION` claimed. No book or an unknown id gives nothing: a note is never refused for this.

- [ ] **Step 1: Write the failing test** in `work_context.rs`

```rust
#[test]
fn a_note_gets_the_goal_of_its_step() {
    // The stored book: goal BRD-001 > request BRD-002 (round "r7") > step BRD-003, claimed by s1.
    let home = home_with_chain();
    let env = |pairs: &'static [(&'static str, &'static str)]| move |k: &str| pairs.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string());
    let refs = |goal: &str, round: &str, loop_id: &str| WorkRefs { goal: goal.into(), round: round.into(), loop_id: loop_id.into() };
    let none = WorkRefs::default;
    assert_eq!(resolve(&home, none(), &env(&[("ATELIER_STEP", "BRD-003"), ("ATELIER_LOOP", "tests")])), refs("BRD-001", "r7", "tests"));
    assert_eq!(resolve(&home, none(), &env(&[("ATELIER_SESSION", "s1")])), refs("BRD-001", "r7", ""));
    assert_eq!(resolve(&home, refs("BRD-009", "", ""), &env(&[("ATELIER_STEP", "BRD-003")])).goal, "BRD-009");
    assert_eq!(resolve(&home, refs("none", "none", ""), &env(&[("ATELIER_STEP", "BRD-003")])), none());
    assert_eq!(resolve(&home, none(), &env(&[("ATELIER_STEP", "BRD-099")])), none());
    assert_eq!(resolve(&home.join("nowhere"), none(), &env(&[("ATELIER_STEP", "BRD-003")])), none());
    let _ = std::fs::remove_dir_all(home);
}
```

In `notes_cli.rs`: `note new` with `--goal BRD-001 --loop tests` writes `goal: BRD-001` and `loop: tests` into Markdown and `<meta name="canvas-goal" content="BRD-001">` into HTML, and `classify` reads both back into `Provenance.work`. In `reports.rs`: a submission without the keys still validates (an older command), one with them reaches `Report` and the filed copy's front matter; an id longer than 120 characters or with a line break is refused.

- [ ] **Step 2: Run** `cargo test -p canvas-agents work_context`. Expected: FAIL.
- [ ] **Step 3: Implement.** The round of a step is its own `round`, else its nearest ancestor's. In a VM session the values go with the queued note as text. `SUBMISSION_VERSION` stays.
- [ ] **Step 4: Run** `cargo test -p canvas-model -p canvas-agents`. Expected: PASS.
- [ ] **Step 5: Commit** `Notes and reports carry their goal, round and loop`

### Task 12: Four views in Tasks; Agents is today's board

**Files:**
- Create: `crates/canvas-core/src/tasks/views.rs`, `crates/canvas-core/src/tasks/tests/views.rs`
- Modify: `crates/canvas-core/src/tasks/mod.rs:59-143` (`State`), `:146` (`Action`), `:297` (`draw_main`), `:335-388` (`on_key`, `on_mouse`, `board_at`, `scroll`), `flows.rs:40`, `:144-166` (`show_todo`, `show_board`), `:245-268` (menu item "Agents may close todos" goes), `detail.rs:193-196` (its text goes), `:236-296`, `canvas.rs:34` (`filter`), `:124` (`draw`), `:661`, `layout.rs:92` (`Filter`), `side.rs:46`, `:265`, `forms.rs:154-190`, `:444`, `book.rs:278`
- Modify: `crates/canvas-gui/src/shell.rs:1551` (test hook `"tasks"` gains `"view"`), `crates/canvas-core/tests/view_snapshots.rs:466-609`

**Interfaces:**
- Consumes: Task 5's lists; `Snapshot.todos.version`.
- Produces: `#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)] pub enum View { #[default] People, Agents, Intake, Sources }`; `State.view: View`; `Action::Show(View)`, `Action::Orphans(bool)`; `views::for_todo(book: &TodoBook, id: &str) -> View`; each view file has `draw(app, buf, area)`, `key(app, key) -> bool`, `scroll(app, rows: i32)`.

Behaviour: a one-row tab bar on top of the main area: `1 People 4 · 2 Agents 31 · 3 Intake 2 · 4 Sources`; the active one is bold and underlined, so no colour is needed. Keys `1` to `4` when the main area has the focus. `show_todo`: Proposed → Intake, goal or request → People, step → Agents. Boards, group chips and a session badge → Agents. The Agents tab bar ends with `N steps have no parent · Show` (then `· All`). `N` makes a step on Agents (`level` in the form), a request on People. A book of version 1 (older service) shows no tab bar and the board as before. Under 60 columns the tabs shorten to `1 People`, `2`, `3`, `4`.

- [ ] **Step 1: Write the failing tests** in `tests/views.rs` (helper `text(&Buffer) -> String` as the other tests read a screen)

```rust
#[test]
fn tasks_opens_on_people_and_keys_switch() {
    let mut rig = served();
    assert_eq!(rig.app.tasks.view, View::People);
    for (key, view) in [('2', View::Agents), ('3', View::Intake), ('4', View::Sources), ('1', View::People)] {
        press(&mut rig.app, key);
        render(&mut rig.app, W, 50);
        assert_eq!(rig.app.tasks.view, view);
    }
    assert!(rig.sent.try_recv().is_err(), "looking changes nothing");
}

#[test]
fn a_todo_opens_where_it_lives() {
    let mut rig = served();
    let book = rig.app.bus.todos.clone().unwrap();
    let find = |f: &dyn Fn(&Todo) -> bool| book.todos.iter().find(|t| f(t)).unwrap().id.clone();
    for (id, view) in [
        (find(&|t| t.level == Level::Goal), View::People),
        (find(&|t| t.level == Level::Step && t.status == Status::Todo), View::Agents),
        (find(&|t| t.status == Status::Proposed), View::Intake),
    ] {
        rig.app.navigate(Space::Tasks, NavTarget::Todo(id.clone()));
        assert_eq!((rig.app.tasks.view, rig.app.tasks.selected.as_deref()), (view, Some(id.as_str())));
    }
}

#[test]
fn the_board_shows_steps_and_finds_those_without_a_parent() {
    let mut rig = served();
    run(&mut rig.app, Action::Show(View::Agents));
    render(&mut rig.app, W, 50);
    let book = rig.app.bus.todos.clone().unwrap();
    let request = book.todos.iter().find(|t| t.level == Level::Request).unwrap();
    assert!(rig.app.tasks.scene.card(&request.id).is_none());
    let orphan = book.orphans()[0].id.clone();
    run(&mut rig.app, Action::Orphans(true));
    render(&mut rig.app, W, 50);
    assert!(rig.app.tasks.scene.card(&orphan).is_some());
    let area = rig.app.layout.canvas;
    assert!(board_at(&rig.app, area.x + 5, area.y + 5));
    run(&mut rig.app, Action::Show(View::People));
    assert!(!board_at(&rig.app, area.x + 5, area.y + 5), "a trackpad scrolls a list, it does not pan the hidden board");
}

#[test]
fn an_older_service_keeps_the_old_screen() {
    let mut rig = served();
    rig.app.bus.todos.as_mut().unwrap().version = 1;
    let shown = text(&render(&mut rig.app, W, 50));
    assert!(!shown.contains("1 People") && !rig.app.tasks.scene.cards.is_empty());
}
```

(`run` is `tasks::run`; `press` is a small test helper over `on_key`. Tasks 13 and 14 also use the helpers `with_book(TodoBook) -> Rig`, `select(app, title)`, `submit_prompt`, `submit_form`, `finish_dialog`, and `sent_ops(&Rig) -> Vec<TodoOp>`, which drains the operations sent since the last call.)

- [ ] **Step 2: Run** `cargo test -p canvas-core tasks`. Expected: FAIL.
- [ ] **Step 3: Implement.** Existing board tests and snapshots call a new helper `agents_view(&mut Rig)`; `book_with` and `spaces_book` add `level: Some(Level::Step)`. `canvas.rs` measures from the area below the tab bar (`State.body_rect`), not `layout.canvas`, at 543, 554 and in `draw`. The hidden board is not laid out while another view shows. `gesture.rs` does not change: it asks `board_at` and `scroll`.
- [ ] **Step 4: Run** `cargo test -p canvas-core -p canvas-gui`; `UPDATE_SNAPSHOTS=1` for the changed `tasks_*` snapshots and read each diff. Expected: PASS.
- [ ] **Step 5: Commit** `Tasks has four views; the board is one key away`

### Task 13: People

**Files:**
- Create: `crates/canvas-core/src/tasks/people.rs`
- Modify: `crates/canvas-core/src/tasks/detail.rs:236-330`, `forms.rs:22` (`Ask`), `:154`, `flows.rs:174` (`todo_menu`), `mod.rs:146` (`Action`)
- Test: `tests/views.rs`, `crates/canvas-core/tests/view_snapshots.rs`

**Interfaces:**
- Consumes: `TodoBook::{goals, requests}`, `TodoOp::{Verdict, Move, Update, SetLevel}`; `Snapshot.rounds: Vec<RoundSummary>` (plan 0; filled by plan 2).
- Produces: `people::rows(book: &TodoBook, rounds: &[RoundSummary]) -> Vec<Row>` with `enum Row { Round { id, label, open: usize }, Goal(String), NoGoal, Request(String), Done { count: usize, open: bool } }`; `Ask::NotRight(String)`; `Action::{Accept(String), NotRight(String), ChangeGoal(String), NewRequest(Option<String>), NewGoal}`.

Layout, top to bottom: open rounds (at most two; label from the summary, else `Round <id>`) with their requests; goals in the person's order, each with its done lines counted (`2 of 5 proven`) and its requests; `No goal`; `Done (12)` closed. A request row: state glyph and word (`○ asked`, `◐ in work 2/5`, `◆ look at it`, `✓ done`), title, who asked, and `recorded by <agent>` when a non-person wrote it. The open item is in the right pane: words and source link, `Try it: …`, chain, steps with counts, proofs with `checked by Atelier` or `not checked by Atelier`, last verdict; buttons `Accept as done`, `Not right…`, `Change goal…`. Keys: arrows, Enter opens, `A` accepts, `X` not right, `G` new goal, `N` new request, Shift+Up/Down moves a goal.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn people_lists_rounds_goals_and_requests() {
    // goal G > R1; R2 has no goal; R3 is in round r1; a step, a proposal and an archived todo stay out.
    let book = people_book();
    let rounds = [RoundSummary { id: "r1".into(), label: "Review 7".into(), ..Default::default() }];
    let rows = people::rows(&book, &rounds);
    let id = |title: &str| book.todos.iter().find(|t| t.title == title).unwrap().id.clone();
    assert_eq!(rows, [
        people::Row::Round { id: "r1".into(), label: "Review 7".into(), open: 1 }, people::Row::Request(id("R3")),
        people::Row::Goal(id("G")), people::Row::Request(id("R1")),
        people::Row::NoGoal, people::Row::Request(id("R2")),
    ]);
    assert_eq!(people::rows(&TodoBook::default(), &[]), []);
}

#[test]
fn accept_and_not_right_send_a_verdict() {
    let mut rig = with_book(people_book());
    select(&mut rig.app, "R1");
    press(&mut rig.app, 'x');
    submit_prompt(&mut rig.app, "  ");
    assert!(sent_ops(&rig).is_empty(), "it asks what is not right");
    submit_prompt(&mut rig.app, "Too dark");
    assert!(matches!(&sent_ops(&rig)[..], [TodoOp::Verdict { verdict: VerdictKind::NotRight, comment: Some(c), .. }] if c == "Too dark"));
    press(&mut rig.app, 'a');
    assert!(matches!(&sent_ops(&rig)[..], [TodoOp::Verdict { verdict: VerdictKind::Good, .. }]));
}

#[test]
fn a_new_todo_here_is_a_request_under_the_goal() {
    let mut rig = with_book(people_book());
    select(&mut rig.app, "G");
    press(&mut rig.app, 'n');
    submit_form(&mut rig.app, "Faster");
    assert!(matches!(&sent_ops(&rig)[..], [TodoOp::Add(new)] if new.level == Some(Level::Request) && new.parent.is_some()));
}

#[test]
fn an_agents_words_are_marked() {
    let mut rig = with_book(people_book()); // R2 was recorded by an agent for "Sam"
    let shown = text(&render(&mut rig.app, 120, 40));
    assert!(shown.contains("Sam") && shown.contains("recorded by"));
    assert!(text(&render(&mut rig.app, 60, 20)).contains("R1"), "narrow: titles stay readable");
}
```

- [ ] **Step 2: Run** `cargo test -p canvas-core tasks::tests::views`. Expected: FAIL.
- [ ] **Step 3: Implement.** The list scrolls with wheel, trackpad (`views::scroll`) and keys; the selected row is marked by `▸` as well as by its background. Empty view: `Nothing asked yet. N: a request, G: a goal.` with both buttons. The left sidebar shows needs-you first, as today, with Intake rows leading to Intake. The new-todo form shows the level as a word (`Request in “Fast”`).
- [ ] **Step 4: Run** the tests, add the snapshots `tasks_people_demo` and `tasks_people_narrow`, read them. Expected: PASS.
- [ ] **Step 5: Commit** `Tasks opens on what people asked for`

### Task 14: Intake and Sources

**Files:**
- Create: `crates/canvas-core/src/tasks/intake.rs`, `crates/canvas-core/src/tasks/sources.rs`
- Modify: `crates/canvas-core/src/tasks/forms.rs:22`, `flows.rs`, `mod.rs:146`
- Test: `tests/views.rs`

**Interfaces:**
- Consumes: `TodoBook::{intake, candidates}`, `TodoOp::{Accept, Merge, NotNow, Decline, Candidates, SetLevel, KeepSteps}`; `Snapshot.sources: Option<Vec<SourceSummary>>` (plan 0; filled by plan 4).
- Produces: `Action::{MergeInto(String), NotNow(String), PickLabels, KeepAsSteps(Vec<String>)}`; `sources::draw` (plan 4 adds its buttons there); `intake::NOT_NOW_DAYS: u64 = 7`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn intake_answers_a_proposal_in_four_ways() {
    for (key, check) in [
        ('a', (|op| matches!(op, TodoOp::Accept { .. })) as fn(&TodoOp) -> bool),
        ('l', |op| matches!(op, TodoOp::NotNow { .. })),
        ('d', |op| matches!(op, TodoOp::Decline { .. })),
        ('m', |op| matches!(op, TodoOp::Merge { .. })),
    ] {
        let mut rig = with_book(people_book()); // one proposal, "Idea"
        run(&mut rig.app, Action::Show(View::Intake));
        select(&mut rig.app, "Idea");
        press(&mut rig.app, key);
        finish_dialog(&mut rig.app); // decline: a reason; merge: the first request in the list
        let ops = sent_ops(&rig);
        assert!(ops.len() == 1 && check(&ops[0]), "{key}: {ops:?}");
        assert!(!text(&render(&mut rig.app, W, 40)).contains("Idea"), "{key}: it leaves the list");
    }
}

#[test]
fn an_old_books_steps_are_lifted_from_one_list() {
    let mut book = people_book();
    book.migration = Some(Migration { ms: 1, ..Default::default() });
    let mut rig = with_book(book);
    run(&mut rig.app, Action::Show(View::Intake));
    assert!(text(&render(&mut rig.app, W, 40)).contains("Which old todos are yours?"));
    run(&mut rig.app, Action::Op(Box::new(TodoOp::Candidates { labels: vec!["owner".into()] })));
    let shown = text(&render(&mut rig.app, W, 40));
    assert!(shown.contains("Lift to request") && shown.contains("Leave all as steps"));
}

#[test]
fn sources_says_what_is_connected() {
    let mut rig = with_book(people_book());
    run(&mut rig.app, Action::Show(View::Sources));
    assert!(text(&render(&mut rig.app, W, 40)).contains("No source is connected"));
    rig.app.bus.sources = Some(vec![SourceSummary { id: "s".into(), name: "Team chat".into(), kind: "chat".into(), state: SourceState::Failed, error: "not signed in".into(), ..Default::default() }]);
    let shown = text(&render(&mut rig.app, W, 40));
    assert!(shown.contains("! failed") && shown.contains("not signed in"), "a word and a glyph, not only a colour");
}
```

- [ ] **Step 2: Run** `cargo test -p canvas-core tasks::tests::views`. Expected: FAIL.
- [ ] **Step 3: Implement.** An Intake row: level word, title, who proposed or asked, why, age, link. Accept keeps the level shown; a picker changes it first (`Accept as request`, `Accept as step`). Accepting a step without a parent asks for one and allows none. Merge lists open goals and requests, filtered while you type. The migration block shows only while `migration` is set and not `decided`; its first row `Which old todos are yours?` picks labels from those in the book, or `None of them` (sends `Candidates { labels: [] }`). Sources is read only here.
- [ ] **Step 4: Run** the tests, add the snapshots `tasks_intake_demo` and `tasks_sources_empty`, read them. Expected: PASS.
- [ ] **Step 5: Commit** `Intake answers proposals; Sources shows connected boards`

### Task 15: Docs, selftest, parity, goldens

**Files:**
- Modify: `README.md:439-442`, `:520-522`, `:1110-1160`; `docs/NOTEBOOK-TASKS.md` 3.1 to 3.4; `docs/BACKEND.md:420-490`; `docs/PARITY.md` (rows 48b, 49, 50, T3; new row 65); `src/parity_spaces.rs:238`, `:340`, `:464`, `:502`, `:543`; `src/selftest_spaces.rs:113`, `:213`, `:238`, `:266`; `src/golden.rs:711-717`; `src/vm_probe.rs:378-388`

- [ ] **Step 1: Write the failing checks.** `src/selftest_spaces.rs::todo_cli_steps`: with a temp home, `todo add --level request` without `--as-me` answers "proposal"; with `--as-me` it is in the People view on screen; an automation name closing it is refused; `done` on a step with `--proof test:x` closes it. `src/parity_spaces.rs`: new `people_check` for row 65 (both clients: open Tasks, see the request, press `X`, type a comment, read the verdict back from the stored book; then the same with `--remote loopback` in `remote_check`).
- [ ] **Step 2: Run** `cargo run -- selftest` and `cargo run -- selftest --client gui --parity`. Expected: the new steps FAIL only if a client misses a part; the old Tasks rows FAIL because they open on People.
- [ ] **Step 3: Adapt.** Old Tasks rows press `2` first. The `tasks-board` golden opens Agents; add the golden `tasks-people`. After `--client gui --golden --update`, look at each picture.
- [ ] **Step 4: Write the docs.** README: the four views, the rule table of spec section 3, migration (the copy's name, how to restore it), archive, `--as-me` with the sentence that it is a declaration in the log and not a lock. BACKEND: request field `via`, book version 2, new operations, `todo.verdict`, upkeep limits. PARITY row 65: "Tasks: People, Intake, Sources".
- [ ] **Step 5: Run everything.** `cargo clippy --workspace --all-targets -- -D warnings`; `cargo test --workspace`; `cargo run -- selftest`; `cargo run -- selftest --client gui --parity`; `cargo run -- selftest --client gui --golden`. On macOS or in CI: `cargo clippy -p canvas-common -p canvas-model -p canvas-termview -p canvas-push -p canvas-mobile -p canvas-mock --all-targets -- -D warnings`. Expected: PASS.
- [ ] **Step 6: Commit** `Docs and end-to-end checks for the Tasks views`

---

## Decisions where the spec was silent

| Point | Decision |
|---|---|
| A command with no name could answer for the owner | `--as-me` is also needed to accept, judge, close, lift or merge goals, requests and proposals |
| An agent can put a person's words in the people's list | Allowed as the spec says, but only with a web link, only in Backlog, and marked "recorded by" |
| Pull request proof that Atelier cannot check yet | The step waits In review; the merge check closes it |
| "Not now" | Hides the proposal for 7 days (`later_ms`) |
| Reopen | Persons only |
| Todos made in a window today are requests from now on | They are on People, not on the board; a merge brings them to In review instead of closing them |
| The phone | Same screens as today, all levels; its new todos are requests |
| Order of goals | One order per board, whatever the status |

## Needs from plan 0

Plan 0 adds types, fields and variants with serde only, plus the literals that need a new field to compile. No behaviour, and **no change of `todos::VERSION`** (Task 7 does that). New variants may answer "is not a todo operation" until Tasks 3, 4 and 7.

**In a new `crates/canvas-model/src/todos/work.rs`, re-exported from `todos`.** All derive `Serialize, Deserialize, Clone, Debug, PartialEq`; enums also `Copy, Eq`; enums are `rename_all = "snake_case"`.

```rust
#[derive(Default)] pub enum Level { Goal, Request, #[default] Step }
#[derive(Default)] pub struct RequestedBy { pub person: String, pub source: String, pub link: String, pub words: String }
#[derive(Default)] pub enum DoneState { #[default] Open, Partly, Proven }
#[derive(Default)] pub struct DoneLine { pub text: String, pub state: DoneState, pub proof: Option<Proof> }
#[derive(Default)] pub struct Proof { pub kind: String, pub target: String, pub checked_ms: Option<u64>, pub checked_by: Option<String> }
pub enum VerdictKind { Good, NotRight }
pub struct Verdict { pub kind: VerdictKind, pub comment: String, pub by: Actor, pub ms: u64 }
pub enum Lane { Do, Show, Ask }
#[derive(Default)] pub struct Migration { pub ms: u64, pub labels: Vec<String>, pub candidates: Vec<String>, pub decided: bool }
#[derive(Default)] pub struct WorkRefs { pub goal: String, pub round: String, pub loop_id: String } // loop_id: serde name "loop"
```

Struct fields: struct-level `#[serde(default)]` where `Default` exists; `Option` and empty `Vec`/`String` fields skipped when empty.

| Existing type | New fields (all optional on the wire unless said) |
|---|---|
| `Todo` | `level: Level` (always written), `requested_by: Option<RequestedBy>`, `done_when: Vec<DoneLine>`, `proof: Vec<Proof>`, `archived_ms: Option<u64>`, `round: Option<String>`, `verdict: Option<Verdict>`, `lane: Option<Lane>`, `try_it: Option<String>`, `later_ms: Option<u64>` |
| `TodoBook` | `migration: Option<Migration>` |
| `NewTodo` | `level: Option<Level>`, `requested_by: Option<RequestedBy>`, `done_when: Vec<String>`, `round: Option<String>`, `lane: Option<Lane>`, `try_it: Option<String>` |
| `TodoUpdate` | `done_when: Option<Vec<String>>`, `round: Option<String>`, `lane: Option<Lane>`, `try_it: Option<String>` |
| `TodoOp::Done` | `proof: Vec<Proof>` (update every literal) |
| `notebook::Provenance`, `reports::Submission`, `reports::Report` | `work: WorkRefs`, `#[serde(flatten, default)]`; no `SUBMISSION_VERSION` change |
| `bus::Snapshot` | `rounds: Vec<RoundSummary>`, `sources: Option<Vec<SourceSummary>>` |

New `TodoOp` variants, appended in this order (tag `op`, snake_case):

```rust
Verdict { id: String, verdict: VerdictKind, comment: Option<String> },
SetLevel { id: String, level: Level },
KeepSteps { ids: Vec<String> },
Candidates { labels: Vec<String> },
Merge { id: String, into: String },
NotNow { id: String, until_ms: u64 },
AddProof { id: String, proof: Proof },
SetDone { id: String, index: usize, state: DoneState, proof: Option<Proof> },
```

Snapshot rows (`Default`, struct-level `#[serde(default)]`):

```rust
pub struct RoundSummary { pub id: String, pub factory: String, pub label: String, pub started_ms: u64, pub ended_ms: Option<u64>, pub open: usize }
pub struct SourceSummary { pub id: String, pub name: String, pub kind: String, pub state: SourceState, pub last_ms: Option<u64>, pub items: usize, pub error: String }
pub enum SourceState { #[default] Off, Ok, Waiting, Failed }
```

Environment names of a Keeper worker (constants in plan 0): `ATELIER_STEP` (todo id), `ATELIER_LOOP` (loop id).

**Overlap to settle:** plan 3 also adds `goal`, `round` and `loop` to reports and notes. This plan does it in Task 11 with `WorkRefs`; plan 3 should add only its own fields (`factory`, `asked`, `filed`) after it.

**Wire messages:** none new. Windows and phones use `ClientMsg::Bus {"action": "todos", "op": …}`; commands use the inbox event `canvas.todo`, whose data gains `"via": {"as_me": bool, "cwd": text, "terminal": bool}`. Bus event added: `todo.verdict`.

**Others can use from this plan:** `TodoBook::{goal_of, goals, requests, intake, orphans, children, needs_you(now, gone)}`, `Via::Service`, `Facts`, `Proof::parse`, `Actor::is_person`, `archive_pass(…, days)` (plan 2), `tasks::Action::Show(View)` and `NavTarget::Todo` (plans 3 and 5), `sources::draw` and `TodoOp::Add` with `requested_by` as a bot (plan 4: an outside ask that a source delivers uses `propose: true`, so it lands in Intake).

## Touches

- `canvas-model/src`: `todos.rs`, `todos/{ops, export, markdown, tests}.rs`, `bus.rs` (default catalog only), `notebook.rs`, `reports.rs`
- `canvas-agents/src`: `lib.rs` (one module), `service/todos.rs`, `service/passive.rs` (one call), `service/mod.rs` (one field), `service/prs.rs` (one function), `todos_cli.rs`, `notes_cli.rs`, `reports.rs`
- `canvas-core`: `src/tasks/{mod, book, canvas, detail, flows, forms, layout, side, tests}.rs`, `tests/view_snapshots.rs` and `tasks_*` snapshots
- `canvas-gui/src/shell.rs` (test hook), `canvas-mobile/src/todos.rs`, `canvas-mock/src/todos.rs` (counts)
- `src/{main, parity_spaces, selftest_spaces, golden, vm_probe}.rs`
- `README.md`, `docs/NOTEBOOK-TASKS.md`, `docs/BACKEND.md`, `docs/PARITY.md`
