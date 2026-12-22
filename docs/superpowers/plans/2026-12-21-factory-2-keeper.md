# Factory 2: the Keeper Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Fixed code, with no AI in it, runs each connected factory: it reads `factory.yaml`, starts and finds workers, keeps the order, limits and budget, and repairs itself after a crash at any point.

**Architecture:** A pure core in `canvas-model` (`works/keeper/`) turns state + facts + clock into a new state and a list of actions. A thin layer in `canvas-agents` (`works/`) saves the new state first and then does the actions. Each worker runs under a small detached runner process (`atelier works-run <run folder>`) that writes the result to disk, so a service that died or was updated finds the result or the live worker again.

**Tech Stack:** Rust 2024 workspace; `yaml-rust2` 0.13 (its event parser gives line numbers); serde JSON; `sha2`; `std::fs::File::try_lock`; Windows Task Scheduler, launchd and systemd through the existing `scheduler/`.

**Spec:** `docs/superpowers/specs/2026-12-21-factory-design.md`, sections 5 to 8, and the stores and the brief of section 9.

**Depends on:** plan 0 (contracts), see *Needs from plan 0*. Line numbers are those of commit `e5c2723`; find the named function if it moved.

## Global Constraints

- The code name is `works`. `Automation.factory`, `canvas-agents/src/factory.rs` and `factory_cli.rs` belong to scheduled tasks and do not change.
- State is on disk before each action: intent, then act, then result. If the state cannot be written, no action starts.
- Money, publishing, deletion, rights and rules are always `ask`. No file, agent or learning changes that.
- Only a person approves a factory, answers an ask, raises a loop's freedom or moves a kind down a lane. An inbox file and a process with `ATELIER_SESSION` are never a person.
- Defaults: `reserve` 0.05, `goals` 7, `archive_days` 14, `findings_share` 0.25, `tries` 3, brief `08:00` with 150 words, loop grace 25 % of the interval and at least 10 minutes, watched status old after 15 minutes, 60 results and 200 numbers for each loop.
- A usage limit, a shutdown and an interrupted worker are not a try.
- Viewing never starts anything. A group folder that is not connected gets no file, no lock and no process.
- `canvas-model` stays portable: no Windows API, no file access, no clock read in `works/keeper/`. The time is always an argument.
- New JSON fields: `#[serde(default, skip_serializing_if = …)]`. New enum variants go at the END. A store of a newer version or an unreadable store is never overwritten.
- No test starts a paid model, uses the network, or registers a task on the real scheduler. Tests use temporary homes and the fake agent program. A unit test takes less than 1 second.
- The repository is public: fixtures use only the invented factories "Paint app", "Todo bot" and "Weekly digest".
- No rustfmt. Clippy clean with `-D warnings`. Match the long-line style. One commit for each task, with the trailer `Co-Authored-By: Claude Opus 5.6 <noreply@anthropic.com>`.

## Review Focus

1. **Double start.** The service dies between "intent saved" and "runner started", or between "runner started" and "pid saved". Exactly one worker may do the step. Tests: Task 11 `only_one_side_wins_a_claim`, Task 18 `a_kill_at_each_step_never_starts_a_step_twice`.
2. **Half-written or lost files.** A cut state file, an empty claim, a result with no end, a full disk at each write. Tests: Task 9 `a_cut_state_file_falls_back_to_the_one_before`, `a_full_disk_starts_nothing`.
3. **Clock and sleep.** The wall clock goes back a day, forward a week, the hour that occurs twice, 9 hours of sleep. No loop runs twice, no worker is stopped for "no progress", no duration is negative. Tests: Task 4 and Task 8.
4. **A quiet worker is not a stuck worker.** Some agent programs print nothing until they end. Progress is output **or** processor time of the process tree. Test: Task 8 `a_silent_worker_that_computes_is_not_stopped`.
5. **A changed file gives power.** An agent edits `factory.yaml`, or a script that an approved command names, or answers for the owner through the inbox. Tests: Task 2 and Task 15.

---

## Decisions that all tasks share

**Start of a worker, exactly once.** No step relies on a waiting time.

1. The Keeper makes the run folder with `run.json` and `prompt.md`.
2. It saves the state with the run in phase `Intended`. This is the intent.
3. It starts the runner, detached. The pid is not needed for correctness.
4. The runner writes its identity to a temporary file and **hard-links** it to `claim`. A hard link fails if the name exists, and the file is never seen half-written. Only the winner starts the agent program.
5. On repair, for a run in phase `Intended` with no `claim`, the Keeper tries the same link with the content "void". If it wins, the run is dead for ever and the step goes back to the queue, not as a try. If it loses, a runner has the run and the Keeper adopts it.

The same rule makes a double spawn harmless. A home on a file system with no hard links cannot run a factory; Health says why.

**Run folder** `<home>/works/<key>/runs/<run id>/`; `<key>` is the first 16 hex digits of the SHA-256 of the canonical group folder. The folder format has a version, because a new service must read the folder of an old runner.

| File | Writer | Content |
|---|---|---|
| `run.json` | Keeper, before the intent | program, arguments, folder, environment, time limit, item, stage, role |
| `prompt.md` | Keeper | the full task. The command line only says "read this file" (Windows limits a command line to 32,767 characters) |
| `claim` | runner, or Keeper for "void" | pid, identity, `contained` |
| `child.json` | runner | pid and identity of the agent program |
| `out.log` | runner | output, at most 8 MiB; after that the runner reads on and drops it |
| `beat.json` | runner, every 10 s | output bytes, processor time of the tree |
| `report.json` | agent | proof, suggested lane, one line (Task 12) |
| `result.json` | runner | outcome and exit code |

The runner reserves 4 KiB for the result when it claims, writes the result over it and renames it, so a disk that fills later does not lose the result. If the reserve fails, the runner does not start the agent.

**Survival.** The service holds a job that ends its descendants (`contain_descendants`, `canvas-common/src/win.rs:130`, breakaway allowed). The runner starts with `BREAKAWAY | DETACHED | NO_WINDOW` on Windows, in its own scope on Linux (`spawn::in_own_scope`, `spawn.rs:145`), with `setsid` on macOS, as `vm/local.rs:300-317` does. If an outer job refuses the breakaway, the worker still starts, `contained` is true, Health says "workers end when Atelier restarts here", and the end of such a worker is "interrupted", not a try. Workers are never terminals: `server.rs:1177` (`shutdown`) ends terminals.

**Death of the runner.** On Windows the runner calls `contain_descendants` itself, so its death ends the agent. On Linux it uses `die_with_parent`. On macOS repair ends every process whose `session_of` is the runner's pid. A program that leaves its session on purpose can escape on macOS; docs say so.

**Identity of a process** is pid + a text from `process::identity` (Task 10). `process_start_ms` is not enough on Linux: it adds `btime` (`linux.rs:31-43`), which moves when the wall clock is set.

**Time.** `Clock` has wall time, monotonic time and the local offset. Dates use wall time. Durations use "active time": each tick adds the monotonic difference, at most 5 s. Sleep, a stopped service and a clock change therefore never count as a worker's quiet time.

**Effects on the todo book** go through an outbox in the state. Each has a key (`<run id>:<n>`). The book ignores a key that it has seen, so a repeat after a crash changes nothing.

**Values the spec leaves open** (each is a named constant or an optional key):

| Point | Settled as |
|---|---|
| "No progress for the stage's time" has no key | `stages[].quiet`, default `30m` |
| "Many failures in a short time" | 4 different items in 15 minutes of active time |
| Which agent plans | optional key `planner: <agent id>`; default the first agent. A factory with no agents has no planner |
| Controls of a watched factory have no key | `controls: [{id, name, file, does: create or delete}]` |
| Format of `cron` | 5 fields, local time, `*`, lists, ranges, steps. A time that occurs twice runs once; a time that does not exist runs at the next minute |
| `turbo_until` has no offset | local time of the service's machine |
| `findings_share` of few places | rounds down; if that is 0, one finding may run when no other item is ready |
| "One place stays for goals" with one place in total | requests and goals take turns; a live request and round notes still go first |
| No stage has `checks` | a `do` step becomes `show`: the owner is the check |
| `event` loops | `event: <event type>`, matched in the factory's group only |
| `brief.send` | names of connected channels (plan 4). Until then a name gives a warning and nothing is sent |
| Reserve with unknown usage | no agent program promises a usage number. Without one, the reserve cannot be kept; the page says "usage unknown", and only a limit message stops work |

## File structure

