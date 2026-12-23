# Factory contracts Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Status (2026-12-22):** built. The boxes below were not ticked during the work. Known limits: section "Known limits" of the spec.

**Goal:** One set of shared types, wire messages and store access, so that plans 1 to 5 can be built at the same time.

**Architecture:** Pure data in `canvas-model` (`todos/work.rs` and `works/`), one new service message behind a capability flag, and access to the todo book of any canvas. No behaviour that a user can see.

**Tech Stack:** Rust 2024, serde, serde_json, postcard.

**Spec:** `docs/superpowers/specs/2026-12-21-factory-design.md`

## How to read the lists of the other plans

Each plan ends with "Needs from plan 0". Those lists give the exact fields. Where two lists define the same thing, **the table below decides**, and the plan that loses changes its code, not this plan.

| Topic | Decision |
|---|---|
| `Lane`, `Proof`, `DoneState`, `Verdict`, `WorkRefs` | Plan 1's list, in `todos/work.rs`. `works` re-exports them. |
| Views (`StageView`, `RunView`, `WaitView`, `LoopView`, `BudgetView`, `GuardView`, `HealthView`, `WrongView`, `RoundView`, `NoteState`) | Plan 3's list, in `works/page.rs`. Plan 2's `KeeperView` does not exist: the Keeper gives `PageInput` (in `canvas-agents`) with these same types. |
| `RunState` | `Running, Idle, Paused, Held, Stopped, Failed, Unknown` |
| A line of `done_when` on the page | `GoalLine` (plan 3's `DoneLine`), because plan 1 owns `DoneLine` |
| `PageTarget` | Plan 3's list plus `Goal { id: String }` |
| `FactoryPage` | Plan 3's list plus `finished_total: u32` and `last_activity_ms: u64` |
| `NewAsk` | One type: `key, kind, title, reason, choices, recommended: Option<u8>, no_answer, undo: bool, goal, todo, round, about` (texts, empty when not set). Equal `key`: the open ask, `times` grows. Empty `key`: always a new ask. |
| `Ask` | `id, rev: u64, new: NewAsk (flatten), by, at_ms, times: u32, answer: Option<AskAnswer>, withdrawn: bool` |
| `Op` (window to service) | Plan 3's list. Added from plan 2: `Approve { factory, fingerprint }`, `ConnectTask { factory, task: ConnectedTask }`, `Offer { factory, kind, accept: bool }`. `Mode` is `ControlAct::Budget { agent, mode, until_ms: Option<u64> }`. `Freedom`, `LoopRun`, `LoopPause` are `LoopAct` (`Run, Pause, Resume, Retire, Keep, Up, Down`). |
| Plan 2's `ControlAct` in `watched.rs` | Is named `FileAct` |
| `LoopResult`, `LoopRecord`, `LoopWord`, `LoopSource`, `ConnectedTask` | Plan 2's list. `LoopView` has `source: LoopSource` too. |
| `SourceSummary`, `SourceState`, `Origin`, `Suggestion`, `Ticket`, `SourceOp` | Plan 4's list |
| `TodoOp` | Plan 1's variants in its order, then plan 4's `SourceChanged` |
| Key of a factory | `works::key(canvas, group)`: a stable text, safe as a folder name on every system, different for equal group ids in two canvases. A group with no file has a key too, so asks and rounds work there. |
| Environment of a worker | `ATELIER_WORKS`, `ATELIER_STEP`, `ATELIER_LOOP`, `ATELIER_ROUND` |
| Source buttons (Connect, Check now, Use, Send back, Sort) | Plan 1, in `sources::draw`, after plan 4 Task 1 to 4 |
| `goal`, `round`, `loop` on notes and reports | Plan 1 Task 11. Plan 3 adds only `factory`, `asked`, `filed`. |
| Text of the brief | `works::calm::brief_markdown(&FactoryPage, words: u32) -> String` is the only source. Plan 3 writes it, plan 2 calls it. |
| Plugin version | 1.6.0, set here one time |

## Global Constraints

- Every struct: struct-level `#[serde(default)]` where `Default` exists; empty values are not written. Every enum that a file or a newer service can send: `snake_case` and a last `#[serde(other)] Unknown`.
- `todos::VERSION` does not change here (plan 1 Task 7 does it).
- `canvas-model` and `canvas-common` stay portable. Wire enums grow only at the end.
- The repository is public: no names, paths or facts of any project that uses Atelier.
- No behaviour changes for a user. All existing tests pass without change, except the literals that need new fields.
- Builds run at below-normal priority (`Idle` starves on a busy computer).

## Review Focus

1. A page or book from a newer service with an unknown word: it loads, and only that word is `Unknown`.
2. An older client gets no `Works` message: its connection stays open.
3. An old todo book with none of the new fields: load, save and compare gives equal data for the old fields.
4. Two canvases change their books at the same time, one of them not open in a window: no change is lost.
5. A group id with `/`, `..`, a reserved Windows name or 300 characters: the key is a safe folder name.

---

### Task 1: Work fields and operations of todos

**Files:**
- Create: `crates/canvas-model/src/todos/work.rs`
- Modify: `crates/canvas-model/src/todos.rs`, `todos/ops.rs`, `bus.rs` (`Snapshot`), `reports.rs`, `notebook.rs`, and each literal in the workspace that then does not compile
- Test: `crates/canvas-model/src/todos/tests.rs`

**Interfaces:**
- Produces: all types of plan 1's list, `Origin` and `Suggestion` of plan 4's list, `Todo.live: bool`, `TodoBook.applied: Vec<String>`, and
  `TodoBook::apply_once(&mut self, key: &str, ops: Vec<TodoOp>, actor: &Actor, ctx: &Ctx) -> Result<Vec<TodoEvent>, String>` (use the names that `ops.rs` has for the context and the events).

- [ ] **Step 1: Write the failing tests**
  - `old_book_keeps_its_data`: a version 1 book as JSON text, loaded and written, equals the input as `serde_json::Value`, except that each todo has `"level":"step"`.
  - `work_fields_round_trip`: a todo with every new field set is equal after write and read.
  - `apply_once_runs_one_time`: the second call with the same key returns `Ok(vec![])` and the book is equal to before it; after 501 keys the list has 500 and the oldest is gone.
  - `apply_once_is_all_or_nothing`: with a second op that fails, the result is `Err`, the book is unchanged and the key is not stored.
- [ ] **Step 2:** `cargo test -p canvas-model todos` fails to compile.
- [ ] **Step 3:** Add the types, the fields and `apply_once` (work on a clone, then replace). New `TodoOp` variants answer `Err("not supported yet")` until plans 1 and 4 fill them.
- [ ] **Step 4:** `cargo test -p canvas-model` passes; `cargo check --workspace --all-targets` passes.
- [ ] **Step 5:** Commit.

### Task 2: The `works` module

**Files:**
- Create: `crates/canvas-model/src/works/{mod,file,ask,round,loops,page,ops,sources,calm,tiles}.rs` (`calm` and `tiles` have only a module comment)
- Modify: `crates/canvas-model/src/lib.rs`
- Test: `crates/canvas-model/src/works/tests.rs`

**Interfaces:**
- Produces: the types of plans 2, 3 and 4 as the table above settles them; `works::key`; `NewAsk::validate(&self) -> Result<(), String>` (title mandatory, at most 120 characters; at most 4 choices; `recommended` is one of them; `reason` at most 600 characters); `LoopState::glyph()` and `word()`; `SourceState::glyph()` and `word()`; the hand-written defaults of `Limits`, `BudgetSpec`, `BriefSpec` with the values of spec section 5.

- [ ] **Step 1: Write the failing tests**
  - `unknown_words_load`: each enum with `Unknown` reads `"later"` as `Unknown`; a `FactoryPage` with one unknown enum word keeps all other fields.
  - `default_page_is_small`: `serde_json::to_string(&FactoryPage::default())` is shorter than 120 characters.
  - `keys_are_safe`: for `"a/b"`, `".."`, `"CON"`, `""`, a text of 300 `x`, and `"Ä b"`: only `[a-z0-9-]`, 1 to 64 characters, not a reserved name, all different; equal input gives the equal key; another canvas gives another key.
  - `asks_are_checked`: 5 choices, `recommended: Some(2)` with 2 choices, and an empty title are errors; a correct one is `Ok`.
  - `states_have_one_cell_glyphs`: all glyphs of `LoopState` and `SourceState` are one cell wide, and no two states of one enum have an equal pair of glyph and word.
  - `ops_round_trip`: each variant of `Op`, `SourceOp` and `Msg` is equal after write and read.
- [ ] **Step 2:** `cargo test -p canvas-model works` fails to compile.
- [ ] **Step 3:** Add the types. The key is a readable part (lower case, other characters to `-`, at most 40) plus 12 hex digits of a stable hash of canvas and group.
- [ ] **Step 4:** Tests pass.
- [ ] **Step 5:** Commit.

### Task 3: The wire

**Files:**
- Modify: `crates/canvas-common/src/protocol.rs`, `crates/canvas-model/src/rpc.rs`, and each `match` on `ServiceMsg` in the clients, the mock and the phone core
- Test: beside the existing tests of `protocol.rs` and `shaped_for`

**Interfaces:**
- Produces: `CAP_WORKS: u32 = 1 << 9`; `ServiceMsg::Works { json: String }` as the last variant; `Request::SourceTickets { canvas, source }` and `Request::SourceTicket { canvas, source, key }` at the end of `Request`, with answers at the end of `Response`; the backend answers "does not support" until plan 4.

- [ ] **Step 1: Write the failing tests**
  - `works_goes_only_to_clients_that_know_it`: `shaped_for` gives nothing without `CAP_WORKS`, and the message with it.
  - `old_messages_keep_their_bytes`: the postcard bytes of the last old variant of `ServiceMsg`, `Request` and `Response` are equal to constants that you record before the change.
- [ ] **Step 2:** Run them: they fail.
- [ ] **Step 3:** Add the parts. The desktop clients announce `CAP_WORKS`; the phone and the mock do not. Clients keep the last `WorksPage` in `app.works` (`page`, arrival time, `service_now()`); `Action::OpenWorks { factory, target }` selects the group.
- [ ] **Step 4:** `cargo test --workspace` passes.
- [ ] **Step 5:** Commit.

### Task 4: The book of any canvas

**Files:**
- Modify: `crates/canvas-agents/src/service/todos.rs`
- Test: in the same file or its tests module

**Interfaces:**
- Produces: `pub(crate) fn with_book<R>(shared: &Shared, canvas: &str, f: impl FnOnce(&mut TodoBook) -> Result<R, String>) -> Result<R, String>`: for the open canvas it uses the hub and sends the changes to windows; for another it locks, loads, changes and saves that book. It refuses a book with a newer version.

- [ ] **Step 1: Write the failing tests** (temporary home)
  - `a_closed_canvas_book_changes_on_disk`: open A, change B with `with_book`; B's file has the change, A's hub is unchanged; then open B: the hub has it.
  - `two_writers_lose_nothing`: 2 threads add 50 todos each to closed book B while B is opened in the hub halfway; B has 100.
  - `an_error_changes_nothing`: `f` changes the book and returns `Err`; file and hub are unchanged.
  - `a_newer_book_is_refused`: a book with `VERSION + 1` gives an error and keeps its bytes.
- [ ] **Step 2:** Run them: they fail.
- [ ] **Step 3:** Implement with one lock for each canvas id, taken by the hub's own open and save too.
- [ ] **Step 4:** `cargo test -p canvas-agents` passes.
- [ ] **Step 5:** Commit.

### Task 5: Names and version

**Files:**
- Modify: `README.md`, `PLAN.md`, `crates/canvas-core/src/tasks/tests.rs`, `crates/canvas-mobile/src/todos.rs`, `crates/canvas-mock/src/lib.rs`, and each other place that `git grep "TomND/copilot-canvas"` finds; the plugin version in its two places in `cli.rs` and in the documents <!-- rename:keep -->
- Test: `tools/check-names.py` with its own `--self-test`

**Interfaces:**
- Produces: `tools/check-names.py [--words FILE]`: exit 1 if the tree has the old repository address outside `rename:keep` lines, or a word of FILE (one word on each line, whole word, any case). FILE is outside the repository, because a list of private words must not be public. CI runs it with no FILE.

- [ ] **Step 1:** Write the tool and its self-test (a temporary tree with one bad and one kept line). Run it on the repository: it fails and lists the old addresses.
- [ ] **Step 2:** Change the address to `TomND/atelier`; plugin version to 1.6.0; keep the names in `canvas_common::legacy` and all `rename:keep` lines, because they read old installations.
- [ ] **Step 3:** The tool passes; `cargo test --workspace` passes. Add the tool to `ci.yml` as a step of the first Windows job.
- [ ] **Step 4:** Commit.

### Task 6: Say what changed

- [ ] Add a short section to `docs/BACKEND.md`: the capability, the message, `with_book`, the `works` action, and the rule "types here, behaviour in the service". Run `cargo clippy --workspace --all-targets -- -D warnings`. Commit.

## Order of the other plans after this one

1. Together: plan 1 Tasks 1 to 8 (model, service, commands), plan 2 Tasks 1 to 20 (two implementers, see its file ownership), plan 4 Tasks 1 to 4, plan 5 Task 1.
2. Then plan 3 Task 2 alone, because it changes the toolbar in all snapshots.
3. Together: the rest of plan 1, plan 2, plan 4, plan 5 Tasks 2 to 8, and plan 3.
4. Integration and proof (plan 6).

One worktree for each plan, one branch for each plan, merged into `factory` after its review. GUI suites run one at a time. Not more than 3 worktrees compile at the same time.
