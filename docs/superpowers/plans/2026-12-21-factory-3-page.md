# Factory page (plan 3) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Status (2026-12-22):** built, except buttons to disconnect a factory, for the budget mode, for a resource and for the queue; a question and a rule for the factory become a request. The boxes below were not ticked during the work. Known limits: section "Known limits" of the spec.

**Goal:** A fourth space (`Ctrl+4`) shows each factory on one calm page and lets a person answer, judge and steer it, in the TUI and in the GUI.

**Architecture:** The service projects its stores into a small `works::page::WorksPage` and sends it when it changes (`ServiceMsg::Works`). `canvas-core/src/works/` draws that page from cells for both front ends, the way `tasks/` does, and sends `works::Op` back. What the calm view says is a pure function in `canvas-model`, shared by the page, the daily brief and `atelier factory preview`.

**Tech Stack:** Rust 2024, ratatui `Buffer` cells, serde JSON inside postcard messages, the existing locked-down web view for HTML.

**Spec:** `docs/superpowers/specs/2026-12-21-factory-design.md`, sections 9 and 10 (also 2, 5, 6, 8 and 12 for words, lanes, loop states and rules).

## Global Constraints

- Both clients: all state and layout in `canvas-core` cells. GUI-only is the HTML view, with a text fallback in the TUI.
- Viewing never starts or changes anything. A click, arrows, Tab and links only view. Only a named button, its key, or Enter in an input acts.
- Only a person answers an ask, gives a verdict or puts a tile on the calm view. The service enforces it; the page only offers it.
- Every state has a glyph and a word. Colour is never the only sign, and red is never set against green. Use `ACCENT`, `ATTENTION`, `NEGATIVE`, `POSITIVE` (blue) of `crates/canvas-core/src/paint.rs`.
- Loop glyphs: New `○`, On time `✓`, Late `△`, Missed `✗`, Failed `!`, Paused `Ⅱ`.
- Calm view: at most 3 lines in a list. "Went wrong" always shows, with "nothing" when it is empty.
- Old status is never shown as new. Older than 15 minutes: "Status is old", state unknown.
- The code name is `works`. `Automation.factory`, `canvas-agents/src/factory.rs`, `factory_cli.rs` and `canvas-core/src/factory_client.rs` belong to scheduled tasks and do not change.
- The service sends summaries, not the todo book. Clients never read the service machine's files except through backend requests.
- Portable crates get no Windows-only API. No rustfmt. Clippy `-D warnings` clean. No emojis.
- The repository is public: fixtures use only the three invented factories "Paint app", "Todo bot" and "Weekly digest".
- Tests use temporary homes, no network and no agent program. A unit test takes less than 1 second.

## Review Focus

1. A person presses `2` in the moment the ask changes: the answer must not go to the new question (Task 6, `an_answer_carries_the_revision_it_was_given_to`).
2. The connection drops while the person types: the text stays, nothing is queued for later, and the page says how old it is (Task 5, `offline_keeps_the_text_and_sends_nothing`).
3. The clock of the client differs from the clock of the service by hours: ages and "old" must be right (Task 2, `ages_use_the_services_clock`).
4. Titles from agents or outside with control characters, bidirectional marks, wide characters or 5,000 characters: no broken row, nothing drawn outside the area (Task 3, `hostile_text_stays_in_its_row`).
5. A tile named "NEEDS YOU" with answer-like HTML: it always has the tile frame and never stands above the built-in parts (Task 10, `a_tile_cannot_stand_in_for_the_page`).

---

## Decisions that all tasks share

**Names.** `Space::Works`: name "Factory", key `factory`, glyph `◈`. Slot 1 of the activity bar is `▤` "FACTORIES", because `◈` is already the icon of the Agents view (`side.rs:42`). `◈` is in the stable range of `canvas-tui/src/stable.rs:22`.

**Areas.** No panel on the right: the page uses the whole width, unless a terminal is tiled or a `RightDetail` is open. Below 100 columns the sidebar takes at most 20 cells in this space. The last two rows of the main area are "tell the factory".

**Widths.** The layout depends on the width of the main area, not of the screen:

| Name | Main area | Layout |
|---|---|---|
| Wide | 130 and more | up to three columns |
| Normal | 84 to 129 | two columns (a 120-cell screen gives 86) |
| Narrow | below 84 | one column: the list, then the detail of the selected line (an 80-cell screen gives 56) |

In Narrow, a right-hand text moves to the next row, dimmed, when the title would keep less than 24 cells. Buttons wrap to a new row and are never cut.

**Keys** (main area focused):

| Key | Does |
|---|---|
| `↑` `↓` `PgUp` `PgDn` `Home` `End`, wheel | move or scroll |
| `Enter` | open the selected line (view only) |
| `N` | next item that needs you |
| `1` to `4` | the answer with that number, on Needs you |
| `G` / `B` | Good / Not right, on an item that is ready |
| `V` | calm or working view |
| `/` | tell the factory |
| `Esc` | leave the input, then back to Overview |

Letters work in both cases. `1` to `4` apply at once only when the ask says that it can be undone; else a dialog asks, with Cancel selected.

**Time.** All times are ages ("4m ago"), so a remote client needs no time zone. `service_now = sent_ms + time since the message arrived`.

### Sketches

The frame at 120 x 40, once, with the calm Overview. The other sketches show only the main area of the same screen (86 cells). They show parts, order and words; empty rows are left out. The recorded snapshots replace the sketches after the first review.

```text
◆ Atelier ◫  ✎  ☑  ◈   + New  ⇩ Import  ⟳ VS Code  ◎ Agents  ▢ Single  ?  ⏻ Quit                        2 working
▤ │FACTORIES                    │▌Paint app                                              [ Calm ]  Working view
◷ │▎▶ Paint app              ◆1 │
⧉ │ ○ Todo bot                  │ 3 of your notes are ready to try.
⌁ │ ▶ Weekly digest             │ One thing needs you.
✦ │ + Add a factory             │
◈ │                             │ FEEDBACK ROUND: MONDAY                                             open all 8
⇄ │THIS FACTORY                 │ ▷ The brush size keeps its value                                 ready to try
≡ │▎Overview                    │ ▷ Undo works after a save                                        ready to try
✉ │ Feedback round            3 │ ▷ The canvas opens at 100 %                                      ready to try
  │ Needs you                ◆1 │ ◐ 3 in work · ◆ 1 question · ✓ 1 accepted
  │ Goals                       │
  │ Loops                    ✗1 │ NEEDS YOU 1
  │ Rules & skills              │ ◆ Export format: PNG only, or also SVG?                  [1 PNG only] [2 Both]
  │ Outbox                    2 │
  │ Health                      │ WENT WRONG 1
  │                             │ ✗ The nightly check did not run                                    again in 2h
  │MADE FROM                    │
  │ factory.yaml                │ HANDLED WITHOUT YOU
  │                             │ ✓ 14 repairs, each with a proof                                   see the list
  │                             │
  │                             │ Goals: 2 move, 3 rest.                                       Goals · Health
  │                             │──────────────────────────────────────────────────────────────────────────────────────
  │                             │ / Tell the factory: a task, a question or a rule              Do it now ▾  [ Send ]
 N next that needs you · 1-4 answer · / tell the factory · V view · Alt+, back · ? help           svc 41 MB · 2 live
```

Working view:

```text
 ▶ Running · 3 agents · budget 55 %      Calm  [ Working view ]  [Pause new work]
 Check is full: 6 wait and the limit is 2. New work waits for it.
 ┌ Plan ───────┐ ┌ Build ──────┐ ┏ Check ◆ full ━━┓ ┌ Done ───────┐
 │ 4 wait      │→│ 2 of 2 run  │→┃ 2 of 2 run      ┃→│ 10 today    │
 │             │ │ 1 waits     │ ┃ 6 wait, 1 failed┃ │             │
 └─────────────┘ └─────────────┘ ┗━━━━━━━━━━━━━━━━┛ └─────────────┘
 LOOPS  ✓ 4 on time · △ 1 late · ✗ 1 missed                                       open
 RUNNING NOW 3                              WAITING, AND WHY 7
 ▶ Undo after a save     Build   9m   view  ⋯ Export to SVG          Check is full
 ▶ Brush size            Check  12m   view  ⋯ Dark theme             needs an answer
 NEEDS YOU 1                        open   YOUR REQUESTS 2                        open
 ◆ Export format: PNG only, or also SVG?    ◐ Undo works after a save         in Build
 TILES
 ┌ Frame time · from bench.csv, 2h ago ───┐ ┌ Release notes · HTML from this factory ┐
 │ 25.4 ms   limit 28                     │ │ Version 2 is in test.                  │
 │ ▂▂▁▂▃▂▃▅▅▆▅▆▆▆                         │ │ Enter shows the page                   │
 └────────────────────────────────────────┘ └────────────────────────────────────────┘
```

Round:

```text
 Feedback round: Monday                     [Add a note]  [Start a round]  [End round]
 Your notes, in your words. They go before all goals until each one has your verdict.
 ONE QUESTION 1                              │ HANDLED WITHOUT YOU  last night, 4 of
 ◆ The export needs SVG                      │   14
   PNG only, or also SVG?   [1 PNG] [2 Both] │ ✓ Two broken tests repaired      [Undo]
 READY TO TRY 3                              │   a repair, with a test
 ▷ The brush size keeps its value            │ ✓ 12 old work folders deleted     [Log]
   Try: change the size, then restart        │
                     [G Good] [B Not right]  │ WHO DECIDES?
 IN WORK 3                                   │ Repair with a test, easy to undo  it
 ◐ Undo works after a save       in Build    │   does it
 NOT RIGHT 0 · ✓ ACCEPTED 1                  │ Changes look, inside your goal  you try
                                             │   it
                                             │ New, money, delete, publish  it asks
                                             │   you
                                             │ These limits are fixed for money,
                                             │   delete, publish.
```

