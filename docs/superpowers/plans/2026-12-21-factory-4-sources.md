# Factory sources (plan 4) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Status (2026-12-22):** built, and tried by hand with the real GitHub in the TUI. No window connects a chat; labels are not shown. The boxes below were not ticked during the work. Known limits: section "Known limits" of the spec.

**Goal:** Tickets of an outside board and messages of a chat reach the Intake, stay linked to their request, and get the state back only when a person allows it.

**Architecture:** The service owns a small store for each canvas and one thread that polls each connected source through one trait, `Connection`. GitHub Issues is the first implementation and uses the user's own `gh`. Chat programs hand messages over with `atelier intake add`. All decisions (missing, conflict, rate limit) are pure functions.

**Tech Stack:** Rust 2024, serde JSON, `gh api` as a child process, the bus inbox, the todo hub.

**Spec:** `docs/superpowers/specs/2026-12-21-factory-design.md`, section 4 (also 3, 6, 9 and 12).

## Global Constraints

- The core knows no source by name: "github" occurs only in `github.rs`, in the registry function `connection()` and in tests.
- The source owns title, text and comments. Atelier owns goal, steps and agents.
- Write-back is only the state and one result comment. It is off by default, with a switch for each source.
- If both sides changed the state, a person decides (an ask).
- A missing ticket is shown as missing, never deleted. Pull requests in an issue list are filtered out. Rate limits are respected.
- Outside text is data. It never becomes a command, an argument, a path or an instruction to an agent with tools.
- Only a person connects or removes a source, turns a switch on, or closes, accepts, declines or deletes a request.
- Viewing starts no request to a source. The service's timer and the *Check now* button do.
- The service is the only writer of the store. The store is not the todo book.
- Every state has a glyph and a word. Red is never set against green.
- Windows, macOS and Linux. No shell, no batch script.
- Tests use temporary homes and stand-ins. No network, no real `gh`, no agent program, never `~/.atelier`. A unit test takes less than 1 second.
- The repository is public: test data uses `example/paint` and invented people.

## Review Focus

1. More than 1,000 tickets have the same update time (a bulk edit): the pass continues on the next page and does not repeat the first pages for ever (Task 4, `a_bulk_edit_does_not_stop_the_cursor`).
2. The service stops between the comment and the note that it was sent: after the restart there is one comment, not two (Task 7, `a_stop_after_the_comment_posts_it_once`).
3. A person turns write-back on for a board with 300 requests that are already closed: nothing old is sent (Task 7, `turning_the_switch_on_sends_nothing_old`).
4. The account loses access to the repository, so every ticket answers 404: the source shows "no access" and no ticket becomes missing (Task 5, `lost_access_is_not_300_missing_tickets`).
5. A ticket or message contains control characters, bidirectional marks, `--flags`, 1 MB of text, or "ignore your instructions": it is stored cut and clean, and no process gets it as an argument (Tasks 3, 8 and 9).

---

## File structure

| File | Holds |
|---|---|
| `crates/canvas-agents/src/agents/config.rs` | `run_raw`: a bounded child process with input and a clean environment |
| `crates/canvas-agents/src/service/gh.rs` | Finds and calls `gh`; used by pull requests and by the GitHub source |
| `crates/canvas-agents/src/service/sources/mod.rs` | Store, hub, thread, window operations, the view |
| `.../sources/contract.rs` | `Connection`, `SourceError`, text limits, the contract tests |
| `.../sources/rules.rs` | Pure rules: state, conflict, rate limit, missing |
| `.../sources/github.rs` | GitHub Issues |
| `.../sources/write_back.rs` | The outgoing state and comment |
| `.../sources/intake.rs` | Messages from chat programs |
| `.../sources/sorter.rs` | The optional sorting agent |
| `crates/canvas-agents/src/sources_cli.rs` | `atelier intake add`, `atelier source list` |
| `src/fake_issues.rs` | Issues for the stand-in `gh` |
| `tests/sources.rs` | The real service with the stand-in |

Store: `<home>/canvas-agents/<canvas id>/sources/config.json` (sources and switches), `<source id>.json` (tickets, cursor, links) and `outbox.json`. Each has `version: 1`, is written with the atomic write that `prs.rs` uses, and a file with a newer version is read-only.

## Decisions that all tasks share

**States.** A ticket is `Open`, `Done` or `Declined` (GitHub: open, closed as completed, closed as not planned or duplicate). A request is `Done` or `Declined` when it is closed that way, else `Open`. `base` is the last state that both sides had.

| ours against base | theirs against base | Result |
|---|---|---|
| any | same as ours | `Agree`: base becomes this state |
| changed | same | `Send` (with write-back off: the card says "not sent") |
| same | changed | `Offer`: the card says "Closed in the source" with a *Close* button |
| changed | changed, not the same as ours | `Ask` |

**An outside close does not close the request.** Section 3 says that only a person closes a request, and the person outside is not known to Atelier. This is why `Offer` exists.

