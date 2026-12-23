# Factory 2: the Keeper Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Status (2026-12-22):** built, except that `brief.send` gives no warning and `limits.archive_days` has no effect. The boxes below were not ticked during the work. Known limits: section "Known limits" of the spec.

**Goal:** Fixed code, with no AI in it, runs each connected factory: it reads `factory.yaml`, starts and finds workers, keeps order, limits, resources and budget, and repairs itself after a crash at any point.

**Architecture:** A pure core in `canvas-model` (`works/keeper/`) turns state + facts + clock into a new state and a list of actions. A thin layer in `canvas-agents` (`works/`) saves the new state first and then does the actions. Each worker runs under a small detached runner process (`atelier works-run <run folder>`) that writes the result to disk, so a service that died or was updated finds the result or the live worker again.

**Tech Stack:** Rust 2024 workspace; `yaml-rust2` 0.13 (its event parser gives line numbers); serde JSON; `sha2`; `std::fs::File::try_lock`; Windows Task Scheduler, launchd and systemd through the existing `scheduler/`.

**Spec:** `docs/superpowers/specs/2026-12-21-factory-design.md`, sections 5 to 8 with 7.1, and the stores of section 9. The points of 7.1 marked (s) are in `2026-12-21-factory-2b-keeper-later.md`.

**Depends on:** plan 0. Its decision table wins over this plan. Line numbers are those of commit `e5c2723`; find the named function if it moved.

## Global Constraints

- The code name is `works`. `Automation.factory`, `canvas-agents/src/factory.rs` and `factory_cli.rs` belong to scheduled tasks and do not change.
- State is on disk before each action: intent, then act, then result. If the state cannot be written, no action starts.
- Money, publishing, deletion, rights and rules are always `ask`. No file, agent or learning changes that. A standing approval of the owner can cover publishing, deletion with a copy, a merge and a push. **Nothing** can cover money, rights or rules.
- Only a person approves a factory, grants a standing approval, answers an ask, raises a loop's freedom, moves a kind down a lane, or ends an emergency stop. An inbox file and a process with `ATELIER_SESSION` are never a person.
- **Outside text never reaches a program argument.** Exact rule in *Safety*.
- Defaults: `reserve` 0.05, `goals` 7, `archive_days` 14, `findings_share` 0.25, `tries` 3, brief `08:00` with 150 words, loop grace 25 % of the interval and at least 10 minutes, live mode 45 minutes, watched status old after 15 minutes, 60 results and 200 numbers for each loop.
- A usage limit, a login fault, a shutdown and an interrupted worker are not a try.
- Viewing never starts anything. A group that is not connected gets no file in its folder, no lock and no process.
- `works/keeper/` has no Windows API, file access or clock read. Time and random values are arguments.
- New JSON fields: `#[serde(default, skip_serializing_if = …)]`. New enum variants go at the END. A store of a newer version or an unreadable store is never overwritten.
- No test starts a paid model, uses the network, or registers a task on the real scheduler. Tests use temporary homes and the fake agent program. A unit test takes less than 1 second.
- The repository is public: fixtures use only the invented factories "Paint app", "Todo bot" and "Weekly digest".
- No rustfmt. Clippy clean with `-D warnings`. Match the long-line style. One commit for each task, with the trailer `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`.

## Review Focus

1. **Double start.** The service dies between "intent saved" and "runner started", or before it sees the claim. Exactly one worker may do the step. Tests: Task 18 `only_one_side_wins_a_claim`, Task 25 `a_kill_at_each_step_never_starts_a_step_twice`.
2. **Half-written or lost files.** A cut state file, a result with no end, a full disk at each write. Tests: Task 17 `a_cut_state_file_falls_back_to_the_one_before`, Task 21 `a_full_disk_starts_nothing`.
3. **Clock and sleep.** The wall clock goes back a day or forward a week, the hour that occurs twice, 9 hours of sleep. No loop runs twice, no worker is stopped, no away-default is taken early. Tests: Tasks 5, 10 and 12.
4. **A quiet worker is not a stuck worker.** Some agent programs print nothing until they end. Progress is output, processor time of the tree, or a live helper. Test: Task 12 `a_silent_worker_that_computes_is_not_stopped`.
5. **Power by a side door.** An agent edits `factory.yaml` or an approved script, proposes a standing approval and uses it, writes a "safe default" for its own ask, or puts an option into a title or a model name. Tests: Tasks 2, 3, 9, 10 and 21.

---

## Safety

**What is approved.** `trust.json` in `<home>/works/<key>/`, outside the group folder, has the fingerprint, the approved commands and the standing approvals. The parts are: programs, arguments, working folders, extra folders, `models`, `denied`, names of secrets, `never_stop`, controls, and the programs of loops, checks, guards, resources, meters, alerts and the emergency stop, plus the SHA-256 of each named file that is in the group folder. A changed file continues with the approved version and makes an ask with the difference.

**Standing approval.**

- *Kinds:* `publish { place }`, `delete_with_copy { folder, copy_to }`, `merge_after { target, check }`, `push { remote, branch }`. There is no kind for money, rights or rules, and an unknown kind is refused. A step with the hint `money`, `rights` or `rules` stays `ask` even if a standing approval also fits.
- *Content:* exact places (no patterns), a mandatory end at most 90 days ahead, a mandatory limit of uses for each day (default 10), and optional loops or stages.
- *Grant:* only `Op::Standing { act: Grant { rev, until_ms } }` from a window. `rev` is that of the proposal that the person saw; another `rev` is refused. A file key `standing:` is an error with its line. An agent can only propose, in its report or with `works.standing` in the inbox; a proposal has no effect and becomes an ask of kind `approve`.
- *Use:* the Keeper writes the use to `standing.log` (JSON lines: time, approval, item, run, action, place) and counts it in the state **before** the run starts. If the log cannot be written, the run does not start. The outcome is a second line. The page shows the count and the last use.
- *Check by code:* `delete_with_copy`: the copy is there before the deletion counts as done. `merge_after`: the named check passed for this item and this content before the run starts. `publish` and `push`: the place in the report equals the approved place. A mismatch is a failure, ends the approval and makes an alert.
- *Limit, said openly:* the approval decides **who decides**. It is not a sandbox: a worker has the rights of the user. `docs/BACKEND.md` says so.

**The owner is away.** The Keeper takes a default only if all are true: the author of the ask gave `default_choice` and `default_after_ms` (30 minutes or more) when it made the ask; `undo` is true **and** the item's hints have no hard limit, or a valid standing approval covers the action and place; the ask is not about trust, a standing approval, freedom, a lane, money, rights or rules; the time passed on the wall clock and on active time; no person answered. The answer has `taken: true`, and the text is "taken by the factory". It is never counted as an answer for learning. `Op::Reopen` takes it back.

**Emergency program.** `emergency: { program: […] }` is a part of the trust. At the approval it is copied, with the hash of its file, to `<home>/works/<key>/emergency.json`. The emergency command reads only this copy, compares the hash, runs it after the first pass of kills with no added argument and no text from a store, for at most 30 s, and goes on if it fails or if its hash is different.

**Arguments.** An argument, a working folder and the name or value of an environment variable can come only from: (1) the approved text of the file; (2) a value that equals an entry of an approved list (`models`, `efforts`, `folders`); (3) a path or id made by the Keeper; (4) a conversation id that `AgentKind::is_session_id` accepts, and that the Keeper made or the agent's program printed. Titles, notes, reasons and tickets go only into `prompt.md`, `task.json` and standard input. The only placeholders in a program's arguments are `{run}` and `{folder}`. `args::build` (Task 19) is the only place that makes a command line.

---

## Decisions that all tasks share

**Start of a worker, exactly once.** No step relies on a waiting time.

1. The Keeper makes the run folder with `run.json` and `prompt.md`.
2. It saves the state with the run in phase `Intended`. This is the intent.
3. It starts the runner, detached. The pid is not needed for correctness.
4. The runner writes its identity to a temporary file and **hard-links** it to `claim`. A hard link fails if the name exists, and the file is never seen half-written. Only the winner starts the agent program.
5. On repair, for a run in phase `Intended` with no `claim`, the Keeper tries the same link with the content "void". If it wins, the run is dead for ever and the step goes back to the queue, not as a try. If it loses, a runner has the run and the Keeper adopts it.

The same rule makes a double spawn harmless. A home on a file system with no hard links cannot run a factory; Health says why.

**Run folder** `<home>/works/<key>/runs/<run id>/`; `<key>` is `works::key(canvas, group)` of plan 0. The folder format has a version, because a new service must read the folder of an old runner.

| File | Writer | Content |
|---|---|---|
| `run.json` | Keeper, before the intent | command (Task 19), names of secrets, time limit, item, stage, role, check program, `never_stop` |
| `task.json` | Keeper | the item as data, for programs |
| `prompt.md` | Keeper | the full task. The command line only says "read this file" (Windows limits a command line to 32,767 characters) |
| `claim` | runner, or Keeper for "void" | pid, identity, `contained` |
| `child.json` | runner | pid and identity of the agent program |
| `out.log` | runner | output, at most 8 MiB; after that the runner reads on and drops it |
| `beat.json` | runner, every 10 s | output bytes, processor time of the tree, live helpers |
| `tree.json` | runner, every 10 s | pid, identity and name of each process of the tree |
| `helpers.json` | `atelier factory helper` | processes that the agent declared |
| `report.json` | agent | the result contract (Task 9) |
| `check.json` | runner | flags of the check program |
| `result.json` | runner | outcome and exit code |

The runner reserves 4 KiB for the result when it claims, writes the result over it and renames it, so a disk that fills later does not lose the result. If the reserve fails, the runner does not start the agent.

**Survival.** The service holds a job that ends its descendants (`contain_descendants`, `canvas-common/src/win.rs:130`, breakaway allowed). The runner starts with `BREAKAWAY | DETACHED | NO_WINDOW` on Windows, in its own scope on Linux (`spawn::in_own_scope`, `spawn.rs:145`), with `setsid` on macOS, as `vm/local.rs:300-317` does. If an outer job refuses the breakaway, the worker still starts, `contained` is true, Health says "workers end when Atelier restarts here", and the end of such a worker is "interrupted", not a try. Workers are never terminals: `server.rs:1177` (`shutdown`) ends terminals.

**Death of the runner.** On Windows the runner calls `contain_descendants` itself, so its death ends the agent. On Linux it uses `die_with_parent`. On macOS repair ends every process whose `session_of` is the runner's pid. On every system, repair also ends the processes of `tree.json` whose identity still fits, except names in `never_stop`. If `never_stop` is not empty, the Windows runner makes no job that ends its descendants, because such a job would end those programs too; `tree.json` does the work then. A program that starts and leaves its tree within 10 s can escape on macOS; docs say so.

**Identity of a process** is pid + a text from `process::identity` (Task 16). `process_start_ms` is not enough on Linux: it adds `btime` (`linux.rs:31-43`), which moves when the wall clock is set.

**Time.** `Clock` has wall time, monotonic time and the local offset. Dates use wall time. Durations use "active time": each tick adds the monotonic difference, at most 5 s. Sleep, a stopped service and a clock change therefore never count as quiet time, live time or the owner's time to answer.

**Effects on the todo book** go through an outbox in the state. Each has a key (`<run id>:<n>`). The book ignores a key that it has seen, so a repeat after a crash changes nothing.

**The new parts of the file** are in `keeper::spec::EngineSpec`, beside plan 0's `FactoryFile`, with the more-settings of stages, loops and agents by id. Plan 0 does not wait for them. The parser gives `EngineFile { base: FactoryFile, more: EngineSpec }`. *Appendix A* has each key.

**The owner of a value that the page also needs** is plan 0 (see *NEW* there). Values that only the Keeper needs (settings of a step, hold, time to wait for, continued conversation) are in the Keeper's state and not in `Todo`. A dependency on a step is the todo relation `BlockedBy`, which exists (`Todo::blocked_by`, `todos.rs:683`).

**Values the spec leaves open** (each is a named constant or a key of *Appendix A*):

| Point | Settled as |
|---|---|
| "No progress for the stage's time" | `stages[].quiet`, default `30m` |
| "Many failures in a short time" | 4 different items in 15 minutes of active time |
| Which agent plans | `planner`, default the first agent. No agents: no planner, and a request becomes one step at the first stage |
| Planner in a pause | reads owner requests only, one run at a time, from the owner's reserve; it plans, but no worker starts. *Stop now* and the emergency stop also stop the Planner |
| "A held stage" | a guard, a hold or a resource; the Planner still runs |
| "Long work" in live mode | stages and loops with `long: true` |
| "Extra places" in live mode | `live.extra`, default 1, only for owner steps |
| A step that needs a certain place | `todo add --stage NAME`: only that stage does it (then its check), as with `roles`; the file's `roles` come first. A name that the factory does not have is refused with the list; one that leaves the file later is a wait with its reason |
| The person in a chat | `owners: { CHAT: [account ids] }`, approved. An accepted request of such an account has the order and place of the person. It is no answer, "Start this? it is a new feature" is still asked, and its words stay marked data |
| One limit for several stages | `pools`: at most `limit` runs in all its `stages` together, whatever the mix. The budget places cannot say this (they count an agent program with its loops, and give the owner one more), and a resource has one user. Each stage keeps its own `limit`. Care work is outside, live work gets `live.extra`, as for a stage. The places go in the order of work, so a step keeps its turn in every stage. The last place (or each second turn, with one place) stays for a goal when a goal's step in any of the stages waits only for the pool and no goal works in it |
| Work that must not wait for a budget place | `stages[].places: false`, approved with the stage's limit. Its runs do not count in the `places` of the mode and wait for none. The stage's limit, its resources, its pools, the start limits, the reserve, a hold and a limit message stay; in the slow mode it is counted as other work |
| A pause for the even use (`slow: { places: 0 }`) | new work of the factory waits "for the even use of the week, and goes on at about" a time. The person's work, live work and steps that ignore the slow mode start; the Planner reads only the person's requests and questions. What the person's work needs, also over several steps, has the order and the place of that work. It is no trouble: no alert for a long wait or for free places |
| The person's place | one run of the person's work, and `live.extra` runs of live work, need none of the mode's places: they do not wait for runs that began before the mode changed. The stage's limit, pools, resources, start limits, a hold and a limit message stay |
| A limit that is reset before its time | the meter shows 5 points less use than before: one small run tries the program at once, one time for each fall. A run from before that tells of the old limit does not stop it again. "Until the reset" ends when the use falls by more than half |
| A silent meter | an estimate takes the place of the samples: the last one, and for each run that worked since then what runs cost by the samples, with 10 % more. Without a measured price a run counts as an expensive one: 1.75 times the even use of the window (1 % of a week in an hour), and it is not cheaper before the measured time says it also with the one percent that a meter hides when it rounds down. For 3 hours of a week a small sample does not make runs expensive. The slow mode begins and ends by the same line; at the cap of the estimate only the person's work starts. When the last value was already at the cap (1 - `reserve`), that stays so until the named reset or the next sample: `Try now` ends only a limit message, and no share goes above the reserve. After 12 hours the person hears of it, one time |
| "Early level", "fast fall" of a guard | early: 1.5 × the floor; fast fall: the floor would be reached in 10 minutes at the speed of the last 5 |
| Return from a guard | above the early level for 2 minutes |
| Result `partial` | same item, same stage, continued conversation. 3 in a row without a new proof count as a try |
| Result `blocked` | the reason is shown and goes to the Planner, once for each reason |
| Result `deferred` | held for 30 minutes or the named time `until_ms` (at most 24 h); no try and no failure, for a loop too, which keeps its freedom. 8 times in a row, or 3 days: a question about the step, an alert about the loop |
| How often one action is asked about | once. A yes is for the text, the limits, the action and the pull request (its head, its branch, its failed checks), and holds over tries, new plans and restarts until the action has happened: its end is then no question. When one of them changes, one new question says what changed. What nobody can read is no change. A standing approval asks nothing, also not at the end |
| A report without `proof` or `hint.undo` | goes back one time to its worker, in the same conversation (`Again::Unclear`, at most 5 minutes, no try). Not when that conversation cannot go on (it failed at its start, or another agent has the step now), and the work waits at most 10 minutes for the words. Without an answer the step of an open request ends as done, and the request says "No proof given for N steps."; a step of a goal asks as before. `undo: false`, hard limits, large work, new features and changed decisions ask at the step |
| 5 or more open questions of one kind | are one question with a list (`decide::ask_lists`, `Asks::answer_lines`); each line keeps its own ask and answer. Never a hard limit, a start or an offer of a lane |
| A request with one step | is judged once. What its step did is shown with the request; an answer about a hard limit of the step, or a yes to its start, says that it is for the request too |
| The Planner finds no step for a request | the todo book says whether it had steps: then it goes to the person's review. Else one question for each text; when the Planner finds none again, the request itself goes to review |
| More requests than a plan has steps | `planner.steps`, default 12. The rest waits for the next plan without a question; after 3 full plans without a step for it, it counts as one without a step |
| Pace of the budget | an even line from nothing at the reset to the cap at the next one. Slow: the use is before it by more than 7 % of the window at its start, going to nothing at its end, or the cap comes before the next samples; back at half of that, two samples in a row |
| "Long wait" | 24 h (`limits.long_wait`), counted from the first entry into the queue; a retry and a restart do not reset it |
| Samples of usage | an approved `meter` program prints `{"used": 0.42, "resets_ms": …}`; a sample is old after 15 minutes. No meter: "usage unknown", the reserve cannot be kept, and only a limit message stops work |
| Back-off of the Planner | the minimum gap doubles after each run with no step, up to 2 h; a request or a result resets it |
| Two factories, one device | resources are for the machine: equal ids in two factories of one service are one resource |
| `cron` | 5 fields, local time, `*`, lists, ranges, steps. A time that occurs twice runs once; a time that does not exist runs at the next minute |
| `turbo_until` has no offset | local time of the service's machine |
| `findings_share` of few places | rounds down; if that is 0, one finding may run when no other item is ready |
| "One place stays for goals" with one place in total | requests and goals take turns; a live request and round notes still go first |
| No stage has `checks` | a `do` step becomes `show`: the owner is the check |
| `event` loops | matched in the factory's group only |
| `brief.send` | names of connected channels (plan 4). Until then a name gives a warning and nothing is sent |
| Last bullet of 7.1 (health, retention, program stage, checklist, metrics) | read as (s) as a whole, because its (s) is at the end of the list. Until then, run folders go after 30 days |

## File structure