Needs you:

```text
 Needs you 5                                                                    N next
 QUEUE 5                       │ DECIDE  Export format: PNG only, or also SVG?
▎◆ DECIDE  Export format: PNG… │ The library for SVG adds 2 MB to the app.
 ◆ APPROVE New program: magick │
 ◆ DO      Renew the key       │ [1 PNG only]  [2 Both ★ recommended]  [Ask back]
 ◇ IDEA    Dark theme          │ With no answer: PNG only stays. You can undo this.
 ✗ LOOP    Nightly check       │
                               │ YOUR NOTE (optional)
 READY FOR YOU 1               │ [                                                   ]
 ▷ REVIEW  Undo after a save   │ Asked by Build, 2h ago · Goal: Paint app 2.0 · Holds
                               │   up 2 steps
                               │ ANSWERED TODAY
                               │ ✓ Icon set: outline                          [Change]
```

Goals:

```text
 Goals                                                                    [+ New goal]
 YOUR GOALS 3, at most 7      │ 1. Paint app 2.0
▎1. Paint app 2.0             │ A person can draw, save and share without help.
   2 of 5 proven · 5 requests │ DONE WHEN, WITH PROOF
 2. Faster start              │ ✓ A drawing survives a restart        test, 21 Dec
   not started                │ ◐ Export opens in two other programs   one of two
 3. Help pages                │ ○ A new user finds the brush size      no proof yet
   rests                      │ REQUESTS 5  ◐ 3 in work · ▷ 1 ready · ○ 1 not started
                              │   open in Tasks
                              │ STEPS OF THE AGENTS  41: ◐ 2 in work · ⚑ 1 blocked
                              │   open in Tasks
                              │ LIVE NOW 2 · REPORTS 3 · LOOPS ✗ 1 missed
```

Loops:

```text
 Loops     ✓ 4 on time · △ 1 late · ✗ 1 missed · ○ 1 new
 WATCHERS: speak only when they find something │ Nightly check                ✗ Missed
▎✗ Nightly check   every 24h  ■□□✗✗   Missed 2 │ Why: a broken main branch stopped a
 ✓ Broken links    every 24h  □□■□□   On time  │   release.
 MAKERS: change things                         │ Every 24h, grace 6h · last 2d ago ·
 △ Dead code       every 7d   ■■!■    Late 1d  │   next in 2h
 REPORTERS: write for people                   │ Freedom 1 of 3: proposes only  [Up
 Ⅱ Weekly summary  every 7d   ■■■■    Paused   │   one level]
                                               │ LAST RESULT  nothing: all 412 tests
                                               │   pass
                                               │ MEASURES  25.4 ms ▂▂▁▂▃▂▃▅▅▆ limit 28
                                               │ [Run now] [Pause] [Retire] [Tell it…]
 ■ found   □ nothing   ! failed   ✗ did not run
```

Rules & skills, Outbox, Health:

```text
 Rules & skills                                 │ Outbox  2 unread     [Mark all read]
 RULES 12              RULES.md            open │▎● Brief, 21 December             18m
 1 Never delete a user's drawing.               │ ● Which icons do we not use?  you
 2 Every change has a test.                     │   asked  2h
 SKILLS 3                                       │ ▲ Disk is almost full  ×29, last 5m
 ✦ release-notes   How to write release notes   │   ago
 [+ Rule: tell the factory]                     │ FILED WITH A GOAL, ROUND OR LOOP 31
                                                │ ◇ Clip audit  goal Paint app 2.0  3h
                                                │ ARCHIVED 12  older than 7 days, not
                                                │   read
                                                │ Selected line: [Open] [Less of this]
                                                │   [Always show]
 Health                                          [Pause new work] [Stop now]
 The factory is alive, and it can repair itself.
 ✓ System watch → ✓ Atelier service → ✓ Keeper → ✓ Planner → ▶ Workers 3
   every 5 min      up 3d              no AI       AI, short    AI, one task each
 LAST START AND REPAIRS              │ BUDGET
 2h ago  A worker stopped: continued │ claude  normal  ▇▇▇▇▇░░░░ 55 %, 5 % kept for
 6h ago  Usage limit: waited 22m     │   you
 RUNS THAT FAILED 2 of 412           │ GUARDS  ✓ disk 120 GB · ! memory 3 of 4 GB
                                     │ ✗ Dark theme  Build  try 2 of 3   1h   view
```

**At 80 columns** (main area 56; compact tabs; the sidebar has 20 cells):

```text
◆ Atelier ◫  ✎  ☑  ◈   + New  ▢ Single  ?  ⏻ Quit
▤ │FACTORIES         │ Paint app             [ Calm ]  Working view
◷ │▎▶ Paint app   ◆1 │ 3 of your notes are ready to try.
⧉ │ ○ Todo bot       │ One thing needs you.
⌁ │ + Add a factory  │ FEEDBACK ROUND: MONDAY           open all 8
✦ │THIS FACTORY      │ ▷ The brush size keeps its value
◈ │▎Overview         │   ready to try
⇄ │ Feedback round 3 │ NEEDS YOU 1
≡ │ Needs you     ◆1 │ ◆ Export format: PNG only, or also SVG?
✉ │ …                │   [1 PNG only] [2 Both]
  │                  │────────────────────────────────────────────────────────
  │                  │ / Tell the factory…             Do it now ▾ [ Send ]
```

Every two-column screen becomes one column: the list first, then the detail of the selected line below a rule. Stages become one line each (`▶ Build  2 of 2 run · 1 waits`); a full stage keeps its `◆ full`. The Health chain becomes one line each. Tiles stack.

**States of the whole page:**

| Case | Headline | Rest |
|---|---|---|
| No factory at all | "No factory yet." | "A factory is a group whose agents work without you." `[Add a factory]`. The tell line is dimmed: "Choose a factory first". |
| Empty factory (no work) | "Nothing to do. Nothing needs you." | NEEDS YOU nothing · WENT WRONG nothing · "Write a task below, or make a goal." The tell line has the focus after `/`. |
| Group with no factory file | as above | MADE FROM "this group: sessions, passive agents, automations". No stages, no controls, `[Make it a factory]`. |
| Old status | "? Status is old. The last news is 47m old." | State glyph `?`. Lists stay, dimmed, under "WHAT IT SAID 47m AGO". A ready or running count is never in the headline. Controls stay (they write an approved file). |
| Keeper is late | "! The Keeper does not answer since 6m." | As old status, plus the Health link. |
| Broken factory file | normal headline | A line under WENT WRONG: "! factory.yaml line 12: … The last good version is active." |
| No connection | "◌ No connection. This is from 3m ago." | Everything dimmed. All acting buttons are off. The tell line keeps its text and says "It is not sent while there is no connection." |
| Service stopped | as no connection | "The service is stopped. ▶ Start service is in the toolbar." |
| Older service | "This service has no factory page." | "Update it: toolbar, ⟳ Update service." After 5 s without a `Works` message. |

## File structure

| File | Responsibility |
|---|---|
| `crates/canvas-model/src/works/calm.rs` | What the calm view and the brief say (pure) |
| `crates/canvas-model/src/works/tiles.rs` | Tile data files to small tile bodies, with limits (pure) |
| `crates/canvas-model/src/reports_route.rs` | Inbox or filed, fold key, "less" and "always" (pure) |
| `crates/canvas-core/src/works/mod.rs` | State, `Action`, `Hit`, `Dialog`, `Screen`, entry points |
| `crates/canvas-core/src/works/data.rs` | Receive a page, service clock, freshness, pending operations |
| `crates/canvas-core/src/works/rows.rs` | The page kit: lines, wrapping, buttons, columns, scroll, selection, hits |
| `crates/canvas-core/src/works/{side,overview,round,needs,goals,loops,rules,outbox,health,tiles,tell,forms}.rs` | One screen or part each |
| `crates/canvas-core/src/works/demo.rs` | The three invented factories (demo mode, snapshots) |
| `crates/canvas-core/tests/works_snapshots.rs` | Snapshots of this space (its own file: no conflict with other plans) |
| `crates/canvas-agents/src/service/works_page.rs` | Stores to `WorksPage`, sending on change |
| `crates/canvas-agents/src/asks_cli.rs` | `atelier ask` |
| `crates/canvas-agents/src/works_check.rs` | `atelier factory check`, and the page of a folder for the preview |
| `crates/canvas-agents/src/works_skill.rs` | The text of the skill `canvas-factory` |
| `src/factory_preview.rs` | `atelier factory preview` (needs `canvas-core`, so it lives in the program) |
| `src/selftest_works.rs`, `src/parity_works.rs` | End-to-end steps and rows |

Order: 1 and 2 first. Then 3. Then 4 to 11 one after the other (they share `works/mod.rs`). 12 to 17 are independent of the screens and can run beside them; 14 needs 13. 18 is last.

## Tasks

In every task the last step is a commit in the repository's style: one subject line that says what and why, and the co-author line of `AGENTS.md`'s session rules. "Run" uses `CARGO_BUILD_JOBS` as `AGENTS.md` says.

### Task 1: What the calm view says

**Files:**
- Create: `crates/canvas-model/src/works/calm.rs` (plan 0 makes `works/mod.rs` with `pub mod calm;`)