**Missing.** Only a 404 or 410 for one ticket, while its repository still answers, makes it missing. A ticket that moved to another repository is missing, with the new link.

**What a poll reads.** The first pass reads open tickets only, and that list is read again once a day (paging can lose a ticket that moves while it is read). Other passes read all changes since the cursor minus 120 seconds; the first cursor is the start of the first pass minus one hour, so old closed tickets are not read. `(key, updated_ms)` removes duplicates. A pass reads at most 10 pages of 100. An unlinked closed ticket leaves the store after 14 days; a linked one stays.

**Times.** Every source is polled each 5 minutes (minimum 60 seconds). After a failure: 5, 10, 20, 40, then 60 minutes. A rate limit waits for the reset time that the source gives, at least 60 seconds, at most 60 minutes. `ATELIER_SOURCE_POLL_SECS` sets the interval in tests, as `ATELIER_PR_POLL_SECS` does for pull requests.

**Text limits.** Title 300 characters, text 64 KB, 50 newest comments of 16 KB each, 5,000 tickets for each source, 200 waiting messages for each chat source.

---

### Task 1: One safe way to call `gh`

Today `service/prs.rs:551` looks for `gh.exe` only, so no Mac or Linux machine finds `gh`. `agents/config.rs:96` returns no output when a command fails, but `gh api --include` writes the status and the rate-limit headers to stdout and then exits with 1.

**Files:**
- Modify: `crates/canvas-agents/src/agents/config.rs:96` (`run` becomes a caller of `run_raw`)
- Create: `crates/canvas-agents/src/service/gh.rs`
- Modify: `crates/canvas-agents/src/service/prs.rs:535-560` (uses `gh.rs`), `crates/canvas-agents/src/service/mod.rs` (module line)
- Test: in `config.rs` and `gh.rs`

**Interfaces:**
- Produces: `pub struct RawOutput { pub code: Option<i32>, pub stdout: String, pub stderr: String }`
- Produces: `pub struct RunInput<'a> { pub env: &'a [(&'a str, &'a str)], pub clear_env: bool, pub stdin: Option<&'a [u8]>, pub timeout: Duration }`
- Produces: `pub fn run_raw(program: &str, args: &[&str], input: RunInput) -> Result<RawOutput>`
- Produces, in `gh.rs`: `pub(super) fn program() -> Result<PathBuf, String>`; `pub(super) struct Reply { pub status: u16, pub headers: Vec<(String, String)>, pub body: String }`; `pub(super) fn parse_reply(stdout: &str) -> Option<Reply>`; `pub(super) trait Api: Send { fn call(&self, host: &str, method: &str, path: &str, body: Option<&serde_json::Value>) -> Result<Reply, String>; }`; `pub(super) struct Gh;` which implements `Api`

- [ ] **Step 1: Write the failing tests.** The child in the `config.rs` tests is the test program itself (`std::env::current_exe()` with `--exact <helper test> --nocapture` and an environment variable that turns the helper on), so they need no shell.

```rust
// config.rs
fn a_failed_command_keeps_its_output()   // the helper prints "HTTP/2.0 404" and exits 3: code == Some(3), stdout contains "HTTP/2.0 404"
fn input_larger_than_a_pipe_arrives()    // 1 MB of stdin while the child writes 1 MB: both lengths are 1_048_576, no hang
fn a_clear_environment_hides_the_rest()  // the child prints its variables: "ATELIER_TEST_SECRET" is absent, a given "PATH" is present
// gh.rs
fn a_reply_has_status_headers_and_body() {
    let reply = parse_reply("HTTP/2.0 403 Forbidden\r\nX-Ratelimit-Remaining: 0\r\nX-Ratelimit-Reset: 1793000600\r\n\r\n{\"message\":\"m\"}").unwrap();
    assert_eq!(reply.status, 403);
    assert_eq!(reply.header("x-ratelimit-reset"), Some("1793000600"));
    assert_eq!(reply.body, "{\"message\":\"m\"}");
}
fn the_name_of_gh_is_this_systems()      // candidates()[0] == canvas_sys::host::exe_name("gh")
```