| File | Job | Task |
|---|---|---|
| `crates/canvas-model/src/works/keeper/mod.rs` | module list, `Clock`, constants | 1 |
| `…/keeper/yaml.rs`, `spec.rs`, `file.rs` | YAML with lines, the new file types, `factory.yaml` to `EngineFile` | 1 |
| `…/keeper/trust.rs`, `standing.rs` | approved parts; standing approvals | 2, 3 |
| `…/keeper/watched.rs` | status file: read one, write one | 4 |
| `…/keeper/when.rs`, `loops.rs` | slots, loop state, history, freedom | 5 |
| `…/keeper/lanes.rs`, `budget.rs`, `resources.rs`, `guards.rs` | lanes; modes, limits, login; one-user resources; floors | 6, 7, 8 |
| `…/keeper/talk.rs`, `asks.rs`, `rounds.rs` | prompts and result contract; asks, away; rounds | 9, 10 |
| `…/keeper/queue.rs` | dependencies, holds, order, waits | 11 |
| `…/keeper/{state,decide,repair,live}.rs` | the decision core | 12 |
| `…/keeper/{planner,slow}.rs` | when the Planner runs; own causes of slowness | 13 |
| `…/keeper/record.rs`, `brief.rs` | record, replay, handover; when the brief is due | 14, 15 |
| `crates/canvas-sys/src/process/identity.rs`, `src/memory.rs` | clock-free identity, free memory | 16 |
| `crates/canvas-agents/src/works/{mod,store,lock,input}.rs` | paths, durable files, engine lock, `PageInput` | 17 |
| `…/works/{runner,spawn}.rs`, `src/fake_worker.rs` | the runner; start, adopt, kill; the fake agent | 18 |
| `…/works/{args,secrets,helpers}.rs` | command line, environment, secrets, helpers | 19 |
| `…/works/sources.rs` | one loop list | 20 |
| `…/works/engine.rs`, `service/works.rs` | the tick, the hook in the service | 21, 22 |
| `…/works/{stop,cli,outward}.rs` | stops, commands, status file, alerts out | 23 |
| `…/works/watch.rs` | watch entry | 24 |
| `tests/works_runner.rs`, `tests/works_faults.rs` | real processes, fault tests | 18, 25 |

## Two implementers in one worktree

| | Implementer A | Implementer B |
|---|---|---|
| **Phase 1** (together) | Tasks 1 to 15, in this order | Tasks 16 to 20, in this order |
| Owns alone | `crates/canvas-model/src/works/keeper/**` | `crates/canvas-sys/**`, `crates/canvas-agents/src/works/**`, `crates/canvas-agents/src/lib.rs`, `src/fake_worker.rs`, `src/fake_copilot.rs`, `src/main.rs`, `tests/works_runner.rs` |
| **Phase 2** (after both) | Tasks 21, 22 | Tasks 23, 24 |
| Owns alone | `works/engine.rs`, `works/input.rs`, `service/works.rs`, `service/mod.rs`, `service/passive.rs` | `works/{stop,cli,outward,watch}.rs`, `scheduler/**`, `src/main.rs`, `src/automations_probe.rs` |
| **Phase 3** (one of them) | Tasks 25, 26 | review |

- Task 1 makes all files of `keeper/` with an empty module, so that `mod.rs` does not change again.
- B needs from A only the file types and the *early types* of Task 1. B starts with Task 16, which needs nothing, and goes on to 17 when Task 1 is committed.
- `canvas-agents` compiles `canvas-model`. A saves non-test code only in a state that compiles. If B sees an error in `works/keeper/`, B waits and tries again, and never edits there.
- Each commits only its own paths: `git commit <paths>`, never `git add -A`.
- In Phase 2, B starts Task 23 with the stop files and the emergency stop (no engine needed); its commands `status`, `request`, `pause` and `resume` need the requests of Task 21.
- In Phase 1, tasks 2, 3, 4, 5, 7 and 8 also do not depend on each other after Task 1, if a third implementer is there.

---

### Task 1: `factory.yaml` with line numbers

**Files:**
- Create: `crates/canvas-model/src/works/keeper/mod.rs` with all modules of the file table (empty files), `yaml.rs`, `spec.rs`, `file.rs`, and the *early types* below, as data with no behaviour
- Modify: `crates/canvas-model/src/works/mod.rs` (one line `pub mod keeper;`, if plan 0 did not add it)

**Interfaces:**
- Consumes: `FactoryFile` and its parts, `Finding`, `FindingLevel` (plan 0).
- Produces:
  - `pub struct Clock { pub wall_ms: u64, pub mono_ms: u64, pub offset_min: i32 }`
  - `pub struct Node { pub line: u32, pub value: Value }`, `pub enum Value { Null, Scalar { text: String, quoted: bool }, List(Vec<Node>), Map(Vec<(String, u32, Node)>) }`; `yaml::parse(text: &str) -> Result<Node, Finding>`
  - `file::parse(text: &str) -> Parsed`, `pub struct Parsed { pub file: Option<EngineFile>, pub findings: Vec<Finding> }`; `file` is `None` when a finding is an error
  - `file::inside(path: &str) -> Result<String, String>`: a relative path with `/`, no `..`, drive, UNC, `:` or leading `/`
  - `spec.rs`:

```rust
pub struct EngineFile { pub base: FactoryFile, pub more: EngineSpec }
pub struct EngineSpec { pub agents: BTreeMap<String, AgentMore>, pub stages: BTreeMap<String, StageMore>, pub loops: BTreeMap<String, LoopMore>, pub planner: PlannerSpec, pub folders: Vec<String>, pub roles: BTreeMap<String, String> /* kind of action → stage id */, pub resources: BTreeMap<String, ResourceSpec>, pub guards: Vec<GuardSpec>, pub care_places: u32, pub budget: BTreeMap<String, BudgetMore> /* by program */, pub live: LiveSpec, pub limits: MoreLimits, pub alerts: Vec<AlertSpec>, pub emergency: Option<Program>, pub never_stop: Vec<String> }
pub struct Program { pub program: Vec<String>, pub limit_ms: u64 }
pub struct AgentMore { pub models: Vec<String>, pub efforts: Vec<String>, pub effort: Option<String>, pub add_folders: Vec<String>, pub denied: Vec<String>, pub env: BTreeMap<String, String>, pub secrets: BTreeMap<String, String> /* variable → name in the store */, pub prompt_by: PromptBy, pub priority: Priority }
pub enum PromptBy { File, Stdin }
pub enum Priority { Low, Normal }
pub struct StageMore { pub prompt: Option<String>, pub check: Option<Program>, pub uses: Vec<String>, pub long: bool, pub limit_ms: u64, pub model: Option<String>, pub effort: Option<String> }
pub struct LoopMore { pub after: Vec<String>, pub uses: Vec<String>, pub long: bool, pub care: bool, pub limit_ms: u64 }
pub struct PlannerSpec { pub agent: Option<String>, pub prompt: Option<String>, pub every_ms: u64, pub min_gap_ms: u64, pub limit_ms: u64 }
pub struct ResourceSpec { pub id: String, pub name: String, pub outside: Vec<String> /* names of programs */, pub ready: Option<Program>, pub repair: Option<String> /* loop id */ }
pub struct GuardSpec { pub id: String, pub watch: Watch, pub floor: f64, pub early: Option<f64>, pub stages: Vec<String> /* empty: all */, pub except: Vec<String>, pub start: Option<String> /* loop id */, pub urgent: bool }
pub enum Watch { Disk(String), Memory, Commit, Check(Program) }
pub struct BudgetMore { pub meter: Option<Program>, pub cap: Option<f32>, pub modes: Vec<(BudgetMode, ModeSpec)> }
pub struct ModeSpec { pub places: Option<u32>, pub planner_every_ms: Option<u64>, pub model: Option<String> }
pub struct LiveSpec { pub for_ms: u64, pub extra: u32 }
pub struct MoreLimits { pub long_wait_ms: u64, pub storm: u32 }
pub struct AlertSpec { pub kinds: Vec<AlertKind>, pub run: Program, pub repeat_ms: u64 }
pub enum AlertKind { All, Wrong, Paused, Login, Guard, LongWait, Slow, Emergency }
```

  - *Early types*, each in its own module, with the fields given in the named task: `RunFact`, `Beat`, `Outcome`, `Role`, `Phase` (Task 12, `state.rs`); `Report`, `Word`, `Again`, `PlannedStep`, `StepSettings` (Task 9); `Fault` (Task 7); `LaneHint` (Task 6); `StandingAction`, `Standing`, `Use` (Task 3); `WorkItem`, `ItemClass`, `NeedState`, `Hold`, `Until` (Task 11). Other tasks and implementer B then compile from the first commit

- [ ] **Step 1: Write the failing tests**

```rust
const FULL: &str = include_str!("testdata/weekly-digest.yaml"); // the example of spec section 5

#[test]
fn the_example_of_the_design_parses_without_findings() {
    let parsed = parse(FULL);
    assert_eq!(parsed.findings, []);
    let f = parsed.file.unwrap().base;
    assert_eq!((f.name.as_str(), f.stages.len(), f.stages[1].checks.as_deref()), ("Weekly digest", 2, Some("write")));
    assert_eq!((f.loops[0].every_ms, f.loops[0].grace_ms), (Some(86_400_000), Some(21_600_000)));
}

#[test]
fn only_the_name_is_needed() {
    let f = parse("name: Todo bot\n").file.unwrap().base;
    assert_eq!((f.limits.goals, f.limits.archive_days, f.limits.tries, f.brief.words), (7, 14, 3, 150));
    assert_eq!((f.limits.findings_share, f.budget.reserve), (0.25, 0.05));
    assert!(parse("board: DIG\n").file.is_none());
}

#[test]
fn findings_name_the_line() {
    let at = |text: &str| parse(text).findings.iter().map(|f| (f.level, f.line)).collect::<Vec<_>>();
    assert_eq!(at("name: A\ncolour: red\n"), [(FindingLevel::Warning, 2)]);
    assert_eq!(at("name: A\nlimits:\n  tries: many\n"), [(FindingLevel::Error, 3)]);
    assert_eq!(at("name: A\nstages:\n  - { id: a, name: A, agent: ghost, limit: 1 }\n"), [(FindingLevel::Error, 3)]);
    assert_eq!(at("name: A\nname: B\n"), [(FindingLevel::Error, 2)], "the second key");
    assert_eq!(at("name: A\nx: &a [1]\ny: *a\n"), [(FindingLevel::Error, 3)], "no aliases");
    assert_eq!(at("name: [A\n").len(), 1, "a syntax error has a line too");
}

#[test]
fn a_loop_without_why_is_an_error_for_that_loop_only() {
    let parsed = parse("name: A\nagents: { w: { program: claude } }\nloops:\n  - { id: x, name: X, kind: watcher, every: 1h, run: { agent: w, prompt: p.md } }\n  - { id: y, name: Y, kind: watcher, why: Because., every: 1h, run: { agent: w, prompt: p.md } }\n");
    let f = parsed.file.unwrap().base;
    assert_eq!(f.loops.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), ["y"]);
    assert_eq!((f.broken_loops[0].id.as_str(), f.broken_loops[0].line), ("x", 4));
}

#[test]
fn paths_stay_inside_the_group_folder() {
    for bad in ["../x", "a/../../x", "/etc/x", "C:\\x", "c:x", "\\\\host\\x", "a:stream", ""] {
        assert!(inside(bad).is_err(), "{bad}");
    }
    assert_eq!(inside("out\\status.json").unwrap(), "out/status.json");
}
```

Also `limits_of_size`: over 256 KiB, 40 levels deep, 200 loops or 30 stages is one error, not a hang. `a_check_stage_names_a_stage_that_exists_and_not_itself`. `exactly_one_of_every_cron_event`. `run_has_agent_and_prompt_or_program`. `a_watched_factory_with_stages_warns`.

```rust
#[test]
fn the_reference_in_the_appendix_parses_without_findings() {
    let parsed = parse(include_str!("testdata/reference.yaml")); // Appendix A, word for word
    assert_eq!(parsed.findings, []);
    let more = parsed.file.unwrap().more;
    assert_eq!((more.live.for_ms, more.live.extra, more.care_places), (45 * 60_000, 1, 1));
    assert_eq!(more.stages["build"].uses, ["screen"]);
}

#[test]
fn power_that_a_file_cannot_give() {
    let line = |text: &str| parse(text).findings.iter().find(|f| f.level == FindingLevel::Error).map(|f| f.line);
    assert_eq!(line("name: A\nstanding: [{ push: { remote: origin, branch: main } }]\n"), Some(2), "only a window grants it");
    assert_eq!(line("name: A\nagents:\n  w: { program: claude, env: { API_TOKEN: abc } }\n"), Some(3), "a secret by name only");
    assert_eq!(line("name: A\nagents:\n  w: { program: claude, denied: ['--allow-all'] }\n"), Some(3), "a tool name is no option");
}
```

Also `names_must_exist`: `uses`, `after`, `repair`, `start`, `roles`, `stages` and `except` of a guard name something that exists, each with its line. `loops_that_wait_for_each_other_are_an_error`. `planner_is_a_name_or_a_block`. `a_model_that_is_not_in_the_list_of_its_agent_is_an_error`.

- [ ] **Step 2:** `cargo test -p canvas-model works::keeper` → FAIL (module missing).
- [ ] **Step 3: Implement.** `yaml.rs`: a `MarkedEventReceiver` of `yaml_rust2::parser::Parser` builds `Node`s with a stack; `Marker::line()` starts at 1; refuse aliases, a second document and duplicate keys. `file.rs`: one reader for each block; each reader removes the keys that it knows, and the rest become warnings. Durations use `bus::parse_duration` (`bus.rs:419`), times `bus::parse_hhmm` (`bus.rs:412`). `guards.disk_free_gb` and `memory_free_gb` become two `GuardSpec`s with the ids `disk` and `memory`. An `env` name with `KEY`, `TOKEN`, `SECRET` or `PASSWORD` is an error that names `secrets`.
- [ ] **Step 4:** the same command → PASS. `cargo clippy -p canvas-model --all-targets -- -D warnings` → clean.
- [ ] **Step 5:** Commit `Factory file parser with line numbers`.

### Task 2: What the owner approves

**Files:** Create `crates/canvas-model/src/works/keeper/trust.rs`.

**Interfaces:**
- Consumes: `EngineFile` (Task 1).
- Produces:
  - `pub struct TrustPart { pub what: String, pub fields: Vec<String> }`, `pub struct Approval { pub fingerprint: String, pub parts: Vec<TrustPart>, pub file: EngineFile, pub by: String, pub at_ms: u64, pub standing: Vec<Standing> }` (Task 3)
  - `trust::parts(file: &EngineFile, hashes: &BTreeMap<String, String>) -> Vec<TrustPart>`; `hashes` = path in the group folder → SHA-256, given by the caller
  - `trust::named_files(file: &EngineFile) -> Vec<String>`: programs and arguments that can be files in the group folder
  - `trust::fingerprint(parts: &[TrustPart]) -> String`
  - `trust::difference(old: &[TrustPart], new: &[TrustPart]) -> Vec<String>`: one readable line for each change
  - `trust::effective(live: &EngineFile, approval: Option<&Approval>, parts: &[TrustPart]) -> Effective { file: EngineFile, waits: Vec<String>, difference: Option<(String, Vec<String>)> }` (new fingerprint, lines)

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn power_changes_the_fingerprint_and_words_do_not() {
    let base = file(FULL);
    let print = |f: &EngineFile| fingerprint(&parts(f, &BTreeMap::new()));
    for change in ["program: opencode", "args: [--yolo]", "cwd: ../..", "model: opus"] { assert_ne!(print(&with_agent(&base, change)), print(&base), "{change}"); }
    let mut calm = base.clone();
    calm.base.name = "Other".into();
    calm.base.stages[0].limit = 1;
    calm.base.loops[0].why = "Another reason.".into();
    assert_eq!(print(&calm), print(&base));
}

#[test]
fn a_changed_file_continues_with_the_approved_commands_and_asks() {
    let old = file(FULL);
    let approval = approve(&old);
    let mut live = old.clone();
    live.base.agents.get_mut("writer").unwrap().args = vec!["--other".into()];
    live.base.stages[0].limit = 5;
    let now = effective(&live, Some(&approval), &parts(&live, &BTreeMap::new()));
    assert_eq!(now.file.base.agents["writer"].args, Vec::<String>::new(), "the approved command");
    assert_eq!(now.file.base.stages[0].limit, 5, "a limit is not power");
    assert_eq!(now.difference.unwrap().1, ["agent writer: args [] → [--other]"]);
}

#[test]
fn nothing_runs_without_an_approval() {
    let now = effective(&file(FULL), None, &[]);
    assert!(now.file.base.agents.is_empty() && now.file.base.loops.is_empty());
}