| File | Job |
|---|---|
| `crates/canvas-model/src/works/keeper/mod.rs` | module list, `Clock`, constants |
| `…/keeper/yaml.rs` | YAML tree with line numbers |
| `…/keeper/file.rs` | `factory.yaml` to `FactoryFile` + findings |
| `…/keeper/trust.rs` | what needs approval, fingerprint, difference |
| `…/keeper/watched.rs` | status file of another engine |
| `…/keeper/when.rs` | interval, cron, daily slots |
| `…/keeper/loops.rs` | loop state, history, freedom, "Keep it?" |
| `…/keeper/lanes.rs` | lane rules and learning |
| `…/keeper/budget.rs` | modes, limit messages |
| `…/keeper/state.rs`, `order.rs`, `decide.rs`, `repair.rs` | the decision core |
| `…/keeper/talk.rs` | prompts and reports of worker, checker, planner |
| `…/keeper/asks.rs`, `rounds.rs`, `brief.rs` | rules of asks, rounds and the brief |
| `crates/canvas-sys/src/process/identity.rs`, `src/memory.rs` | clock-free identity, free memory |
| `crates/canvas-agents/src/works/mod.rs` | registry of connected factories, paths |
| `…/works/store.rs`, `lock.rs` | durable files, engine lock |
| `…/works/runner.rs`, `spawn.rs` | the runner; start, adopt and kill |
| `…/works/sources.rs` | one loop list |
| `…/works/engine.rs` | the tick |
| `…/works/watch.rs`, `stop.rs`, `cli.rs` | watch entry, emergency stop, `atelier factory …` |
| `crates/canvas-agents/src/service/works.rs` | the hook in the service |
| `src/fake_worker.rs`, `tests/works_faults.rs` | the fake agent's worker mode, fault tests |

Order: Tasks 1 to 4, 6 to 8 and 12 to 14 are pure and need only plan 0. 1 before 2 and 3; 4 before 5; 6, 7 and 12 before 8 (it uses `talk::Report`). Tasks 9 to 11 need no pure task except 8 for the state type. 15 joins all. 16 and 17 follow 15. 18 is the gate. 19 is last.

---

### Task 1: `factory.yaml` with line numbers

**Files:**
- Create: `crates/canvas-model/src/works/keeper/mod.rs`, `yaml.rs`, `file.rs` (tests in the files)

**Interfaces:**
- Consumes: `FactoryFile` and its parts, `Finding`, `FindingLevel` (plan 0; `Finding` like `canvas-model/src/vm.rs:324`).
- Produces:
  - `pub struct Node { pub line: u32, pub value: Value }`, `pub enum Value { Null, Scalar { text: String, quoted: bool }, List(Vec<Node>), Map(Vec<(String, u32, Node)>) }`
  - `yaml::parse(text: &str) -> Result<Node, Finding>`
  - `file::parse(text: &str) -> Parsed`, `pub struct Parsed { pub file: Option<FactoryFile>, pub findings: Vec<Finding> }`; `file` is `None` when a finding is an error
  - `file::inside(path: &str) -> Result<String, String>`: a relative path with `/`, no `..`, drive, UNC, `:` or leading `/`

- [ ] **Step 1: Write the failing tests**

```rust
const FULL: &str = include_str!("testdata/weekly-digest.yaml"); // the example of spec section 5

#[test]
fn the_example_of_the_design_parses_without_findings() {
    let parsed = parse(FULL);
    assert_eq!(parsed.findings, []);
    let f = parsed.file.unwrap();
    assert_eq!((f.name.as_str(), f.stages.len(), f.stages[1].checks.as_deref()), ("Weekly digest", 2, Some("write")));
    assert_eq!((f.loops[0].every_ms, f.loops[0].grace_ms), (Some(86_400_000), Some(21_600_000)));
}

#[test]
fn only_the_name_is_needed() {
    let f = parse("name: Todo bot\n").file.unwrap();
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
    let f = parsed.file.unwrap();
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

- [ ] **Step 2:** `cargo test -p canvas-model works::keeper` → FAIL (module missing).
- [ ] **Step 3: Implement.** `yaml.rs`: a `MarkedEventReceiver` of `yaml_rust2::parser::Parser` builds `Node`s with a stack; `Marker::line()` starts at 1; refuse aliases, a second document and duplicate keys. `file.rs`: one reader for each block; each reader removes the keys that it knows, and the rest become warnings. Durations use `bus::parse_duration` (`bus.rs:419`), times `bus::parse_hhmm`.
- [ ] **Step 4:** the same command → PASS. `cargo clippy -p canvas-model --all-targets -- -D warnings` → clean.
- [ ] **Step 5:** Commit `Factory file parser with line numbers`.

### Task 2: What the owner approves

**Files:** Create `crates/canvas-model/src/works/keeper/trust.rs`.

**Interfaces:**
- Consumes: `FactoryFile`, `Approval`, `TrustPart` (plan 0).
- Produces:
  - `trust::parts(file: &FactoryFile, hashes: &BTreeMap<String, String>) -> Vec<TrustPart>`; `hashes` = path in the group folder → SHA-256, given by the caller
  - `trust::named_files(file: &FactoryFile) -> Vec<String>`: programs and arguments that can be files in the group folder
  - `trust::fingerprint(parts: &[TrustPart]) -> String`
  - `trust::difference(old: &[TrustPart], new: &[TrustPart]) -> Vec<String>`: one readable line for each change
  - `trust::effective(live: &FactoryFile, approval: Option<&Approval>, parts: &[TrustPart]) -> Effective { file: FactoryFile, waits: Vec<String>, ask: Option<TrustAsk> }`

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn power_changes_the_fingerprint_and_words_do_not() {
    let base = file(FULL);
    let print = |f: &FactoryFile| fingerprint(&parts(f, &BTreeMap::new()));
    for change in ["program: opencode", "args: [--yolo]", "cwd: ../..", "model: opus"] { assert_ne!(print(&with_agent(&base, change)), print(&base), "{change}"); }
    let mut calm = base.clone();
    calm.name = "Other".into();
    calm.stages[0].limit = 1;
    calm.loops[0].why = "Another reason.".into();
    assert_eq!(print(&calm), print(&base));
}

#[test]
fn a_changed_file_continues_with_the_approved_commands_and_asks() {
    let old = file(FULL);
    let approval = approve(&old);
    let mut live = old.clone();
    live.agents.get_mut("writer").unwrap().args = vec!["--other".into()];
    live.stages[0].limit = 5;
    let now = effective(&live, Some(&approval), &parts(&live, &BTreeMap::new()));
    assert_eq!(now.file.agents["writer"].args, Vec::<String>::new(), "the approved command");
    assert_eq!(now.file.stages[0].limit, 5, "a limit is not power");
    assert_eq!(now.ask.unwrap().lines, ["agent writer: args [] → [--other]"]);
}

#[test]
fn nothing_runs_without_an_approval() {
    let now = effective(&file(FULL), None, &[]);
    assert!(now.file.agents.is_empty() && now.file.loops.is_empty());
}

#[test]
fn a_changed_script_stops_only_what_uses_it() {
    // `program: [python, tools/check.py]`: the content of tools/check.py is part of the approval.
    let now = effective(&bot(), Some(&approve_with(&bot(), "tools/check.py", "aa")), &parts(&bot(), &hashes("tools/check.py", "bb")));
    assert_eq!(now.waits, ["loop links: tools/check.py changed"]);
}
```

Also `parts_cannot_run_together`: `args: ["a b"]` and `args: [a, b]` have different fingerprints (length-prefixed fields).

- [ ] **Step 2:** `cargo test -p canvas-model works::keeper::trust` → FAIL.
- [ ] **Step 3: Implement.** Parts: each agent (program, model, args, cwd), each loop program, each control with its file, `brief.send`, `status`, and the hash of each named file. Prompt files and `rules` are data for an agent and are not parts. An agent or loop that is new and not approved is left out of `file` and named in `waits`. The approved content of a changed script is gone, so its loop or agent waits.
- [ ] **Step 4:** PASS. **Step 5:** Commit `Factory approval: parts, fingerprint and difference`.

### Task 3: Watched factories

**Files:** Create `crates/canvas-model/src/works/keeper/watched.rs`.

**Interfaces:**
- Consumes: `WatchedStatus` (plan 0), `Control` of `FactoryFile`.
- Produces: `watched::read(text: &str) -> Result<WatchedStatus, String>`; `watched::view(last: Option<&WatchedStatus>, problem: Option<&str>, now_ms: u64) -> WatchedView { state: RunState, headline: String, age_ms: Option<u64> }`; `pub const OLD_MS: u64 = 15 * 60_000`; `watched::control(file: &FactoryFile, approval: &Approval, id: &str) -> Result<ControlAct, String>`, `pub enum ControlAct { Create(String), Delete(String) }`.