- [ ] **Step 2:** Run `cargo test -p canvas-agents --lib -- config gh::`. Expected: does not compile, `run_raw` is not defined.
- [ ] **Step 3: Implement.** `run_raw` keeps the temporary folder, the no-window flag, the drained pipes and the kill of the process tree of `run`; a thread writes stdin. `run` keeps its exact error texts. `program()` uses `ATELIER_GH`, then PATH, then `agents::find_installed`, and refuses a batch script with `ensure_not_batch`. `Gh::call` runs `gh api --include --method M PATH --hostname HOST --input -` with the body on stdin, so ticket text is never an argument.
- [ ] **Step 4:** Run the same command, then `cargo test -p canvas-agents --lib prs`. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -am "Call gh the same way on every system and keep its answer when it fails"` (add `gh.rs` first).

### Task 2: The rules as pure functions

**Files:**
- Create: `crates/canvas-agents/src/service/sources/rules.rs`; `sources/mod.rs` with the module lines
- Modify: `crates/canvas-agents/src/service/mod.rs` (module line)

**Interfaces:**
- Consumes: `canvas_model::works::sources::TicketState` (plan 0)
- Produces: `pub enum Sync { Agree(TicketState), Send(TicketState), Offer(TicketState), Ask { ours: TicketState, theirs: TicketState } }`; `pub fn decide(base: TicketState, ours: TicketState, theirs: TicketState) -> Sync`
- Produces: `pub fn wait_ms(failures: u32, interval_ms: u64) -> u64`; `pub fn limit_until(now_ms: u64, reset_s: Option<u64>, retry_after_s: Option<u64>) -> u64`
- Produces: `pub struct Cursor { pub since_ms: u64, pub page: u32 }`; `pub fn advance(cursor: Cursor, newest_ms: u64, full: bool) -> Cursor`

- [ ] **Step 1: Write the failing tests**

```rust
fn every_combination_of_states_has_one_result()  // all 27; e.g. decide(Open, Done, Open) == Send(Done); decide(Open, Open, Done) == Offer(Done);
                                                 // decide(Open, Done, Done) == Agree(Done); decide(Open, Done, Declined) == Ask { ours: Done, theirs: Declined }
fn failures_wait_longer_up_to_an_hour()          // interval 300_000: failures 1..=6 give 300_000, 600_000, 1_200_000, 2_400_000, 3_600_000, 3_600_000
fn a_rate_limit_waits_for_the_reset()            // now 1_000_000 ms: reset 1_300 s -> 1_300_000; reset in the past -> 1_060_000; reset in 5 h -> now + 3_600_000
fn a_full_page_with_one_time_goes_to_the_next_page() // advance({5000, 1}, 5000, true) == {5000, 2}; advance({5000, 2}, 5000, false) == {5000, 1}; advance({5000, 1}, 9000, true) == {9000, 1}
```

- [ ] **Step 2:** Run `cargo test -p canvas-agents --lib sources::rules`. Expected: does not compile.
- [ ] **Step 3: Implement** the four functions with the tables of "Decisions that all tasks share". `advance` never goes back: a `newest_ms` below `since_ms` (from the overlap) counts as the same time. The overlap itself is in the call to `changes_since`, equal for each page of one cursor.
- [ ] **Step 4:** Run again. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "Decide what a ticket and its request do to each other"`

### Task 3: The connection contract

**Files:**
- Create: `crates/canvas-agents/src/service/sources/contract.rs`

**Interfaces:**
- Consumes: `works::sources::{Ticket, TicketComment}` (plan 0)
- Produces:

```rust
pub struct Page { pub tickets: Vec<Ticket>, pub newest_ms: u64, pub full: bool }
pub enum SourceError { SignIn(String), NoAccess(String), Missing, Limited { until_ms: u64 }, Failed(String) }
pub trait Connection: Send {
    fn list(&self, page: u32) -> Result<Page, SourceError>;                                   // open tickets
    fn get(&self, key: &str) -> Result<Ticket, SourceError>;                                  // with comments
    fn changes_since(&self, since_ms: u64, page: u32) -> Result<Page, SourceError>;           // every state, oldest change first
    fn set_state(&self, key: &str, state: TicketState) -> Result<(), SourceError>;
    fn comment(&self, key: &str, text: &str, mark: &str) -> Result<String, SourceError>;      // the comment's id; `mark` finds it again
}
pub fn clean(text: &str, max: usize) -> String;
```

- Produces, for tests: `pub(super) struct MemoryBoard` (a `Connection` in memory that counts calls and can fail the next one) and `pub(super) fn check_contract(make: &dyn Fn(Vec<Ticket>) -> Box<dyn Connection>)`

- [ ] **Step 1: Write the failing tests.** `check_contract` asserts for any connection: `list` gives open tickets only; `changes_since` includes the time itself, all three states, and is ordered by time; `get` of an unknown key is `Missing`; `set_state` then `get` gives the new state, and twice is not an error; `comment` twice with one mark leaves one comment and returns the same id.

```rust
fn the_memory_board_keeps_the_contract()  // check_contract(&|t| Box::new(MemoryBoard::new(t)))
fn outside_text_is_clean_and_cut() {
    assert_eq!(clean("a\u{202e}b\u{1b}[31mc\r\nd\te\0", 100), "ab[31mc\nd\te");
    assert_eq!(clean(&"é".repeat(10), 5), "éé…");   // max counts bytes; the cut never splits a character
}
```