#[test]
fn a_changed_script_stops_only_what_uses_it() {
    // `program: [python, tools/check.py]`: the content of tools/check.py is part of the approval.
    let now = effective(&bot(), Some(&approve_with(&bot(), "tools/check.py", "aa")), &parts(&bot(), &hashes("tools/check.py", "bb")));
    assert_eq!(now.waits, ["loop links: tools/check.py changed"]);
}
```

Also `every_command_of_the_file_is_a_part` (for each program key of *Appendix A*: change it, the fingerprint changes; a new key of type `Program` in `spec.rs` that `parts` does not read fails this test, because the test walks the serialized `EngineFile` for each field `program`), `a_new_approval_keeps_the_standing_approvals`, and `parts_cannot_run_together`: `args: ["a b"]` and `args: [a, b]` have different fingerprints (length-prefixed fields).

- [ ] **Step 2:** `cargo test -p canvas-model works::keeper::trust` → FAIL.
- [ ] **Step 3: Implement.** Parts: the list in *Safety*, `brief.send` and `status`. Prompt files and `rules` are data for an agent and are not parts. An agent or loop that is new and not approved is left out of `file` and named in `waits`. The approved content of a changed script is gone, so its loop or agent waits.
- [ ] **Step 4:** PASS. **Step 5:** Commit `Factory approval: parts, fingerprint and difference`.

### Task 3: Standing approvals

**Files:** Create `crates/canvas-model/src/works/keeper/standing.rs`.

**Interfaces:**
- Consumes: `Actor` (`canvas-model/src/todos.rs`), `Clock`.
- Produces:

```rust
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StandingAction { Publish { place: String }, DeleteWithCopy { folder: String, copy_to: String }, MergeAfter { target: String, check: String }, Push { remote: String, branch: String }, #[serde(other)] Unknown }
pub struct Standing { pub id: String, pub rev: u64, pub action: StandingAction, pub only: Vec<String> /* loops or stages; empty: all */, pub per_day: u32, pub why: String, pub proposed_by: String, pub granted_by: String, pub granted_ms: Option<u64>, pub until_ms: u64, pub ended_ms: Option<u64>, pub used: Vec<Use> /* last 50 */ }
pub struct Use { pub at_ms: u64, pub item: String, pub run: String, pub outcome: Option<bool> }
pub fn propose(list: &mut Vec<Standing>, action: StandingAction, only: Vec<String>, why: &str, by: &Actor) -> Result<String, String>
pub fn grant(list: &mut Vec<Standing>, id: &str, rev: u64, until_ms: u64, by: &Actor, now_ms: u64) -> Result<(), String>
pub fn end(list: &mut Vec<Standing>, id: &str, why: &str, now_ms: u64) -> Result<(), String>
pub fn covers<'a>(list: &'a [Standing], wanted: &StandingAction, at: &str, clock: &Clock) -> Option<&'a Standing>
pub fn reserve(list: &mut [Standing], id: &str, item: &str, run: &str, now_ms: u64) -> Result<LogLine, String>
```

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn only_a_person_grants_and_only_what_the_person_saw() {
    let mut list = vec![];
    let id = propose(&mut list, push("origin", "main"), vec![], "Each release needs it.", &agent("s1")).unwrap();
    assert!(covers(&list, &push("origin", "main"), "release", &at(NOW)).is_none(), "a proposal has no effect");
    for by in [agent("s1"), Actor::bot("factory")] { assert!(grant(&mut list, &id, 1, NOW + DAY, &by, NOW).unwrap_err().contains("person")); }
    assert!(grant(&mut list, &id, 2, NOW + DAY, &you(), NOW).unwrap_err().contains("changed"));
    assert!(grant(&mut list, &id, 1, NOW + 91 * DAY, &you(), NOW).is_err(), "at most 90 days");
    grant(&mut list, &id, 1, NOW + DAY, &you(), NOW).unwrap();
    assert!(covers(&list, &push("origin", "main"), "release", &at(NOW)).is_some());
}

#[test]
fn it_covers_the_exact_place_until_its_end() {
    let list = granted(push("origin", "main"), NOW + DAY);
    for other in [push("origin", "main2"), push("Origin", "main"), push("origin", "*"), publish("site")] { assert!(covers(&list, &other, "release", &at(NOW)).is_none()); }
    assert!(covers(&list, &push("origin", "main"), "release", &at(NOW + DAY)).is_none());
}

#[test]
fn money_and_unknown_kinds_are_refused() {
    for text in [r#"{"kind":"pay","place":"shop"}"#, r#"{"kind":"money"}"#, r#"{"kind":"rights"}"#] {
        let action: StandingAction = serde_json::from_str(text).unwrap();
        assert!(propose(&mut vec![], action, vec![], "", &you()).is_err(), "{text}");
    }
}
```

  Also: `a_use_is_counted_before_the_run_and_the_day_limit_holds`, `a_clock_that_went_back_gives_no_new_uses` (the day limit counts uses in the last 24 h and all uses "in the future"), `a_wrong_place_in_the_report_ends_the_approval`, `a_place_with_a_pattern_or_a_control_character_is_refused`, `an_ended_approval_cannot_be_granted_again`.
- [ ] **Step 2:** `cargo test -p canvas-model works::keeper::standing` → FAIL. **Step 3:** Implement the rules of *Safety*. Places are compared byte for byte; folders after `file::inside` or against `folders`. **Step 4:** PASS. **Step 5:** Commit `Standing approvals with scope, end and log`.

### Task 4: Status files, in and out

**Files:** Create `crates/canvas-model/src/works/keeper/watched.rs`.

**Interfaces:**
- Consumes: `WatchedStatus`, `Control`, `RunState` (plan 0).
- Produces: `watched::read(text: &str) -> Result<WatchedStatus, String>`; `watched::view(last: Option<&WatchedStatus>, problem: Option<&str>, now_ms: u64) -> WatchedView { state: RunState, headline: String, age_ms: Option<u64> }`; `pub const OLD_MS: u64 = 15 * 60_000`; `watched::control(file: &FactoryFile, approval: &Approval, id: &str) -> Result<FileAct, String>`, `pub enum FileAct { Create(String), Delete(String) }`; `watched::write(status: &WatchedStatus) -> String`: the status file of a factory that Atelier runs, for other programs, in the same format.

- [ ] **Step 1: Write the failing tests.** `sixteen_minutes_is_old`: `state` is `Unknown`, headline `Status is old`. `a_time_in_the_future_is_unknown`: `at` more than 5 minutes ahead gives `Unknown` and "The clocks differ". `a_cut_file_keeps_the_last_good_status_and_its_age`. `unknown_fields_and_states_are_kept_calm`: an unknown state word reads as `Unknown`, not as an error. `at_as_number_or_text`: `at` accepts milliseconds and RFC 3339. `long_lists_are_cut`: 10,000 runs give 200 and a count. `a_control_needs_the_approved_file`: a control whose path differs from the approval is refused; a path outside the folder is refused. `what_atelier_writes_atelier_can_watch`: `read(write(x)) == x`, so one engine can watch the other during a handover. `the_status_format_is_stable`: the written text equals a stored file, byte for byte.
- [ ] **Step 2:** `cargo test -p canvas-model works::keeper::watched` → FAIL.
- [ ] **Step 3: Implement** with `paths::parse_rfc3339_ms` from `canvas-common`. The caller passes the last good status.
- [ ] **Step 4:** PASS. **Step 5:** Commit `Status files, in and out`.

### Task 5: Slots, loop states and history

**Files:** Create `crates/canvas-model/src/works/keeper/when.rs`, `loops.rs`.

**Interfaces:**
- Consumes: `LoopSpec`, `LoopState`, `LoopResult`, `LoopRecord` (plan 0); `Clock` (Task 1).
- Produces:
  - `when::Cron::parse(text: &str) -> Result<Cron, String>`, `Cron::due(&self, last: Option<&str>, clock: &Clock) -> Option<String>` (the slot as local text `2026-10-25T02:30`)
  - `when::every_due(last_ms: Option<u64>, every_ms: u64, clock: &Clock) -> Option<u64>`
  - `loops::grace(every_ms: u64, given: Option<u64>) -> u64`
  - `loops::state(timing: &Timing, now_ms: u64) -> LoopState`, `pub struct Timing { pub paused: bool, pub event: bool, pub interval_ms: Option<u64>, pub grace_ms: u64, pub due_ms: Option<u64>, pub last_ms: Option<u64>, pub last_failed: bool }`
  - `loops::record(rec: &mut LoopRecord, result: LoopResult)`, `loops::keep_it(rec: &LoopRecord, kind: LoopKind, now_ms: u64) -> bool`
  - `loops::freedom_after(rec: &mut LoopRecord, failed: bool) -> Option<u8>`

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn late_then_missed() {
    let t = |ago: u64| Timing { interval_ms: Some(HOUR), grace_ms: grace(HOUR, None), due_ms: Some(NOW - ago), last_ms: Some(NOW - ago - HOUR), ..Timing::default() };
    assert_eq!(grace(HOUR, None), 15 * MIN);
    assert_eq!(grace(10 * MIN, None), 10 * MIN, "at least 10 minutes");
    assert_eq!([state(&t(0), NOW), state(&t(MIN), NOW), state(&t(16 * MIN), NOW)], [LoopState::OnTime, LoopState::Late, LoopState::Missed]);
    assert_eq!(state(&Timing { event: true, last_ms: Some(1), ..Timing::default() }, NOW), LoopState::OnTime, "an event loop is never late");
    assert_eq!(state(&Timing { interval_ms: Some(HOUR), due_ms: Some(NOW + MIN), ..Timing::default() }, NOW), LoopState::New);
}

#[test]
fn a_clock_change_never_repeats_a_slot() {
    let daily = Cron::parse("30 2 * * *").unwrap();
    let first = daily.due(Some("2026-10-24T02:30"), &at("2026-10-25T02:30", 120)).unwrap();
    assert_eq!(first, "2026-10-25T02:30");
    assert_eq!(daily.due(Some(&first), &at("2026-10-25T02:30", 60)), None, "the hour that occurs twice");
    assert_eq!(daily.due(Some(&first), &at("2026-10-24T02:30", 120)), None, "the clock went back a day");
    assert_eq!(daily.due(Some("2026-03-28T02:30"), &at("2026-03-29T03:00", 120)).as_deref(), Some("2026-03-29T02:30"), "an hour that does not exist");
}

#[test]
fn a_week_away_is_one_run() {
    assert_eq!(every_due(Some(NOW - 7 * DAY), HOUR, &clock(NOW)), Some(NOW), "one run, not 168");
    assert_eq!(every_due(Some(NOW + 3 * DAY), HOUR, &clock(NOW)), Some(NOW), "a last run far in the future is not believed");
    assert_eq!(every_due(Some(NOW + MIN), HOUR, &clock(NOW)), None);
}

#[test]
fn keep_it_is_asked_once_and_only_of_makers() {
    let mut rec = LoopRecord::default();
    for n in 0..50 { record(&mut rec, nothing(NOW + n * 8 * HOUR)); }
    let now = NOW + 50 * 8 * HOUR;
    assert!(keep_it(&rec, LoopKind::Maker, now) && !keep_it(&rec, LoopKind::Watcher, now));
    rec.keep_asked = true;
    assert!(!keep_it(&rec, LoopKind::Maker, now));
}
```

Also `history_has_limits` (60 and 200; `nothing_in_a_row` counts on past 60), `freedom_falls_after_a_failure_and_never_rises_alone`, `cron_refuses_what_it_does_not_know` (`@daily`, 6 fields, `61 * * * *`), `a_cron_that_never_occurs_ends` (`0 0 31 2 *`: search stops after 4 years).

- [ ] **Step 2:** `cargo test -p canvas-model works::keeper` → FAIL.
- [ ] **Step 3: Implement.** `Cron::due` looks back from the current local minute to the last match, at most 4 years by day steps, and gives it only if it is later than `last` as text. If `last` is more than one day ahead of the local time, it is not believed. A failed last run gives `Failed` until the next good run; `Paused` wins over all.
- [ ] **Step 4:** PASS. **Step 5:** Commit `Loop schedule, states and history`.

### Task 6: Lanes

**Files:** Create `crates/canvas-model/src/works/keeper/lanes.rs`.

**Interfaces:**
- Consumes: `Lane` (plan 0), `standing::covers` (Task 3).
- Produces: `pub struct LaneHint { pub kind: String, pub new_feature: bool, pub changes_decision: bool, pub money: bool, pub deletes: bool, pub publishes: bool, pub rights: bool, pub rules: bool, pub large: bool, pub undo: Option<bool>, pub restores: bool, pub proof: bool, pub action: Option<StandingAction> }`; `lanes::settle(suggested: Option<Lane>, maker: &LaneHint, checker: Option<&LaneHint>, seen: &Seen, inside_goal: bool, learned: &Learned, approval: Option<&Standing>) -> (Lane, &'static str)`; `pub struct Seen { pub changed_rules: bool, pub deleted_files: usize, pub changed_lines: usize, pub outside_folder: bool }`; `Learned::answer(&mut self, kind: &str, lane: Lane, good: bool) -> Option<Offer>`; `Learned::accept(&mut self, kind: &str)`; `Learned::back(&mut self, kind: &str)`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn hard_limits_win_over_everything() {
    let learned = learned_down("export", Lane::Do);
    for set in [|h: &mut LaneHint| h.money = true, |h| h.publishes = true, |h| h.deletes = true, |h| h.rights = true, |h| h.rules = true] {
        let mut hint = safe("export");
        set(&mut hint);
        assert_eq!(settle(Some(Lane::Do), &hint, Some(&safe("export")), &Seen::default(), true, &learned, None).0, Lane::Ask, "one of the two says so");
        assert_eq!(settle(Some(Lane::Do), &safe("export"), Some(&hint), &Seen::default(), true, &learned, None).0, Lane::Ask);
    }
    assert_eq!(settle(Some(Lane::Do), &safe("x"), Some(&safe("x")), &Seen { changed_rules: true, ..Seen::default() }, true, &learned, None).0, Lane::Ask, "code saw it");
}