- [ ] **Step 1: Write the failing tests.** `sixteen_minutes_is_old`: `state` is `Unknown`, headline `Status is old`. `a_time_in_the_future_is_unknown`: `at` more than 5 minutes ahead gives `Unknown` and "The clocks differ". `a_cut_file_keeps_the_last_good_status_and_its_age`. `unknown_fields_and_states_are_kept_calm`: an unknown state word reads as `Unknown`, not as an error. `at_as_number_or_text`: `at` accepts milliseconds and RFC 3339. `long_lists_are_cut`: 10,000 runs give 200 and a count. `a_control_needs_the_approved_file`: a control whose path differs from the approval is refused; a path outside the folder is refused.
- [ ] **Step 2:** `cargo test -p canvas-model works::keeper::watched` → FAIL.
- [ ] **Step 3: Implement** with `paths::parse_rfc3339_ms` from `canvas-common`. The caller passes the last good status.
- [ ] **Step 4:** PASS. **Step 5:** Commit `Watched factories: status file and controls`.

### Task 4: Slots, loop states and history

**Files:** Create `crates/canvas-model/src/works/keeper/when.rs`, `loops.rs`.

**Interfaces:**
- Consumes: `LoopSpec`, `LoopView`, `LoopState`, `LoopResult`, `LoopRecord` (plan 0).
- Produces:
  - `pub struct Clock { pub wall_ms: u64, pub mono_ms: u64, pub offset_min: i32 }` (in `mod.rs`)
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

### Task 5: One list of loops

**Files:** Create `crates/canvas-agents/src/works/mod.rs`, `sources.rs`; modify `crates/canvas-agents/src/lib.rs:28` (one line `pub mod works;`).

**Interfaces:**
- Consumes: `loops::state`, `bus::{PassiveSpec, PassiveState}` (`bus.rs:83,183`), `automations::Automation` (`automations.rs:161`), `scheduler::TaskInfo`.
- Produces: `sources::list(input: &Input) -> Vec<LoopView>`; `pub struct Input<'a> { factories: &'a [(FactoryRef, &'a FactoryFile, &'a BTreeMap<String, LoopRecord>)], passive: &'a [PassiveSpec], passive_state: &'a BTreeMap<String, PassiveState>, automations: &'a [Automation], tasks: &'a BTreeMap<String, TaskInfo>, connected: &'a [ConnectedTask], now_ms: u64, offset_min: i32 }`.

- [ ] **Step 1: Write the failing tests** `four_sources_one_list` (one of each; ids `factory:<key>/<id>`, `passive:<key>`, `automation:<key>`, `task:<name>`), `a_connected_task_that_is_also_an_automation_shows_once`, `an_unconnected_system_task_is_not_listed`, `a_passive_agent_without_a_timer_is_an_event_loop`, `a_paused_source_is_paused`, `a_broken_loop_shows_failed_with_its_line`, `a_task_that_is_gone_is_missed`.
- [ ] **Step 2:** `cargo test -p canvas-agents works::sources` → FAIL. **Step 3:** Implement as pure mapping. Only the caller reads disk and the scheduler (at most every 60 s, on its own thread: `Scheduler::list` can be slow). Passive agents and automations keep their own engines; this list only shows them. **Step 4:** PASS. **Step 5:** Commit `One loop list from four sources`.

### Task 6: Lanes

**Files:** Create `crates/canvas-model/src/works/keeper/lanes.rs`.

**Interfaces:**
- Consumes: `Lane { Do, Show, Ask }`, `LaneHint` (plan 0: `new_feature, changes_decision, money, deletes, publishes, rights, rules, large, undo: Option<bool>, restores: bool, proof: bool, kind: String`).
- Produces: `lanes::settle(suggested: Option<Lane>, maker: &LaneHint, checker: Option<&LaneHint>, seen: &Seen, inside_goal: bool, learned: &Learned) -> (Lane, &'static str)`; `pub struct Seen { pub changed_rules: bool, pub deleted_files: usize, pub changed_lines: usize, pub outside_folder: bool }`; `Learned::answer(&mut self, kind: &str, lane: Lane, good: bool) -> Option<Offer>`; `Learned::accept(&mut self, kind: &str)`; `Learned::back(&mut self, kind: &str)`.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn hard_limits_win_over_everything() {
    let learned = learned_down("export", Lane::Do);
    for set in [|h: &mut LaneHint| h.money = true, |h| h.publishes = true, |h| h.deletes = true, |h| h.rights = true, |h| h.rules = true] {
        let mut hint = safe("export");
        set(&mut hint);
        assert_eq!(settle(Some(Lane::Do), &hint, Some(&safe("export")), &Seen::default(), true, &learned).0, Lane::Ask, "one of the two says so");
        assert_eq!(settle(Some(Lane::Do), &safe("export"), Some(&hint), &Seen::default(), true, &learned).0, Lane::Ask);
    }
    assert_eq!(settle(Some(Lane::Do), &safe("x"), Some(&safe("x")), &Seen { changed_rules: true, ..Seen::default() }, true, &learned).0, Lane::Ask, "code saw it");
}