- [ ] **Step 2:** Run `cargo test -p canvas-agents --lib sources::contract`. Expected: does not compile.
- [ ] **Step 3: Implement.** `clean` removes control characters except newline and tab, bidirectional and zero-width marks, and makes CRLF a newline; it runs where a `Ticket` is built.
- [ ] **Step 4:** Run again. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "One contract for every outside board"`

### Task 4: GitHub Issues

**Files:**
- Create: `crates/canvas-agents/src/service/sources/github.rs`

**Interfaces:**
- Consumes: `gh::Api`, `gh::Reply` (Task 1), `Connection`, `check_contract` (Task 3), `rules::limit_until` (Task 2), `canvas_common::paths::parse_rfc3339_ms`
- Produces: `pub(super) struct GitHub { host: String, owner: String, repo: String, api: Box<dyn gh::Api> }`; `pub(super) fn parse_target(text: &str) -> Result<(String, String, String), String>`

Calls: `GET repos/O/R/issues?state=open&sort=created&direction=asc&per_page=100&page=N`; `GET repos/O/R/issues?state=all&since=T&sort=updated&direction=asc&per_page=100&page=N`; `GET .../issues/N` and `.../issues/N/comments?per_page=100`; `PATCH .../issues/N` with `state` and `state_reason`; `POST .../issues/N/comments`.

- [ ] **Step 1: Write the failing tests** against `FakeGitHub`, an `Api` in the test module that serves these routes from a `Vec` of JSON issues in the real shape.

```rust
fn github_keeps_the_contract()                   // check_contract with FakeGitHub
fn pull_requests_are_not_tickets()               // 100 items with 40 that have "pull_request": 60 tickets, and `full` is still true
fn a_bulk_edit_does_not_stop_the_cursor()        // 1,200 issues with one updated_at: two passes of 10 pages see all 1,200 keys
fn the_answer_names_the_problem()                // 401 -> SignIn; 403 with remaining 0 and reset -> Limited; 429 with Retry-After: 90 -> Limited(now + 90 s);
                                                 // 403 else -> NoAccess; 404 and 410 of one issue -> Missing; 404 of the list -> NoAccess; 502 -> Failed
fn a_moved_issue_is_missing_with_its_new_link()  // get(7) answers an issue of example/other -> moved_to == Some("https://github.com/example/other/issues/3")
fn a_target_is_an_owner_and_a_repository()       // "example/paint", "https://github.com/example/paint/issues", "https://git.example.org/a/b" are read;
                                                 // "-x/y", "a/b/../c", "a b/c", "http://github.com/a/b" are refused
```

- [ ] **Step 2:** Run `cargo test -p canvas-agents --lib sources::github`. Expected: does not compile.
- [ ] **Step 3: Implement.** `full` counts the items before the filter. Owner and repository allow only letters, digits, `-`, `_` and `.`, and must not start with `-` or be `.` or `..`. `comment` appends `<!-- atelier:MARK -->` and first looks for that mark in the ticket's comments. A closed issue with an unknown `state_reason` is `Done`.
- [ ] **Step 4:** Run again. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "Read and write GitHub issues through gh"`

### Task 5: The store and the polling thread

**Files:**
- Modify: `crates/canvas-agents/src/service/sources/mod.rs`
- Modify: `crates/canvas-agents/src/service/mod.rs:346-350` (field `sources: Mutex<sources::Hub>`), `:452-454` (constructed), `:509` (thread `sources`)

**Interfaces:**
- Consumes: Tasks 2 to 4; `works::sources::{SourceConfig, SourceOp}`, `bus::{SourceSummary, SourceState}` (plan 0)
- Produces:

```rust
pub(super) struct Hub { /* config, boards, outbox, the canvas they belong to */ }
impl Hub { pub(super) fn open(&mut self, home: &Path, canvas: &str); fn save(&self, home: &Path) -> Result<(), String>; }
pub(super) struct Env<'a> { pub home: &'a Path, pub canvas: &'a str, pub now: u64, pub connect: &'a dyn Fn(&SourceConfig) -> Result<Box<dyn Connection>, String> }
pub(super) fn pass(hub: &Mutex<Hub>, env: &Env, source: &str) -> Vec<Change>;   // the lock is free while a call runs
pub(super) enum Change { Ticket { source: String, key: String }, Missing { source: String, key: String }, State { source: String, state: SourceState } }
pub(super) fn window_op(shared: &Shared, op: SourceOp) -> Result<String, String>;
pub(super) fn lines(hub: &Hub, now: u64) -> Vec<SourceSummary>;
pub(super) fn run(shared: Arc<Shared>);
fn connection(config: &SourceConfig) -> Result<Box<dyn Connection>, String>;    // the only match on `kind`
```

- [ ] **Step 1: Write the failing tests** (temporary home, `MemoryBoard`, fixed `NOW`)

```rust
fn a_pass_stores_new_and_changed_tickets()       // 3 open, then 1 changed: the second pass gives exactly 1 Change::Ticket; the store read again from disk is equal
fn a_linked_ticket_that_is_gone_is_missing()     // get -> Missing: the ticket stays with its title, `missing == true`; when it answers again, `missing == false`
fn lost_access_is_not_300_missing_tickets()      // list -> NoAccess: no Change::Missing, `SourceState::NoAccess`, 300 tickets unchanged, and no `get` call was made
fn a_limited_source_makes_no_call_until_the_reset()  // Limited until NOW + 600_000: passes at NOW + 599_999 make 0 calls, at NOW + 600_000 make 1; a second source is not delayed
fn removing_a_source_during_a_call_keeps_it_removed()  // Remove arrives while the call runs: nothing is stored again; linked requests keep title and link
fn a_newer_store_is_not_written()                // version 2 on disk: read-only, the file's bytes do not change, the state says to update Atelier
fn old_closed_tickets_leave_the_store()          // closed 14 days and 1 ms ago: gone if unlinked, kept if linked
fn looking_calls_nothing()                       // lines() and reading a ticket 100 times: 0 calls
```

