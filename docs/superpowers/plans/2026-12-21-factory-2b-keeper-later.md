# Factory 2b: the Keeper, later points Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Status (2026-12-22):** built. The boxes below were not ticked during the work. Known limits: section "Known limits" of the spec.

**Goal:** The points of section 7.1 that are marked (s), on top of a finished Keeper.

**Architecture:** Each point is a rule in the pure core `canvas-model/src/works/keeper/` or one more program in the thin layer `canvas-agents/src/works/`. No new process model, no new store, no new wire message.

**Tech Stack:** as plan 2.

**Spec:** `docs/superpowers/specs/2026-12-21-factory-design.md`, section 7.1, points (s). The last bullet of 7.1 ("Machine health, retention by kind, …, metrics export (s)") is read as (s) as a whole.

**Depends on:** `2026-12-21-factory-2-keeper.md`, all tasks. The names of types and test builders (`sim()`, `engine()`, `Sandbox`) are from there.

## Global Constraints

- All constraints and the section *Safety* of plan 2 apply. Each new key of type program is a part of the approval (test `every_command_of_the_file_is_a_part`).
- A factory whose file has none of the new keys behaves as before: the record of a 500-step `sim()` gives the same actions before and after each task.
- New fields of the state have a serde default. The version of the state does not change.

## Review Focus

1. The fast lane starts a second worker for a step that the Planner also starts (Task 1).
2. A worker that puts itself back for ever (Task 2).
3. A share that starves the owner's work (Task 3).
4. Useful repeated output is taken for a stuck worker (Task 4).
5. Retention deletes a live run or the only proof of a step (Task 7).

---

### Task 1: Fast lane

**Built.** The Keeper makes the one step of the request itself (key `fast:<request>`), so the book, and not only the state, keeps it from a second one.

**Files:** Create `keeper/fast.rs`; modify `decide.rs`, `spec.rs`, `file.rs`. New keys `fast: { stage: build, limit: 30m, target: 20m }`.

**Interfaces:** `fast::wants(item: &WorkItem, rec: &ItemRec, spec: &FastSpec) -> bool`; `ItemRec.fast: Option<u64>`; `KeeperState.fast_times: Vec<(u64, u64)>` (last 50: time, duration).

- [ ] Write the failing tests: `a_small_request_starts_at_once_one_time` (after a failure it goes the usual way through the Planner), `the_planner_does_not_plan_it_too` (property: never two runs of the item), `only_an_owner_request_is_fast` (not from agents or outside), `it_uses_a_free_place_or_the_live_place_and_never_a_held_resource`, `the_time_to_ready_is_measured_from_the_words_of_the_owner` (sleep not counted), `over_the_target_is_a_cause_of_slowness` (median of the last 10).
- [ ] `cargo test -p canvas-model works::keeper::fast` → FAIL. Implement: small = at most 400 characters, no picture, no hard limit in its words' hints from the page (`Do it now`). → PASS. Commit `Fast lane for small requests`.

### Task 2: A worker puts itself back

**Built.** `ItemRec.put_off` was there already and is used in place of `put_back`. The default stays "none": then the older rule counts (a person is asked after 8 times or 3 days), so that a file without the key behaves as before.

**Files:** Modify `decide.rs`, `queue.rs`, `spec.rs`. New key `limits.put_back: 3`.

- [ ] Write the failing tests: `deferred_is_no_try_up_to_the_limit`, `the_fourth_time_is_a_try`, `a_finished_run_resets_the_number_and_a_restart_does_not`, `the_named_time_is_at_most_24_hours`.
- [ ] Run → FAIL. Implement with `ItemRec.put_back: u32`. → PASS. Commit `A worker can put its step back`.

### Task 3: Work mix

**Built.** The mix is only an order, so there is no wait for it; `Waits::ChecksFull` is the wait for the checks.

**Files:** Create `keeper/mix.rs`; modify `queue.rs`, `spec.rs`, `file.rs`. New keys `mix: { repair: 0.3, feature: 0.7 }`, `limits.waiting_checks: 8`; new `Waits::Mix(String)` and `Waits::ChecksFull(u32)` at the end.

**Interfaces:** `mix::pick(order: &[&WorkItem], history: &[(u64, String)], spec: &BTreeMap<String, f32>) -> Vec<usize>`.

- [ ] Write the failing tests: `shares_hold_over_the_last_20_starts`, `an_empty_kind_gives_its_share_away`, `live_care_and_round_notes_ignore_the_mix`, `the_place_for_goals_stays`, `no_new_work_while_too_many_wait_for_a_check` (checks still start), `shares_over_1_are_an_error_with_a_line`.
- [ ] Run → FAIL. Implement: the kind with the largest gap to its share goes first inside one class of the order. → PASS. Commit `Work mix and a limit for waiting checks`.