**Interfaces:**
- Consumes: `works::page::*` (see *Needs from plan 0*).
- Produces:
  - `pub enum News { Fresh, Old { since_ms: u64 }, Late { since_ms: u64 } }`
  - `pub fn news(page: &FactoryPage, now: u64) -> News`
  - `pub struct Calm { pub headline: String, pub sub: String, pub rounds: Vec<CalmRound>, pub ready: Vec<ReadyView>, pub needs: Vec<NeedView>, pub needs_more: u32, pub wrong: Vec<WrongView>, pub wrong_more: u32, pub handled: String, pub goals: String }`
  - `pub struct CalmRound { pub id: String, pub title: String, pub ready: Vec<NoteView>, pub ready_more: u32, pub counts: String, pub total: u32 }`
  - `pub fn calm(page: &FactoryPage, now: u64) -> Calm`
  - `pub fn brief_markdown(page: &FactoryPage, now: u64, words: usize) -> String` (plan 2's `keeper/brief.rs` calls it for the daily brief, so the page and the brief cannot differ; it adds the two items of `page.check` once a week)
  - `pub const LINES: usize = 3;`

The headline is the first case that is true:

| Order | Case | Headline |
|---|---|---|
| 1 | `News::Old` | `? Status is old. The last news is {age} old.` |
| 2 | `News::Late` | `! The Keeper does not answer since {age}.` |
| 3 | `RunState` Failed, Stopped, Paused | `! The factory failed.` / `The factory is stopped.` / `The factory is paused.` |
| 4 | ready notes or ready items | `{n} of your notes are ready to try.` / `{n} results are ready for you.` |
| 5 | needs | `One thing needs you.` / `{n} things need you.` |
| 6 | wrong | `Working, but {n} things went wrong.` |
| 7 | a stage is full | `Working, but {stage} is full.` |
| 8 | runs | `Working. Nothing needs you.` |
| 9 | else | `Nothing to do. Nothing needs you.` |

`sub` names the next true case of 4, 5, 6 that the headline does not name; else the page's `summary`.

- [ ] **Step 1: Write the failing tests** in the same file:
  - `the_headline_takes_the_first_true_case`: one page per row of the table; exact strings.
  - `old_status_never_counts_ready_work`: `Fresh::At { ms: 0, old_after_ms: 900_000 }`, `now = 900_001`, three ready notes: headline is `? Status is old. The last news is 15m old.`; at `now = 900_000` it is `3 of your notes are ready to try.`
  - `lists_stop_at_three_and_say_how_many_more`: 5 needs: `needs.len() == 3`, `needs_more == 2`. `needs_more` counts from `needs_total`, not from the sent list.
  - `at_most_two_open_rounds_show`: three open rounds: the two newest.
  - `went_wrong_is_never_silent`: with no wrong items, `brief_markdown` holds `## Went wrong\nnothing`.
  - `the_brief_keeps_the_order_and_the_length`: headings in the order round, `Needs you`, `Went wrong`, `Handled without you`, `Goals`; at `words = 150` at most 150 words; when it must cut, it cuts handled and goals first, and never a line of Went wrong without `and {n} more`.
- [ ] **Step 2: Run** `cargo test -p canvas-model works::calm`. Expected: does not compile (`calm` is missing).
- [ ] **Step 3: Implement** the functions above. Ages come from `canvas_common::paths::format_age` if `canvas-model` can see it, else from a private 6-line copy.
- [ ] **Step 4: Run** the same command. Expected: 6 passed.
- [ ] **Step 5: Commit.**

### Task 2: The space, its data and its empty states

**Files:**
- Create: `crates/canvas-core/src/works/{mod,data,demo}.rs`
- Modify: `crates/canvas-core/src/spaces.rs` (`Space` :29-83, `NavTarget` :87-106, `space_key` :386, `open_goto`, `nav_here`, `go`, `set_space`, `space_mouse`), `lib.rs`, `app.rs` (field beside `tasks` :532, `ServiceMsg::Works` beside `Reports` :2358, tick :2923), `ui.rs` (:55 `want_terms`, sidebar width :50-51, :98, :120-126, :905-925, :1233-1234), `events.rs` (:87-93, :179-183, :683-693), `dialogs.rs` (`Action`, `Modal`, `Hit`), `actions.rs` (:1004), `modals.rs` (:77, :199, :751), `ui_modals.rs` (help :28, :114, :124-130; :325), `gesture.rs` (:268-272), `input.rs` (:274-275, :644), `side.rs` (`RightDetail` stays as it is)
- Modify: `crates/canvas-gui/src/webpane.rs:408` (digits `0x31..=0x34`), `webpane/tests.rs:212`, `os/macos/webview.rs:452` (add `'4'`), `crates/canvas-gui/src/main.rs:163` and `crates/canvas-tui/src/lib.rs:125` (`CAP_WORKS`)
- Test: `spaces.rs` tests, `works/data.rs` tests

**Interfaces:**
- Produces:
  - `Space::Works`; `Space::ALL: [Space; 4]`; `NavTarget::Works { factory: String, screen: works::Screen, item: String }` (empty strings: none)
  - `works::Screen { Overview, Round, Needs, Goals, Loops, Rules, Outbox, Health }` with `ALL`, `name(&FactoryPage) -> String` (Round uses the factory's label), `key()`, `parse()`
  - `works::State { pub page: Option<WorksPage>, pub factory: String, pub screen: Screen, pub working: bool, pub selected: HashMap<Screen, String>, pub scroll: HashMap<Screen, usize>, pub tell: tell::Tell, .. }` as `App::works`
  - `data::on_works(app: &mut App, json: &str)`; `data::now(app: &App) -> u64` (service clock); `data::condition(app: &App) -> Condition`, `pub enum Condition { Waiting, OldService, NoFactory, Offline { since_ms: u64, stopped: bool }, Shown }`; `data::current(app: &App) -> Option<&FactoryPage>`; `State::freeze(&mut self, now_ms: u64)` for tests
  - The same entry points as `tasks/mod.rs`: `run, click, open, draw_side, draw_main, draw_dialog, dialog_key, dialog_mouse, dialog_text, on_key, on_mouse, on_text, scroll, tick, goto_items, current_target`. There is no `draw_info`.
  - `demo::{paint_app, todo_bot, digest}() -> FactoryPage`, `demo::page() -> WorksPage` (fixed times)

- [ ] **Step 1: Write the failing tests**
  - `spaces.rs`: extend `ctrl_digits_switch_spaces_and_alt_arrows_walk_the_history` with `4`; the tab texts at 200 columns are `[" ◫ Canvas ", " ✎ Notebook ", " ☑ Tasks ", " ◈ Factory "]` and at 150 compact; the Mac status holds `⌘4 Factory`; the help test expects `Ctrl+1…4` and includes `Space::Works`.
  - `the_factory_uses_the_whole_width`: with a box selected on the canvas, `layout.terms.width == 0`; with a tiled terminal it is over 0. At 80 columns `layout.sidebar.width == 20` and `layout.canvas.width == 56`; the user's `sidebar_width` preference is unchanged.
  - `ages_use_the_services_clock` (`data.rs`): a page with `sent_ms = 5_000_000` arrives at a client whose clock says 0: `now(app)` is at least `5_000_000` and less than `5_002_000`.
  - `conditions_say_what_is_wrong`: no page: `Waiting`, after 5 s `OldService`; empty list: `NoFactory`; `app.connected = false`: `Offline`.
  - `an_unknown_message_is_ignored`: `{"kind":"something-new"}` changes nothing.
  - `opening_the_space_starts_nothing`: walk all screens and lines with arrows and `Enter`: no `ClientMsg::Launch` and no `ClientMsg::Bus`.
- [ ] **Step 2: Run** `cargo test -p canvas-core --lib spaces works`. Expected: does not compile.
- [ ] **Step 3: Implement.** `draw_main` shows the texts of the table "States of the whole page" and, for `Shown`, the headline only. Status text: `… · Ctrl+3 Tasks · Ctrl+4 Factory · …` (it still ends in `? help` at 150 columns); the Works space shows its own hints (see the frame). Update the comments that count three spaces.
- [ ] **Step 4: Run** the same command: passes. Then `cargo test -p canvas-gui webpane`: passes.
- [ ] **Step 5: Record snapshots:** `UPDATE_SNAPSHOTS=1 cargo test -p canvas-core --test view_snapshots`. Expected diffs: only the toolbar and status rows. `canvas-spaces-chips` is 180 columns wide, and the GUI's tabs become compact there: change that test to 190.
- [ ] **Step 6: Commit.**

### Task 3: The page kit, the sidebar and the calm Overview

**Files:**
- Create: `crates/canvas-core/src/works/{rows,side,overview}.rs`, `crates/canvas-core/tests/works_snapshots.rs` (with `mod snapshot;` and a small `app()` and `check()` as in `view_snapshots.rs:36-49, 152-200`)

**Interfaces:**
- Produces (`rows.rs`):
  - `pub struct Rows { pub width: u16, .. }` with `new(width)`, `heading(&str, count: Option<u32>, link: Option<(&str, Action)>)`, `item(Item)`, `text(&str, Style)` (wraps), `gap()`, `rule()`, `into_lines()`
  - `pub struct Item { pub id: String, pub glyph: &'static str, pub tone: Tone, pub text: String, pub detail: String, pub right: String, pub buttons: Vec<Button>, pub open: Option<Action> }`
  - `pub struct Button { pub label: String, pub action: Action, pub primary: bool, pub off: Option<String> }` (`off`: why it cannot be used; a click says it in a notice)
  - `pub enum Tone { Plain, Dim, Needs, Wrong, Good }`
  - `pub fn columns(left: Rows, right: Rows, gap: u16) -> Rows`
  - `pub fn draw(app: &mut App, buf: &mut Buffer, area: Rect, rows: &Rows)`: clips, scrolls the selected item into view, registers `Hit::Works(..)`
  - `pub fn clean(text: &str) -> String` (`canvas_model::reports::clean_line` with 400 characters)
- Produces (`overview.rs`): `pub fn calm(app: &App, page: &FactoryPage, width: u16) -> Rows`

- [ ] **Step 1: Write the failing tests**
  - `hostile_text_stays_in_its_row` (`rows.rs`): titles `"a\r\nb\u{202e}c"`, 5,000 × `x`, `"中文"` × 200, at widths 20, 56 and 86: each drawn row is exactly the area's width, cells outside the area are untouched, no control character is in the buffer.
  - `a_button_is_never_cut`: three buttons at width 24 take three rows; each hit rectangle is as wide as its label.
  - `the_right_text_moves_down_when_the_title_gets_too_short`: width 56, title 40 cells, right text 20 cells: two rows.
  - `selection_survives_new_data`: the selected id stays when items come before it; when the item is gone, the next item is selected.
  - Snapshots at 120 x 40 and 80 x 24: `works-calm`, `works-calm-80`, `works-calm-empty`, `works-calm-empty-80`, `works-calm-old`, `works-calm-offline`, `works-no-factory`, `works-group-only` (each both modes).
- [ ] **Step 2: Run** `cargo test -p canvas-core works`. Expected: fails (missing modules, then "no snapshot yet").
- [ ] **Step 3: Implement.** `overview::calm` prints `works::calm::calm()` and decides no words itself. Old and offline draw all lists with `Tone::Dim` and turn off all buttons that act.
- [ ] **Step 4: Record and read** the 8 snapshots against the sketches. The words of every state must be there without colour.
- [ ] **Step 5: Commit.**

### Task 4: The working view

**Files:**
- Modify: `crates/canvas-core/src/works/overview.rs`, `works/mod.rs` (`V`, the two tabs), `works/demo.rs`

**Interfaces:**
- Produces: `pub fn working(app: &App, page: &FactoryPage, width: u16) -> Rows`; `pub fn stage_boxes(stages: &[StageView], width: u16) -> StageLayout`, `pub enum StageLayout { Boxes { per_row: usize, w: u16 }, Lines }`; `Action::View { working: bool }`.

- [ ] **Step 1: Write the failing tests**
  - `stages_wrap_and_then_become_lines`: 4 stages: width 86 gives 4 boxes in a row; 12 stages at 86 give rows of 4; width 56 gives `Lines`.
  - `a_full_stage_says_so_in_words`: the drawn text holds `◆ full`.
  - `each_waiting_line_has_a_reason`: a wait with an empty reason shows `no reason given`, in `Tone::Wrong`.
  - `view_opens_the_run_and_starts_nothing`: *view* on a run with a box navigates to `NavTarget::Node`; on a run with no box it opens a dialog with the run's facts. No `Launch`.
  - Snapshots `works-working` (120 x 40), `works-working-80`, `works-working-wide` (190 x 46).
- [ ] **Step 2: Run** `cargo test -p canvas-core works`. Expected: fails.
- [ ] **Step 3: Implement** after the sketch. The choice calm or working is this window's (`State::working`, false when the window opens). `[Pause new work]` sends `Op::Control` (Task 5's `send`); until Task 5 it is `off`.
- [ ] **Step 4: Run and read** the snapshots. **Step 5: Commit.**

### Task 5: Operations and "tell the factory"

**Files:**
- Create: `crates/canvas-core/src/works/tell.rs`
- Modify: `works/data.rs`, `works/mod.rs`, `works/overview.rs`

**Interfaces:**
- Produces:
  - `data::send(app: &mut App, op: works::Op) -> bool`: sends `ClientMsg::Bus` with `{"action":"works","request":"<uuid>","op":{…}}`; false and a notice when there is no connection
  - `State.pending: BTreeMap<String, Pending>`, `Pending { op: Op, at: Instant }`; `pub const WAIT: Duration = Duration::from_secs(10)`
  - `tell::Tell { pub input: TextInput, pub kind: TellKind, pub active: bool }`; `tell::{draw, key, text, submit}`

Kinds, in the order that `Tab` or a click on the kind changes them: `Do it now` (`TellKind::Live`), `Task`, `Question`, `Rule`. The first is the default. Nothing guesses the kind from the words.

- [ ] **Step 1: Write the failing tests**
  - `enter_sends_one_operation`: `/`, "Make the brush bigger", Enter: exactly one `Bus` message with `op.op == "tell"`, `kind == "live"`, the text and the factory id. The input is empty after the service's answer, not before.
  - `a_refusal_gives_the_text_back`: an answer with `ok: false` shows its message as an error and the text is in the input again.
  - `offline_keeps_the_text_and_sends_nothing`: with no connection Enter sends nothing, the text stays, and after a reconnect nothing goes out by itself.
  - `no_answer_is_said`: 10 s without an answer: "The service did not answer. Look at the page before you send it again."
  - `letters_in_the_input_are_text`: `n`, `v`, `g`, `1` in the active input are typed and run no command.
  - `a_paste_of_many_lines_becomes_one_line`; at most 2,000 characters, and the count shows from 1,800.
- [ ] **Step 2: Run** `cargo test -p canvas-core works`. Expected: fails.
- [ ] **Step 3: Implement.** A line whose operation is pending shows `sending…` in place of its buttons, so a double click cannot send twice.
- [ ] **Step 4: Run.** Passes. **Step 5: Commit.**

### Task 6: Needs you

**Files:**
- Create: `crates/canvas-core/src/works/needs.rs`; Modify: `works/mod.rs`, `works/forms.rs` (created here: `Dialog::{Confirm, Comment, Note, NewRound, Connect, Info}`)

**Interfaces:**
- Produces: `needs::rows(app, page, width) -> Rows`; `needs::answer(app: &mut App, need: &NeedView, choice: u8)`; `Action::{Answer { need: String, choice: u8 }, AskBack(String), Reopen(String), NextNeed}`.

What each kind offers:

| `NeedKind` | Word | Buttons | Sends |
|---|---|---|---|
| `Decide` | DECIDE | the choices, 1 to 4 | `Op::Answer` |
| `Approve` | APPROVE | the choices; *Show the difference* for a changed file | `Op::Answer` |
| `Do` | DO | *Done*, *Not now* | `Op::Answer` |
| `Proposal` | IDEA | *Accept*, *Decline* | the existing `TodoOp`, through `tasks::apply` |
| `Review` | REVIEW | *Good*, *Not right* | plan 1's verdict `TodoOp` |
| `Message` | MESSAGE | *View* | nothing: opens the session |
| `Loop` | LOOP | *Run now*, *Open* | `Op::Loop` |

- [ ] **Step 1: Write the failing tests**
  - `digits_answer_only_on_this_screen`: `2` on Needs you sends choice 1 (zero-based) of the selected ask; on Overview, Goals and Loops `2` sends nothing.
  - `what_cannot_be_undone_asks_first`: `undo: false`: `1` opens a dialog with Cancel selected, and nothing is sent before Enter on *Answer*.
  - `an_answer_carries_the_revision_it_was_given_to`: `Op::Answer.rev` is the revision on screen; when a page with a new revision came in the last 700 ms, the key does nothing and the notice says "The question changed. Read it again."
  - `the_recommendation_is_marked_not_selected`: the text has `★ recommended`; the first Enter opens the line and does not answer.
  - `an_ask_from_an_agent_cannot_hide_its_source`: "Asked by" comes from `NeedView.by`, also when the title says other things.
  - `n_walks_all_things_that_need_you`, over all factories, and says "Nothing needs you." at the end.
  - Snapshots `works-needs`, `works-needs-80`, `works-needs-empty`.
- [ ] **Step 2: Run.** Expected: fails. **Step 3: Implement.** The optional note is part of `Op::Answer`. *Ask back* opens the comment dialog and sends `Op::AskBack`; the ask stays open.
- [ ] **Step 4: Run and read.** **Step 5: Commit.**

### Task 7: Round and "ready for you"

**Files:**
- Create: `crates/canvas-core/src/works/round.rs`; Modify: `works/forms.rs`, `works/mod.rs`, `crates/canvas-core/src/files.rs` (`drop_files` :21: a file dropped while the note dialog is open goes to its picture field; `on_uploaded` :99 the same)

**Interfaces:**
- Consumes: `files::upload_file` for a remote service.
- Produces: `round::rows(app, page, width) -> Rows`; `forms::NoteForm { round: String, words: TextInput, picture: TextInput, build: TextInput, focus: usize, error: Option<String> }`; `Action::{StartRound, AddNote(String), EndRound(String), Good(String), NotRight(String), Undo(String)}`.

- [ ] **Step 1: Write the failing tests**
  - `every_state_of_a_note_has_a_glyph_and_a_word`: received `·`, question `◆`, in work `◐`, ready `▷`, accepted `✓`, not right `✗`; each is one cell wide.
  - `not_right_needs_words`: `B` opens the comment dialog; Enter with no text keeps it open with "Say what is not right."
  - `a_note_keeps_the_words_as_typed`: quotes, `--flags` and other scripts arrive unchanged in `Op::RoundNote`.
  - `the_build_is_remembered_in_a_round`: the second note starts with the build of the first.
  - `the_end_of_a_round_says_what_happens`: the dialog names the number of notes with no verdict: "3 notes have no verdict. They become normal requests."
  - `undo_is_there_only_when_it_is_possible`: a handled item with `undo: false` has *Log*.
  - Snapshots `works-round`, `works-round-80`, `works-round-none` ("No round is open." and `[Start a round]`), `works-note-dialog`.
- [ ] **Step 2: Run.** Fails. **Step 3: Implement.** With two open rounds both show, the newest first. Items that are ready but are in no round are under "READY FOR YOU" on Overview and on Needs you.
- [ ] **Step 4: Run and read.** **Step 5: Commit.**

### Task 8: Goals and Loops

**Files:**
- Create: `crates/canvas-core/src/works/{goals,loops}.rs`

**Interfaces:**
- Produces: `goals::rows`, `loops::rows` (as above); `loops::strip(history: &[RunResult], cells: usize) -> String`; `loops::spark(numbers: &[f64], cells: usize) -> String` (`▁` to `▇`); `Action::{Loop { id: String, act: LoopAct }, LoopFeedback(String), NewGoal, OpenGoal(String), OpenLoop(String), GoTasks(String)}`.

- [ ] **Step 1: Write the failing tests**
  - `loop_states_have_their_glyph_and_word`: the six pairs of *Global Constraints*.
  - `spark_handles_flat_empty_and_broken_numbers`: `[]` gives an empty string, `[5.0; 9]` nine equal marks, NaN and infinity are left out, 200 numbers in 20 cells give 20 marks and the last mark is the last number.
  - `a_goal_shows_proof_not_a_count_of_todos`: "2 of 5 proven" comes from `done_when`; a goal with no lines says "\"Done when\" is not written yet".
  - `up_one_level_asks_first` and is never offered at level 3; there is no button for down.
  - `new_goal_is_a_goal_from_a_person`: it sends plan 1's `TodoOp::Add` with level goal; at the limit of goals the dialog says "You have 7 goals. Close or rest one first."
  - `links_go_to_tasks_and_back`: *open in Tasks* navigates to `Space::Tasks`; Alt+, returns to the same screen and line.
  - Snapshots `works-goals`, `works-goals-80`, `works-loops`, `works-loops-80`, `works-loops-none`.
- [ ] **Step 2: Run.** Fails. **Step 3: Implement.** *Run now*, *Pause*, *Resume*, *Keep it* send `Op::Loop`. *Retire* asks first. A loop of a watched factory has only the controls that `LoopView.can` lists.
- [ ] **Step 4: Run and read.** **Step 5: Commit.**

### Task 9: Rules & skills, Outbox, Health, Add a factory

**Files:**
- Create: `crates/canvas-core/src/works/{rules,outbox,health}.rs`; Modify: `works/forms.rs`, `works/side.rs`

**Interfaces:**
- Consumes: `App::reports` (`ReportsState`, Task 14 adds `filed()` and `archived()`; until then Outbox shows the inbox part), the skills listing that `slash.rs:session_skills` reads.
- Produces: `rules::rows`, `outbox::rows`, `health::rows`; `forms::Connect` for `WorksPage.unconnected`.

- [ ] **Step 1: Write the failing tests**
  - `a_rule_opens_its_file_in_the_notebook`: `NavTarget::Note(path)`; the page itself never edits a rules file. `[+ Rule]` opens the tell line with the kind Rule.
  - `the_outbox_never_copies_the_inbox`: its reports are the same ids as `App::reports`, filtered by factory; opening one opens the existing viewer.
  - `health_names_the_broken_link`: a Keeper with `LinkState::Bad`: the chain line has `!`, the sentence is "The Keeper does not answer. The service starts it again.", and links after it show `?`.
  - `stop_now_says_what_it_does`: the dialog has the number of running agents and Cancel selected; text: "3 agents stop now. Their work goes back to the queue."
  - `connecting_shows_all_that_may_run`: the dialog lists every program, argument, folder and control of `Unconnected`, scrolls when it is long, and *Approve* is off until the last line was on screen. It sends `Op::Connect { group, fingerprint }`.
  - `a_watched_factory_has_only_its_own_controls`: no *Pause*, no *Stop now*, but the labels of `FactoryPage.controls`.
  - Snapshots `works-rules`, `works-outbox`, `works-health`, `works-health-80`, `works-connect-dialog`.
- [ ] **Step 2: Run.** Fails. **Step 3: Implement.** The budget meter always has its number in text.
- [ ] **Step 4: Run and read.** **Step 5: Commit.**

### Task 10: Tiles in cells

**Files:**
- Create: `crates/canvas-model/src/works/tiles.rs`, `crates/canvas-core/src/works/tiles.rs`

**Interfaces:**
- Produces:
  - `pub fn body(kind: TileKind, name: &str, bytes: &[u8]) -> Result<TileBody, String>` (`name` tells CSV from JSON); `pub const MAX_TILE_BYTES: u64 = 1 << 20;`
  - Limits: 200 numbers (the last ones), 50 rows, 8 columns, 80 characters a cell, 50 list lines, 4,000 characters of text, 12 pictures
  - `works::tiles::{rows(app, page, view: TileView, width) -> Rows, draw_tile}`

Data formats (the skill and the README give the same table):

| Tile | Data |
|---|---|
| number | `{"value": 25.4, "unit": "ms", "limit": 28, "text": "…"}` |
| graph | CSV, the last column that is a number; or `{"values": […], "unit", "limit"}` |
| table | CSV with a header line; or a list of objects |
| list | one line each; or `[{"state": "ok|late|bad|open", "text", "right"}]` |
| progress | `{"done": 3, "of": 5, "text"}` |
| text | Markdown |
| gallery | `[{"path", "title"}]`, paths relative to the group folder |
| compare | `{"before": {"path" or "text"}, "after": {…}}` |
| answers | `{"ask": "<ask id>"}`: shows that ask of this factory |
| html | an HTML file (Task 11) |

- [ ] **Step 1: Write the failing tests**
  - `bad_data_is_an_error_in_the_tile`: an empty file, half a JSON, a CSV with only text for a graph, non-UTF-8, more than 1 MiB: each gives an `Err` that names the problem. The page shows `! frame.csv: …` in that tile; other tiles stay.
  - `limits_keep_the_newest`: 10,000 CSV lines give the last 200 numbers.
  - `a_tile_cannot_stand_in_for_the_page`: a tile with the title "NEEDS YOU 3" is drawn below Needs you, with a frame, its title in quotes and "from this factory"; on the calm view it is not drawn unless `pinned`.
  - `an_answers_tile_shows_the_ask_of_the_store`: words come from the ask, not from the file; an unknown id or an ask of another factory shows "This question is not open."
  - `only_a_person_pins`: *Show on the calm view* sends `Op::PinTile`; at most 2 tiles are pinned, and they stand last on the calm view.
  - Snapshot `works-tiles` with all kinds, at 120 x 60 and 80 x 60.
- [ ] **Step 2: Run** `cargo test -p canvas-model works::tiles` and `cargo test -p canvas-core works`. Fails.
- [ ] **Step 3: Implement** with a CSV reader for quotes and `,` or `;` (about 40 lines; no new crate).
- [ ] **Step 4: Run and read.** **Step 5: Commit.**

### Task 11: The HTML tile

**Files:**
- Modify: `crates/canvas-core/src/works/tiles.rs`; `crates/canvas-core/src/view.rs` (`HtmlOrigin::Tile`, `HtmlPane::link` :454); `crates/canvas-core/src/reports.rs` (`ReportAction::TileLink`, "Open this link from a tile?"); `crates/canvas-gui/src/shell.rs` (:1549 `tree["spaces"]`: add `works: { factory, screen, working, selected, scroll }`)

**Interfaces:**
- Consumes: `Request::ReadBytes { path, max_bytes }` (exists; works remotely), `report_html::safe_document`, `richtext::html`.
- Produces: `State.documents: HashMap<String, Document>` with `Document { rev: String, text: Vec<Line>, page: Arc<String> }`; the pane id is `works/<factory>/<tile>/<rev>`.

One web pane exists for a window (`View::html` is an `Option`). So one tile at a time has it: the selected tile that has a page, else none. All other HTML tiles show their text and "Enter shows the page". The pane is published only when its whole rectangle is on screen, no dialog is open and `reports.web` is not `Failed`; else the cells show the text. Gallery and compare tiles build a small page with `data:` pictures (at most 6, 2 MB in all) the same way.

- [ ] **Step 1: Write the failing tests**
  - `the_page_is_the_safe_document`: a tile with `<script>`, `onclick`, an `https` picture and a form: the pane is `HtmlSource::Document`, it holds `script-src 'none'` and none of the four.
  - `the_pane_stays_inside_the_tile`: for every scroll position the pane's rectangle is inside the tile's inner area, or there is no pane.
  - `a_dialog_and_the_tell_line_hide_nothing`: with a dialog there is no pane; the pane never overlaps the last two rows.
  - `the_tui_shows_the_text`: `RenderMode::Cells` gives no pane and the words of the page.
  - `new_data_makes_a_new_page`: a changed `rev` reads the file again; the same `rev` does not (one backend call for ten frames).
  - `links_ask_first`: a web link opens the confirm dialog with the tile's words.
- [ ] **Step 2: Run** `cargo test -p canvas-core works view`. Fails.
- [ ] **Step 3: Implement.** Read in the background (`App::in_background`), never on the UI thread. No change in `webview.rs`: a `Document` already goes to the view without scripts (`os/windows/webview.rs:404`).
- [ ] **Step 4: Run.** Passes. **Step 5: Commit.**

### Task 12: The service makes and sends the page

**Files:**
- Create: `crates/canvas-agents/src/service/works_page.rs`
- Modify: `crates/canvas-agents/src/service/mod.rs` (module, thread start, `client_connected` :922)

**Interfaces:**
- Consumes: `service::works::page_inputs(shared: &Shared, now: u64) -> Vec<PageInput>` (plan 2; plan 0 has a stub that gives an empty list).
- Produces: `pub fn project(input: &PageInput, now: u64) -> FactoryPage` (pure); `pub(super) fn run(shared: Arc<Shared>)`; `pub(super) fn message(shared: &Shared) -> ServiceMsg`; `pub(super) fn wake(shared: &Shared)` (plan 2 calls it after a change).

Rules: at most one message in 500 ms. A change only in a time field (`seen_ms`, `Fresh::At.ms`) goes out at most once a minute. Nothing goes out when nothing changed. Lists are cut to the limits in *Needs from plan 0* with their total beside them. The JSON has at most 512 KiB; past that, tile bodies go first, then `handled`, then `runs`, each with its total. Tile files are read only when size or time changed; a path that leaves the group folder (also through a link) is an error in that tile.

- [ ] **Step 1: Write the failing tests**
  - `five_thousand_runs_stay_a_small_page`: 5,000 runs and 2,000 steps: 50 runs, `runs_total == 5_000`, JSON under 512 KiB, `project` under 50 ms in a debug build.
  - `needs_you_has_no_copies`: an ask that is also a waiting proposal shows once; the order is asks, approvals, reviews, proposals, messages, loops, then the oldest first.
  - `bad_news_is_never_cut_in_silence`: 80 wrong items: 20 are sent and `wrong_total == 80`.
  - `a_group_without_a_file_has_a_page`: sessions, passive agents and automations give runs, loops and `PageSource::Group`; no stages, no controls.
  - `an_old_status_file_is_passed_on_with_its_time`, not repaired: `Fresh::At { ms }` is the `at` of the file. A file from the future is unknown; plan 2's `watched::view` decides that, once, for all.
  - `a_tile_outside_the_group_folder_is_refused`: `../x.csv`, an absolute path and (Unix) a link.
  - `only_changes_are_sent`: 20 wakes with equal inputs give 1 message.
- [ ] **Step 2: Run** `cargo test -p canvas-agents works_page`. Fails. **Step 3: Implement**, with the loop of `service/inbox.rs:run` as the pattern: copy under the lock, project outside it.
- [ ] **Step 4: Run.** Passes. **Step 5:** Add to `tests/backend_contract.rs` the test `the_factory_page_reaches_only_clients_that_show_it` (pattern: `the_inbox_reaches_clients_that_show_it…` :294): a client with `CAP_WORKS` gets a page with a group folder's `factory.yaml` as `unconnected`; one without the bit gets none and stays connected. **Step 6: Commit.**

### Task 13: Which reports reach the inbox

**Files:**
- Create: `crates/canvas-model/src/reports_route.rs`
- Modify: `crates/canvas-model/src/reports.rs` (`Submission`, `Report`, `Snapshot`), `crates/canvas-agents/src/reports.rs` (`State`, `ingest` :225, `retain` :381, `stored_report` :407), `crates/canvas-agents/src/service/inbox.rs`, `service/push.rs:165` (its caller gives only inbox reports)

**Interfaces:**
- Produces:
  - `Submission` and `Report` get, all `#[serde(default, skip_serializing_if = "String::is_empty")]`: `factory`, `goal`, `loop_id`, `round`, `asked` (a request id). `Report` also gets `filed: bool` and `archived_ms: u64` (skipped when false or 0). `Snapshot` gets `rules: BTreeMap<String, Wish>`.
  - `pub enum Wish { Less, Always }`; `pub enum Place { Inbox(Why), Filed }`; `pub enum Why { Brief, Asked, Alert, Always, Outside }`
  - `pub fn place(report: &Report, asked_by_a_person: bool, wish: Option<Wish>) -> Place`; `pub fn wish_key(report: &Report) -> String` (`loop:`, `goal:`, `round:`, else `source:`); `pub fn alert_thread(report: &Report) -> String`
  - `reports::Store::ingest(&mut self, routing: &Routing, ctx: &Context, now: u64)`, `pub struct Context { pub factories: BTreeMap<String, String>, pub goals: BTreeMap<String, String>, pub asked: BTreeSet<String> }` (group to factory; session to goal; requests of persons)
  - Bus action `{"action":"reports","op":"wish","key":…,"wish":"less"|"always"|null}`

Rules:
- They apply only to a report from a connected factory. All other reports stay as today (`Why::Outside`), so passive agents and scheduled tasks do not lose their inbox.
- A filed report is stored as read. So an older client shows it as read, and no phone gets a message.
- Equal alerts (same factory, kind and title, with digits taken as equal) get one `thread`, `alert:<8 hex>`; earlier ones of it become read. The inbox already shows a thread as one row with its count (`ReportsState::threads`). A thread that was read becomes unread again at most once in 24 hours.
- `Less` files the report. On an alert it only makes the 24 hours 7 days: an alert is never hidden, and it stays under Went wrong.
- An inbox report of a factory that is unread for 7 days gets `archived_ms`. Nothing is deleted; `retain` keeps filed and archived reports up to 500 beside the 500 read ones.
- An ask is not a report: the inbox shows it from the page summary (Task 14), so there is one copy.

- [ ] **Step 1: Write the failing tests**
  - `only_four_things_reach_the_inbox`: a table of brief, asked, alert and plain report, with and without a wish.
  - `asked_is_checked`: `--asked` with a request that a person did not make is filed, and the answer to the command says so.
  - `twenty_nine_equal_alerts_are_one_row`: "Disk 97 % full" to "Disk 99 % full": one thread, 29 ids, one unread.
  - `less_never_hides_an_alert`.
  - `seven_days_unread_goes_to_the_archive`: at 7 days minus 1 ms it is unread; at 7 days archived; a report from outside a factory stays unread.
  - `reports_outside_a_factory_are_as_before`: the existing tests of `reports.rs` pass unchanged except the new argument.
  - `an_old_meta_json_loads`, and a report without the new fields writes the same JSON as before.
- [ ] **Step 2: Run** `cargo test -p canvas-model reports_route` and `cargo test -p canvas-agents reports`. Fails. **Step 3: Implement.** **Step 4: Run.** Passes. **Step 5: Commit.**

### Task 14: The inbox view, and `--goal`, `--loop`, `--round`

**Files:**
- Modify: `crates/canvas-core/src/reports.rs` (`threads` leaves out filed and archived; new `filed(factory)`, `archived(factory)`; `ReportAction::Wish { key, wish }`; `report_buttons`), `crates/canvas-core/src/side.rs` (`report_rows` :572: a NEEDS YOU part, `ItemRef::Need(String)`), `works/outbox.rs`
- Modify: `crates/canvas-agents/src/reports.rs` (`PublishArgs`, `Identity` :553-567), `crates/canvas-agents/src/notes_cli.rs` (`new_note` :245), `src/main.rs` (:682-698, usage :197-222), `crates/canvas-agents/src/cli.rs` (`REPORTS_SKILL` :469), `notes_cli::SKILL`

**Interfaces:**
- Produces: `report publish … [--goal ID] [--loop ID] [--round ID] [--asked REQUEST]`; `note new … [--goal ID] [--loop ID] [--round ID]` (front matter `goal`, `loop`, `round` through `NewNote.extra`); `Identity` gets `factory`, `step`, `loop_id`, `round` from `ATELIER_WORKS`, `ATELIER_STEP`, `ATELIER_LOOP`, `ATELIER_ROUND`.

- [ ] **Step 1: Write the failing tests**
  - `an_agent_on_a_step_gets_its_goal`: a session that claimed a step under a goal publishes with no option: the stored report has that goal; `--goal` wins; the same for `note new`.
  - `a_wrong_goal_is_refused`: "--goal PA-99: there is no goal with this id" and exit code not 0.
  - `asks_show_once_in_the_inbox`: a page with one ask: a row `◆` under NEEDS YOU; Enter goes to that ask in the Factory space; it does not count twice on the activity bar.
  - `less_and_always_are_in_the_viewer`: labels *Less of this* and *Always show this*; a chosen one reads *Stop: less of this*; an alert's label is *Less often*.
  - Snapshot `reports-inbox-factory` in `works_snapshots.rs`; the existing `reports-inbox` does not change.
- [ ] **Step 2: Run** `cargo test -p canvas-core reports works` and `cargo test -p canvas-agents reports notes_cli`. Fails. **Step 3: Implement.** **Step 4: Run.** Passes. **Step 5: Commit.**

### Task 15: `atelier ask`

**Files:**
- Create: `crates/canvas-agents/src/asks_cli.rs`; Modify: `crates/canvas-agents/src/lib.rs`, `src/main.rs` (one arm `["ask", words @ ..]`, usage)

**Interfaces:**
- Consumes: `prs_cli::ask(home, works::ASK_REQUEST, data)`, `works::NewAsk::validate`.
- Produces: `pub fn run(home: &Path, words: &[&str], options: &[(String, String)], flags: &[String]) -> Result<()>`; `pub fn execute(.., caller: &Caller) -> Result<String>`.

```text
atelier ask TITLE --why TEXT [--kind decide|approve|do] [--choice TEXT]… [--recommend N]
            --no-answer TEXT [--no-undo] [--goal ID] [--step ID] [--round ID]
atelier ask list [--format json]     atelier ask show ID     atelier ask withdraw ID
```

- [ ] **Step 1: Write the failing tests**
  - `a_question_is_checked_before_it_goes_out`: no `--why`; no `--no-answer`; `decide` with 1 or 5 choices; `--recommend 3` of 2: each error names the option and gives a correct example.
  - `defaults_by_kind`: `approve` gets Approve and Decline; `do` gets Done and Not now.
  - `it_posts_one_request`: in a temporary home without a service there is one inbox event of kind `works::ASK_REQUEST` with the session as `source`; the text says that it waits for the service.
  - `there_is_no_command_to_answer`: `ask answer X 1` fails with "Only a person answers, on the Factory page."
- [ ] **Step 2: Run** `cargo test -p canvas-agents asks_cli`. Fails. **Step 3: Implement**; `--no-undo` goes into the flag list of `main.rs:367`. **Step 4: Run.** Passes. **Step 5: Commit.**

### Task 16: `atelier factory check` and `atelier factory preview`

**Files:**
- Create: `crates/canvas-agents/src/works_check.rs`, `src/factory_preview.rs`; Modify: `src/main.rs` (arms before the `["factory", ..]` arm of plan 2's `works/cli.rs`, usage)

**Interfaces:**
- Consumes: `works::keeper::file::parse(text: &str) -> Parsed` and `works::keeper::watched` (plan 2, Tasks 1 and 3), `works_page::project`, `canvas_model::works::tiles::body`, `canvas_core::ui::render`.
- Produces:
  - `atelier factory check [DIR] [--format json]`: exit 0 with no error (warnings are allowed), else 1. One line for each problem: `error  factory.yaml:14  loops.links.why: write why this loop exists`
  - `atelier factory preview [DIR] [--screen S] [--working] [--size 120x40]`: prints the page as text
  - `pub fn check(dir: &Path) -> Vec<Finding>` (`Finding` of plan 0); `pub fn page_of(dir: &Path, now: u64) -> Result<FactoryPage>`

`DIR` is the group folder; default: the folder of this session's group, else the current folder. `check` also looks at what the file names: prompts, rules and data files exist and stay in the folder; tile data can be read; a `status` file parses and is not old. `preview` uses the file, the status and the tiles, says "Preview: no live data" in its first line, and needs no service.

- [ ] **Step 1: Write the failing tests**
  - `the_three_test_factories_are_clean`: folders written by the test for the three invented factories: no problem.
  - `each_problem_has_a_line_and_a_way_out`: unknown key (warning), `limit: many`, a loop without `why`, a missing prompt, a `../` path, a broken CSV.
  - `check_and_preview_start_and_write_nothing`: an agent program in the file that would write a marker file: no marker; the folder is byte for byte the same.
  - `preview_shows_a_tile` (program test in `src/factory_preview.rs`): the text holds the tile's title and its last number, at 120 and 80 columns; no line is wider than the size.
- [ ] **Step 2: Run** `cargo test -p canvas-agents works_check` and `cargo test -p atelier --bin atelier factory_preview`. Fails.
- [ ] **Step 3: Implement.** The preview makes an `App` with `Conn::detached` and `rpc::Offline`, as `view_snapshots.rs:36` does, and prints the cells of `layout.canvas`. HTML tiles print their text.
- [ ] **Step 4: Run.** Passes. **Step 5: Commit.**

### Task 17: The skill `canvas-factory`

**Files:**
- Create: `crates/canvas-agents/src/works_skill.rs` (`pub const SKILL: &str`)
- Modify: `crates/canvas-agents/src/cli.rs` (`write_plugin` :248-260, the array grows by one; `CLAUDE_PLUGIN` and `plugin.json` to the version that plan 0 sets; test `effects_are_checked_and_posted_for_the_service` :826-880; `EVENTS_SKILL` points to it)

The skills of the plugin are constants in this crate; the service writes them to `<home>/plugin/skills/<name>/SKILL.md`.

The skill has, in this order: when to use it; look first (`atelier factory check`, `preview`); the file with one small example (the digest of the spec); the table of tiles and data from Task 10; loops and why each needs `why`; asks (`atelier ask`, when to ask and when to work on, the three lanes); reports (four things reach the owner; use `--goal`, `--loop`, `--round`); what an agent can never do (answer, approve a program, pin a tile, give a verdict, change the lane of money, publishing, deletion, rights and rules). Under 200 lines.

- [ ] **Step 1: Write the failing test:** in the existing plugin test: the file starts with `---\nname: canvas-factory`, its description has "Use when" and no double quote and no `: `, and the text holds `atelier factory check`, `atelier factory preview`, `atelier ask`, `why`, and all ten tile names.
- [ ] **Step 2: Write** `the_example_in_the_skill_is_valid`: the YAML block of the skill goes through `works::keeper::file::parse` with no finding.
- [ ] **Step 3: Run** `cargo test -p canvas-agents plugin skill effects_are`. Fails. **Step 4: Implement. Step 5: Run.** Passes. **Step 6: Commit.**

### Task 18: End to end, and the documents

**Files:**
- Create: `src/selftest_works.rs`, `src/parity_works.rs`
- Modify: `src/selftest.rs` (module beside :1494, one call), `src/parity.rs` (`main_rows`, `late_rows` :2218), `src/golden.rs` (after `tasks-board` :716), README (*Features*, *Controls*, *Commands*), `docs/DEVELOPMENT.md`, `docs/GUI.md`, `docs/PARITY.md`, `docs/NOTEBOOK-TASKS.md` (spaces), `docs/BACKEND.md` (*The factory page on the wire*, *Reports inbox*), `docs/AGENT-PROVIDERS.md` (skill list)

- [ ] **Step 1: Self-test step** "the Factory space: Ctrl+4, calm and working view, an answer, tell the factory, back" on the demo canvas, written against `Ui` only. It counts `launched ` lines before and after: equal.
- [ ] **Step 2: Parity rows** (plan 6 gives the final numbers; until then 65, 65b, 65c):
  - 65 `factory_page_calm_and_working`: three test factories in the sandbox's folders; every screen shows its heading; a click, arrows and links start nothing.
  - 65b, GUI only, `factory_html_tile_locked_down`: as row 41b: a page with a script, an `onerror` and a remote picture; the title stays unchanged, no request leaves, a dialog hides the pane.
  - 65c `remote_factory_page`: `--remote loopback`: the page, an HTML tile and one answer go through the service.
- [ ] **Step 3: Golden** `factory-calm` and `factory-working` from the demo page (fixed times through `freeze`). Look at each PNG before you accept it; also look at it in grey.
- [ ] **Step 4: Documents.** The count of self-test steps goes up by one where the documents give it.
- [ ] **Step 5: Run** the list "Verify before you commit" of `AGENTS.md`, GUI suites one at a time. Expected: all pass.
- [ ] **Step 6: Commit.**

## Needs from plan 0

Module `canvas_model::works` with `pub mod page; pub mod ops; pub mod calm; pub mod tiles;` (the last two may start empty). Shared enums that plan 2 also names (`Lane`, `LoopState`, `LoopKind`, `LoopResult`, `BudgetMode`, `Finding`, `RunState`) exist once.

**Serde rules for all types below.** `derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)`; `#[serde(default)]` on each struct; empty texts, empty lists, `None`, 0 and false are skipped when written. Enums are `snake_case`, and each has a last variant `#[serde(other)] Unknown` as its default, so a new word from a newer service does not lose the page. `Unknown` draws as `?`. Times are Unix milliseconds of the service.

### `works::page`

```rust
pub struct WorksPage {
    pub sent_ms: u64,                    // service clock; not part of "did it change"
    pub factories: Vec<FactoryPage>,     // at most 50, by name
    pub unconnected: Vec<Unconnected>,   // factory.yaml found, not approved, or changed
}
pub struct Unconnected { pub group: String, pub name: String, pub path: String, pub fingerprint: String,
    pub parts: Vec<String>,              // readable: programs, arguments, folders, controls
    pub difference: Vec<String>, pub findings: Vec<Finding> }

pub struct FactoryPage {
    pub id: String,                      // stable: plan 2's <key>, or the group id
    pub group: String, pub name: String, pub source: PageSource, pub round_label: String,
    pub folder: String,                  // for ReadBytes and Notebook links
    pub state: RunState, pub summary: String, pub fresh: Fresh,
    pub rounds: Vec<RoundView>,          // open only, newest first, at most 2
    pub ready: Vec<ReadyView>, pub ready_total: u32,       // not in a round; 20
    pub needs: Vec<NeedView>, pub needs_total: u32,        // 50
    pub answered: Vec<AnsweredView>,                       // today, 20
    pub wrong: Vec<WrongView>, pub wrong_total: u32,       // 20
    pub handled: Vec<HandledView>, pub handled_total: u32, // since the last brief, 50
    pub check: Vec<HandledView>,                           // weekly check, 2
    pub requests: Vec<RequestView>, pub requests_total: u32, // 50
    pub goals: Vec<GoalView>, pub goals_limit: u32,
    pub stages: Vec<StageView>,                            // 12
    pub runs: Vec<RunView>, pub runs_total: u32,           // 50
    pub failed: Vec<RunView>, pub failed_total: u32,       // 20
    pub waits: Vec<WaitView>, pub waits_total: u32,        // 50
    pub loops: Vec<LoopView>,                              // 100
    pub rules: Vec<RuleView>, pub rules_file: String,      // 100
    pub tiles: Vec<TileView>,                              // 24
    pub controls: Vec<ControlView>, pub health: HealthView,
    pub findings: Vec<Finding>,          // of the factory file
}
pub enum PageSource { Engine, Watched, Group, Unknown }
pub enum RunState { Running, Idle, Paused, Stopped, Failed, Unknown }
#[serde(tag = "from")]
pub enum Fresh { #[default] Live, At { ms: u64, old_after_ms: u64 } }   // no `Unknown`

pub struct RoundView { pub id: String, pub title: String, pub started_ms: u64, pub build: String, pub notes: Vec<NoteView>, pub total: u32 }
pub struct NoteView { pub id: String, pub todo: String, pub rev: u64, pub words: String, pub state: NoteState,
    pub try_it: String, pub stage: String, pub need: String /* id of its ask */, pub picture: String, pub build: String }
pub enum NoteState { Received, Question, InWork, Ready, Accepted, NotRight, Unknown }
pub struct ReadyView { pub id: String, pub rev: u64, pub title: String, pub try_it: String, pub goal: String, pub undo: bool }
pub struct NeedView { pub id: String, pub rev: u64, pub kind: NeedKind, pub title: String, pub reason: String,
    pub choices: Vec<String>, pub recommended: Option<u8> /* from 0 */, pub no_answer: String, pub undo: bool,
    pub by: String /* set by the service */, pub at_ms: u64, pub goal: String, pub todo: String, pub node: String,
    pub round: String, pub holds_up: u32, pub difference: Vec<String> }
pub enum NeedKind { Decide, Approve, Do, Proposal, Review, Message, Loop, Unknown }
pub struct AnsweredView { pub id: String, pub title: String, pub answer: String, pub at_ms: u64, pub undo: bool }
pub struct WrongView { pub id: String, pub text: String, pub right: String, pub at_ms: u64, pub target: PageTarget }
#[serde(tag = "to")]
pub enum PageTarget { #[default] None, Loop { id: String }, Run { id: String }, Report { id: String }, Todo { id: String }, Health, #[serde(other)] Unknown }
pub struct HandledView { pub id: String, pub text: String, pub proof: String, pub at_ms: u64, pub undo: bool, pub log: String /* a note path */ }
pub struct RequestView { pub id: String, pub title: String, pub words: String, pub state: NoteState, pub stage: String, pub done: u8, pub of: u8, pub at_ms: u64 }
pub struct GoalView { pub id: String, pub title: String, pub text: String, pub rests: bool, pub done_when: Vec<DoneLine>,
    pub open: u32, pub in_work: u32, pub ready: u32, pub steps: u32, pub steps_in_work: u32, pub steps_blocked: u32, pub runs: Vec<String>, pub loops: Vec<String> }
pub struct DoneLine { pub text: String, pub state: DoneState, pub proof: String }   // plan 1's DoneState { Open, Partly, Proven }
pub struct StageView { pub id: String, pub name: String, pub running: u32, pub limit: u32, pub waiting: u32, pub failed: u32, pub today: u32, pub full: bool }
pub struct RunView { pub id: String, pub title: String, pub stage: String, pub agent: String, pub since_ms: u64, pub seen_ms: u64,
    pub node: String, pub todo: String, pub goal: String, pub tries: u8, pub of: u8, pub error: String }
pub struct WaitView { pub id: String, pub title: String, pub why: String, pub since_ms: u64 }
pub struct LoopView { pub id: String, pub name: String, pub kind: LoopKind, pub state: LoopState, pub late_ms: u64, pub missed: u32,
    pub schedule: String, pub why: String, pub last_ms: u64, pub next_ms: u64, pub grace_ms: u64, pub freedom: u8 /* 0: not known */,
    pub history: Vec<LoopResult> /* 30, oldest first */, pub numbers: Vec<f64> /* 60 */, pub unit: String, pub limit: Option<f64>,
    pub last: String, pub report: String, pub goal: String, pub keep_it: bool, pub can: Vec<LoopAct> }
pub struct RuleView { pub text: String, pub path: String, pub heading: String, pub since_ms: u64 }
pub struct TileView { pub id: String, pub title: String, pub kind: TileKind, pub source: String /* file name */, pub path: String,
    pub at_ms: u64, pub rev: String /* size and time of the file */, pub pinned: bool, pub body: TileBody, pub error: String }
pub enum TileKind { Number, Graph, Table, List, Progress, Text, Gallery, Compare, Answers, Html, Unknown }
#[serde(tag = "is")]
pub enum TileBody { #[default] None, Number { value: f64, unit: String, limit: Option<f64>, text: String },
    Graph { values: Vec<f64>, unit: String, limit: Option<f64> }, Table { head: Vec<String>, rows: Vec<Vec<String>>, total: u32 },
    List { lines: Vec<ListLine>, total: u32 }, Progress { done: f64, of: f64, text: String }, Text { markdown: String },
    Pictures { items: Vec<Picture> }, Ask { id: String }, Page, #[serde(other)] Unknown }   // Page: the client reads `path`
pub struct ListLine { pub state: LineState, pub text: String, pub right: String }   // LineState { Plain, Ok, Late, Bad, Open, Unknown }
pub struct Picture { pub path: String, pub title: String, pub text: String }
pub struct ControlView { pub id: String, pub name: String, pub on: bool }
pub struct HealthView { pub links: Vec<LinkView>, pub repairs: Vec<RepairView> /* 20 */, pub budgets: Vec<BudgetView>, pub guards: Vec<GuardView>, pub kept_places: String }
pub struct LinkView { pub name: String, pub state: LinkState, pub note: String, pub seen_ms: u64, pub old_after_ms: u64 }
pub enum LinkState { Ok, Late, Bad, Off, Unknown }
pub struct RepairView { pub at_ms: u64, pub text: String, pub ok: bool }
pub struct BudgetView { pub agent: String, pub mode: BudgetMode, pub used: Option<f32>, pub reserve: f32, pub until_ms: u64, pub reason: String }
pub struct GuardView { pub name: String, pub ok: bool, pub text: String }
```

The Keeper's freshness for "late" (`News::Late`) is the link with the name `keeper`.

### `works::ops`

```rust
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {                                     // all from a person's window
    Answer { factory: String, need: String, rev: u64, choice: u8, note: String },
    AskBack { factory: String, need: String, text: String },
    Reopen { factory: String, need: String },     // takes an answer back while `undo` is true
    Tell { factory: String, kind: TellKind, text: String },
    RoundStart { factory: String, title: String, build: String },
    RoundNote { factory: String, round: String, words: String, picture: String, build: String },
    RoundEnd { factory: String, round: String },
    Undo { factory: String, handled: String },
    Loop { factory: String, id: String, act: LoopAct },
    LoopFeedback { factory: String, id: String, text: String },
    Control { factory: String, act: ControlAct },
    PinTile { factory: String, tile: String, on: bool },
    Connect { group: String, fingerprint: String },
    Disconnect { factory: String },
}
pub enum TellKind { Live, Task, Question, Rule }
pub enum LoopAct { Run, Pause, Resume, Retire, Keep, Up }
#[serde(tag = "do")]
pub enum ControlAct { Pause, Resume, StopNow, Budget { agent: String, mode: BudgetMode }, Named { id: String } }
pub struct NewAsk { pub kind: AskKind, pub title: String, pub reason: String, pub choices: Vec<String>, pub recommended: Option<u8>,
    pub no_answer: String, pub undo: bool, pub goal: String, pub step: String, pub round: String }  // validate() -> Result<(), String>
pub enum AskKind { Decide, Approve, Do }
pub const ASK_REQUEST: &str = "canvas.ask";       // data {"op": "new" | "list" | "show" | "withdraw", …}
```

A verdict, a proposal and a new goal use plan 1's `TodoOp`, not an `Op`. Plan 2 has its own `ControlAct` in `watched.rs`: one of the two needs another name (proposal: plan 2's becomes `FileAct`).

### Wire

- `pub const CAP_WORKS: u32 = 1 << 9;`
- At the end of `ServiceMsg`: `Works { json: String }`, in `shaped_for` only for clients with `CAP_WORKS`. The JSON is `works::Msg`:

```rust
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Msg { Page(WorksPage), Answer { request: String, ok: bool, message: String }, #[serde(other)] Unknown }
```

- Client to service: no new `ClientMsg`. `ClientMsg::Bus` with `{"action": "works", "request": "<uuid>", "op": <Op>}`; an older service ignores it. The service answers each request once, to the window that asked; a request id seen before gets the same answer and is not done again.
- Hook in `service/mod.rs` (`ClientMsg::Bus`, :971): `works::action(shared, client, value) -> bool` beside `todos::action` (plan 2 fills it).
- Files: no new `Request`. `Request::ReadBytes` reads HTML and pictures, with an upload path for a note's picture as files have today.
- `PageInput` in `canvas-agents` (plan 2 fills it, Task 12 projects it): the factory's file, state, asks, rounds, answers, loops and budget; the group's todos, runs, passive agents, automations and waiting messages; the pinned tiles.
- Environment of a worker: `ATELIER_WORKS`, `ATELIER_STEP`, `ATELIER_LOOP`, `ATELIER_ROUND` (plan 2 sets them).
- One plugin version for all plans (1.6.0), set once by plan 0 at its four places in the documents and two in `cli.rs`.

## Touches

Shared with other plans (order matters):

| File | What | Also likely in |
|---|---|---|
| `crates/canvas-core/src/{app,ui,events,dialogs,actions,modals,ui_modals,gesture,input,lib}.rs` | one arm or field each (Task 2) | 1, 4, 5 |
| `crates/canvas-core/src/spaces.rs` | the space, `NavTarget`, tests (Task 2) | 1, 5 |
| `crates/canvas-core/src/side.rs` | asks in the inbox (Task 14) | 4, 5 |
| `crates/canvas-core/src/{reports,view,files}.rs` | wishes, tile link, dropped picture | 4 |
| `crates/canvas-core/tests/view_snapshots.rs` and all `tests/snapshots/*.snap` | toolbar and status rows (Task 2). Merge Task 2 before others record snapshots | 1, 5 |
| `crates/canvas-model/src/reports.rs`, `crates/canvas-agents/src/{reports,notes_cli}.rs`, `service/{inbox,push}.rs` | Tasks 13 and 14 | 4 |
| `crates/canvas-agents/src/service/mod.rs` | thread and connect (Task 12) | 2, 4 |
| `crates/canvas-agents/src/{lib,cli}.rs` | modules, plugin skill | 1, 2, 4 |
| `src/main.rs` | `ask`, `factory check`, `factory preview`, report and note options | 2, 4 |
| `src/{selftest,parity,golden}.rs` | one call each (Task 18) | all |
| `tests/backend_contract.rs` | one test | 2, 4 |
| README, `docs/{DEVELOPMENT,GUI,PARITY,BACKEND,NOTEBOOK-TASKS,AGENT-PROVIDERS}.md` | Task 18 | all |

Only this plan: `crates/canvas-gui/src/{main,shell,webpane}.rs`, `webpane/tests.rs`, `os/macos/webview.rs`, `crates/canvas-tui/src/lib.rs`. New files: see *File structure*.

## Settled gaps

| Point | Settled as |
|---|---|
| "Only four things go to the inbox" would hide today's reports of passive agents and scheduled tasks | the rule applies to connected factories only |
| An ask is in the inbox and on the page, "without copies" | the inbox draws it from the page summary; no report is stored |
| "Less of this" on an alert | only folds longer; an alert is never hidden |
| Rules & skills and Outbox have no text in the spec | lists that view; a rule changes in the Notebook or through "tell the factory" |
| One web pane for each window | the selected HTML tile has it; the others show text |
| "Answer buttons" as a tile | shows a stored ask by its id, never words from the file |
| `◈` is the icon of the Agents view | the Factory tab has `◈`; slot 1 of the activity bar has `▤` |
| Clock of a watched factory's file and of the client | the service compares times; the client only adds the time since the message |