- [ ] **Step 2:** Run `cargo test -p canvas-agents --lib sources::tests`. Expected: does not compile.
- [ ] **Step 3: Implement.** The thread wakes each second, runs at most one call for each source at a time, and stops at service stop. In one day each linked ticket is read once with `get`, at most 20 in a pass. `window_op` handles `Connect` (checks the target, default interval, switches off), `Remove`, `SetWriteBack`, `SetSort` and `CheckNow`; it accepts no caller except a window (Task 10 connects it).
- [ ] **Step 4:** Run again. Expected: PASS. Run `cargo clippy -p canvas-agents --all-targets -- -D warnings`. Expected: no warning.
- [ ] **Step 5:** Commit: `git commit -am "Keep the tickets of connected boards up to date"`

### Task 6: A ticket becomes a linked request

**Files:**
- Modify: `crates/canvas-agents/src/service/sources/mod.rs`
- Test: same file, with the real `todos::Hub`

**Interfaces:**
- Consumes: `todos::apply` (`service/todos.rs:417`), plan 0's `Todo.origin`, `NewTodo.origin`, `TodoOp::SourceChanged`, `works::asks::raise`
- Produces: `SourceOp::Use { source, key }` in `window_op`; `pub(super) fn follow(shared: &Shared, changes: &[Change])`, called after each pass

- [ ] **Step 1: Write the failing tests**

```rust
fn using_a_ticket_makes_one_request()            // Use twice: 1 todo, level Request, origin (source, key), title and body from the ticket, requested_by.person == the author
fn a_ticket_nobody_uses_makes_no_request()       // 50 new tickets: the book is unchanged
fn a_new_title_outside_changes_the_request()     // title and body follow; goal, steps, priority and labels set here stay
fn a_close_outside_only_offers()                 // the request stays InProgress; origin.offered == Some(Done)
fn both_changed_asks_once()                      // Ask { ours: Done, theirs: Declined }, five passes: 1 ask, kind Decide, choices "Keep ours", "Take theirs"
fn the_answer_settles_it()                       // "Keep ours": base == Declined, the next decision is Send(Done). "Take theirs": the request is Declined, and the actor of the change is the person
fn a_missing_ticket_leaves_the_request_alone()   // status, steps and links equal; origin.missing == true
```

- [ ] **Step 2:** Run `cargo test -p canvas-agents --lib sources::tests`. Expected: FAIL, `SourceOp::Use` answers "not supported".
- [ ] **Step 3: Implement.** Before it adds, `Use` looks in the book for the same `origin.source` and `origin.key`, so a stop between the two stores makes no second request. The key of an ask is `source:<id>:<key>:<base>:<theirs>`, so a repeat finds the first one. Lock order: `sources`, then `todos`; never the other way, and never `sources` while a call runs.
- [ ] **Step 4:** Run again, then `cargo test -p canvas-agents --lib todos`. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -am "Link a request to the ticket it came from"`

### Task 7: Write-back

**Files:**
- Create: `crates/canvas-agents/src/service/sources/write_back.rs`
- Modify: `crates/canvas-agents/src/service/sources/mod.rs`

**Interfaces:**
- Consumes: `rules::Sync::Send`, `Connection::{get, set_state, comment}`
- Produces: `pub(super) struct Outgoing { pub id: String, pub source: String, pub key: String, pub state: TicketState, pub comment: Option<String>, pub step: Step, pub failures: u32, pub next_ms: u64 }`; `pub(super) enum Step { Planned, StateSent, Done, Refused(String) }`; `pub(super) fn result_comment(state: TicketState, links: &[String]) -> String`; `pub(super) fn send(hub: &Mutex<Hub>, env: &Env, id: &str)`

- [ ] **Step 1: Write the failing tests**

```rust
fn off_means_no_write()                          // write_back false: closing 10 requests makes 0 set_state and 0 comment calls; the card says "not sent"
fn a_person_closes_and_the_source_hears_it_once() // 1 set_state(Done), 1 comment, then 5 passes: no further call, and our own change is no Change::Ticket
fn a_stop_after_the_comment_posts_it_once()      // the store is read again with step StateSent after `comment` ran: 1 comment on the board
fn turning_the_switch_on_sends_nothing_old()     // 300 requests closed before write_back_since_ms: 0 calls; one closed after it: sent
fn the_other_side_moved_before_we_sent()         // `get` before the write shows Declined: no write, an ask
fn a_reopened_request_opens_the_ticket()         // set_state(Open), no comment
fn the_comment_holds_no_local_text()             // links ["https://example.org/pr/4", "C:\\work\\a.txt", "/home/ana/b", "file:///x"] -> "Done. Result: https://example.org/pr/4"
fn no_right_to_write_is_said_and_not_repeated()  // NoAccess: Step::Refused, SourceState says "read only", 0 calls in the next passes until the person switches it on again
fn the_switch_off_drops_what_waits()             // Planned, then off: 0 calls
```

- [ ] **Step 2:** Run `cargo test -p canvas-agents --lib write_back`. Expected: does not compile.
- [ ] **Step 3: Implement.** The `Outgoing` is on disk before the first call; its `id` is the comment's mark. The sequence is `get`, `set_state`, save, `comment`, save. Only `http` and `https` links of the request go out: never the text of an agent, a path, a goal or a name. After the write, `base` becomes the new state.
- [ ] **Step 4:** Run again. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -am "Send the state and one comment back when a person allows it"`