#[test]
fn unclear_work() {
    let hint = |undo| LaneHint { undo, restores: false, ..safe("x") };
    assert_eq!(settle(None, &hint(Some(true)), None, &Seen::default(), true, &Learned::default()).0, Lane::Show);
    assert_eq!(settle(None, &hint(None), None, &Seen::default(), true, &Learned::default()).0, Lane::Ask);
    assert_eq!(settle(Some(Lane::Show), &hint(Some(true)), None, &Seen::default(), false, &Learned::default()).0, Lane::Ask, "outside a goal");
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

Also `do_needs_proof_and_a_check` (without a checker hint the lane is `Show`) and `an_offer_is_made_once_until_a_bad_answer`.

- [ ] **Step 2:** `cargo test -p canvas-model works::keeper::lanes` → FAIL. **Step 3:** Implement in this order: hard limits; new feature, changed decision or large → `ask`; outside a goal or note and not a restore → `ask`; learned lane; the stricter of suggestion and checker; unclear rule. `large` = more than 600 changed lines or the agent says so. **Step 4:** PASS. **Step 5:** Commit `Lanes with fixed limits and learning`.

### Task 7: Budget for each agent program

**Files:** Create `crates/canvas-model/src/works/keeper/budget.rs`, `testdata/limits/*.txt`.

**Interfaces:**
- Consumes: `BudgetMode { Normal, Turbo, Slow, Hold }` (plan 0).
- Produces: `budget::limit_message(program: &str, exit: Option<i32>, tail: &str, clock: &Clock) -> Option<Limit>`, `pub struct Limit { pub resets_ms: Option<u64> }`; `pub struct ProgramBudget { pub mode: BudgetMode, pub turbo_until_ms: Option<u64>, pub turbo_until_reset: bool, pub used: Option<f32>, pub hold_until_ms: Option<u64>, pub holds_in_a_row: u32, pub hold_reason: String }` (serde, in the state); `ProgramBudget::places(&self, max: u32, owner_item: bool, reserve: f32, now_ms: u64) -> u32`; `ProgramBudget::hit(&mut self, limit: &Limit, now_ms: u64)`, `ProgramBudget::worked(&mut self)`.

- [ ] **Step 1: Write the failing tests** `a_limit_message_is_found_for_each_program` (fixtures: one text for each of `claude`, `copilot`, `opencode`, with and without a reset time), `a_good_exit_is_never_a_limit` (the same text with exit 0), `text_about_limits_in_the_task_is_not_a_limit` (the words more than 40 lines before the end), `a_limit_without_a_time_backs_off` (30 min, 1 h, 2 h, 4 h, then 5 h), `a_reset_time_in_the_past_or_over_8_days_is_not_believed`, `turbo_ends_at_its_time_and_after_a_reset` (then `Normal`), `the_reserve_is_only_for_the_owner` (used 0.96: 0 places for a goal, 1 for a live request), `turbo_keeps_the_reserve_too`, `slow_is_one_place_and_hold_is_none`, `one_program_on_hold_does_not_stop_another`.
- [ ] **Step 2:** `cargo test -p canvas-model works::keeper::budget` → FAIL.
- [ ] **Step 3: Implement.** One table of patterns for each program. Take the wording from the program's own public documentation or its installed text, and name the source in a comment. Do not cause a real limit. A limit that hits the same item 3 times while the program works for other items is a try: the text is then probably the task's own.
- [ ] **Step 4:** PASS. **Step 5:** Commit `Budget for each agent program`.

### Task 8: The decision core

**Files:** Create `crates/canvas-model/src/works/keeper/state.rs`, `order.rs`, `decide.rs`, `repair.rs`.

**Interfaces:**
- Consumes: Tasks 1, 4, 6, 7; `WorkItem`, `Outcome` (plan 0).
- Produces:

```rust
pub struct KeeperState { pub version: u32, pub seq: u64, pub owner: String, pub engine: Engine, pub items: BTreeMap<String, ItemRec>, pub runs: BTreeMap<String, RunRec>, pub loops: BTreeMap<String, LoopRecord>, pub budgets: BTreeMap<String, ProgramBudget>, pub learned: Learned, pub failures: Vec<Failure>, pub outbox: Vec<Effect>, pub active_ms: u64, pub last_mono_ms: u64, pub last_goal_turn: bool, pub brief_day: String, pub next_run: u64 }
pub enum Engine { Running, Paused { by: String, why: String, since_ms: u64 }, Stopped { by: String, since_ms: u64 } }
pub struct ItemRec { pub stage: String, pub tries: u32, pub maker_run: Option<String>, pub asked: bool, pub planned: Option<String> }
pub struct RunRec { pub phase: Phase, pub item: Option<String>, pub loop_id: Option<String>, pub role: Role, pub stage: String, pub program: String, pub started_ms: u64, pub beat: Beat, pub beat_active_ms: u64, pub kill: Option<Why> }
pub enum Phase { Intended, Running, Ended(Outcome) }
pub enum Role { Maker, Checker, Planner, Loop }
pub struct Beat { pub bytes: u64, pub cpu_ms: u64 }
pub enum Outcome { Good, Failed(String), Limit(Limit), Interrupted, Stopped, NoProgress }
pub struct Facts { pub file: FactoryFile, pub items: Vec<WorkItem>, pub runs: BTreeMap<String, RunFact>, pub disk_free: Option<u64>, pub memory_free: Option<u64>, pub owner_here: bool, pub stop: Stop, pub done: BTreeSet<String>, pub events: Vec<String> }
pub enum RunFact { Unclaimed, Void, Live(Beat), Dead, Result(Outcome, Option<Report>) }
pub enum Stop { No, Pause, Now, Emergency }
pub enum Action { Start(String), Kill(String, Why), Apply(Effect) }
pub struct Effect { pub key: String, pub what: What }
pub enum What { Todo(TodoOp), Ask(NewAsk), Alert { fold: String, text: String }, Brief, LoopEvent { id: String, result: LoopResult } }
pub fn decide(state: &KeeperState, facts: &Facts, clock: &Clock) -> (KeeperState, Vec<Action>)
pub fn repair(state: &KeeperState, facts: &Facts, clock: &Clock) -> (KeeperState, Vec<Action>)
pub fn next_items<'a>(state: &KeeperState, facts: &'a Facts, clock: &Clock) -> Vec<(&'a WorkItem, Waits)>
```

  `Waits` says why an item does not run (`StageFull`, `Limit`, `Budget`, `Guard`, `NeedsAnswer`, `Blocked`, `PlaceForGoals`, `NotApproved`, `Paused`, `Ready`); plan 3 shows it.

- [ ] **Step 1: Write the failing tests.** A small builder `sim()` holds state, facts and clock and plays the runner. Tests of the core never sleep.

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
fn three_tries_then_an_ask() {
    let mut s = sim().stage("build", 1).step("A");
    for _ in 0..3 { s.play(Outcome::Failed("tests".into())); }
    assert_eq!(s.asks(), ["A failed 3 times"]);
    assert_eq!(s.tick(), []);
}

#[test]
fn a_limit_a_shutdown_and_an_interruption_are_no_try() {
    let mut s = sim().stage("build", 1).step("A");
    for out in [Outcome::Limit(Limit { resets_ms: None }), Outcome::Stopped, Outcome::Interrupted] { s.play(out); s.wait(6 * HOUR); }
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

  Also: `guards_stop_new_work_only` (low disk: no start, no kill; unknown memory does not stop), `ask_waits_before_the_work`, `pause_lets_runs_finish_and_stop_now_ends_them`, `a_failed_check_goes_back_to_the_maker_as_a_try`, `an_item_that_closed_or_lost_its_stage_ends_its_run`, `an_unanswered_effect_is_sent_again_with_the_same_key`, `a_missed_loop_runs_once_after_repair`, `an_interrupted_program_loop_runs_once_more_and_not_three_times`, `freedom_1_makes_proposals_only`, `findings_share_rounds_down_but_one_may_run_when_nothing_else_is_ready`, `removed_stage_moves_its_items_to_the_first_stage`.

  Repair: `unclaimed_is_voided_and_queued`, `live_is_adopted`, `dead_without_result_is_interrupted`, `a_result_from_the_time_without_a_service_is_used`, `a_run_folder_that_the_state_does_not_know_is_left_or_killed` (claimed and live: kill; else: leave for the cleaner), `repair_twice_is_repair_once`.

  Property test `no_item_has_two_live_runs`: 2,000 random sequences (own small generator with a fixed seed, no new crate) of tick, crash, repair, outcome, clock step. Check after each step: at most one maker or checker for an item, no stage over its limit, `tries <= limits.tries`, `seq` rises.

- [ ] **Step 2:** `cargo test -p canvas-model works::keeper` → FAIL.
- [ ] **Step 3: Implement.** The order of `decide`:
  1. Add active time: `min(mono - last_mono, 5_000)`; a smaller `mono` (new boot or process) adds 0.
  2. Take over run facts. For each ended run: loop record, budget, tries, next stage, effects. Remove effects whose key is in `facts.done`.
  3. Stop, pause, storm and guards.
  4. Quiet time: kill if neither bytes nor processor time (at least 500 ms) rose for the stage's `quiet`.
  5. Due loops, then the planner for a goal, request or note with no open step and a changed text (`planned` keeps the hash).
  6. `next_items` against stage limits, budget and the two shares. Each start gets a run id from `next_run`, in phase `Intended`.

  A kill is an intent too: `kill` is set, and the run stays until its result or death is a fact. `repair` is `decide` with `Unclaimed` facts already tried by the caller (`Void` or `Live`), and with no new starts.
- [ ] **Step 4:** PASS; the whole file runs in less than 5 s. **Step 5:** Commit `Keeper decision core`.

### Task 9: Durable files and the engine lock

**Files:** Create `crates/canvas-agents/src/works/store.rs`, `lock.rs`; modify `works/mod.rs`.

**Interfaces:**
- Produces:
  - `works::key(folder: &Path) -> Result<String>`; `works::dir(home: &Path, key: &str) -> PathBuf`
  - `store::save<T: Serialize>(path: &Path, value: &T) -> io::Result<()>`; `store::load<T: DeserializeOwned>(path: &Path, newest: u32) -> Loaded<T>`; `pub enum Loaded<T> { None, Good(T), Previous(T, String), Refused(String) }`
  - `lock::Engine::take(home: &Path, folder: &Path, owner: &Owner) -> Result<Engine, Held>`; `pub enum Held { Busy(Owner), OtherMachine(Owner), Io(String) }`
  - `store::KeeperStore::write(&mut self, state: &KeeperState) -> Result<(), WriteError>`; `pub enum WriteError { Disk(String), Lost }`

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
        assert!(matches!(load::<KeeperState>(&path, 1), Loaded::Previous(s, _) if s.seq == 1), "cut at {cut}");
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

  Also: `a_newer_store_is_refused_and_not_touched`, `both_files_broken_is_refused`, `a_folder_of_another_machine_asks_first`, `a_copied_folder_is_not_another_machine` (the lock names another path), `a_store_that_someone_else_wrote_stops_this_engine` (`Lost` when `seq` or `owner` on disk is not ours), `the_same_folder_by_another_name_has_the_same_key` (a link; upper and lower case on Windows), `a_full_disk_starts_nothing` (a store with an injected writer that fails: the engine step of Task 15 does no action; here `write` returns `Disk` and the file on disk is the old one).

- [ ] **Step 2:** `cargo test -p canvas-agents works::` → FAIL.
- [ ] **Step 3: Implement.** `save` = JSON with a last field `sum` (SHA-256 of the rest), the old file kept as `.prev`, written with `canvas_sys::fs::write_private` (`fs.rs:24`: flush to disk, random temporary name, rename). Do not use `paths::write_atomic`: it does not flush. The lock is `File::try_lock` on `<home>/works/<key>/engine.lock` and on `<group folder>/.canvas/factory.lock`, both held for the life of the engine. The second has the owner record (machine id, instance, path, start) written once. A free lock of another machine with the same path gives `OtherMachine`, which becomes an ask; the engine never takes it over alone.
- [ ] **Step 4:** PASS on this machine; CI runs the same tests on Windows, macOS and Linux. **Step 5:** Commit `Keeper store and engine lock`.

### Task 10: Process identity and free memory

**Files:** Create `crates/canvas-sys/src/process/identity.rs`, `crates/canvas-sys/src/memory.rs`; modify `crates/canvas-sys/src/process/mod.rs` (module line), `crates/canvas-sys/src/lib.rs` (module line).

**Interfaces:**
- Produces: `process::identity(pid: u32) -> Option<String>`; `process::is(pid: u32, identity: &str) -> bool`; `process::tree_cpu_ms(root: u32) -> Option<u64>`; `memory::free() -> Option<u64>`.

- [ ] **Step 1: Write the failing tests** `my_identity_is_stable_and_not_my_childs`, `an_ended_process_has_no_identity`, `linux_identity_has_the_boot_and_no_wall_clock` (Linux only: the text is `<boot_id>:<ticks>` and has no `btime`), `memory_is_between_zero_and_total`, `a_busy_child_raises_the_trees_time` (the child is the test binary in a loop of 200 ms).
- [ ] **Step 2:** `cargo test -p canvas-sys` → FAIL.
- [ ] **Step 3: Implement.** Linux: `/proc/sys/kernel/random/boot_id` and field 22 of `/proc/<pid>/stat`, `MemAvailable`. Windows and macOS: `process_start_ms` as text (fixed when the process starts); `GlobalMemoryStatusEx` (`Win32_System_SystemInformation` is on, `Cargo.toml:66`); macOS `host_statistics64`, free + inactive pages. `tree_cpu_ms` sums `process_usage` over the tree; a process that ended lowers the sum, so the runner keeps the highest value.
- [ ] **Step 4:** PASS. **Step 5:** Commit `Process identity without the wall clock; free memory`.

### Task 11: The runner

**Files:** Create `crates/canvas-agents/src/works/runner.rs`, `spawn.rs`; create `src/fake_worker.rs`; modify `src/main.rs:581` (early branch `works-run`, next to `automations launch`), `src/fake_copilot.rs:168` (`headless`: call `fake_worker` when `ATELIER_FAKE_WORKER` is set).

**Interfaces:**
- Consumes: Tasks 9 and 10; `Provider::command` for the ids `copilot`, `opencode`, `claude`.
- Produces:
  - `pub struct RunSpec { pub v: u32, pub id: String, pub program: String, pub args: Vec<String>, pub cwd: String, pub env: Vec<(String, String)>, pub limit_ms: u64, pub item: Option<String>, pub stage: String, pub role: Role }`
  - `spawn::prepare(dir: &Path, spec: &RunSpec, prompt: &str) -> io::Result<()>`, `spawn::start(exe: &Path, dir: &Path) -> io::Result<()>`
  - `spawn::look(dir: &Path) -> RunFact`, `spawn::void(dir: &Path) -> RunFact` (tries to win the claim), `spawn::kill(dir: &Path) -> io::Result<()>`
  - `runner::run(dir: &Path) -> i32`
  - Fake worker: `ATELIER_FAKE_WORKER=<json>` with `sleep_ms`, `exit`, `print`, `report`, `spin_ms`, `child` (starts a grandchild), `append` (adds one line with its pid to a file: the test counts real starts)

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

  Also: `a_killed_runner_takes_its_agent_and_grandchild_with_it` (macOS: after `spawn::kill`), `a_pid_of_another_process_is_dead_not_live` (claim edited to this test's pid with a false identity; `kill` does not touch it), `a_grandchild_that_keeps_the_pipe_open_does_not_block_the_result` (result at most 2 s after the agent ends), `more_output_than_the_limit_does_not_block`, `the_time_limit_ends_the_tree`, `a_batch_file_is_refused_as_a_program`, `the_prompt_is_a_file_and_not_on_the_command_line`, `a_stop_file_ends_the_run_with_stopped`, `a_missing_program_is_failed_with_its_name`, `a_dead_runner_is_dead_while_its_starter_lives` (Unix: no zombie counts as live), `the_agent_has_no_session_of_the_service` (`ATELIER_SESSION` is the run's own id).

- [ ] **Step 2:** `cargo test -p canvas-agents works::runner` and `cargo test --test works_runner` → FAIL.
- [ ] **Step 3: Implement** by the table in *Decisions*. For an agent id, build the arguments with `Provider::command` and `AgentLaunch { headless_prompt, group_folder: <run folder>, model, … }`, as `passive_launch` does (`service/passive.rs:840`); the run folder as `group_folder` gives the agent access to `prompt.md` and `report.json`. For another program the prompt goes to standard input. The runner looks at the stop files (Task 16) each second. The result has the last 40 lines, for `budget::limit_message`. If the result cannot be written, the runner tries again every 5 s. On Unix the service must reap each runner that it started (keep the `Child` and call `try_wait`): a dead runner that nobody reaped still has a pid and an identity and would look live. On Linux `die_with_parent` follows the thread that started the child, so the runner starts the agent on its main thread. On Windows the program path must be absolute and must not be `.cmd` or `.bat` (`ensure_not_batch`).
- [ ] **Step 4:** PASS. **Step 5:** Commit `Detached runner with one claim for each run`.

### Task 12: Prompts and reports of worker, checker and planner

**Files:** Create `crates/canvas-model/src/works/keeper/talk.rs`.

**Interfaces:**
- Consumes: `WorkItem`, `Proof`, `LaneHint`, `NewTodo` (plan 0).
- Produces: `talk::prompt(role: Role, ctx: &PromptCtx) -> String`; `talk::report(role: Role, text: &str) -> Result<Report, String>`; `pub struct Report { pub result: String, pub line: String, pub number: Option<f64>, pub proof: Vec<Proof>, pub lane: Option<Lane>, pub hint: LaneHint, pub verdict: Option<bool>, pub steps: Vec<PlannedStep> }`; `talk::accept_plan(report: &Report, open: &[WorkItem], limits: &Limits) -> (Vec<PlannedStep>, Vec<String>)`.

- [ ] **Step 1: Write the failing tests** `outside_text_is_marked_as_data` (text of a ticket is between two lines with a random mark; a line in the text that looks like the mark cannot close it), `the_checker_does_not_see_the_makers_opinion` (its prompt has the task, `done_when` and the proof targets, not `line` or the suggested lane), `a_second_try_names_the_first_failure`, `an_interrupted_run_says_look_first`, `a_report_that_is_missing_or_broken_fails_a_maker_and_never_passes_a_check`, `the_planner_adds_only_steps` (level goal or request, a parent outside the item, more than 12 steps, or a step equal to an open one is refused with a reason), `a_plan_cannot_close_or_answer`, `limits_on_length`.
- [ ] **Step 2:** `cargo test -p canvas-model works::keeper::talk` → FAIL. **Step 3:** Implement. The Keeper itself checks each proof of kind file or picture: it is in the group folder, exists, and is newer than the run (the caller gives these facts). A check that passes without one valid proof is a fail. **Step 4:** PASS. **Step 5:** Commit `Prompts and reports of the workers`.

### Task 13: Asks and rounds

**Files:** Create `crates/canvas-model/src/works/keeper/asks.rs`, `rounds.rs`.

**Interfaces:**
- Consumes: `Ask`, `NewAsk`, `AskKind { Decide, Approve, Do }`, `AskAnswer`, `Round`, `RoundNote`, `NoteState` (plan 0).
- Produces: `Asks::add(&mut self, new: NewAsk, by: &Actor, now_ms: u64) -> Result<String, String>`; `Asks::answer(&mut self, id: &str, rev: u32, choice: Option<usize>, text: &str, by: &Actor, now_ms: u64) -> Result<AskAnswer, String>`; `Asks::withdraw(&mut self, id: &str, by: &Actor) -> Result<(), String>`; `Rounds::{start, note, end}`; `rounds::note_state(note: &RoundNote, item: Option<&WorkItem>, open_ask: bool) -> NoteState`; `rounds::shown(rounds: &[Round]) -> Vec<&Round>` (at most 2).

- [ ] **Step 1: Write the failing tests** `only_a_person_answers` (agent, bot and automation are refused), `an_answer_to_an_old_revision_is_refused`, `the_second_answer_is_refused_and_the_first_stays`, `an_equal_open_ask_folds` (same `key`: one ask, revision up only if the text changed), `five_choices_are_refused`, `an_ask_of_a_run_that_ended_stays`, `only_a_person_starts_and_ends_a_round`, `a_note_is_a_request_and_its_state_comes_from_it`, `a_third_round_moves_open_notes_of_the_oldest_to_requests`, `not_right_opens_the_note_again_first_in_order`, `a_round_ends_when_each_note_has_a_verdict`.
- [ ] **Step 2:** `cargo test -p canvas-model works::keeper` → FAIL. **Step 3:** Implement. Note states are computed from the todo, never stored twice. Keep 200 answered asks. **Step 4:** PASS. **Step 5:** Commit `Rules of asks and rounds`.

### Task 14: The brief

**Files:** Create `crates/canvas-model/src/works/keeper/brief.rs`.

**Interfaces:**
- Produces: `brief::due(state: &KeeperState, at_minutes: u32, clock: &Clock) -> Option<String>` (the local day); `brief::compose(input: &BriefInput, words: u32) -> String`; `pub struct BriefInput { pub round: Option<String>, pub needs_you: Vec<String>, pub wrong: Vec<String>, pub handled: u32, pub goals: String, pub samples: Vec<String> }`; `brief::samples(done: &[WorkItem], week: u32, key: &str) -> Vec<&WorkItem>`.

- [ ] **Step 1: Write the failing tests** `went_wrong_says_nothing_when_empty`, `three_need_you_and_a_count`, `long_text_is_cut_from_the_end_but_never_went_wrong` (words ≤ limit; `wrong` stays), `one_brief_a_day_also_after_a_clock_change`, `a_machine_that_was_off_at_eight_gets_it_once_at_start`, `two_samples_once_a_week_and_stable`, `no_brief_before_the_first_approval`.
- [ ] **Step 2:** `cargo test -p canvas-model works::keeper::brief` → FAIL. **Step 3:** Implement; no AI writes any part. `brief_day` in the state is set in the same write as the outbox entry, and the key of the effect is `brief:<day>`. Plan 3's `works/calm.rs` fills `BriefInput`, so page and brief agree; until then the engine fills it. **Step 4:** PASS. **Step 5:** Commit `Daily brief`.

### Task 15: The engine in the service

**Files:**
- Create: `crates/canvas-agents/src/works/engine.rs`, `crates/canvas-agents/src/service/works.rs`
- Modify: `crates/canvas-agents/src/service/mod.rs`: `:6-14` (`mod works;`), `:294` (field `works`), `:509` (spawn, next to `restore`), `:906` (`client_connected`: send the last page data), `:974` (`|| works::action(self, client, &value)`), `:1085` (`has_work`), `:1117` (`shutdown`)
- Modify: `crates/canvas-agents/src/service/passive.rs:1010` (one branch `works::is_request`, before the todo requests)

**Interfaces:**
- Consumes: all tasks before; per-canvas book access (plan 0).
- Produces:
  - `engine::Factory::open(ctx: &Ctx, reg: &Registration) -> Factory`, `Factory::tick(&mut self, clock: &Clock) -> Tick`; `pub trait Hands { fn start(&self, dir: &Path) -> io::Result<()>; fn look(&self, dir: &Path) -> RunFact; fn void(&self, dir: &Path) -> RunFact; fn kill(&self, dir: &Path) -> io::Result<()>; fn save(&self, path: &Path, state: &KeeperState) -> Result<(), WriteError>; fn apply(&self, effect: &Effect) -> bool; }`
  - `service::works::view(shared: &Shared) -> Vec<KeeperView>` for plan 3's `works_page.rs`
  - Window operations: `works::Op` of plan 0 (connect, disconnect, approve with a fingerprint, pause, resume, stop now, mode, freedom, loop run and pause, answer, round start, note and end, accept an offer, control)
  - Inbox requests `works.ask`, `works.status`, `works.pause`, `works.resume`, `works.stop`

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
    for via in [Via::Inbox, Via::Session("s1")] {
        for op in [approve("abc"), answer("a1", 1), freedom("links", 3), accept_offer("spacing")] {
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

  Also: `opening_reads_the_order_look_repair_missed_new`, `a_broken_file_keeps_the_last_good_version_after_a_restart_too` (the last good text is in the store), `a_factory_whose_canvas_is_not_open_goes_on`, `a_folder_that_is_gone_holds_and_says_so` (a removed drive), `one_factory_that_panics_does_not_stop_the_others`, `a_group_without_a_file_has_no_engine_no_lock_and_no_file`, `the_page_data_changes_only_when_something_changed` (no clock values in it, as `tests/bus_quiet.rs` asks), `a_watched_factory_only_reads`, `old_run_folders_go_after_30_days_and_never_a_live_one`, `a_finding_goes_under_keep_it_healthy`, `an_answer_is_an_event_for_the_group`, `equal_alerts_fold`.

- [ ] **Step 2:** `cargo test -p canvas-agents works` → FAIL.
- [ ] **Step 3: Implement.** One thread `works`, one tick each second, for all factories; each tick in `catch_unwind`. Files are read again when size or time changed, and the hashes of named files at most every 10 s and always just before a start. `tick`: facts → `decide` → `save` → acts → the acts' results are facts of the next tick. No lock of `Shared` is held during disk or process work (as `restore.rs` does). A person = `ClientMsg::Bus` from a window. A process of the same user could still imitate a window; docs say so. `has_work` is true while a factory is connected and not stopped, so that the idle exit (`server.rs:3178`) does not end the Keeper. `shutdown` saves and leaves the workers. "The owner is here" = a window sent input in the last 5 minutes and the item has `live`.
- [ ] **Step 4:** PASS; `cargo test --test bus_quiet` still passes. **Step 5:** Commit `The Keeper runs in the service`.

### Task 16: Pause, stop now and the emergency stop

**Files:** Create `crates/canvas-agents/src/works/stop.rs`, `cli.rs`; modify `src/main.rs`: `USAGE`, the flag list (`:367`, add `emergency`), one match arm `factory` near the arm `automations`.

**Interfaces:**
- Produces: `stop::emergency(home: &Path, factory: Option<&str>) -> StopReport { stopped: u32, gone: u32, failed: Vec<String> }`; `stop::file(home: &Path, key: Option<&str>) -> PathBuf`; `stop::set(home: &Path) -> bool`; `cli::run(home: &Path, args: &[String], flags: &[String]) -> Result<()>` for `atelier factory list | status | pause | resume | stop [--emergency]`. Plan 3 adds `check` and `preview` in the same arm.

- [ ] **Step 1: Write the failing tests** `emergency_works_with_no_service` (two live fake workers, one dead, one folder with a false identity: 2 stopped, 1 gone, the foreign process lives), `the_stop_file_is_written_before_the_first_kill`, `a_runner_that_starts_after_the_stop_does_not_start_an_agent`, `the_stop_holds_after_a_service_start` and `after_a_watch_entry`, `an_agent_can_stop_but_not_resume` (`ATELIER_SESSION` set), `emergency_goes_on_when_the_stop_file_cannot_be_written` (kills, then exit code 1 and the text says that new work can start), `pause_waits_for_the_end_of_runs_and_says_how_many`.
- [ ] **Step 2:** `cargo test -p canvas-agents works::stop` → FAIL. **Step 3:** Implement. Emergency: write `<home>/works/STOP`, then for each run folder of each factory call `spawn::kill`, which checks pid and identity; repeat until two passes find nothing (at most 10 s). It opens no pipe and reads no state file, so a damaged state cannot stop it. Pause and resume go through `prs_cli::ask` (`prs_cli.rs:68`); with no service, `pause` writes `<home>/works/<key>/PAUSE`, which the engine takes over at its next start. **Step 4:** PASS. **Step 5:** Commit `Pause, stop and emergency stop`.

### Task 17: The watch entry

**Files:** Create `crates/canvas-agents/src/works/watch.rs`; modify `src/main.rs:581` (early branch `works-watch`), `crates/canvas-agents/src/scheduler/{launchd,systemd}.rs` (one `pub fn watch_…` each, at the end, because the helpers are private there), `src/automations_probe.rs` (one step).

**Interfaces:**
- Produces: `watch::check(instance: &Instance) -> Done`, `pub enum Done { Alive, Started, StoppedOnPurpose, Emergency, NoFactory, Failed(String) }`; `watch::definition(platform: Platform, exe: &Path, instance: &Instance) -> String`; `watch::install(instance: &Instance) -> Result<()>`, `watch::remove(instance: &Instance) -> Result<()>`; `watch::health(home: &Path) -> WatchHealth` (last check, installed or not).

- [ ] **Step 1: Write the failing tests** `definitions` (text for each platform against a stored file: sign-in and each 5 minutes; no second copy at the same time; the stable copy `<home>/cli/atelier`, not a build copy; `--instance` and `--home`; paths with spaces, `&` and quotes; the service started by it lives on when the entry ends: `AbandonProcessGroup` on launchd, `KillMode=process` on systemd), `a_stop_on_purpose_is_respected` (`stopped::read`, `stopped.rs:53`), `an_emergency_stop_is_respected`, `two_checks_at_once_start_one_service` (the service's pipe already refuses a second one), `a_service_that_hangs_is_not_started_again` (alive but no answer: health text only; never a kill), `the_entry_exists_only_while_a_factory_is_connected`, `a_scheduler_of_kind_none_is_a_health_line_and_no_error` (`ATELIER_SCHEDULER=none`).
- [ ] **Step 2:** `cargo test -p canvas-agents works::watch` → FAIL.
- [ ] **Step 3: Implement.** Windows: `factory::task_xml` (`factory.rs:608`) with a `Manifest` of `[Logon, Every(300_000, 0)]`, no overlap, start when a time was missed, also on battery. The action is `conhost.exe --headless "<atelier>" works-watch …`, because `atelier` is a console program and would show a window every 5 minutes. launchd: `StartInterval` 300 + `RunAtLoad`, as text next to `service_agent` (`launchd.rs:708`), with a label made from `PREFIX`. systemd: a `oneshot` unit and a timer with `OnStartupSec` and `OnUnitActiveSec`. The check writes `<home>/works/watch.json`. Tests never register. The one real registration is a step of `atelier selftest automations` on the macOS and Linux CI machines, with a probe name and removal at the end; on Windows it is an ignored test beside `factory_probe`.
- [ ] **Step 4:** PASS. **Step 5:** Commit `Watch entry on three systems`.

### Task 18: Fault tests

**Files:** Create `tests/works_faults.rs`; modify `crates/canvas-agents/src/works/engine.rs` (fault points).

**Interfaces:**
- Consumes: everything; `conn::spawn_service_exe`; the `Sandbox` pattern of `tests/restore.rs:16`.
- Produces: `ATELIER_WORKS_FAULT=<point>[:<n>]`: the service ends at once (`abort`, no clean-up) at the n-th pass of a point. It works only together with `ATELIER_FAKE_COPILOT=1`. Points: `folder-made`, `intent-saved`, `runner-started`, `claim-seen`, `result-seen`, `end-saved`, `effect-applied`, `effect-saved`, `kill-saved`, `loop-due-saved`, `brief-saved`, `ask-saved`.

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

  Also: `a_killed_worker_is_interrupted_and_runs_again`, `the_result_is_found_when_the_worker_ends_while_no_service_runs`, `a_cut_state_file_is_repaired_from_the_one_before_and_adopts_the_worker`, `a_deleted_state_file_kills_or_adopts_but_never_doubles`, `emergency_stop_after_the_service_was_killed`, `two_services_for_one_folder_have_one_engine`, `a_missed_loop_runs_once_after_a_long_stop` (the store's last time is set 7 days back), `a_usage_limit_pauses_one_program_and_goes_on` (reset time 2 s ahead). Then the three test factories, each to the end: "Paint app" (build and check), "Todo bot" (one program loop), "Weekly digest" (no git folder, no code).

- [ ] **Step 2:** `cargo test --test works_faults` → FAIL. **Step 3:** Put the points in the engine as `fault("intent-saved")`, and correct what the tests find in the task that owns it. A wait polls every 50 ms with a limit of 30 s; no fixed sleeps. `Drop` of the sandbox runs `stop::emergency`, so a failed test leaves no process.
- [ ] **Step 4:** PASS five times in a row; the file takes less than 90 s. The CI jobs for Windows, macOS and Linux run it as part of the workspace tests. **Step 5:** Commit `Fault tests of the Keeper`.

### Task 19: Documents and the whole check

**Files:** Modify `README.md` (new section "Factories" after "Automations"; "Commands"; "Safety"; "Limitations"), `docs/BACKEND.md` (new section "The Keeper"), `docs/DEVELOPMENT.md` (fake worker, fault points); create `docs/examples/factory/factory.yaml` (the example of the spec).

- [ ] **Step 1:** Write a test `the_documented_example_is_valid` in `file.rs` that parses `docs/examples/factory/factory.yaml` with no findings, and `usage_names_each_factory_command` in `cli.rs`. Run → FAIL.
- [ ] **Step 2:** Write the documents: file format with each key and default; what approval covers and what it does not (a program that updates itself; a process of the same user); run folder; the exactly-once rule; states; stop commands; the watch entry and how to remove it; the limits named in *Decisions*.
- [ ] **Step 3:** `cargo test --workspace`, `cargo clippy --workspace --all-targets -- -D warnings` → PASS and clean. Search the difference for private names and paths.
- [ ] **Step 4:** Commit `Documents of the Keeper`.

---

## Needs from plan 0

Place: `crates/canvas-model/src/works/` with `pub mod keeper;` declared in `works/mod.rs` (this plan owns the folder `keeper/`). All types: `Serialize, Deserialize, Clone, Debug, PartialEq`; structs also `Default` where possible and `#[serde(default)]` on each field; enums `#[serde(rename_all = "snake_case")]` with a last variant `#[serde(other)] Unknown` when a file or a newer service can send them.

**File**

```rust
pub struct FactoryFile { pub name: String, pub labels: Labels, pub board: Option<String>, pub rules: Vec<String>, pub agents: BTreeMap<String, AgentSpec>, pub planner: Option<String>, pub stages: Vec<StageSpec>, pub guards: Guards, pub budget: BudgetSpec, pub limits: Limits, pub brief: BriefSpec, pub loops: Vec<LoopSpec>, pub broken_loops: Vec<BrokenLoop>, pub tiles: Vec<TileSpec>, pub status: Option<String>, pub controls: Vec<Control> }
pub struct Labels { pub round: String, pub ready: String }
pub struct AgentSpec { pub program: String, pub model: String, pub args: Vec<String>, pub cwd: String }
pub struct StageSpec { pub id: String, pub name: String, pub agent: String, pub limit: u32, pub checks: Option<String>, pub quiet_ms: u64 }
pub struct Guards { pub disk_free_gb: Option<f64>, pub memory_free_gb: Option<f64> }
pub struct BudgetSpec { pub reserve: f32, pub turbo_until: Option<String> }
pub struct Limits { pub goals: u32, pub archive_days: u32, pub findings_share: f32, pub tries: u32 }
pub struct BriefSpec { pub at_minutes: u32, pub words: u32, pub send: Vec<String> }
pub struct LoopSpec { pub id: String, pub name: String, pub kind: LoopKind, pub why: String, pub every_ms: Option<u64>, pub cron: Option<String>, pub event: Option<String>, pub grace_ms: Option<u64>, pub run: LoopRun }
pub enum LoopKind { Watcher, Maker, Reporter }
pub enum LoopRun { Agent { agent: String, prompt: String }, Program(Vec<String>) }
pub struct BrokenLoop { pub id: String, pub line: u32, pub why: String }
pub struct TileSpec { pub kind: String /* "type" */, pub title: String, pub data: String, pub view: String }
pub struct Control { pub id: String, pub name: String, pub file: String, pub does: ControlDoes }  // Create, Delete
pub struct Finding { pub level: FindingLevel /* Error, Warning */, pub line: u32, pub text: String }
```

`Limits`, `BudgetSpec` and `BriefSpec` have a hand-written `Default` with the values of the spec.

**Trust and registry** (stores of the service, `<home>/works/registry.json` and `trust.json`)

```rust
pub struct Registration { pub key: String, pub folder: String, pub canvas: String, pub group: String, pub name: String, pub connected_ms: u64 }
pub struct TrustPart { pub what: String, pub fields: Vec<String> }
pub struct Approval { pub fingerprint: String, pub parts: Vec<TrustPart>, pub file: FactoryFile, pub by: String, pub at_ms: u64 }
```

**Work**

```rust
pub enum Lane { Do, Show, Ask }
pub struct LaneHint { pub kind: String, pub new_feature: bool, pub changes_decision: bool, pub money: bool, pub deletes: bool, pub publishes: bool, pub rights: bool, pub rules: bool, pub large: bool, pub undo: Option<bool>, pub restores: bool, pub proof: bool }
pub enum ItemClass { Live, RoundNote, Request, Goal, Finding }
pub struct WorkItem { pub id: String, pub title: String, pub notes: String, pub class: ItemClass, pub goal: Option<String>, pub goal_rank: u32, pub parent: Option<String>, pub done_when: Vec<String>, pub lane: Option<Lane>, pub kind: String, pub blocked: bool, pub created_ms: u64, pub outside: bool }
pub enum BudgetMode { Normal, Turbo, Slow, Hold }
```

- `Todo` fields of the spec (`level`, `requested_by`, `done_when`, `proof: Vec<Proof { kind, target, checked_ms, checked_by }>`, `round`, `verdict`, `lane`, `try_it`, `archived_ms`), and `live: bool` (the person chose "Do it now").
- **Exactly-once operations:** `TodoBook.applied: Vec<String>` (last 500 keys, serde default, not written when empty) and `apply_once(&mut self, key: &str, ops: Vec<TodoOp>, actor: &Actor, ctx: &Ctx) -> Result<Vec<TodoEvent>, String>`. A known key gives `Ok(vec![])`.
- **A book of a canvas that is not open.** Today the service's todo hub holds only the book of the canvas that a window opened last (`service/todos.rs`). A factory must go on when another canvas is open. Needed: `todos::with_book(shared, canvas: &str, f) -> Result<R>`, which loads, changes and saves a book by canvas id and refuses a newer store.

**Loops**

```rust
pub enum LoopState { New, OnTime, Late, Missed, Failed, Paused }          // glyph(), word()
pub enum LoopWord { Found, Nothing, Failed }
pub struct LoopResult { pub at_ms: u64, pub took_ms: u64, pub word: LoopWord, pub line: String, pub number: Option<f64> }
pub struct LoopRecord { pub results: Vec<LoopResult>, pub numbers: Vec<(u64, f64)>, pub last_slot: String, pub last_ms: Option<u64>, pub freedom: u8, pub paused: bool, pub nothing_in_a_row: u32, pub nothing_since_ms: Option<u64>, pub keep_asked: bool }
pub struct LoopView { pub id: String, pub name: String, pub source: LoopSource, pub kind: Option<LoopKind>, pub why: String, pub when: String, pub state: LoopState, pub due_ms: Option<u64>, pub last: Option<LoopResult>, pub record: LoopRecord }
pub enum LoopSource { Factory, Passive, Automation, System }
pub struct ConnectedTask { pub name: String, pub title: String, pub why: String, pub every_ms: Option<u64>, pub grace_ms: Option<u64> }
```

**Asks and rounds** (`<home>/works/<key>/asks.json`, `rounds.json`)

```rust
pub enum AskKind { Decide, Approve, Do }
pub struct NewAsk { pub key: String /* the same key: the open ask, no second one */, pub kind: AskKind, pub title: String, pub why: String, pub choices: Vec<String>, pub recommend: Option<usize>, pub no_answer: String, pub can_undo: bool, pub item: Option<String>, pub about: Option<String> }
pub struct Ask { pub id: String, pub rev: u32, pub new: NewAsk /* flatten */, pub by: String, pub at_ms: u64, pub times: u32, pub answer: Option<AskAnswer> }
pub struct AskAnswer { pub choice: Option<usize>, pub text: String, pub by: String, pub at_ms: u64 }
pub struct Round { pub id: String, pub title: String, pub started_ms: u64, pub ended_ms: Option<u64>, pub notes: Vec<RoundNote> }
pub struct RoundNote { pub id: String, pub text: String, pub picture: Option<String>, pub build: String, pub todo: String }
pub enum NoteState { Received, Question, InWork, Ready, Accepted, NotRight }
```

**Watched status:** `WatchedStatus { at_ms: u64, state: String, summary: String, stages: Vec<StageView>, runs: Vec<RunView>, waits: Vec<WaitView>, loops: Vec<LoopView>, requests: Vec<Named>, more: u32 }`; `at` is read as a number or as RFC 3339 text.

**What others get from this plan** (input of plan 3's `works_page.rs`; plan 0 owns the type)

```rust
pub struct KeeperView { pub key: String, pub group: String, pub name: String, pub engine: RunState, pub headline: String, pub findings: Vec<Finding>, pub trust: Option<TrustAsk>, pub stages: Vec<StageView>, pub runs: Vec<RunView>, pub waits: Vec<WaitView>, pub loops: Vec<LoopView>, pub asks: Vec<Ask>, pub rounds: Vec<Round>, pub budgets: Vec<BudgetView>, pub guards: Vec<GuardView>, pub health: HealthView, pub wrong: Vec<WrongView>, pub done_alone: u32 }
pub enum RunState { Running, Paused, Stopped, Hold, Unknown }
pub struct TrustAsk { pub fingerprint: String, pub lines: Vec<String> }
pub struct StageView { pub id: String, pub name: String, pub live: u32, pub limit: u32, pub waits: u32, pub failed: u32 }
pub struct RunView { pub id: String, pub title: String, pub stage: String, pub role: String, pub agent: String, pub started_ms: u64, pub item: Option<String>, pub goal: Option<String> }
pub struct WaitView { pub item: String, pub title: String, pub why: String }
pub struct BudgetView { pub program: String, pub mode: BudgetMode, pub until_ms: Option<u64>, pub used: Option<f32>, pub reserve: f32, pub why: String }
pub struct GuardView { pub name: String, pub free: Option<u64>, pub limit: u64, pub ok: bool }
pub struct HealthView { pub watch_ms: Option<u64>, pub watch_installed: bool, pub keeper_ms: u64, pub contained: bool, pub planner_ms: Option<u64>, pub workers: u32, pub repairs: Vec<(u64, String)> }
pub struct WrongView { pub what: String, pub why: String, pub since_ms: u64, pub fold: u32 }
```

**Wire**

- No new `ClientMsg`. Windows send `ClientMsg::Bus { json }` with `{"action": "works", "factory": "<key>", "op": …}`; `op` is `works::Op`, tagged: `Connect { folder, group, fingerprint }`, `Disconnect`, `Approve { fingerprint }`, `Pause`, `Resume`, `StopNow`, `Mode { program, mode, until_ms }`, `Freedom { loop_id, level }`, `LoopRun { loop_id }`, `LoopPause { loop_id, paused }`, `ConnectTask { task: ConnectedTask }`, `Answer { ask, rev, choice, text }`, `RoundStart { title }`, `RoundNote { round, text, picture, build }`, `RoundEnd { round }`, `Offer { kind, accept }`, `Control { id }`.
- `ServiceMsg::Works { json: String }` as the last variant, and `CAP_WORKS: u32 = 1 << 9` (the last today is `CAP_REQUESTS_ONLY = 1 << 8`, `protocol.rs:63`). An answer that is refused goes to the client that asked, as plan 3 needs it.
- Events for the group: `works.answered`, `works.round.ended`, `works.paused`, `works.loop.failed`, `works.step.done`.

**Order with the siblings:** this plan reads the event `todo.verdict` of plan 1 for learning and rounds. Plan 3 owns `atelier ask`, `factory check`, `factory preview` and the page message; this plan owns the inbox request `works.ask` and the arm `factory` in `main.rs`.

## Touches

Existing files that this plan changes. All other files are new.

| File | Change | Task |
|---|---|---|
| `crates/canvas-agents/src/lib.rs` | one module line | 5 |
| `crates/canvas-sys/src/lib.rs`, `src/process/mod.rs` | one module line each | 10 |
| `src/main.rs` | two early branches, arm `factory`, one flag, usage text | 11, 16, 17 |
| `src/fake_copilot.rs` | one call in `headless` | 11 |
| `crates/canvas-agents/src/service/mod.rs` | module, field, thread, connect, action, `has_work`, `shutdown` (one line each) | 15 |
| `crates/canvas-agents/src/service/passive.rs` | one request branch in `bus_loop` | 15 |
| `crates/canvas-agents/src/scheduler/launchd.rs`, `systemd.rs` | one function each, at the end | 17 |
| `src/automations_probe.rs` | one step | 17 |
| `README.md`, `docs/BACKEND.md`, `docs/DEVELOPMENT.md` | new sections | 19 |

Probable conflicts: `service/mod.rs`, `service/passive.rs` and `main.rs` with plans 1, 3 and 4 (one-line additions). `service/todos.rs` is not changed here if plan 0 or 1 gives the per-canvas access. This plan does not change `canvas-model/src/todos*`, `bus.rs`, `protocol.rs`, `canvas-core`, `canvas-tui` or `canvas-gui`.