### Task 4: Output without progress

**Built.** For Claude Code the calls and their results count, from its transcript (`calls.rs`); for other programs the output. The run ends only when it still repeats a minute after the limit.

**Files:** Create `canvas-agents/src/works/repeat.rs`; modify `runner.rs` (`beat.json` gets `repeats: u32`), `decide.rs`. New key `stages[].repeat_limit: 12`, 0 turns it off.

**Interfaces:** `Repeat::feed(&mut self, bytes: &[u8]) -> u32`: equal lines in a row after digits and times are removed, also cycles of 2 to 4 lines.

- [ ] Write the failing tests: `twelve_equal_calls_are_found`, `a_cycle_of_three_lines_is_found`, `a_progress_bar_and_a_test_list_are_not`, `a_run_that_repeats_ends_as_no_progress_with_the_line`, `memory_is_bounded` (100 MB of output, under 64 KiB).
- [ ] Run → FAIL. Implement. → PASS. Commit `Find output without progress`.

### Task 5: Watch a helper program

**Built.** A held helper starts again after a pause and a resume of the factory.

**Files:** Create `canvas-agents/src/works/keepalive.rs`; modify `spec.rs`, `trust.rs`, `engine.rs`. New key `helpers: [{ id, program: […], restart: 3 }]` (approved).

- [ ] Write the failing tests: `it_starts_again_after_its_end_with_a_back_off` (10 s, 1 m, 10 m), `after_three_starts_in_an_hour_it_is_an_alert`, `one_copy_also_after_a_restart_of_the_service` (claim file and identity, as for a run), `stop_now_and_the_emergency_stop_end_it_and_a_pause_does_not`, `it_is_no_run_and_uses_no_place`.
- [ ] Run → FAIL. Implement with `spawn::start` and a run folder of its own. → PASS. Commit `Helper programs of a factory`.

### Task 6: Program stage and checklist

**Built.** The programs run in the runner (`atelier factory commands`, `canvas-agents/src/works/commands.rs`). A list gives at most 20 open steps at a time.

**Files:** Modify `spec.rs`, `file.rs`, `trust.rs`, `decide.rs`, `args.rs`; create `keeper/checklist.rs`. New keys `stages[].commands: [[exe, arg], …]` in place of `agent`, and `checklist: ai-docs/TODO.md`.

**Interfaces:** `checklist::read(text: &str) -> Vec<CheckLine { line: u32, text: String, done: bool, id: String }>`.

- [ ] Write the failing tests: `commands_run_in_order_and_stop_at_the_first_failure` (the report names it), `its_report_is_made_by_the_runner`, `each_command_is_a_part_of_the_approval`, `a_checklist_line_is_a_finding_and_no_request` (lane rules apply), `the_same_line_moved_is_the_same_item`, `a_done_step_does_not_change_the_file` (the worker does that), `text_of_a_line_is_data`.
- [ ] Run → FAIL. Implement. → PASS. Commit `Program stage and checklist`.

### Task 7: Machine health, retention, metrics

**Built.** The clean-up looks once an hour, after an hour with a steady clock.

**Files:** Create `canvas-agents/src/works/{retention,metrics}.rs`; modify `engine.rs`, `cli.rs`, `spec.rs`. New key `keep: { runs: 30d, failed: 90d, records: 7d, size_gb: 5 }`.

**Interfaces:** `retention::plan(folders: &[RunFolder], keep: &KeepSpec, now_ms: u64) -> Vec<PathBuf>` (pure); `metrics::text(input: &PageInput) -> String` (text with `# TYPE` lines); `atelier factory metrics`.

- [ ] Write the failing tests: `a_live_run_and_an_open_proof_are_never_deleted`, `over_the_size_the_oldest_good_runs_go_first`, `a_link_in_a_run_folder_is_not_followed`, `a_clock_a_year_ahead_deletes_nothing_in_the_first_hour`, `metrics_have_no_titles_and_no_paths`, `health_shows_load_disk_and_memory_with_their_age`.
- [ ] Run → FAIL. Implement: at most 50 folders in a tick, on the second thread. → PASS. Commit `Retention, health and metrics`.

### Task 8: Documents

- [ ] Add the new keys to `docs/examples/factory/reference.yaml` (its test then needs them all), `README.md` and `docs/BACKEND.md`. Run `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings` → PASS and clean. Commit `Documents of the later Keeper points`.

**Together in one worktree:** Tasks 4 and 5 (files of `canvas-agents`) can run beside 1, 2 and 3 (files of `keeper/`, one after the other). 6 and 7 follow.

## Needs from plan 0

Nothing.

## Touches

Only files that plan 2 makes, and `README.md`, `docs/BACKEND.md`, `docs/examples/factory/reference.yaml`.