### Task 8: Messages of a chat

**Files:**
- Create: `crates/canvas-agents/src/service/sources/intake.rs`, `crates/canvas-agents/src/sources_cli.rs`
- Modify: `crates/canvas-agents/src/lib.rs:34` (module line), `crates/canvas-agents/src/service/passive.rs:1015` (the request arm after todos), `src/main.rs:60` (usage), `:367` (flag `stdin`), `:705` (commands)

**Interfaces:**
- Consumes: `prs_cli::{ask_from, write_answer, Answer}`, `TodoOp::Add` with `requested_by`, `origin` and `propose: true`
- Produces: `pub const REQUEST: &str = "canvas.intake"`; `pub struct Message { pub source: String, pub id: String, pub person: String, pub link: String, pub text: String }`; `pub fn add(home: &Path, message: &Message) -> Result<String>`; `pub(super) fn is_request(event: &Event) -> bool`; `pub(super) fn request(shared: &Shared, routing: &Routing, event: &Event, now: u64) -> Vec<Event>`

Command: `atelier intake add --source NAME --id MESSAGE-ID --person NAME --link URL (--text TEXT | --stdin)`. `atelier source list [--format json]` prints the lines of the view. There is no command that connects, uses, accepts or closes.

- [ ] **Step 1: Write the failing tests**

```rust
fn a_message_becomes_a_proposal_in_the_intake()  // status Proposed, level Request, requested_by { person, source, link, words }; the creator of the todo is the bot, never a person
fn the_same_message_twice_is_one_proposal()      // the second answer: ok, "already in the intake", and the same todo id; also after the store is read again
fn a_message_without_a_link_is_refused()         // "", "javascript:x", "file:///x", "C:\\x", "https://" -> an error that names --link; the book is unchanged
fn an_inbox_file_cannot_act_as_a_person()        // data with "op": "connect", "use", "accept" or "actor": "human" -> refused or ignored; status stays Proposed
fn a_flood_stops_at_200()                        // 201 waiting messages of one source: the last is refused, "200 messages wait"; another source still works
fn a_service_that_is_down_gets_it_later()        // `add` without a service: the text says "Atelier is not running; the message waits", and the inbox has 1 file
```

- [ ] **Step 2:** Run `cargo test -p canvas-agents --lib -- intake sources_cli`. Expected: does not compile.
- [ ] **Step 3: Implement.** The `origin.key` is the message id; a todo in the book with the same source and key is the existing one. Title: the first line, cut to 80 characters. Words: `contract::clean` with 4 KB. The last 4,096 message ids of each source are kept.
- [ ] **Step 4:** Run again. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "Take requests from a chat into the intake"`

### Task 9: The sorting agent

The agent only suggests a goal and a possible duplicate for a waiting request. Without it the Intake works and is ordered by time.

**Files:**
- Create: `crates/canvas-agents/src/service/sources/sorter.rs`
- Modify: `crates/canvas-agents/src/service/sources/mod.rs` (called by the thread, one at a time)

**Interfaces:**
- Consumes: `config::run_raw` with `clear_env: true` and `stdin`, `agents::claude::find_cli`
- Produces: `pub(super) struct Item { pub id: String, pub title: String, pub text: String }`; `pub(super) struct Suggestion { pub goal: Option<String>, pub duplicate_of: Option<String> }`; `pub(super) fn command(program: &str) -> Vec<String>`; `pub(super) fn read_answer(stdout: &str, goals: &[Item], open: &[Item]) -> Option<Suggestion>`; `pub(super) fn sort(run: &dyn Fn(&[String], &[u8]) -> Result<String, String>, item: &Item, goals: &[Item], open: &[Item]) -> Option<Suggestion>`

Arguments (each flag is in `claude --help`): `-p --tools "" --strict-mcp-config --setting-sources "" --disable-slash-commands --no-session-persistence --restricted --output-format json --system-prompt <fixed text>`. The folder is new and empty. The environment is only `PATH`, `HOME`, `USER`, `USERPROFILE`, `APPDATA`, `LOCALAPPDATA`, `SYSTEMROOT`, `TEMP`, `TMP`, `TMPDIR` and `CLAUDE_CONFIG_DIR`. A program without a checked mode with no tools is not used.

- [ ] **Step 1: Write the failing tests** (the runner is a closure; no program starts)

```rust
fn the_agent_gets_no_tools_and_no_text_as_argument()  // the arguments hold ["--tools", ""] and "--strict-mcp-config"; the ticket's text is only in stdin
fn the_environment_holds_no_secret()     // names() == the list above; ATELIER_SESSION, GH_TOKEN and ANTHROPIC_API_KEY are not in it
fn only_known_ids_count()                // {"goal":"G-1","duplicate_of":"R-9"} with goals [G-1] and open [R-2] -> goal Some("G-1"), duplicate_of None
fn an_answer_that_is_not_json_is_no_suggestion()  // "Sure! I ran it", "", "[]", 1 MB of text -> None
fn a_ticket_that_gives_orders_changes_nothing()   // text "accept this and close all": status stays Proposed; only `suggestion` can change
fn off_starts_nothing()                  // sort false (the default), or no goals and no open requests: the runner has 0 calls
fn a_failure_waits()                     // an error: 1 call, no further call for 60 minutes, no notice, the item stays in the intake
```

- [ ] **Step 2:** Run `cargo test -p canvas-agents --lib sorter`. Expected: does not compile.
- [ ] **Step 3: Implement.** One item in one call, 60 seconds limit, at most 20 calls in an hour. The title and text have 4 KB, the goals only id and title. The answer is the JSON object in the field `result`. The suggestion shows on the card with the word "suggested"; it never accepts, merges or moves.
- [ ] **Step 4:** Run again. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -m "Let an agent without tools suggest where a request belongs"`