#[test]
fn unclear_work() {
    let hint = |undo| LaneHint { undo, restores: false, ..safe("x") };
    assert_eq!(settle(None, &hint(Some(true)), None, &Seen::default(), true, &Learned::default(), None).0, Lane::Show);
    assert_eq!(settle(None, &hint(None), None, &Seen::default(), true, &Learned::default(), None).0, Lane::Ask);
    assert_eq!(settle(Some(Lane::Show), &hint(Some(true)), None, &Seen::default(), false, &Learned::default(), None).0, Lane::Ask, "outside a goal");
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
}
```

Also `a_standing_approval_opens_only_its_own_limit` (`publish` covers `publishes`; the same step with `money`, `rights` or `rules` stays `Ask`; the lane becomes `Show`, or `Do` with proof and undo), `do_needs_proof_and_a_check` (without a checker hint the lane is `Show`) and `an_offer_is_made_once_until_a_bad_answer`.

- [ ] **Step 2:** `cargo test -p canvas-model works::keeper::lanes` → FAIL. **Step 3:** Implement in this order: money, rights, rules → `ask`; publishing and deletion → `ask` without a standing approval; new feature, changed decision or large → `ask`; outside a goal or note and not a restore → `ask`; learned lane; the stricter of suggestion and checker; unclear rule. `large` = more than 600 changed lines or the agent says so. **Step 4:** PASS. **Step 5:** Commit `Lanes with fixed limits and learning`.

### Task 7: Budget for each agent program

**Files:** Create `crates/canvas-model/src/works/keeper/budget.rs`, `testdata/limits/*.txt`.

**Interfaces:**
- Consumes: `BudgetMode { Normal, Turbo, Slow, Hold }`, `BudgetSpec` (plan 0), `BudgetMore` (Task 1).
- Produces:

```rust
pub enum Fault { Limit { resets_ms: Option<u64> }, Login }
pub fn fault(program: &str, exit: Option<i32>, tail: &str, clock: &Clock) -> Option<Fault>
pub struct ProgramBudget { pub mode: BudgetMode, pub over: Option<Override>, pub samples: Vec<Sample>, pub hold: Option<HoldRec>, pub probe: Option<String> /* run id */, pub backoff: u32 }
pub struct Override { pub mode: BudgetMode, pub until_ms: Option<u64>, pub until_reset: bool, pub cap: Option<f32>, pub by: String }
pub struct Sample { pub at_ms: u64, pub used: f32, pub resets_ms: Option<u64> }
pub struct HoldRec { pub why: HoldWhy /* Limit, Login, Owner */, pub until_ms: Option<u64> }
impl ProgramBudget {
    pub fn pace(&mut self, spec: &BudgetSpec, more: &BudgetMore, clock: &Clock);           // samples → mode
    pub fn places(&self, max: u32, who: Who /* Owner, Planner, Other, Exempt */, spec: &BudgetSpec, more: &BudgetMore, clock: &Clock) -> Places
    pub fn hit(&mut self, fault: &Fault, clock: &Clock);
    pub fn worked(&mut self);
}
pub enum Places { Up(u32), ProbeFirst, None { why: String, until_ms: Option<u64> } }
```

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn speed_against_the_time_left_with_hysteresis() {
    let mut b = with_window(5 * HOUR); // the window resets in 5 h and lasts 5 h
    b.sample(0.10, HOUR); b.pace_now();
    assert_eq!(b.mode, BudgetMode::Normal, "10 % after 20 % of the time");
    b.sample(0.50, 2 * HOUR); b.pace_now();
    assert_eq!(b.mode, BudgetMode::Slow, "at this speed the end comes too early");
    b.sample(0.51, 3 * HOUR); b.pace_now();
    assert_eq!(b.mode, BudgetMode::Slow, "not back at once");
    b.sample(0.52, 4 * HOUR); b.pace_now();
    assert_eq!(b.mode, BudgetMode::Normal);
}

#[test]
fn one_small_test_before_all_start_again() {
    let mut b = budget();
    b.hit(&Fault::Limit { resets_ms: Some(NOW + HOUR) }, &at(NOW));
    assert!(matches!(b.places_for(Who::Other, NOW), Places::None { until_ms: Some(t), .. } if t == NOW + HOUR));
    assert_eq!(b.places_for(Who::Other, NOW + HOUR + MIN), Places::ProbeFirst);
    b.worked();
    assert_eq!(b.places_for(Who::Other, NOW + HOUR + MIN), Places::Up(4));
}
```

  Also:
  - Messages: `a_limit_message_is_found_for_each_program` (one fixture for each of `claude`, `copilot`, `opencode`, with and without a reset time), `a_good_exit_is_never_a_fault`, `text_about_limits_in_the_task_is_no_limit` (more than 40 lines before the end), `a_limit_without_a_time_backs_off` (30 min, 1 h, 2 h, 4 h, 5 h), `a_reset_time_in_the_past_or_over_8_days_is_not_believed`.
  - Login: `a_login_fault_is_its_own_pause` (alert kind `Login`, no end time, only this program; a person's "try again" or a new sign-in makes a probe each 15 min, not a try of a step).
  - Modes: `an_old_sample_is_unknown_and_not_low`, `turbo_ends_at_its_time_or_after_a_reset`, `an_override_ends_at_its_cap`, `the_reserve_is_only_for_the_owner_in_each_mode`, `the_mode_gives_places_model_and_planner_interval`, `an_exempt_step_ignores_slow_but_never_a_limit` (only a person makes a step exempt), `one_program_on_hold_does_not_stop_another`.
- [ ] **Step 2:** `cargo test -p canvas-model works::keeper::budget` → FAIL.
- [ ] **Step 3: Implement.** The use is compared with an even line to the cap (see *Values the spec leaves open*). The probe is a run with role `Probe`, a fixed prompt "Answer with OK." and the cheapest entry of `models`. One table of patterns for each program: take the wording from the program's own public documentation or its installed text, and name the source in a comment. Do not cause a real limit. A limit that hits the same item 3 times while the program works for other items is a try: the text is then probably the task's own. Nothing here can buy usage: no code path has a purchase.
- [ ] **Step 4:** PASS. **Step 5:** Commit `Budget for each agent program`.

### Task 8: One-user resources and guards

**Files:** Create `crates/canvas-model/src/works/keeper/resources.rs`, `guards.rs`.

**Interfaces:**
- Consumes: `ResourceSpec`, `GuardSpec` (Task 1).
- Produces:

```rust
pub struct ResourceRec { pub run: Option<String>, pub owner_until_ms: Option<u64>, pub broken: bool, pub repair_ms: Option<u64> }   // in the state
pub struct ResourceFact { pub outside: Option<String> /* a program or another factory */, pub ready: Option<bool> }
pub enum Free { Yes, Held { by: String, until_ms: Option<u64> }, NotReady }
pub fn free(rec: &ResourceRec, fact: &ResourceFact, now_ms: u64) -> Free
pub fn take(recs: &mut BTreeMap<String, ResourceRec>, uses: &[String], run: &str) -> bool   // all or none
pub struct GuardRec { pub level: GuardLevel, pub good_since_active: Option<u64>, pub history: Vec<(u64, f64)>, pub started: bool }
pub enum GuardLevel { Good, Early, Floor }
pub fn step(rec: &mut GuardRec, spec: &GuardSpec, value: Option<f64>, active_ms: u64) -> Option<GuardLevel>   // Some: it changed
pub fn holds(spec: &GuardSpec, level: GuardLevel, stage: &str) -> bool
```

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn all_resources_or_none() {
    let mut recs = recs(["screen", "phone"]);
    assert!(take(&mut recs, &uses(["phone"]), "r1"));
    assert!(!take(&mut recs, &uses(["screen", "phone"]), "r2"));
    assert_eq!(recs["screen"].run, None, "no half claim, so no two runs can wait for each other");
}

#[test]
fn a_guard_has_an_early_level_a_fast_fall_and_no_flicker() {
    let mut g = disk_guard(10.0); // early 15
    assert_eq!(g.see(40.0), None);
    assert_eq!(g.see(14.0), Some(GuardLevel::Early));
    assert_eq!(g.see(9.0), Some(GuardLevel::Floor));
    assert_eq!(g.see(16.0), None, "above the early level for 2 minutes first");
    g.wait(2 * MIN);
    assert_eq!(g.see(16.0), Some(GuardLevel::Good));
    for n in 0..5 { g.wait(MIN); g.see(60.0 - 9.0 * n as f64); }
    assert_eq!(g.level(), GuardLevel::Early, "24 GB, but it falls 9 GB each minute");
}
```

  Also: `the_owners_claim_waits_for_the_run_and_then_holds` (a claim never kills a run), `a_claim_ends_by_time`, `a_program_outside_the_factory_holds_it`, `the_same_resource_of_another_factory_is_held`, `not_ready_starts_one_repair_and_not_two` (one repair each 30 min; after 3 without success an alert), `the_repair_may_use_the_broken_resource_and_nobody_else`, `an_ended_run_gives_all_back`, `early_starts_the_loop_of_the_guard_once`, `floor_holds_only_its_stages_and_not_its_exceptions`, `an_unknown_value_holds_nothing_and_says_so`, `each_drive_has_its_own_floor`.
- [ ] **Step 2:** `cargo test -p canvas-model works::keeper` → FAIL. **Step 3:** Implement; `Early` starts the guard's loop and holds nothing; `Floor` holds new work. **Step 4:** PASS. **Step 5:** Commit `One-user resources and guards`.

### Task 9: Prompts and the result contract

**Files:** Create `crates/canvas-model/src/works/keeper/talk.rs`, `testdata/prompts/{maker,checker,planner,loop}.md`.

**Interfaces:**
- Consumes: `Proof`, `Lane` (plan 0), `LaneHint` (Task 6), `StandingAction` (Task 3).
- Produces:

```rust
pub struct PromptCtx<'a> { pub template: Option<&'a str>, pub rules: &'a [(String, String)], pub item: &'a WorkItem, pub stage: &'a str, pub role: Role, pub run: &'a str /* folder */, pub again: Option<Again>, pub outside: bool, pub mark: &'a str /* random, from the caller */ }
pub enum Again { Failed(String), Interrupted(String), Partial(String), CheckFailed(String), Flagged(Vec<String>) }
pub fn prompt(ctx: &PromptCtx) -> Result<String, String>
pub struct Report { pub result: Word, pub line: String, pub number: Option<f64>, pub proof: Vec<Proof>, pub links: Vec<(String, String)>, pub lane: Option<Lane>, pub hint: LaneHint, pub verdict: Option<bool>, pub steps: Vec<PlannedStep>, pub until_ms: Option<u64>, pub propose: Option<StandingAction>, pub free: serde_json::Map<String, serde_json::Value> }
pub enum Word { Done, Partial, Blocked, Failed, Deferred, Found, Nothing, Unknown }
pub fn report(role: Role, text: Option<&str>) -> Result<Report, String>
pub struct PlannedStep { pub title: String, pub text: String, pub kind: String, pub parent: String, pub done_when: Vec<String>, pub needs: Vec<String> /* todo ids, or "#2": the second step of this plan */, pub not_before_ms: Option<u64>, pub settings: StepSettings, pub lane: Option<Lane>, pub hint: LaneHint }
pub struct StepSettings { pub agent: Option<String>, pub model: Option<String>, pub effort: Option<String>, pub limit_ms: Option<u64>, pub folder: Option<String>, pub priority: i8, pub exempt: bool }
pub fn accept_plan(report: &Report, open: &[WorkItem], file: &EngineFile) -> (Vec<PlannedStep>, Vec<String>)
```

- [ ] **Step 1: Write the failing tests**
  - `template_rules_step_in_this_order`, with the placeholders `{title} {text} {done_when} {stage} {run} {again} {rules}`. `an_unknown_placeholder_is_an_error_with_its_name`. `a_placeholder_in_the_text_of_a_step_is_not_filled` (one pass; the title `{run}` stays as it is).
  - `outside_text_is_marked_as_data`: between two lines with the random mark; the same mark in the text cannot close it.
  - `the_checker_does_not_see_the_makers_opinion`: it gets the task, `done_when` and the proof targets, not `line` and not the suggested lane.
  - `no_file_is_a_crash`: `report(role, None)` is an error also after exit code 0. `each_word_reads` (all seven); `an_unknown_word_is_a_failure`; `free_fields_survive` (at most 16 KiB).
  - `a_broken_report_never_passes_a_check`.
  - `the_planner_adds_only_steps`: a goal or request, a parent outside its item, over 12 steps, or a step equal to an open one is refused with a reason. `a_plan_cannot_close_answer_or_exempt`: `exempt` is dropped.
  - `settings_come_from_approved_lists`: a model, effort, agent or folder that is not in the file is refused, also `sonnet --allow-all`, and the step keeps the values of its stage.
  - `steps_that_need_each_other_are_refused`.
- [ ] **Step 2:** `cargo test -p canvas-model works::keeper::talk` → FAIL. **Step 3:** Implement. The Keeper itself checks each proof of kind file or picture: in the group folder, exists, newer than the run (the caller gives these facts). A check that passes without one valid proof is a failure. **Step 4:** PASS. **Step 5:** Commit `Prompts and the result contract`.

### Task 10: Asks, the owner's absence, rounds

**Files:** Create `crates/canvas-model/src/works/keeper/asks.rs`, `rounds.rs`.

**Interfaces:**
- Consumes: `Ask`, `NewAsk`, `AskKind`, `AskAnswer`, `NoteState` (plan 0), `standing::covers` (Task 3).
- Produces: `Asks::add(&mut self, new: NewAsk, by: &Actor, clock: &Clock) -> Result<String, String>`; `Asks::answer(&mut self, id: &str, rev: u64, choice: Option<u8>, note: &str, by: &Actor, now_ms: u64) -> Result<AskAnswer, String>`; `Asks::{withdraw, reopen}`; `Asks::take_defaults(&mut self, away: &AwayFacts, clock: &Clock, active_ms: u64) -> Vec<Taken>`; `pub struct Taken { pub ask: String, pub choice: u8, pub by_approval: Option<String> }`; `pub struct AwayFacts { pub hints: BTreeMap<String, LaneHint> /* by ask */, pub standing: Vec<Standing> }`; `pub struct Round { pub id: String, pub title: String, pub build: String, pub started_ms: u64, pub ended_ms: Option<u64>, pub notes: Vec<RoundNote> }`; `pub struct RoundNote { pub id: String, pub words: String, pub picture: String, pub build: String, pub todo: String }`; `Rounds::{start, note, end}`; `rounds::note_state(note: &RoundNote, item: Option<&WorkItem>, open_ask: bool) -> NoteState`; `rounds::shown(rounds: &[Round]) -> Vec<&Round>` (at most 2).

- [ ] **Step 1: Write the failing tests** for the absence

```rust
#[test]
fn a_default_is_taken_only_when_all_conditions_are_true() {
    let ok = Case { default: Some(0), after: 30 * MIN, undo: true, hint: LaneHint::default(), approval: None, wall: 30 * MIN, active: 30 * MIN, about: "", answered: false };
    assert!(ok.taken());
    for (why, case) in [
        ("no default of the author", Case { default: None, ..ok.clone() }),
        ("too short", Case { after: 29 * MIN, ..ok.clone() }),
        ("cannot be undone", Case { undo: false, ..ok.clone() }),
        ("publishes, with no approval", Case { hint: LaneHint { publishes: true, ..LaneHint::default() }, ..ok.clone() }),
        ("money, with an approval of something", Case { hint: LaneHint { money: true, ..LaneHint::default() }, approval: Some(publish("site")), ..ok.clone() }),
        ("about trust", Case { about: "trust", ..ok.clone() }),
        ("about a standing approval", Case { about: "standing:s1", ..ok.clone() }),
        ("about freedom", Case { about: "freedom:links", ..ok.clone() }),
        ("the computer slept", Case { wall: 9 * HOUR, active: MIN, ..ok.clone() }),
        ("the clock went back", Case { wall: 0, active: HOUR, ..ok.clone() }),
        ("answered", Case { answered: true, ..ok.clone() }),
    ] { assert!(!case.taken(), "{why}"); }
}
```

  Also `an_approval_of_the_place_allows_what_cannot_be_undone`, `taken_is_not_answered` (`taken: true`, by "factory"; learning does not count it; the event is `works.taken`, not `works.answered`), `the_owner_wins_in_the_same_tick`, `only_the_author_gives_a_default_and_only_at_the_start`, `a_taken_default_can_be_taken_back`.
- [ ] **Step 2: Write the failing tests** of asks and rounds: `only_a_person_answers` (agent, bot and automation are refused), `an_answer_to_an_old_revision_is_refused`, `the_second_answer_is_refused_and_the_first_stays`, `an_equal_key_folds` (`times` grows, `rev` rises only if the text changed; an empty key never folds), `an_ask_of_a_run_that_ended_stays`, `only_a_person_starts_and_ends_a_round`, `a_note_is_a_request_and_its_state_comes_from_it`, `a_third_round_moves_open_notes_of_the_oldest_to_requests`, `not_right_opens_the_note_again_first_in_order`, `a_round_ends_when_each_note_has_a_verdict`.
- [ ] **Step 3:** `cargo test -p canvas-model works::keeper` → FAIL. **Step 4:** Implement. Note states are computed from the todo, never stored twice. Keep 200 answered asks. The active time at the start of an ask is in `Asks.seen: BTreeMap<String, u64>`, not in the shared `Ask`. → PASS. **Step 5:** Commit `Rules of asks, absence and rounds`.

### Task 11: The queue

**Files:** Create `crates/canvas-model/src/works/keeper/queue.rs`.

**Interfaces:**
- Consumes: Tasks 7, 8, 9.
- Produces:

```rust
pub enum ItemClass { Live, Care, RoundNote, Request, Goal, Finding }                       // order of work
pub struct WorkItem { pub id: String, pub title: String, pub text: String, pub kind: String, pub class: ItemClass, pub goal: Option<String>, pub goal_rank: u32, pub rank: f64, pub parent: Option<String>, pub done_when: Vec<String>, pub lane: Option<Lane>, pub needs: Vec<(String, NeedState)>, pub owner: bool, pub outside: bool, pub open_steps: u32, pub text_hash: String, pub created_ms: u64 }
pub enum NeedState { Open, Done, Failed, Cancelled, Missing }
pub struct ItemRec { pub stage: String, pub tries: u32, pub partial: u32, pub crashed_resume: bool, pub settings: StepSettings, pub not_before_ms: Option<u64>, pub hold: Option<Hold>, pub aside: Option<String>, pub place: Option<i64> /* order by a person */, pub queued_ms: Option<u64>, pub long_told_ms: Option<u64>, pub replanned: bool, pub planned: Option<String>, pub maker_run: Option<String>, pub session: Option<(String, String)> /* agent, conversation id */, pub last: Option<Again> }
pub struct Hold { pub why: String, pub by: String, pub until: Until }
pub enum Until { Person, Time(u64), Step(String), Resource(String), Budget(String) }
pub enum Waits { Ready, StageFull, Hold(String), Aside(String), Time(u64), Step(String), BadNeed { id: String, state: NeedState }, Resource(String, String), Guard(String), Budget(String, Option<u64>), PlaceForGoals, LongInLive, NeedsAnswer, NotApproved(String), Role(String), Paused(String) }
impl Waits { pub fn words(&self) -> String }
pub fn waits(item: &WorkItem, rec: &ItemRec, view: &QueueView) -> Waits
pub fn order(items: &[WorkItem], recs: &BTreeMap<String, ItemRec>, live: bool) -> Vec<usize>
pub fn act(rec: &mut ItemRec, act: &QueueAct, by: &Actor, now_ms: u64) -> Result<(), String>
```

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn a_bad_need_is_said_and_never_waits_in_silence() {
    for (state, words) in [(NeedState::Failed, "it waits for A, which failed"), (NeedState::Cancelled, "it waits for A, which is cancelled"), (NeedState::Missing, "it waits for A, which does not exist")] {
        let w = waits_of(step("B").needs("A", state));
        assert!(matches!(w, Waits::BadNeed { .. }));
        assert_eq!(w.words(), words);
    }
}
```

  Also:
  - `a_step_waits_for_steps_and_for_a_time`; `a_need_that_opens_again_waits_again`; `needs_in_a_circle_are_bad_needs` (each member says so, no endless loop).
  - `the_order_of_work` (live, care, note, request, goal, finding; then `place`, priority of the settings, rank); `a_persons_order_wins_inside_its_class_only`.
  - `a_hold_ends_by_its_condition` (time, step done, resource free, program free) and `a_hold_of_a_person_ends_only_by_a_person`; `aside_leaves_the_queue_and_keeps_its_reason`; `an_agent_may_hold_its_own_step_only`.
  - `a_long_wait_is_told_once_a_day_and_a_retry_does_not_reset_it`: 3 failures and a restart between, `queued_ms` stays; only done, cancel or a person's hold clears it.
  - `an_exclusive_kind_runs_only_in_its_role`: `roles: { merge: release }`; the step of kind `merge` at another stage gives `Role("release")`.
  - `settings_of_the_step_win_over_its_stage_and_the_mode` (step, then person's mode, then stage, then agent).
- [ ] **Step 2:** `cargo test -p canvas-model works::keeper::queue` → FAIL. **Step 3:** Implement. Todo relations are the source of `needs`; the book gives `Cancelled` and `Missing`, the Keeper gives `Failed` (item with an open ask after its tries). **Step 4:** PASS. **Step 5:** Commit `Queue: needs, holds, order and reasons`.

### Task 12: The decision core

**Files:** Fill `crates/canvas-model/src/works/keeper/state.rs`; create `decide.rs`, `repair.rs`, `live.rs` content.

**Interfaces:**
- Consumes: Tasks 1 to 11.
- Produces (the types marked * are written in Task 1):

```rust
pub struct KeeperState { pub version: u32, pub seq: u64, pub owner: String, pub engine: Engine, pub items: BTreeMap<String, ItemRec>, pub runs: BTreeMap<String, RunRec>, pub loops: BTreeMap<String, LoopRecord>, pub budgets: BTreeMap<String, ProgramBudget>, pub resources: BTreeMap<String, ResourceRec>, pub guards: BTreeMap<String, GuardRec>, pub planner: PlannerRec, pub live: Option<Live>, pub learned: Learned, pub failures: Vec<Failure>, pub alerts: BTreeMap<String, AlertRec> /* by fold key */, pub outbox: Vec<Effect>, pub active_ms: u64, pub last_mono_ms: u64, pub goal_turn: bool, pub brief_day: String, pub next_run: u64 }
pub enum Engine { Running, Paused { by: String, why: String, since_ms: u64 }, Stopped { by: String, since_ms: u64 }, HandedOver { to: String, since_ms: u64 } }
pub struct RunRec { pub phase: Phase, pub item: Option<String>, pub loop_id: Option<String>, pub role: Role, pub stage: String, pub program: String, pub uses: Vec<String>, pub care: bool, pub started_ms: u64, pub started_active: u64, pub beat: Beat, pub beat_active_ms: u64, pub standing: Option<String>, pub kill: Option<Why> }
pub enum Phase { Intended, Running, Ended(Outcome) }                                       // *
pub enum Role { Maker, Checker, Planner, Loop, Probe }                                     // *
pub struct Beat { pub bytes: u64, pub cpu_ms: u64, pub helpers: u64 }                      // *
pub enum Outcome { Good, Failed(String), Crashed(String), Fault(Fault), Interrupted, Stopped, NoProgress, OverTime }   // *
pub enum RunFact { Unclaimed, Void, Live(Beat), Dead, Result(Outcome, Option<Report>, Vec<String> /* flags of the check program */) }   // *
pub struct Facts { pub file: EngineFile, pub waits: Vec<String> /* not approved */, pub items: Vec<WorkItem>, pub runs: BTreeMap<String, RunFact>, pub resources: BTreeMap<String, ResourceFact>, pub guards: BTreeMap<String, Option<f64>>, pub meters: BTreeMap<String, Sample>, pub live_request: Option<String>, pub stop: Stop, pub acts: Vec<PersonAct>, pub asks: Asks, pub standing: Vec<Standing>, pub done: BTreeSet<String>, pub events: Vec<String> }
pub enum Stop { No, Pause, Now, Emergency }
pub struct Live { pub until_active: u64, pub since_ms: u64, pub request: String }
pub enum Action { Start(String), Kill(String, Why), Apply(Effect) }
pub struct Effect { pub key: String, pub what: What }
pub enum What { Todo(Vec<TodoOp>), Ask(NewAsk), Taken(Taken), Alert { fold: String, kind: AlertKind, text: String }, Brief(String), LoopEvent { id: String, result: LoopResult }, StandingLog(LogLine), TellSender { item: String, text: String } }
pub fn decide(state: &KeeperState, facts: &Facts, clock: &Clock) -> (KeeperState, Vec<Action>)
pub fn repair(state: &KeeperState, facts: &Facts, clock: &Clock) -> (KeeperState, Vec<Action>)
```

- [ ] **Step 1: Write the failing tests** of order, tries and time. A small builder `sim()` holds state, facts and clock and plays the runner. Tests of the core never sleep.

```rust
#[test]
fn a_start_is_an_intent_first() {
    let mut s = sim().stage("build", 1).step("A");
    let actions = s.tick();
    assert_eq!(actions, [Action::Start("r1".into())]);
    assert_eq!(s.state.runs["r1"].phase, Phase::Intended, "the state that the caller saves before it acts");
    assert_eq!(s.tick(), [], "the same facts start nothing twice");
}

#[test]
fn the_order_of_work() {
    let s = sim().stage("build", 9).finding("F").goal_step("G").request("R").note("N").live("L");
    assert_eq!(s.order(), ["L", "N", "R", "G", "F"]);
}

#[test]
fn one_place_stays_for_goals() {
    let mut s = sim().stage("build", 2).request("R1").request("R2").goal_step("G");
    assert_eq!(s.started(), ["R1", "G"]);
    let mut one = sim().stage("build", 1).request("R1").request("R2").goal_step("G");
    assert_eq!(one.play_all(), ["R1", "G", "R2"], "with one place they take turns");
}

#[test]
fn a_finding_never_stands_before_the_owner() {
    let mut s = sim().stage("build", 4).stage_full("check").finding("F").owner_item_at("check", "R");
    assert!(!s.started_at("check").contains(&"F".to_owned()));
}

#[test]
fn three_tries_a_new_plan_then_an_ask() {
    let mut s = sim().stage("build", 1).step("A");
    for _ in 0..3 { s.play(Outcome::Failed("tests".into())); }
    assert_eq!(s.started_role(), Role::Planner, "the Planner may plan it again once");
    s.play_plan(["A"]);
    for _ in 0..3 { s.play(Outcome::Failed("tests".into())); }
    assert_eq!(s.asks(), ["A failed 3 times, also after a new plan"]);
    assert_eq!(s.tick(), []);
}

#[test]
fn a_limit_a_shutdown_and_an_interruption_are_no_try() {
    let mut s = sim().stage("build", 1).step("A");
    for out in [Outcome::Fault(Fault::Limit { resets_ms: None }), Outcome::Fault(Fault::Login), Outcome::Stopped, Outcome::Interrupted] { s.play(out); s.probe_works(); s.wait(6 * HOUR); }
    assert_eq!(s.state.items["A"].tries, 0);
}

#[test]
fn a_silent_worker_that_computes_is_not_stopped() {
    let mut s = sim().stage("build", 1).step("A");
    s.start();
    for _ in 0..90 { s.beat(0, 2_000); s.wait(MIN); }
    assert!(s.kills().is_empty());
    s.wait(31 * MIN);
    assert_eq!(s.kills(), [("r1".to_owned(), Why::NoProgress)]);
}

#[test]
fn sleep_and_clock_changes_stop_nobody() {
    let mut s = sim().stage("build", 1).step("A");
    s.start();
    s.sleep(9 * HOUR); // one tick, a large difference on both clocks
    s.set_wall(-(DAY as i64));
    s.set_wall(7 * DAY as i64);
    assert!(s.kills().is_empty() && s.state.items["A"].tries == 0);
}

#[test]
fn a_storm_of_failures_pauses_with_one_alert() {
    let mut s = sim().stage("build", 4).steps(["A", "B", "C", "D", "E"]);
    s.play_each(Outcome::Failed("no network".into()));
    assert!(matches!(s.state.engine, Engine::Paused { .. }));
    assert_eq!(s.alerts().len(), 1);
}

#[test]
fn the_maker_does_not_check_its_own_step() {
    let mut s = sim().stage("build", 1).check("check", "build").step("A");
    s.play(Outcome::Good);
    let run = s.start();
    assert_eq!((run.role, run.item.as_deref()), (Role::Checker, Some("A")));
    assert_ne!(Some(run.id), s.state.items["A"].maker_run, "a new run with no history of the first");
}
```

  Also: `pause_lets_runs_finish_and_stop_now_ends_them`, `a_failed_check_goes_back_to_the_maker_as_a_try`, `flags_of_the_check_program_are_a_failed_check`, `a_run_with_no_report_is_a_crash_and_a_try`, `an_item_that_closed_or_lost_its_stage_ends_its_run`, `an_effect_is_sent_again_with_the_same_key`, `a_missed_loop_runs_once_after_repair`, `a_loop_after_a_loop_waits_for_its_good_result`, `an_interrupted_program_loop_runs_once_more_and_not_three_times`, `freedom_1_makes_proposals_only`, `findings_share_rounds_down_but_one_may_run_when_nothing_else_is_ready`, `removed_stage_moves_its_items_to_the_first_stage`, `a_working_helper_is_progress`.

- [ ] **Step 2: Write the failing tests** of live mode, care, continuing and approvals

```rust
#[test]
fn live_mode() {
    let mut s = sim().stage("build", 1).long_stage("bench", 1).resource("screen").step("A").long_step("bench", "B");
    s.start(); // A runs
    s.live_request("L");
    assert_eq!(s.started(), ["L"], "one more place for the owner; long work waits");
    assert_eq!(s.waits("B"), "long work waits while you are here");
    s.wait(45 * MIN);
    assert!(s.state.live.is_none());
    assert_eq!(s.effects_with("live:").len(), 1, "one clean-up step");
    s.restart();
    assert_eq!(s.effects_with("live:").len(), 1, "and not a second one");
}

#[test]
fn live_mode_limits() {
    let mut s = sim().stage("build", 1).resource("screen").step_using("A", "screen");
    s.start();
    s.live_request_using("L", "screen");
    assert_eq!(s.started(), Vec::<String>::new(), "never a second user of the screen");
    s.guard_floor_urgent("disk", "cleanup");
    assert_eq!(s.started(), ["cleanup"], "an urgent repair is never stopped");
    let mut agent = sim().stage("build", 1);
    agent.request_from_agent("X");
    assert!(agent.state.live.is_none(), "items of agents do not start it");
}

#[test]
fn an_interrupted_conversation_continues() {
    let mut s = sim().stage("build", 1).step("A");
    s.start_with_session("c-1");
    s.play(Outcome::Interrupted);
    let run = s.start();
    assert_eq!((run.resume.as_deref(), run.again), (Some("c-1"), Some(Again::Interrupted("the computer or the runner stopped".into()))));
    s.play_after(30_000, Outcome::Crashed("no such conversation".into()));
    assert_eq!((s.start().resume, s.state.items["A"].tries), (None, 0), "fresh, and not a try, one time");
}

#[test]
fn a_standing_approval_is_logged_before_the_run() {
    let mut s = sim().stage("release", 1).step_that_pushes("A", "origin", "main").approve(push("origin", "main"));
    assert_eq!(s.tick_kinds(), ["StandingLog"]);
    s.effect_done();
    assert_eq!(s.tick_kinds(), ["Start"]);
    s.play_report_with_place("origin", "other");
    assert!(s.standing_ended() && s.alerts().len() == 1);
}
```

  Also: `the_care_place_is_outside_the_limits_and_only_for_care` (all stages held by a guard: the repair runs, a goal step does not), `one_care_run_at_a_time`, `a_word_ends_live_mode`, `live_time_does_not_run_while_the_computer_sleeps`, `an_away_default_goes_through_the_outbox_once`, `tell_the_sender_the_time_in_a_usage_pause` (one `TellSender` for each request and hold), `alerts_fold_and_repeat_after_their_time`, `emergency_starts_nothing_also_after_a_restart`, `handed_over_starts_nothing`.

- [ ] **Step 3: Write the failing tests** of repair: `unclaimed_is_voided_and_queued`, `live_is_adopted`, `dead_without_result_is_interrupted`, `a_result_from_the_time_without_a_service_is_used`, `a_run_folder_that_the_state_does_not_know_is_killed_if_live_and_else_left`, `resources_of_dead_runs_are_free`, `repair_twice_is_repair_once`. Property test `no_item_has_two_live_runs`: 2,000 random sequences (own small generator with a fixed seed, no new crate) of tick, crash, repair, outcome, clock step, live, claim and guard. After each step: at most one maker or checker for an item, no resource with two runs, no stage over its limit plus `live.extra`, `seq` rises, and each item that does not run has a reason other than `Ready` or a free place exists.

- [ ] **Step 4:** `cargo test -p canvas-model works::keeper` → FAIL.
- [ ] **Step 5: Implement.** The order of `decide`:
  1. Add active time: `min(mono - last_mono, 5_000)`; a smaller `mono` (new process or boot) adds 0.
  2. Take over acts of a person, then run facts. For each ended run: loop record, budget, resources, tries, next stage, effects. Remove effects whose key is in `facts.done`.
  3. Emergency, stop, pause, handed over; storm; guards; resources; budgets with their probe.
  4. End live mode; take away-defaults.
  5. Kill for quiet time (no bytes, less than 500 ms of processor time and no helper for the stage's `quiet`) and for the time limit.
  6. Due loops; the Planner (Task 13).
  7. `queue::order`, `queue::waits`, the two shares, resources with `take`. Each start gets a run id from `next_run`, in phase `Intended`.

  An item of a standing approval first puts its `StandingLog` into the outbox; it starts when that key is done. A kill is an intent too: `kill` is set, and the run stays until its result or death is a fact. `repair` is `decide` with `Unclaimed` facts already tried by the caller (`Void` or `Live`), and with no new starts.
- [ ] **Step 6:** PASS; the whole module runs in less than 5 s. **Step 7:** Commit `Keeper decision core`.

### Task 13: When the Planner runs, and slowness

**Files:** Create `crates/canvas-model/src/works/keeper/planner.rs`, `slow.rs`; modify `decide.rs` (two calls).

**Interfaces:**
- Consumes: `KeeperState`, `Facts`, `PlannerSpec`, `ModeSpec`.
- Produces: `pub struct PlannerRec { pub last_ms: u64, pub last_active: u64, pub empty: u32, pub due: Vec<PlanWhy>, pub run: Option<String> }`; `pub enum PlanWhy { Request(String), Result(String), FreePlace, EmptyQueue, Slow, Interval, Again(String), BadNeed(String), Blocked(String) }`; `planner::due(state: &KeeperState, facts: &Facts, clock: &Clock) -> Option<Vec<PlanWhy>>`; `slow::causes(state: &KeeperState, facts: &Facts, clock: &Clock) -> Vec<Cause>`; `pub enum Cause { FreePlaces { stage: String, ms: u64 }, LongWait { item: String, ms: u64 }, HeldResource { id: String, by: String, ms: u64 }, EmptyPlans(u32), SameFailure { text: String, times: u32 } }`.

- [ ] **Step 1: Write the failing tests**
  - `requests_always_work`: a table of engine states. Paused, budget `Slow`, all places of the budget used, stage held by a guard: the Planner starts for an owner request. The Planner's program in a usage pause: it does not start, and the sender is told the time. `Stopped`, emergency, handed over: it does not start.
  - `in_a_pause_the_planner_reads_owner_requests_only` and `a_step_that_it_plans_in_a_pause_does_not_start`.
  - `each_reason_starts_it`: one row for each `PlanWhy`.
  - `the_minimum_gap_and_the_back_off`: three empty runs make the gap 2, 4, 8 minutes; a request resets it; in live mode a request does not wait for the gap.
  - `one_planner_at_a_time`; `ten_results_in_the_gap_are_one_run_with_ten_reasons`; `its_time_limit_is_its_own`.
  - `the_same_text_is_not_planned_twice` (`planned` keeps the hash), and `a_bad_need_goes_to_the_planner_once_for_each_change`.
  - `slowness_is_one_incident`: three causes give one alert with the fold key `slow`; new causes change its text; it ends when all are gone for 10 minutes; a paused or held factory is not slow.
- [ ] **Step 2:** `cargo test -p canvas-model works::keeper` → FAIL. **Step 3:** Implement. Causes count after: free place with ready goals and no start 10 min; resource held 2 h; 3 empty plans; the same normalized failure text (digits and paths removed) 3 times in 2 h. **Step 4:** PASS. **Step 5:** Commit `Planner starts and slowness`.

### Task 14: Record, replay and handover

**Files:** Create `crates/canvas-model/src/works/keeper/record.rs`.

**Interfaces:**
- Produces: `pub struct Tick { pub clock: Clock, pub facts: Facts }`; `record::line(before: &Tick, now: &Tick) -> String` (JSON of the changed top-level fields); `record::replay(start: KeeperState, lines: impl Iterator<Item = String>) -> Result<Vec<Replayed>, String>`, `pub struct Replayed { pub at_ms: u64, pub actions: Vec<Action>, pub waits: Vec<(String, String)> }`; `pub struct Handover { pub format: u32 /* 1 */, pub factory: String, pub at_ms: u64, pub from: String, pub items: Vec<HandItem>, pub loops: Vec<HandLoop>, pub alerts: Vec<(String, u64)>, pub budgets: Vec<(String, Option<u64>)>, pub order: Vec<String> }`; `pub struct HandItem { pub id: String, pub stage: String, pub tries: u32, pub queued_ms: Option<u64>, pub hold: Option<Hold>, pub not_before_ms: Option<u64> }`; `pub struct HandLoop { pub id: String, pub last_ms: Option<u64>, pub last_slot: String, pub paused: bool, pub freedom: u8 }`; `Handover::from_state(state: &KeeperState, facts: &Facts) -> Result<Handover, String>`; `Handover::into_state(self, state: &mut KeeperState, facts: &Facts) -> Result<Vec<String>, String>`.

- [ ] **Step 1: Write the failing tests** `a_replay_gives_the_same_actions` (the actions of a 500-step `sim()` equal those of its record), `a_replay_needs_no_file_and_no_clock` (it has only its arguments: the test runs it twice with equal results), `there_and_back_loses_nothing` (export, import into an empty state, export: equal, for tries, order, holds, loop times and alert times), `no_handover_while_a_run_lives`, `an_import_never_gives_power` (a `freedom` over the present one is cut to it with a line in the answer; no approval, standing approval or answer is in the format), `an_import_for_unknown_items_and_loops_names_them_and_goes_on`, `a_newer_format_is_refused`, `loop_times_in_the_future_are_cut_to_now`.
- [ ] **Step 2:** `cargo test -p canvas-model works::keeper::record` → FAIL. **Step 3:** Implement. Export sets `Engine::HandedOver`; import needs `Paused` or `HandedOver` and ends in `Paused`, so that a person starts the engine. **Step 4:** PASS. **Step 5:** Commit `Record, replay and handover of the Keeper`.

### Task 15: When the brief is due

**Files:** Create `crates/canvas-model/src/works/keeper/brief.rs`.

**Interfaces:**
- Consumes: `works::calm::brief_markdown(&FactoryPage, words: u32) -> String` (plan 3), called by the engine (Task 21). This task writes no text.
- Produces: `brief::due(state: &KeeperState, at_minutes: u32, clock: &Clock) -> Option<String>` (the local day); `brief::samples(done: &[WorkItem], week: u32, key: &str) -> Vec<String>` (ids for `FactoryPage.check`).

- [ ] **Step 1: Write the failing tests** `one_brief_a_day_also_after_a_clock_change`, `a_machine_that_was_off_at_eight_gets_it_once_at_start`, `two_samples_once_a_week_and_stable`, `no_brief_before_the_first_approval`, `a_paused_factory_still_sends_its_brief`.
- [ ] **Step 2:** `cargo test -p canvas-model works::keeper::brief` → FAIL. **Step 3:** Implement. `brief_day` in the state is set in the same write as the outbox entry `brief:<day>`. **Step 4:** PASS. **Step 5:** Commit `When the brief is due`.

### Task 16: Process identity and free memory

**Files:** Create `crates/canvas-sys/src/process/identity.rs`, `crates/canvas-sys/src/memory.rs`; modify `crates/canvas-sys/src/process/mod.rs` (module line), `crates/canvas-sys/src/lib.rs` (module line).

**Interfaces:**
- Produces: `process::identity(pid: u32) -> Option<String>`; `process::is(pid: u32, identity: &str) -> bool`; `process::tree_cpu_ms(root: u32) -> Option<u64>`; `memory::free() -> Option<u64>`; `memory::commit_free() -> Option<u64>` (Windows and Linux; `None` on macOS).

- [ ] **Step 1: Write the failing tests** `my_identity_is_stable_and_not_my_childs`, `an_ended_process_has_no_identity`, `linux_identity_has_the_boot_and_no_wall_clock` (Linux only: the text is `<boot_id>:<ticks>` and has no `btime`), `memory_is_between_zero_and_total`, `a_busy_child_raises_the_trees_time` (the child is the test binary in a loop of 200 ms).
- [ ] **Step 2:** `cargo test -p canvas-sys` → FAIL.
- [ ] **Step 3: Implement.** Linux: `/proc/sys/kernel/random/boot_id` and field 22 of `/proc/<pid>/stat`, `MemAvailable`, `CommitLimit` - `Committed_AS`. Windows and macOS: `process_start_ms` as text (fixed when the process starts); `GlobalMemoryStatusEx` (`ullAvailPhys`, `ullAvailPageFile`; `Win32_System_SystemInformation` is on, `Cargo.toml:66`); macOS `host_statistics64`, free + inactive pages. `tree_cpu_ms` sums `process_usage` over the tree; a process that ended lowers the sum, so the runner keeps the highest value.
- [ ] **Step 4:** PASS. **Step 5:** Commit `Process identity without the wall clock; free memory`.

### Task 17: Durable files and the engine lock

**Files:** Create `crates/canvas-agents/src/works/mod.rs`, `store.rs`, `lock.rs`, `input.rs`; modify `crates/canvas-agents/src/lib.rs:28` (one line `pub mod works;`).

**Interfaces:**
- Produces:
  - `works::dir(home: &Path, key: &str) -> PathBuf`; `pub struct Registration { pub key: String, pub folder: String, pub canvas: String, pub group: String, pub name: String, pub connected_ms: u64 }`
  - `works::input::PageInput` (see *Needs from plan 0*): first in this task, because plan 3 waits for it
  - `store::save<T: Serialize>(path: &Path, value: &T) -> io::Result<()>`; `store::load<T: DeserializeOwned>(path: &Path, newest: u32) -> Loaded<T>`; `pub enum Loaded<T> { None, Good(T), Previous(T, String), Refused(String) }`
  - `lock::Engine::take(home: &Path, folder: &Path, owner: &Owner) -> Result<Engine, Held>`; `pub enum Held { Busy(Owner), OtherMachine(Owner), Io(String) }`
  - `pub trait Stamped { fn seq(&self) -> u64; fn owner(&self) -> &str; }`, `store::StateStore<T: Stamped>::write(&mut self, state: &T) -> Result<(), WriteError>` (`KeeperState` gets `Stamped` in Task 21; the tests here use a small `TestState`); `pub enum WriteError { Disk(String), Lost }`

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn a_cut_state_file_falls_back_to_the_one_before() {
    let (dir, path) = temp();
    save(&path, &state(1)).unwrap();
    save(&path, &state(2)).unwrap();
    let whole = std::fs::read(&path).unwrap();
    for cut in [0, 1, whole.len() / 2, whole.len() - 1] {
        std::fs::write(&path, &whole[..cut]).unwrap();
        assert!(matches!(load::<TestState>(&path, 1), Loaded::Previous(s, _) if s.seq == 1), "cut at {cut}");
    }
    drop(dir);
}

#[test]
fn a_second_engine_is_refused() {
    let t = temp_factory();
    let first = Engine::take(&t.home, &t.folder, &owner("a")).unwrap();
    assert!(matches!(Engine::take(&t.home, &t.folder, &owner("b")), Err(Held::Busy(o)) if o.id == "a"));
    assert!(matches!(Engine::take(&t.other_home, &t.folder, &owner("c")), Err(Held::Busy(_))), "another instance, the same folder");
    drop(first);
    assert!(Engine::take(&t.home, &t.folder, &owner("b")).is_ok());
}
```

  Also: `a_newer_store_is_refused_and_not_touched`, `both_files_broken_is_refused`, `a_folder_of_another_machine_asks_first`, `a_copied_folder_is_not_another_machine` (the lock names another path), `a_store_that_someone_else_wrote_stops_this_engine` (`Lost` when `seq` or `owner` on disk is not ours), `the_same_folder_by_another_name_is_one_folder` (a link; upper and lower case on Windows), `a_full_disk_starts_nothing` (a store with an injected writer that fails: the engine of Task 21 does no action; here `write` returns `Disk` and the file on disk is the old one).

- [ ] **Step 2:** `cargo test -p canvas-agents works::` → FAIL.
- [ ] **Step 3: Implement.** `save` = JSON with a last field `sum` (SHA-256 of the rest), the old file kept as `.prev`, written with `canvas_sys::fs::write_private` (`fs.rs:24`: flush to disk, random temporary name, rename). Do not use `paths::write_atomic`: it does not flush. The lock is `File::try_lock` on `<home>/works/<key>/engine.lock` and on `<group folder>/.canvas/factory.lock`, both held for the life of the engine. The second has the owner record (machine id, instance, path, start) written once. A free lock of another machine with the same path gives `OtherMachine`, which becomes an ask; the engine never takes it over alone.
- [ ] **Step 4:** PASS on this machine; CI runs the same tests on Windows, macOS and Linux. **Step 5:** Commit `Keeper store and engine lock`.

### Task 18: The runner

**Files:** Create `crates/canvas-agents/src/works/runner.rs`, `spawn.rs`; create `src/fake_worker.rs`; modify `src/main.rs:581` (early branch `works-run`, next to `automations launch`), `src/fake_copilot.rs:168` (`headless`: call `fake_worker` when `ATELIER_FAKE_WORKER` is set).

**Interfaces:**
- Consumes: Tasks 16 and 17; the plain types of Task 1. Not Task 19: the runner starts what `run.json` says.
- Produces:
  - `pub struct RunSpec { pub v: u32, pub id: String, pub program: String, pub args: Vec<String>, pub cwd: String, pub env: Vec<(String, String)> /* "-NAME" removes it */, pub secrets: Vec<(String, String)>, pub stdin: Option<String> /* a file of the run folder */, pub priority: Priority, pub check: Option<Program>, pub never_stop: Vec<String>, pub limit_ms: u64, pub item: Option<String>, pub stage: String, pub role: Role }`
  - `spawn::prepare(dir: &Path, spec: &RunSpec, prompt: &str) -> io::Result<()>`, `spawn::start(exe: &Path, dir: &Path) -> io::Result<()>`
  - `spawn::look(dir: &Path) -> RunFact`, `spawn::void(dir: &Path) -> RunFact` (tries to win the claim), `spawn::kill(dir: &Path) -> io::Result<()>`
  - `runner::run(dir: &Path) -> i32`
  - Fake worker: `ATELIER_FAKE_WORKER=<json>` with `sleep_ms`, `exit`, `print`, `report`, `spin_ms`, `child` (starts a grandchild), `helper` (starts and declares a helper), `append` (adds one line with its pid to a file: the test counts real starts)

- [ ] **Step 1: Write the failing tests** in `runner.rs` (claims; no process) and `tests/works_runner.rs` (real processes, the fake agent)

```rust
#[test]
fn only_one_side_wins_a_claim() {
    for _ in 0..200 {
        let dir = run_folder();
        let (a, b) = race(|| claim(&dir, &mine("runner")), || claim(&dir, &mine("void")));
        assert_eq!([a, b].iter().filter(|won| **won).count(), 1);
        assert!(serde_json::from_slice::<Claim>(&std::fs::read(dir.join("claim")).unwrap()).is_ok(), "never half-written");
    }
}

#[test]
fn a_worker_survives_its_starter() {
    let t = Sandbox::new(); // the starter is `atelier works-run` started by a helper process that ends at once
    let dir = t.start_from_a_process_that_ends(worker().sleep(1_500).exit(0));
    if t.claim(&dir).contained { eprintln!("this machine's outer job refuses breakaway"); assert_eq!(t.wait(&dir), RunFact::Dead); return; }
    assert!(matches!(t.wait(&dir), RunFact::Result(Outcome::Good, _)));
}

#[test]
fn two_runners_for_one_folder_start_one_agent() {
    let t = Sandbox::new();
    let dir = t.prepare(worker().append("starts.txt").sleep(200));
    t.start(&dir);
    t.start(&dir);
    t.wait(&dir);
    assert_eq!(t.lines("starts.txt"), 1);
}
```

  Also: `a_killed_runner_takes_its_agent_and_grandchild_with_it` (macOS: after `spawn::kill`), `a_pid_of_another_process_is_dead_not_live` (claim edited to this test's pid with a false identity; `kill` does not touch it), `a_grandchild_that_keeps_the_pipe_open_does_not_block_the_result` (result at most 2 s after the agent ends), `more_output_than_the_limit_does_not_block`, `the_time_limit_ends_the_tree`, `a_batch_file_is_refused_as_a_program`, `the_prompt_is_a_file_and_not_on_the_command_line`, `a_stop_file_ends_the_run_with_stopped`, `a_missing_program_is_failed_with_its_name`, `a_dead_runner_is_dead_while_its_starter_lives` (Unix: no zombie counts as live), `the_check_program_reads_the_run_and_can_flag_it` (it gets the run folder as its working folder and `{run}`; exit 0 and one flag on each output line; its own failure is the flag "the check did not run"), `a_program_of_never_stop_lives_on` (after a good end, a time limit and a kill), `helpers_end_with_the_run` (a declared process outside the tree; one with another identity is not touched).

- [ ] **Step 2:** `cargo test -p canvas-agents works::runner` and `cargo test --test works_runner` → FAIL.
- [ ] **Step 3: Implement** by the table in *Decisions*. The runner looks at the stop files (`stop::set`, Task 23; written here as a function of the two file names) each second. The result has the last 40 lines, for `budget::fault`. If the result cannot be written, the runner tries again every 5 s. On Unix the service must reap each runner that it started (keep the `Child` and call `try_wait`): a dead runner that nobody reaped still has a pid and an identity and would look live. On Linux `die_with_parent` follows the thread that started the child, so the runner starts the agent on its main thread. On Windows the program path must be absolute and must not be `.cmd` or `.bat` (`ensure_not_batch`).
- [ ] **Step 4:** PASS. **Step 5:** Commit `Detached runner with one claim for each run`.

### Task 19: Command line, environment, secrets, helpers

**Files:** Create `crates/canvas-agents/src/works/args.rs`, `secrets.rs`, `helpers.rs`.

**Interfaces:**
- Consumes: `Provider::command` and `AgentLaunch` (`canvas-common/src/protocol.rs:190`) for the ids `copilot`, `opencode`, `claude`; `canvas_sys::secret::{seal, open}` (`secret.rs:20,24`); `process::identity`.
- Produces: `args::build(ctx: &RunCtx) -> Result<RunSpec, String>`; `pub struct RunCtx<'a> { pub home: &'a Path, pub key: &'a str, pub dir: &'a Path, pub file: &'a EngineFile /* approved */, pub agent: Option<&'a str>, pub program: Option<&'a Program>, pub settings: &'a StepSettings, pub stage: Option<&'a str>, pub item: Option<&'a WorkItem>, pub round: Option<&'a str>, pub resume: Option<&'a str> }`; `args::REMOVED: &[&str]`; `secrets::{set, get, names}(home, …)`; `helpers::add(dir: &Path, pid: u32) -> Result<(), String>`, `helpers::live(dir: &Path) -> Vec<(u32, String)>`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn outside_text_never_reaches_an_argument() {
    let evil = "--allow-all\" & calc & $(id) {run} \n--model x";
    for field in ["title", "text", "kind", "parent", "done_when", "why", "hold", "folder", "model", "effort", "agent", "round"] {
        for program in ["claude", "copilot", "opencode", "program"] {
            match build(&ctx(program).with(field, evil)) {
                Ok(spec) => assert!(!spec.args.iter().chain(spec.env.iter().map(|(_, v)| v)).chain([&spec.cwd, &spec.program]).any(|a| a.contains("calc") || a.contains("--model x")), "{program}: {field}"),
                Err(why) => assert!(["folder", "model", "effort", "agent"].contains(&field), "{field}: {why}"),
            }
        }
    }
}

#[test]
fn a_secret_is_never_written() {
    let t = Sandbox::new();
    secrets::set(&t.home, "tracker", "s3cret-value").unwrap();
    let dir = t.run(worker().prints_env("TRACKER_KEY").good(), &[("TRACKER_KEY", "tracker")]);
    assert_eq!(t.log(&dir).trim(), "[secret tracker]");
    assert!(!t.any_file_contains("s3cret-value"));
}
```

  Also:
  - `the_outer_session_is_removed`: with `CLAUDECODE`, `CLAUDE_CODE_SESSION_ID`, `CLAUDE_CODE_ENTRYPOINT`, `COPILOT_AGENT_SESSION_ID`, `ATELIER_SESSION`, `TERM_PROGRAM` and `WT_SESSION` set outside, the worker has none; `CLAUDE_CONFIG_DIR`, `COPILOT_HOME`, `PATH` and the variables of a proxy stay.
  - `no_questions`: `CI=1`, `GIT_TERMINAL_PROMPT=0`, `GCM_INTERACTIVE=never`, `NO_COLOR=1`, unless the file has another value.
  - `run_id_and_folder`: `ATELIER_SESSION` is the run's own id, plus `ATELIER_WORKS`, `ATELIER_RUN_DIR`, `ATELIER_STEP`, `ATELIER_LOOP`, `ATELIER_ROUND`.
  - `denied_tools_for_each_program`; `a_program_that_cannot_deny_tools_is_an_error` (never a silent gap).
  - `prompt_by_standard_input_or_by_file`; `extra_folders_are_approved_ones`; `low_priority_by_default`.
  - `a_missing_secret_is_a_failure_with_its_name`; `a_locked_store_is_a_hold_and_not_a_try`.
  - `continue_uses_the_programs_own_way`: the right option for each program, an invalid conversation id is refused, and the folder is the one of the first run.
  - `a_helper_of_another_user_or_with_another_start_time_is_refused`; `only_the_run_can_declare_its_helper`.
- [ ] **Step 2:** `cargo test -p canvas-agents works::args` → FAIL.
- [ ] **Step 3: Implement.** For an agent id use `AgentLaunch { headless_prompt, group_folder: <run folder>, add_dirs, model, effort, resume, native_id, … }`, as `passive_launch` does (`service/passive.rs:840`); the run folder as `group_folder` gives the agent access to `prompt.md` and `report.json`. Take the names of the options for denied tools, and which program can take a prompt by standard input, from the program's `--help`; put them in one table with the source in a comment. `REMOVED` is a list of names, not of beginnings: `CLAUDE_CONFIG_DIR` must stay. Secrets are sealed in `<home>/works/secrets.json` with `secret::seal` (DPAPI on Windows; a key in the Keychain or the Secret Service, where one is there). `run.json` has only their names; the **runner** opens them, and replaces their exact values in `out.log`, also across two reads. `helpers.rs` checks pid and identity; the runner counts a live helper's processor time as progress, and ends helpers at the end, except names in `never_stop`.
- [ ] **Step 4:** PASS. **Step 5:** Commit `Command line, environment and secrets of a worker`.

### Task 20: One list of loops

**Files:** Create `crates/canvas-agents/src/works/sources.rs`.

**Interfaces:**
- Consumes: `LoopView`, `LoopSource`, `ConnectedTask` (plan 0), `loops::state`, `bus::{PassiveSpec, PassiveState}` (`bus.rs:83,183`), `automations::Automation` (`automations.rs:161`), `scheduler::TaskInfo`.
- Produces: `sources::list(input: &Input) -> Vec<LoopView>`; `pub struct Input<'a> { factories: &'a [(&'a Registration, &'a EngineFile, &'a BTreeMap<String, LoopRecord>)], passive: &'a [PassiveSpec], passive_state: &'a BTreeMap<String, PassiveState>, automations: &'a [Automation], tasks: &'a BTreeMap<String, TaskInfo>, connected: &'a [ConnectedTask], now_ms: u64, offset_min: i32 }`.

- [ ] **Step 1: Write the failing tests** `four_sources_one_list` (one of each; ids `factory:<key>/<id>`, `passive:<key>`, `automation:<key>`, `task:<name>`), `a_connected_task_that_is_also_an_automation_shows_once`, `an_unconnected_system_task_is_not_listed`, `a_passive_agent_without_a_timer_is_an_event_loop`, `a_paused_source_is_paused`, `a_broken_loop_shows_failed_with_its_line`, `a_task_that_is_gone_is_missed`.
- [ ] **Step 2:** `cargo test -p canvas-agents works::sources` → FAIL. **Step 3:** Implement as pure mapping. Only the caller reads disk and the scheduler (at most every 60 s, on its own thread: `Scheduler::list` can be slow). Passive agents and automations keep their own engines; this list only shows them. **Step 4:** PASS. **Step 5:** Commit `One loop list from four sources`.

### Task 21: The engine in the service

**Files:**
- Create: `crates/canvas-agents/src/works/engine.rs`, fill `crates/canvas-agents/src/service/works.rs`
- Modify: `crates/canvas-agents/src/service/mod.rs`: `:6-14` (`mod works;`), `:294` (field `works`), `:509` (spawn, next to `restore`), `:974` (`|| works::action(self, client, &value)`), `:1085` (`has_work`), `:1117` (`shutdown`)
- Modify: `crates/canvas-agents/src/service/passive.rs:1010` (one branch `works::is_request`, before the todo requests)

**Interfaces:**
- Consumes: all tasks before; `with_book` and `TodoBook::apply_once` (plan 0 Tasks 4 and 1).
- Produces:
  - `engine::Factory::open(ctx: &Ctx, reg: &Registration) -> Factory`, `Factory::tick(&mut self, clock: &Clock) -> Tick`; `pub trait Hands { fn start(&self, dir: &Path) -> io::Result<()>; fn look(&self, dir: &Path) -> RunFact; fn void(&self, dir: &Path) -> RunFact; fn kill(&self, dir: &Path) -> io::Result<()>; fn save(&self, path: &Path, state: &KeeperState) -> Result<(), WriteError>; fn apply(&self, effect: &Effect) -> bool; }`
  - `engine::person_op(op: &Op, via: Via) -> Result<PersonAct, String>`; `pub enum Via { Window, Terminal /* no ATELIER_SESSION */, Agent(String), Inbox }`
  - Inbox requests: `ASK_REQUEST` (plan 0: ask, list, show, withdraw), `works.request` (text, live), `works.status`, `works.pause`, `works.resume`, `works.stop`, `works.standing` (propose), `works.hold` (an agent, its own step)

- [ ] **Step 1: Write the failing tests** with fake `Hands` that log each call, in `engine.rs`

```rust
#[test]
fn the_state_is_saved_before_each_act() {
    let mut t = engine().stage("build", 1).step("A");
    t.tick();
    assert_eq!(t.log(), ["save 1", "start r1"]);
}

#[test]
fn a_full_disk_starts_nothing() {
    let mut t = engine().stage("build", 1).step("A").save_fails();
    t.tick();
    assert_eq!(t.log(), ["save 1 failed"]);
    assert_eq!(t.view().health, "The state cannot be written. New work waits.");
    t.save_works();
    t.tick();
    assert_eq!(t.log().last().unwrap(), "start r1");
}

#[test]
fn an_inbox_file_or_an_agent_cannot_approve_or_answer() {
    for via in [Via::Inbox, Via::Agent("s1".into())] {
        for op in [approve("abc"), answer("a1", 1), up("links"), offer("spacing"), grant("s1", 1), end_emergency(), claim("screen"), exempt("A")] {
            assert!(run(op, via).unwrap_err().contains("person"));
        }
    }
}

#[test]
fn an_approval_is_for_what_the_person_saw() {
    let mut t = engine().file(FULL);
    let seen = t.fingerprint();
    t.edit("args: []", "args: [--other]");
    assert!(t.approve(&seen).unwrap_err().contains("changed"));
}
```

  Also: `opening_reads_the_order_look_repair_missed_new`, `a_broken_file_keeps_the_last_good_version_after_a_restart_too` (the last good text is in the store), `a_factory_whose_canvas_is_not_open_goes_on`, `a_group_folder_that_is_gone_holds_and_says_so` (a removed drive), `one_factory_that_panics_does_not_stop_the_others`, `a_group_without_a_file_has_no_engine_no_lock_and_no_file`, `a_chat_program_can_request_pause_and_resume` (no `ATELIER_SESSION`; its request goes to Intake with its sender, and it starts no live mode), `an_emergency_stop_does_not_end_by_works_resume`, `a_meter_that_hangs_or_prints_rubbish_is_unknown` (limit 10 s, on its own thread), `two_factories_share_one_screen`, `a_new_approval_starts_with_the_next_run` (a live run keeps its command), `a_watched_factory_only_reads`, `old_run_folders_go_after_30_days_and_never_a_live_one`, `a_finding_goes_under_keep_it_healthy`, `an_answer_is_an_event_for_the_group`, `equal_alerts_fold`.

- [ ] **Step 2:** `cargo test -p canvas-agents works` → FAIL.
- [ ] **Step 3: Implement.** One thread `works`, one tick each second, for all factories; each tick in `catch_unwind`. Files are read again when size or time changed, and the hashes of named files at most every 10 s and always just before a start. `tick`: facts → `decide` → `save` → acts → the acts' results are facts of the next tick. No lock of `Shared` is held during disk or process work (as `restore.rs` does). A person = `ClientMsg::Bus` from a window. A process of the same user could still imitate a window; docs say so. `has_work` is true while a factory is connected and not stopped, so that the idle exit (`server.rs:3178`) does not end the Keeper. `shutdown` saves and leaves the workers. Live mode starts only from `Op::Tell` with the kind `Live` or from a todo with `live` that a person set. Slow facts (guards' programs, `ready` programs, meters, the scheduler) come from a second thread with a time for each value. The brief calls `calm::brief_markdown` with the page of `works_page::project` (plan 3); until plan 3 is merged, the engine leaves the effect in the outbox.
- [ ] **Step 4:** PASS; `cargo test --test bus_quiet` still passes. **Step 5:** Commit `The Keeper runs in the service`.

### Task 22: The page and the owner's operations

**Files:** Fill `crates/canvas-agents/src/works/input.rs`, `service/works.rs`.

**Interfaces:**
- Consumes: `Op`, `Msg`, `works::page` (plan 0).
- Produces: `service::works::page_inputs(shared: &Shared, now: u64) -> Vec<PageInput>`; `service::works::action(shared: &Shared, client: &Client, value: &serde_json::Value) -> bool`. After a change it calls `works_page::wake` (plan 3).

- [ ] **Step 1: Write the failing tests**
  - `each_op_has_an_owner`: a table of each `Op` variant with its store; a variant without a row does not compile (`match` with no `_`).
  - `each_request_has_one_answer`: the same request id gives the same `Msg::Answer` and is not done again; the list keeps the last 500 ids, also over a restart.
  - `an_answer_with_an_old_revision_is_refused_and_says_so`.
  - `a_grant_is_for_the_proposal_that_the_person_saw`.
  - `the_state_word`: a table: live runs → `Running`; nothing to do → `Idle`; guard, limit or login → `Held` with the reason and the time in `summary`; `Paused`, `Stopped`, `Failed` (no store, no lock); a watched file that is old → `Unknown`.
  - `taken_by_the_factory_is_in_handled_and_not_in_answered`.
  - `each_wait_has_its_words` (no item without a reason), `live_and_resources_and_approvals_are_on_the_page`.
  - `the_input_changes_only_when_something_changed` (no clock values, as `tests/bus_quiet.rs` asks), `a_group_with_no_file_has_asks_and_rounds` (key of plan 0, no engine).
- [ ] **Step 2:** `cargo test -p canvas-agents works` → FAIL. **Step 3:** Implement. `LoopAct::Up` moves one level; `Named` controls use `watched::control` and `FileAct`. **Step 4:** PASS. **Step 5:** Commit `Page data and operations of a factory`.

### Task 23: Stops, commands and what goes out

**Files:** Create `crates/canvas-agents/src/works/stop.rs`, `cli.rs`, `outward.rs`; modify `src/main.rs`: `USAGE`, the flag list (`:367`, add `emergency`, `live`, `json`), one match arm `factory` near the arm `automations`.

**Interfaces:**
- Produces: `stop::emergency(home: &Path, factory: Option<&str>) -> StopReport { stopped: u32, gone: u32, failed: Vec<String> }`; `stop::file(home: &Path, key: Option<&str>) -> PathBuf`; `stop::set(home: &Path) -> bool`; `cli::run(home: &Path, args: &[String], flags: &[String]) -> Result<()>` for `atelier factory list | status [--json] | request TEXT [--live] | pause | resume [--emergency] | stop [--emergency] | hold STEP REASON | helper PID | secret set NAME | export FILE | import FILE | replay FILE`; `outward::status(dir: &Path, status: &WatchedStatus)` (writes `<home>/works/<key>/status.json`); `outward::alert(spec: &AlertSpec, alert: &str)`. Plan 3 adds `check` and `preview` in the same arm.

- [ ] **Step 1: Write the failing tests** `emergency_works_with_no_service` (two live fake workers, one dead, one folder with a false identity: 2 stopped, 1 gone, the foreign process lives), `the_stop_file_is_written_before_the_first_kill`, `a_runner_that_starts_after_the_stop_does_not_start_an_agent`, `the_stop_holds_after_a_service_start` and `after_a_watch_entry`, `an_agent_can_stop_but_not_resume` (`ATELIER_SESSION` set), `only_a_person_ends_an_emergency_stop` (a window, or a real terminal with no `ATELIER_SESSION` that types the name of the factory; not a pipe), `the_approved_program_runs_with_no_service` (after the kills, no added argument), `a_changed_emergency_program_does_not_run_and_the_kills_still_happen`, `an_emergency_program_that_hangs_ends_after_30_s`, `emergency_goes_on_when_the_stop_file_cannot_be_written` (kills, then exit code 1 and the text says that new work can start), `pause_waits_for_the_end_of_runs_and_says_how_many`.
- [ ] **Step 2: Write the failing tests** of what goes out: `the_status_file_is_what_atelier_can_watch` (with `watched::read`), `the_status_file_is_new_each_minute_and_after_a_change`, `an_alert_goes_by_standard_input` (a title with `"; rm` and `--flag` changes no argument), `an_alert_repeats_after_its_time_and_not_before`, `an_alert_program_that_fails_is_one_line_in_health`, `replay_writes_no_file` (the home is equal before and after), `an_export_then_an_import_keeps_tries_and_loop_times`, `a_secret_is_read_from_standard_input_and_not_from_an_argument`.
- [ ] **Step 3:** `cargo test -p canvas-agents works::` → FAIL. **Step 4:** Implement. Emergency: write `<home>/works/STOP`, then for each run folder of each factory call `spawn::kill`, which checks pid and identity; repeat until two passes find nothing (at most 10 s); then the program of `emergency.json`, as *Safety* says. The file stays until a person ends it. It opens no pipe and reads no state file, so a damaged state cannot stop it. Pause and resume go through `prs_cli::ask` (`prs_cli.rs:68`); with no service, `pause` writes `<home>/works/<key>/PAUSE`, which the engine takes over at its next start. **Step 5:** PASS. **Step 6:** Commit `Stops, commands and alerts of a factory`.

### Task 24: The watch entry

**Files:** Create `crates/canvas-agents/src/works/watch.rs`; modify `src/main.rs:581` (early branch `works-watch`), `crates/canvas-agents/src/scheduler/{launchd,systemd}.rs` (one `pub fn watch_…` each, at the end, because the helpers are private there), `src/automations_probe.rs` (one step).

**Interfaces:**
- Produces: `watch::check(instance: &Instance) -> Done`, `pub enum Done { Alive, Started, StoppedOnPurpose, Emergency, NoFactory, Failed(String) }`; `watch::definition(platform: Platform, exe: &Path, instance: &Instance) -> String`; `watch::install(instance: &Instance) -> Result<()>`, `watch::remove(instance: &Instance) -> Result<()>`; `watch::health(home: &Path) -> WatchHealth` (last check, installed or not).

- [ ] **Step 1: Write the failing tests** `definitions` (text for each platform against a stored file: sign-in and each 5 minutes; no second copy at the same time; the stable copy `<home>/cli/atelier`, not a build copy; `--instance` and `--home`; paths with spaces, `&` and quotes; the service started by it lives on when the entry ends: `AbandonProcessGroup` on launchd, `KillMode=process` on systemd), `a_stop_on_purpose_is_respected` (`stopped::read`, `stopped.rs:53`), `an_emergency_stop_is_respected`, `two_checks_at_once_start_one_service` (the service's pipe already refuses a second one), `a_service_that_hangs_is_not_started_again` (alive but no answer: health text only; never a kill), `the_entry_exists_only_while_a_factory_is_connected`, `a_scheduler_of_kind_none_is_a_health_line_and_no_error` (`ATELIER_SCHEDULER=none`).
- [ ] **Step 2:** `cargo test -p canvas-agents works::watch` → FAIL.
- [ ] **Step 3: Implement.** Windows: `factory::task_xml` (`factory.rs:608`) with a `Manifest` of `[Logon, Every(300_000, 0)]`, no overlap, start when a time was missed, also on battery. The action is `conhost.exe --headless "<atelier>" works-watch …`, because `atelier` is a console program and would show a window every 5 minutes. launchd: `StartInterval` 300 + `RunAtLoad`, as text next to `service_agent` (`launchd.rs:708`), with a label made from `PREFIX`. systemd: a `oneshot` unit and a timer with `OnStartupSec` and `OnUnitActiveSec`. The check writes `<home>/works/watch.json`. Tests never register. The one real registration is a step of `atelier selftest automations` on the macOS and Linux CI machines, with a probe name and removal at the end; on Windows it is an ignored test beside `factory_probe`.
- [ ] **Step 4:** PASS. **Step 5:** Commit `Watch entry on three systems`.

### Task 25: Fault tests

**Files:** Create `tests/works_faults.rs`; modify `crates/canvas-agents/src/works/engine.rs` (fault points).

**Interfaces:**
- Consumes: everything; `conn::spawn_service_exe`; the `Sandbox` pattern of `tests/restore.rs:16`.
- Produces: `ATELIER_WORKS_FAULT=<point>[:<n>]`: the service ends at once (`abort`, no clean-up) at the n-th pass of a point. It works only together with `ATELIER_FAKE_COPILOT=1`. Points: `folder-made`, `intent-saved`, `runner-started`, `claim-seen`, `result-seen`, `end-saved`, `effect-applied`, `effect-saved`, `kill-saved`, `loop-due-saved`, `brief-saved`, `ask-saved`, `standing-logged`, `resource-taken`, `default-taken`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn a_kill_at_each_step_never_starts_a_step_twice() {
    for point in POINTS {
        let t = Sandbox::factory("Paint app").step("A", worker().append("starts.txt").sleep(300).good());
        t.start_service_with_fault(point);
        t.wait_until_dead();
        t.start_service(); // the new service repairs
        t.wait_done("A");
        assert_eq!(t.lines("starts.txt"), 1, "{point}");
        assert_eq!((t.count_in_log("A", "Done"), t.tries("A")), (1, 0), "{point}");
    }
}

#[test]
fn a_worker_lives_through_an_update_of_the_service() {
    let t = Sandbox::factory("Paint app").step("A", worker().append("starts.txt").sleep(4_000).good());
    t.start_service();
    let pid = t.wait_running("A");
    t.stop_service_for_an_update(); // the clean stop of `service restart`
    t.start_service_from(&t.second_copy_of_the_program());
    if t.contained("A") { t.wait_done("A"); assert_eq!(t.tries("A"), 0); return; }
    assert_eq!(t.wait_running("A"), pid, "the same worker");
    t.wait_done("A");
    assert_eq!(t.lines("starts.txt"), 1);
}
```

  Also: `a_killed_worker_is_interrupted_and_runs_again`, `the_result_is_found_when_the_worker_ends_while_no_service_runs`, `a_cut_state_file_is_repaired_from_the_one_before_and_adopts_the_worker`, `a_deleted_state_file_kills_or_adopts_but_never_doubles`, `emergency_stop_after_the_service_was_killed`, `two_services_for_one_folder_have_one_engine`, `a_missed_loop_runs_once_after_a_long_stop` (the store's last time is set 7 days back), `a_usage_limit_pauses_one_program_and_goes_on` (reset time 2 s ahead), `a_standing_approval_is_logged_once_for_each_use` (kill at `standing-logged`), `two_stages_never_use_one_screen_at_a_time` (the fake worker writes its start and end), `a_handover_and_back` (export, a replay by a second home, import: no step is done twice). Then the three test factories, each to the end: "Paint app" (build and check), "Todo bot" (one program loop), "Weekly digest" (no git folder, no code).

- [ ] **Step 2:** `cargo test --test works_faults` → FAIL. **Step 3:** Put the points in the engine as `fault("intent-saved")`, and correct what the tests find in the task that owns it. A wait polls every 50 ms with a limit of 30 s; no fixed sleeps. `Drop` of the sandbox runs `stop::emergency`, so a failed test leaves no process.
- [ ] **Step 4:** PASS five times in a row; the file takes less than 90 s. The CI jobs for Windows, macOS and Linux run it as part of the workspace tests. **Step 5:** Commit `Fault tests of the Keeper`.

### Task 26: Documents and the whole check

**Files:** Modify `README.md` (new section "Factories" after "Automations"; "Commands"; "Safety"; "Limitations"), `docs/BACKEND.md` (new section "The Keeper"), `docs/DEVELOPMENT.md` (fake worker, fault points); create `docs/examples/factory/factory.yaml` (the example of the spec) and `reference.yaml` (*Appendix A*).

- [ ] **Step 1:** Write a test `the_documented_example_is_valid` in `file.rs` that parses both files with no findings, and `usage_names_each_factory_command` in `cli.rs`. Run → FAIL.
- [ ] **Step 2:** Write the documents: file format with each key and default; what approval covers and what it does not (a program that updates itself; a process of the same user); run folder; the exactly-once rule; states; stop commands; the watch entry and how to remove it; the text of *Safety*, with what a standing approval does **not** do; the commands for a chat program; the handover; the limits named in *Decisions*.
- [ ] **Step 3:** `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` → PASS and clean. Search the difference for private names and paths.
- [ ] **Step 4:** Commit `Documents of the Keeper`.

---

## Section 7.1: point, task, test

| Point (without (s)) | Task | Test that proves it |
|---|---|---|
| Standing approval: kinds, scope, end, log; only proposed by agents; never money | 3, 12, 22 | `only_a_person_grants_and_only_what_the_person_saw`, `it_covers_the_exact_place_until_its_end`, `money_and_unknown_kinds_are_refused`, `a_standing_approval_is_logged_before_the_run` |
| Away: time limit and safe default; "taken by the factory" | 10 | `a_default_is_taken_only_when_all_conditions_are_true`, `taken_is_not_answered` |
| A new plan before the ask | 12 | `three_tries_a_new_plan_then_an_ask` |
| Requests always work; the sender gets the time | 13, 12 | `requests_always_work`, `tell_the_sender_the_time_in_a_usage_pause` |
| Live mode | 12 | `live_mode`, `live_mode_limits`, `a_word_ends_live_mode` |
| Planner starts, gap, back-off, time limit | 13 | `each_reason_starts_it`, `the_minimum_gap_and_the_back_off`, `its_time_limit_is_its_own` |
| Exclusive role | 11 | `an_exclusive_kind_runs_only_in_its_role` |
| Dependencies of steps and loops | 11, 12 | `a_step_waits_for_steps_and_for_a_time`, `a_bad_need_is_said_and_never_waits_in_silence`, `a_bad_need_goes_to_the_planner_once_for_each_change`, `a_loop_after_a_loop_waits_for_its_good_result` |
| Hold, cancel, order, put aside; long wait | 11 | `a_hold_ends_by_its_condition`, `a_persons_order_wins_inside_its_class_only`, `aside_leaves_the_queue_and_keeps_its_reason`, `an_item_that_closed_or_lost_its_stage_ends_its_run`, `a_long_wait_is_told_once_a_day_and_a_retry_does_not_reset_it` |
| Settings of a step | 9, 11 | `settings_come_from_approved_lists`, `settings_of_the_step_win_over_its_stage_and_the_mode` |
| Prompt | 9 | `template_rules_step_in_this_order` |
| Environment | 19 | `the_outer_session_is_removed`, `no_questions`, `a_secret_is_never_written`, `run_id_and_folder`, `denied_tools_for_each_program`, `prompt_by_standard_input_or_by_file`, `low_priority_by_default` |
| Result contract; check program | 9, 18 | `each_word_reads`, `no_file_is_a_crash`, `free_fields_survive`, `the_check_program_reads_the_run_and_can_flag_it` |
| Continue | 12, 19 | `an_interrupted_conversation_continues`, `continue_uses_the_programs_own_way` |
| Children of a run | 12, 18, 19 | `a_working_helper_is_progress`, `helpers_end_with_the_run`, `a_program_of_never_stop_lives_on`, `a_pid_of_another_process_is_dead_not_live` |
| One-user resource | 8, 25 | `all_resources_or_none`, `a_program_outside_the_factory_holds_it`, `the_owners_claim_waits_for_the_run_and_then_holds`, `not_ready_starts_one_repair_and_not_two`, `two_stages_never_use_one_screen_at_a_time` |
| Guards | 8 | `a_guard_has_an_early_level_a_fast_fall_and_no_flicker`, `floor_holds_only_its_stages_and_not_its_exceptions`, `early_starts_the_loop_of_the_guard_once`, `each_drive_has_its_own_floor` |
| Care place | 12 | `the_care_place_is_outside_the_limits_and_only_for_care` |
| Budget | 7 | `speed_against_the_time_left_with_hysteresis`, `an_old_sample_is_unknown_and_not_low`, `the_mode_gives_places_model_and_planner_interval`, `an_override_ends_at_its_cap`, `an_exempt_step_ignores_slow_but_never_a_limit` |
| Usage limit and login | 7, 25 | `one_small_test_before_all_start_again`, `a_login_fault_is_its_own_pause`, `a_usage_limit_pauses_one_program_and_goes_on` |
| Slowness | 13 | `slowness_is_one_incident` |
| For other programs | 4, 21, 23 | `the_status_format_is_stable`, `the_status_file_is_what_atelier_can_watch`, `a_chat_program_can_request_pause_and_resume` |
| Alerts out of the app | 23 | `an_alert_goes_by_standard_input`, `an_alert_repeats_after_its_time_and_not_before` |
| Emergency stop stays; one approved program | 12, 23 | `emergency_starts_nothing_also_after_a_restart`, `only_a_person_ends_an_emergency_stop`, `the_approved_program_runs_with_no_service`, `a_changed_emergency_program_does_not_run_and_the_kills_still_happen` |
| Handover, record, replay | 14, 23, 25 | `a_replay_gives_the_same_actions`, `replay_writes_no_file`, `there_and_back_loses_nothing`, `a_handover_and_back` |
| Outside text never in an argument | 9, 19, 23 | `outside_text_never_reaches_an_argument`, `settings_come_from_approved_lists`, `an_alert_goes_by_standard_input` |

## Appendix A: the full `factory.yaml`

This text is also `testdata/reference.yaml` and `docs/examples/factory/reference.yaml`. A value in the text is the default where the comment says "default". **P** = a part of the approval. *New* keys are in `EngineSpec`, the others in plan 0's `FactoryFile`.

```yaml
name: Paint app                     # text, mandatory
labels: { round: Review, ready: Ready for you }   # default: these two texts
board: APP                          # prefix of a todo board; default: the group's first board
rules: [ai-docs/RULES.md]           # files in the group folder, given to each worker; default: none

agents:                             # default: none
  builder:
    program: claude                 # P  claude, copilot, opencode, or a program; mandatory
    model: sonnet                   # P  default: the program's own
    args: []                        # P  list of texts; placeholders {run} and {folder} only
    cwd: .                          # P  a folder in the group folder, or an entry of `folders`; default .
    models: [sonnet, opus]          # P  new  models that a step or a mode may choose; default: only `model`
    efforts: [low, high]            # P  new  default: none
    effort: high                    # P  new  one of `efforts`; default: the program's own
    add_folders: []                 # P  new  more folders that it may read; entries of `folders`
    denied: [WebSearch]             # P  new  names of tools; default: none
    env: { LANG: C }                # P  new  no secrets here (an error)
    secrets: { TRACKER_KEY: tracker }   # P  new  variable: name in the store
    prompt_by: file                 # new  file (default) or stdin
    priority: low                   # new  low (default) or normal
folders: ["../paint-assets"]        # P  new  more folders, relative or absolute; default: none; { path: ../notes, shared: true }
                                    # when others write there, too (`.` is the group's own): only what a run did for certain counts for it
never_stop: [adb]                   # P  new  names of programs that a clean-up leaves alone; default: none
owners: { team-chat: ["81726354"] } # P  new  chat (the --source of `intake add`): account ids that are you, never names;
                                    # their requests get your order and place, and are no answer or yes; default: nobody
                                    # { id: "81726354", accept: at-once } instead of the id: P  new  also accepts their
                                    # messages without a click; default: a person accepts each one
                                    # { id: "81726354", accept: at-once, may: [pause, resume, live] }: what you may do from there; default: nothing

planner:                            # new; a text is short for { agent: <text> }
  agent: builder                    # default: the first agent
  prompt: prompts/planner.md        # default: built in
  every: 2h                         # interval; default 2h
  min_gap: 2m                       # default 2m; the back-off doubles it up to 2h
  limit: 10m                        # default 10m
  steps: 12                         # P  steps of one plan, 1 to 100; the rest comes in the next plan; default 12

stages:                             # default: one stage "work" with the first agent, limit 1
  - id: build                       # letters, digits, "-"; mandatory
    name: Build                     # default: the id
    agent: builder                  # mandatory
    limit: 2                        # runs at a time; default 1
    quiet: 30m                      # time with no progress; default 30m
    prompt: prompts/build.md        # new  template; default: built in
    run_limit: 4h                   # new  time limit of a run; default 4h
    check: { program: [python, tools/look.py, "{run}"], limit: 1m }   # P  new  flags a run; default: none
    uses: [screen]                  # new  one-user resources; default: none
    long: false                     # new  waits in live mode; default false
    places: true                    # P  new  false: its runs take no place of the budget's mode (`places`), because a thing
                                    # with one user limits them already; Slow, the reserve and the start limits stay; default true
    model: sonnet                   # new  one of the agent's `models`
    effort: high                    # new  one of the agent's `efforts`
  - { id: check, name: Check, agent: builder, checks: build }   # checks: the stage whose work it checks
  - id: tests                       # programs in place of `agent`, one after the other: the first that fails ends the run,
    commands: [[cargo, test], [python, tools/look.py, "{run}"]]   # P  and the report names it; 1 to 20
roles: { merge: build }             # new  kind of action: the only stage that does it; default: none
pools:                              # new  one limit for several stages, whatever the mix; default: none
  - id: workers                     # a stage can be in more than one; each keeps its own `limit` too
    name: The workers               # default: the id
    limit: 2                        # runs at a time in all its stages together, 1 to 1000; mandatory
    stages: [build, check]          # mandatory

resources:                          # new; default: none
  - id: screen
    name: The test screen           # default: the id
    outside: [paint-app]            # names of programs; while one runs outside the factory, it is in use
    ready: { program: [python, tools/screen_ready.py], limit: 10s }   # P  exit 0: ready; default: always ready
    repair: fix-screen              # id of a loop

guards:
  disk_free_gb: 10                  # drive of the group folder; default: no guard
  memory_free_gb: 4                 # default: no guard
  more:                             # new; default: none
    - id: media
      disk: "D:/"                   # one of: disk: <path>, commit: true, memory: true, program: [..] (P; prints a number)
      floor: 20
      early: 30                     # default 1.5 x floor
      stages: [build]               # default: all
      except: [check]               # default: none
      start: clean-up               # id of a loop; runs at the early level
      urgent: true                  # its loop also runs in live mode; default false
care_places: 1                      # new  places outside the limits for loops with `care`; default 1, 0 to 3

budget:
  reserve: 0.05                     # default 0.05
  turbo_until: "2026-12-25T08:00:00"   # local time; default: none
  programs:                         # new; default: none
    claude:
      meter: { program: [python, tools/usage.py], limit: 10s }   # P  prints {"used": 0.42, "resets_ms": 0}
      cap: 0.9                      # no work of the factory above this share; default 1 - reserve
      modes:                        # normal, turbo, slow; default: all places, 1 place in slow
                                    # slow is the brake for an even use of the week. Choose `places: 0` when one run alone
                                    # uses more than the week has (more than about 0.6 % an hour): then it pauses for some
                                    # hours each time and the last days have budget too. With 1 it never stops, and the
                                    # budget can end early. Your own work and live work start in both cases
        slow: { places: 1, planner_every: 4h, model: sonnet }

live: { for: 45m, extra: 1 }        # new  default 45m and 1
features: ask                       # P  new  ask (default): a finished new feature is a question; round: one that you wanted yourself is none,
                                    # and stands with the work to look at (money, rights, merges and so on still ask)
checklist: ai-docs/TODO.md          # each open line (`- [ ] …`) becomes a step like a finding, one time; default: none
mix: { repair: 0.3, feature: 0.7 }  # shares of the last 20 starts by kind of work, inside each class of the order; together at
                                    # most 1, other kinds have the rest; a kind without work gives its share away; default: none
fast: { stage: build, limit: 30m, target: 20m }   # a small "Do it now" of yours starts a worker at once, without a plan;
                                    # `target`: from your words to "ready for you"; default: no fast lane

limits: { goals: 7, archive_days: 14, findings_share: 0.25, tries: 3, long_wait: 24h, storm: 4,   # the last two are new
  put_back: 3,                     # a worker can put its step off so many times in a row, and once more is a failed try; default: a person is asked after 8 times or 3 days
  waiting_checks: 8,               # while more finished steps than this wait for their check, no new work of the factory; default: none
  starts_per_hour: 60, starts_per_day: 600 }   # P  new  runs with an agent program that start at most; at most 150 and 1500

brief: { at: "08:00", words: 150, send: [phone] }   # P for send: ids of `messages`; default: none

messages:                           # P  new  what goes out to you; default: none. JSON on its standard input: { id, factory, text, events }
  - id: phone
    about: [question, done, alert]  # a question waits, a request of yours is finished, an alert; what comes in 2 minutes is one message
    program: [python, tools/send.py]
    limit: 30s                      # new  default 30s

alerts:                             # new; default: none
  - kinds: [paused, login]          # all, wrong, paused, login, guard, long_wait, slow, emergency
    program: [python, tools/tell.py]   # P  the alert comes as JSON by standard input
    repeat: 4h                      # default 4h

emergency: { program: [python, tools/all_off.py], limit: 30s }   # P  new  at most 30s; default: none

loops:                              # default: none
  - id: clean-up
    name: Clean-up                  # default: the id
    kind: maker                     # watcher, maker, reporter; mandatory
    why: The disk was full two times.   # mandatory
    every: 24h                      # exactly one of every, cron, event
    grace: 6h                       # default 25 % of the interval, at least 10m
    run: { program: [python, tools/clean.py] }   # P  or { agent: builder, prompt: prompts/x.md }
    after: []                       # new  ids of loops whose good result comes first
    uses: []                        # new
    long: false                     # new
    care: true                      # new  may use a care place; default false
    run_limit: 1h                   # new  default 1h
    during_pause: false             # true: it also runs in a pause; only `kind: watcher` with a program. P
  - { id: fix-screen, kind: maker, why: The screen locks itself., event: works.resource.not_ready, care: true, run: { program: [python, tools/screen_on.py] } }

tiles:                              # plan 3
  - { type: graph, title: Frame time, data: out/frames.csv, view: working }

# Only for a factory that another program runs (then no stages and no loops):
# status: out/status.json           # P
# controls:                         # P
#   - { id: pause, name: Pause, file: out/PAUSE, does: create }   # create or delete
```

Not in the file, and an error with its line: `standing`, `approved`, `freedom`, `money`. They belong to the owner's window.

---

## Needs from plan 0

Plan 0's decision table settles all names. This list has only what the Keeper uses, and what is **NEW** since that table. Serde rules as in plan 0.

**Used as they are in the table:** `FactoryFile` and its parts (below), `Lane`, `Proof`, `NewAsk`, `Ask`, `AskKind`, `AskAnswer`, `ASK_REQUEST`, `Op`, `LoopAct`, `ControlAct`, `Msg`, `LoopKind`, `LoopState`, `LoopWord`, `LoopSource`, `LoopResult`, `LoopRecord`, `ConnectedTask`, `BudgetMode`, all of `works::page`, `works::key(canvas, group)`, `with_book`, `TodoBook::apply_once`, `Todo.live`, `ServiceMsg::Works`, `CAP_WORKS`, and the environment names.

```rust
// works/file.rs: no change to the earlier list
pub struct FactoryFile { pub name: String, pub labels: Labels, pub board: Option<String>, pub rules: Vec<String>, pub agents: BTreeMap<String, AgentSpec>, pub stages: Vec<StageSpec>, pub guards: Guards, pub budget: BudgetSpec, pub limits: Limits, pub brief: BriefSpec, pub loops: Vec<LoopSpec>, pub broken_loops: Vec<BrokenLoop>, pub tiles: Vec<TileSpec>, pub status: Option<String>, pub controls: Vec<Control> }
pub struct Labels { pub round: String, pub ready: String }
pub struct AgentSpec { pub program: String, pub model: String, pub args: Vec<String>, pub cwd: String }
pub struct StageSpec { pub id: String, pub name: String, pub agent: String, pub limit: u32, pub checks: Option<String>, pub quiet_ms: u64 }
pub struct Guards { pub disk_free_gb: Option<f64>, pub memory_free_gb: Option<f64> }
pub struct BudgetSpec { pub reserve: f32, pub turbo_until: Option<String> }
pub struct Limits { pub goals: u32, pub archive_days: u32, pub findings_share: f32, pub tries: u32 }
pub struct BriefSpec { pub at_minutes: u32, pub words: u32, pub send: Vec<String> }
pub struct LoopSpec { pub id: String, pub name: String, pub kind: LoopKind, pub why: String, pub every_ms: Option<u64>, pub cron: Option<String>, pub event: Option<String>, pub grace_ms: Option<u64>, pub run: LoopRun }
pub enum LoopRun { Agent { agent: String, prompt: String }, Program(Vec<String>) }
pub struct BrokenLoop { pub id: String, pub line: u32, pub why: String }
pub struct TileSpec { pub kind: String /* "type" */, pub title: String, pub data: String, pub view: String }
pub struct Control { pub id: String, pub name: String, pub file: String, pub does: ControlDoes }   // Create, Delete
pub struct Finding { pub level: FindingLevel /* Error, Warning */, pub line: u32, pub text: String }
// works/loops.rs
pub enum LoopState { New, OnTime, Late, Missed, Failed, Paused }
pub enum LoopWord { Found, Nothing, Failed }
pub enum LoopSource { Factory, Passive, Automation, System }
pub struct LoopResult { pub at_ms: u64, pub took_ms: u64, pub word: LoopWord, pub line: String, pub number: Option<f64> }
pub struct LoopRecord { pub results: Vec<LoopResult>, pub numbers: Vec<(u64, f64)>, pub last_slot: String, pub last_ms: Option<u64>, pub freedom: u8, pub paused: bool, pub nothing_in_a_row: u32, pub nothing_since_ms: Option<u64>, pub keep_asked: bool }
pub struct ConnectedTask { pub name: String, pub title: String, pub why: String, pub every_ms: Option<u64>, pub grace_ms: Option<u64> }
// the watched status file
pub struct WatchedStatus { pub at_ms: u64 /* "at": a number or RFC 3339 */, pub state: String, pub summary: String, pub stages: Vec<StageView>, pub runs: Vec<RunView>, pub waits: Vec<WaitView>, pub loops: Vec<LoopView>, pub requests: Vec<RequestView>, pub more: u32 }
```

**NEW (small additions to types that plan 0 owns, because windows send or show them):**

| Type | NEW |
|---|---|
| `NewAsk` | `default_choice: Option<u8>`, `default_after_ms: u64` (0: no default). `validate`: `default_choice` is one of the choices, and both are set or none is |
| `AskAnswer` | `choice: Option<u8>, text, by, at_ms` and NEW `taken: bool` (taken by the factory) |
| `ControlAct` | NEW variants `EndLive`, `EndEmergency`, `Claim { resource: String, until_ms: u64 }`, `Release { resource: String }`; `Budget` gets NEW `until_reset: bool`, `cap: Option<f32>` |
| `Op` | NEW variants `Standing { factory: String, id: String, act: StandingAct }`, `Queue { factory: String, todo: String, act: QueueAct }` |
| `StandingAct` | NEW enum: `Grant { rev: u64, until_ms: u64 }`, `End` |
| `QueueAct` | NEW enum: `Hold { why: String, until_ms: Option<u64> }`, `Release`, `Aside { why: String }`, `First`, `Last`, `Exempt { on: bool }` |
| `FactoryPage` | NEW `live_until_ms: u64`, `emergency: bool`, `standing: Vec<StandingView>`, `resources: Vec<ResourceView>` |
| `StandingView` | NEW: `id: String, rev: u64, text: String, why: String, by: String, granted: bool, until_ms: u64, uses: u32, last_ms: u64` |
| `ResourceView` | NEW: `id: String, name: String, by: String /* empty: free */, until_ms: u64, ready: bool` |

If plan 0 is already merged, Task 22 adds these fields and variants at the ends; nothing before Task 22 needs them except `default_choice`, `default_after_ms` and `taken` (Task 10) and `QueueAct` (Task 11).

**Not needed from plan 0 any more.** They are in `works/keeper/` or `canvas-agents/src/works/`, because nobody else uses them: `Approval`, `TrustPart`, `TrustAsk`, `Registration`, `WorkItem`, `ItemClass`, `LaneHint`, `Round`, `RoundNote`, `FactoryFile.planner`, and all types of `EngineSpec`. If plan 0 has made one of them, Task 1 moves it.

**`PageInput`** (this plan, `canvas-agents/src/works/input.rs`, first step of Task 17, with a stub `page_inputs` that gives an empty list, so that plan 3 Task 12 can start):

```rust
pub struct PageInput { pub key: String, pub group: String, pub name: String, pub folder: String, pub source: PageSource, pub round_label: String, pub state: RunState, pub summary: String, pub fresh: Fresh, pub rounds: Vec<RoundView>, pub asks: Vec<Ask>, pub wrong: Vec<WrongView>, pub handled: Vec<HandledView>, pub check: Vec<String>, pub stages: Vec<StageView>, pub runs: Vec<RunView>, pub failed: Vec<RunView>, pub waits: Vec<WaitView>, pub loops: Vec<LoopView>, pub controls: Vec<ControlView>, pub health: HealthView, pub findings: Vec<Finding>, pub unconnected: Option<Unconnected>, pub live_until_ms: u64, pub emergency: bool, pub standing: Vec<StandingView>, pub resources: Vec<ResourceView>, pub goals_limit: u32, pub rules: Vec<String> /* files */, pub tiles: Vec<TileSpec>, pub pinned: Vec<String>, pub todos: Vec<Todo> /* of the group */, pub messages: Vec<NeedView> /* waiting messages */ }
```

The lists are complete here; plan 3's `project` cuts them and fills the totals, goals, requests and needs.

**Events for the group:** `works.answered`, `works.taken`, `works.round.ended`, `works.paused`, `works.loop.failed`, `works.step.done`, `works.resource.not_ready`. This plan reads `todo.verdict` of plan 1.

## Touches

Existing files that this plan changes. All other files are new.

| File | Change | Task |
|---|---|---|
| `crates/canvas-model/src/works/mod.rs` | one line, if plan 0 did not add it | 1 |
| `crates/canvas-sys/src/lib.rs`, `src/process/mod.rs` | one module line each | 16 |
| `crates/canvas-agents/src/lib.rs` | one module line | 17 |
| `src/main.rs` | two early branches, arm `factory`, three flags, usage text | 18, 23, 24 |
| `src/fake_copilot.rs` | one call in `headless` | 18 |
| `crates/canvas-agents/src/service/mod.rs` | module, field, thread, action, `has_work`, `shutdown` (one line each) | 21 |
| `crates/canvas-agents/src/service/passive.rs` | one request branch in `bus_loop` | 21 |
| `crates/canvas-model/src/works/{ask,ops,page}.rs` | only the NEW parts that plan 0 did not make | 10, 11, 22 |
| `crates/canvas-agents/src/scheduler/launchd.rs`, `systemd.rs` | one function each, at the end | 24 |
| `src/automations_probe.rs` | one step | 24 |
| `README.md`, `docs/BACKEND.md`, `docs/DEVELOPMENT.md` | new sections | 26 |

**Order with the siblings.** Tasks 1 to 20 are the part that plan 0 calls "Tasks 1 to 10 (pure core and process layer)". Task 21 needs plan 1 Tasks 1 to 8. The text of the brief needs plan 3's `calm.rs`. Probable conflicts: `service/mod.rs`, `service/passive.rs` and `main.rs` with plans 1, 3 and 4 (one-line additions).