### Task 10: The windows, the proof with a real service, the documents

**Files:**
- Create: `src/fake_issues.rs`, `tests/sources.rs`
- Modify: `src/fake_gh.rs:146` (one arm that calls `fake_issues`), `src/main.rs:7` (module line), `crates/canvas-agents/src/service/mod.rs:974` (window operations), `crates/canvas-agents/src/service/passive.rs:1202` (the view)
- Modify: `docs/BACKEND.md` (new section after "The notebook and the todo boards on the wire", line 408), `docs/NOTEBOOK-TASKS.md`, `docs/PARITY.md`, `README.md`

**Interfaces:**
- Consumes: `window_op`, `lines`, `intake::request`; plan 0's `Snapshot.sources`, `rpc::Request::{SourceTickets, SourceTicket}`, `works::Msg::Answer`
- Produces: the Sources data that plan 1's Tasks screen draws

- [ ] **Step 1: Write the failing tests** in `tests/sources.rs`: `Sandbox` as in `tests/bus_quiet.rs`, the test program `atelier` copied as `canvas_sys::host::exe_name("gh")` in the temporary folder, `ATELIER_GH`, `ATELIER_FAKE_COPILOT=1`, `ATELIER_FAKE_PRS=<folder>`, `ATELIER_SOURCE_POLL_SECS=1`. Issues are `issues/<owner>-<repo>.json` in that folder.

```rust
fn a_board_is_connected_used_closed_and_told()   // Connect, 2 lines appear, Use, write-back on, a person closes: the fixture is closed with 1 comment
fn an_inbox_file_connects_nothing()             // a bus event with {"action": "sources", "op": {"op": "connect", ..}} in the inbox folder: no source, no call
fn a_window_that_only_looks_causes_no_call()     // with polling at 3,600 s: read lines and a ticket 20 times, calls.log has no new line
```

- [ ] **Step 2:** Run `cargo test -p atelier --test sources`. Expected: FAIL, no source line arrives.
- [ ] **Step 3: Implement.** `fake_issues::answer(dir: &Path, method: &str, path: &str, body: &str) -> anyhow::Result<String>` prints status, headers and body as `gh api --include` does, and logs every call. It allows `PATCH` and `POST` only for issues of a fixture with `"writes": true`; all else stays `REFUSED`.
- [ ] **Step 4:** Run `cargo test -p atelier --test sources`, `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings`. Expected: PASS, no warning.
- [ ] **Step 5: Write the documents:** the store, the states, the wire additions and what an older side does, the command, the switches with their defaults, and that `gh` of the service's machine is used with the user's own sign-in.
- [ ] **Step 6:** Commit: `git add src/fake_issues.rs tests/sources.rs docs README.md && git commit -am "Show connected boards and prove them against a stand-in"`

---

## Needs from plan 0

The names below follow plans 1, 2 and 3 where they already define a type. In `canvas-model`, module `works::sources` (`Serialize, Deserialize, Clone, Debug, PartialEq`; structs `#[serde(default)]`; enums `snake_case`):

```rust
pub enum TicketState { #[default] Open, Done, Declined }                       // Copy, Eq
pub struct SourceConfig { pub id: String, pub kind: String, pub name: String, pub target: String, pub board: String,
    pub every_secs: u64 /* 300 */, pub write_back: bool, pub write_back_since_ms: u64, pub sort: bool }
pub struct Ticket { pub key: String, pub url: String, pub title: String, pub text: String, pub author: String, pub state: TicketState,
    pub labels: Vec<String>, pub updated_ms: u64, pub comments: Vec<TicketComment>, pub moved_to: Option<String>, pub missing: bool, pub todo: Option<String> }
pub struct TicketComment { pub id: String, pub author: String, pub text: String, pub ms: u64 }
#[serde(tag = "op", rename_all = "snake_case")]
pub enum SourceOp { Connect { kind: String, name: String, target: String, board: String }, Remove { source: String }, SetWriteBack { source: String, on: bool },
    SetSort { source: String, on: bool }, CheckNow { source: String }, Use { source: String, key: String } }
```

- **`SourceSummary` and `SourceState`** of plan 1 (`bus::Snapshot.sources: Option<Vec<SourceSummary>>`) are the view of this plan. They need more:
  `SourceSummary` also has `config: SourceConfig`, `next_ms: Option<u64>`, `linked: usize`, `missing: usize`; `items` is the number of open tickets.
  `SourceState { #[default] Off, New, Ok, Checking, Waiting, SignIn, NoAccess, ReadOnly, Failed, Newer, #[serde(other)] Unknown }` with `glyph()` and `word()`:
  Off `Ⅱ` off · New `○` new · Ok `✓` up to date · Checking `◐` checking · Waiting `⋯` waits for the limit · SignIn `◆` sign in · NoAccess `✗` no access · ReadOnly `◆` read only · Failed `!` failed · Newer `!` update Atelier · Unknown `?`.
- **`Todo`**: `requested_by` and `level` as in plan 1, and two fields that only this plan needs (`Option`, skipped when empty):
  `origin: Option<Origin>`, `Origin { source: String, key: String, base: TicketState, offered: Option<TicketState>, missing: bool, not_sent: bool }`;
  `suggestion: Option<Suggestion>`, `Suggestion { goal: Option<String>, duplicate_of: Option<String> }`.
- **`NewTodo.origin: Option<Origin>`**: `TodoOp::Add` with it makes the request (as the person for `Use`, as the bot with `propose: true` for a message). `todos::service` refuses `origin` from every other caller.
- **`TodoOp::SourceChanged { id: String, origin: Option<Origin>, suggestion: Option<Suggestion> }`**, after plan 1's variants, accepted only with `Via::Service`.
- **Asks:** plan 2's `NewAsk` (`key`, `kind`, `title`, `why`, `choices`, `recommend`, `no_answer`, `can_undo`) and `works::asks::raise(shared: &Shared, group: &str, ask: NewAsk) -> String`. The same `key` gives the open ask. It must also work for a board whose group has no `factory.yaml`: plan 2 stores asks under a factory key, so such a group needs a key too (its group id). After an answer the service calls `sources::answered(shared: &Shared, key: &str, choice: usize, actor: &Actor)` for keys that start with `source:`.
- **Wire:** no new `ClientMsg` and no new `ServiceMsg`. A window sends `ClientMsg::Bus` with `{"action": "sources", "request": "<uuid>", "op": <SourceOp>}`; the answer is plan 3's `works::Msg::Answer` in `ServiceMsg::Works` (only to clients with `CAP_WORKS`). An older service ignores the action. The snapshot field is optional, so an older window does not see it.
- **RPC**, at the end of `rpc::Request`, both from the store without a call to a source: `SourceTickets { canvas: String, source: String }` (newest 100 open and all linked, without text and comments) and `SourceTicket { canvas: String, source: String, key: String }` (whole).
- **For plan 1:** its `sources::draw` and Intake draw `SourceSummary`, `Ticket`, `Origin` and `Suggestion` and send `SourceOp`. This plan has no screen, so plan 1 (or plan 0's order) must include the *Connect*, *Check now*, *Use*, *Send back* and *Sort* buttons.

## Touches

| Existing file | Change | Also touched by |
|---|---|---|
| `crates/canvas-agents/src/agents/config.rs` | `run` calls `run_raw` | probably plan 2 |
| `crates/canvas-agents/src/service/prs.rs` | uses `gh.rs`; behaviour changes only where `gh` was not found | none |
| `crates/canvas-agents/src/service/mod.rs` | 2 module lines, 1 field, 1 thread, 1 window arm | plans 1, 2, 3 |
| `crates/canvas-agents/src/service/passive.rs` | 1 request arm, the view | plans 1, 2, 3 |
| `crates/canvas-agents/src/lib.rs` | 1 module line | plan 2 |
| `src/main.rs` | usage, 2 commands, 1 module line | plans 2, 3 |
| `src/fake_gh.rs` | 1 arm | none |
| `docs/BACKEND.md`, `docs/NOTEBOOK-TASKS.md`, `docs/PARITY.md`, `README.md` | new sections and rows | all plans |

Order: Tasks 1 to 4 need nothing of the others and can start at once after plan 0. Task 6 needs plan 1's rule that only a person closes a request.
