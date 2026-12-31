# Factory canvas (plan 5) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Status (2026-12-22):** built. The boxes below were not ticked during the work. Known limits: section "Known limits" of the spec.

**Goal:** The canvas shows each group as one tile from far, a factory as one frame from the middle distance, and the boxes as today from near, and thousands of runs cost nothing.

**Architecture:** A pure rule turns the zoom into a level. A level hides boxes with the mechanism that decks and hidden boxes already use, so drawing, clicks and area selection agree. What a tile or frame says is a list of rows from one pure function; the TUI draws the rows as cells, the GUI as sharp text.

**Tech Stack:** Rust 2024, ratatui `Buffer` cells, the canvas model of `view.rs`, the GUI's quads and text.

**Spec:** `docs/superpowers/specs/2026-12-21-factory-design.md`, section 11 (also 8, 9, 10 and 12).

## Global Constraints

- Far: one tile for each group; a factory tile shows stages, needs you, goals, loops.
- Middle: a factory frame with stages, a lane for each goal with live runs, loops, sessions, shelf.
- Near: the boxes as today. With the level locked to Near, every zoom is as today.
- TUI steps 1, 1/2, 1/4 are Near, Middle, Far. The GUI changes by zoom with hysteresis. Both have a lock.
- Runs are never saved as nodes and no `NodeKind` is added. A level, a tile, a rest and the shelf never write to the document.
- The shelf (finished runs, subagents ended over 24 hours ago) is a view.
- A group rests after 7 days without use. A box that needs the owner always shows.
- Viewing never starts anything. A click, Tab and a double-click on a tile only view.
- Every state has a glyph and a word or letter. Red is never set against green. One-cell glyphs only.
- Status older than 15 minutes is "status is old", with the glyph `?`.
- 5,000 runs add no node and keep the frame time.
- Both clients; state and layout in `canvas-core`. No Windows-only API. No rustfmt; clippy `-D warnings` clean.
- Tests use no service, no network and no agent program, except Task 8's named suites. Test data uses invented names.

## Review Focus

1. A person selects three boxes near, zooms out, and presses `Del` or `Enter`: nothing that is not on the screen is removed or started without a question (Task 6, `keys_never_act_on_what_you_cannot_see`).
2. The wheel stops exactly at a limit, or a pinch trembles around it: the level does not flicker (Task 1, `a_trembling_pinch_changes_once`).
3. The zoom changes while a box or group is dragged: the dragged thing does not disappear under the pointer (Task 1, `the_level_waits_for_the_end_of_a_drag`).
4. A session in a resting group starts to need the owner: its box shows in the next frame without a click (Task 5, `a_box_that_needs_you_wakes_the_view`).
5. A tile is 6 x 2 cells, or a goal has a title of 5,000 characters with wide characters: nothing is drawn outside the tile, and "needs you" is the last thing that disappears (Task 3, `the_smallest_tile_still_says_needs_you`).

---

## File structure

| File | Holds |
|---|---|
| `crates/canvas-core/src/levels.rs` | `Level`, the zoom rule, the lock, which boxes a level hides |
| `crates/canvas-core/src/group_cards.rs` | Facts of a group, rows of a tile and a frame, rest, shelf, cell drawing |
| `crates/canvas-gui/src/group_cards.rs` | The same rows as quads and text |
| `crates/canvas-core/tests/canvas_levels.rs` | Levels, drawing and the 5,000 runs, through the public API. It builds its own copy of the document of `undo::fixture::doc()` (that module is private) and a detached connection, as `view_snapshots.rs` does |

## Decisions that all tasks share

**Zoom and level.** In the GUI a level changes only past the limit of its side:

| From | To | When the scale is |
|---|---|---|
| Near | Middle | below 0.55 |
| Middle | Near | 0.65 or more |
| Middle | Far | below 0.28 |
| Far | Middle | 0.34 or more |
| no level yet | Near / Middle / Far | 0.60 or more / 0.31 or more / else |

So 100 % is Near, 50 % Middle, 25 % Far, as in the TUI.

**Lock.** `l` on the canvas, and the toolbar button, lock the level that shows; again unlocks. The toolbar shows ` N `, ` M ` or ` F `, with `=` after the letter when locked. The lock belongs to the window's own preferences, not to the shared document. The canvas menu has *Lock near*, *Lock middle*, *Lock far* and *Level follows zoom*.

**What each level draws**

| | Near | Middle | Far |
|---|---|---|---|
| Factory group | boxes | frame with rows | tile |
| Other group | boxes | compact boxes as today | tile |
| Resting group | boxes (with today's dust) | quiet frame, and the boxes that need you | tile with "resting" |
| Box in no group | as today | as today | as today |
| Title, icon, chips of a group | as today | as today | as today |

A group that holds other groups keeps its outline and title at Far; its own boxes are counted in one row, and the inner groups are the tiles. So no tile covers another.

**Behaviour**

| Action | Near | Middle | Far |
|---|---|---|---|
| Links | as today | only if both ends are drawn | only between boxes in no group |
| Click a box | as today | as today | as today |
| Click a row in a frame or tile | none | a session: select and view; a run, goal or loop: open it on the factory page | the same |
| Click the rest of the tile or frame | selects the group | selects the group | selects the group |
| Double-click the body | new session, as today | factory frame: zoom to the group at Near; else as today | zoom to the group at Middle |
| Double-click the title | rename, as today | same | same |
| Drag the title | moves the group with all it holds, one undo | same | same |
| Drag the body | pans | same | same |
| Drag a row | pans | same | same |
| Resize corner | as today | as today | off (it acts as the body) |
| Right-click the title or a tile | the group's menu | same | same |
| Area selection | drawn boxes | drawn boxes | drawn boxes; never those in a tile |
| Selection when the level changes | stays | stays; the title says "3 selected" | same |
| Drag of a selection | as today | moves drawn boxes only | same |
| `Enter` on a selected box that is not drawn | - | zooms to it at Near; the next Enter starts it | same |
| `Del` with a selected box that is not drawn | - | always asks, with the number and names | same |
| Tab, search, sidebar | as today | moves to the group, which flashes | same |
| Show all nodes (`f`) | as today | same result at each level | same |

**Data.** Runs come only from the summary of the service (`works::page::FactoryPage`, plan 0). The canvas reads it and sends nothing. A group without a summary (no factory, or an old service) uses its sessions in the document.

---

### Task 1: Level and lock

**Files:**
- Create: `crates/canvas-core/src/levels.rs`
- Modify: `crates/canvas-core/src/lib.rs:31` (module line), `crates/canvas-core/src/app.rs:264` (field `levels: levels::State`) and its literal in `App::new` (about line 590)
- Modify: `crates/canvas-model/src/doc.rs:252-272` (`UiPrefs.level_lock`)
- Modify: `crates/canvas-core/src/dialogs.rs:158` (`Action::LockLevel(Option<Level>)`), `actions.rs:185-203` and `:850`, `events.rs:292` (key `l` without Ctrl), `ui.rs:295-298` (button)

**Interfaces:**
- Produces:

```rust
pub enum Level { Near, Middle, Far }                                  // Copy, Eq; letter() -> 'N' | 'M' | 'F'; from_word / word: "near" | "middle" | "far"
pub fn next_level(shown: Option<Level>, scale: f32) -> Level;         // the GUI's rule
#[derive(Default)] pub struct State { pub shown: Option<Level> }
impl App { pub fn canvas_level(&self) -> Level; pub fn level_lock(&self) -> Option<Level>; pub fn settle_level(&mut self) -> Level; }
```

- `UiPrefs.level_lock: Option<String>`, `#[serde(default, skip_serializing_if = "Option::is_none")]`; an unknown word means no lock and never breaks the loading of the preferences.

- [ ] **Step 1: Write the failing tests** in `levels.rs`

```rust
fn the_steps_of_the_tui_are_the_levels()   // doc.view.zoom 0, 1, 2 -> Near, Middle, Far, whatever was shown before
fn the_limits_have_two_sides() {
    assert_eq!(next_level(Some(Level::Near), 0.55), Level::Near);
    assert_eq!(next_level(Some(Level::Near), 0.549), Level::Middle);
    assert_eq!(next_level(Some(Level::Middle), 0.649), Level::Middle);
    assert_eq!(next_level(Some(Level::Middle), 0.65), Level::Near);
    assert_eq!(next_level(Some(Level::Middle), 0.279), Level::Far);
    assert_eq!(next_level(Some(Level::Far), 0.339), Level::Far);
    assert_eq!(next_level(Some(Level::Far), 1.0), Level::Near);
    assert_eq!([1.0, 0.5, 0.25].map(|s| next_level(None, s)), [Level::Near, Level::Middle, Level::Far]);
}
fn a_trembling_pinch_changes_once()        // from Near: 0.56, 0.54, 0.56, 0.54, 0.60 -> Near, then Middle four times
fn the_level_waits_for_the_end_of_a_drag() // Near, Drag::Nodes active, scale 0.25: Near; the drag ends: Far. The same for Drag::Group, Drag::Resize and Drag::Rubber
fn a_lock_holds_at_every_zoom()            // lock Near: Near at 1.0, 0.5, 0.25 and zoom 0..=2; the preferences read again keep it; "sideways" -> no lock
fn l_locks_what_shows()                    // key l at Middle: lock Middle, button text " M= "; again: None, " M "; Ctrl+L still does what it did
```

- [ ] **Step 2:** Run `cargo test -p canvas-core --lib levels`. Expected: does not compile.
- [ ] **Step 3: Implement.** `canvas_level` is pure (`&self`): lock, else the drag's level, else the TUI step or `next_level(shown, scale_f())`. `settle_level` stores the result in `shown`; the two draw functions call it once at their start (`ui_canvas.rs:348` and `:805`).
- [ ] **Step 4:** Run again, then `cargo test -p canvas-model doc`. Expected: PASS.
- [ ] **Step 5:** Commit: `git add crates && git commit -m "Give the canvas three levels of distance, with a lock"`

### Task 2: A level hides boxes, and everything agrees about it

**Files:**
- Modify: `crates/canvas-core/src/visual.rs:176-190` (`Conceal::Group`), `:514` (`concealed_now`), `:534` (`visual_frame`, also its early return), `:831` (`movable`), `:1067` and `:1109` (effects)
- Modify: `crates/canvas-core/src/levels.rs`
- Modify: `crates/canvas-core/src/app.rs:1475` (`reveal_node` flashes the group)

**Interfaces:**
- Consumes: `App::canvas_level` (Task 1), `Doc::groups_by_node` (`doc.rs:852`)
- Produces: `Conceal::Group(String)` (the id of the group that shows it); `App::level_conceals(&self) -> HashMap<String, String>` (box id to group id); `App::is_factory(&self, group: &str) -> bool`

- [ ] **Step 1: Write the failing tests** with `undo::fixture::doc()` (groups "g" and "g-in", box "z" in no group)

```rust
fn far_hides_what_is_in_a_group()          // keys == p, p:helper, c, c:x, o; "z" is absent; c -> "g-in" (the innermost group), o -> "g"
fn middle_hides_only_a_factorys_boxes()    // no summary: empty; with a factory summary for "g": p, p:helper, o and, through "g-in", c, c:x
fn drawing_clicks_and_bands_agree()        // TUI steps 0..=2 and scales 1.0, 0.5, 0.25, 0.7: a box is in the model's boxes exactly when a hit at its centre gives CanvasHit::Node
                                           // and exactly when a band over the whole canvas takes it
fn links_need_two_drawn_ends()             // Far: no edge between p and c; an edge between two boxes in no group stays
fn a_deck_in_a_tile_is_not_drawn()         // folded_doc(), Far: decks is empty, hidden_badges is empty
fn an_effect_on_a_box_shows_on_its_tile()  // effect on "o" at Far: the anchor is the rect of group "g"
fn show_all_does_not_depend_on_the_level() // fit_all at Near and at Far gives the same origin and scale
fn finding_a_box_flashes_its_group()       // reveal_node("o") at Far: flash == "g", the selection does not change
```

- [ ] **Step 2:** Run `cargo test -p canvas-core --lib levels`. Expected: does not compile, `Conceal::Group` is missing.
- [ ] **Step 3: Implement.** `conceal_maps` stays as it is, because `fit_all` and the stacks use it; the level is added in `concealed_now` and in `visual_frame`, and wins over a stack. No transition runs for it. `level_conceals` calls `groups_by_node` once.
- [ ] **Step 4:** Run again, then `cargo test -p canvas-core --lib visual`. Expected: PASS.
- [ ] **Step 5: Correct the old tests.** `events.rs:1255` (`every_zoom`) tests the boxes at all zooms: set `level_lock` to "near" there, with a comment. Run `cargo test -p canvas-core --lib selection_tests`. Expected: PASS with no other change.
- [ ] **Step 6:** Commit: `git commit -am "Hide the boxes that a tile or frame stands for"`

### Task 3: What a tile says

**Files:**
- Create: `crates/canvas-core/src/group_cards.rs`
- Modify: `crates/canvas-core/src/lib.rs:31`

**Interfaces:**
- Consumes: `works::page::{FactoryPage, Fresh}` (plan 0), `App::aggregate_status` (`visual.rs:632`), `paint::truncate`
- Produces:

```rust
pub enum CardKind { Tile, Frame, Resting, Outline }
pub struct CardRow { pub parts: Vec<(String, Style)>, pub action: Option<Action> }   // one line; the action only views
pub struct GroupCard { pub group: String, pub kind: CardKind, pub rect: WRect, pub rows: Vec<CardRow> }
pub struct Facts { /* one shape for a factory and for a plain group */ }
impl App { pub fn group_facts(&self, group: &Group, now: u64) -> Facts; }
pub fn tile_rows(facts: &Facts, cols: u16, rows: u16) -> Vec<CardRow>;
```

Rows in order: needs you (`◆ 3 need you`), stages (`Write 2/2 · Check 1/1`), goals (`3 goals · 5 runs`), loops (`✓ 4 on time · △ 1 late`), sessions, state and age. A plain group has: needs you, sessions by status, passive sessions. When rows are missing in height, the last goes first. A row that does not fit in width is cut with `…`; below 14 columns only the glyph and number stay (`◆3`).

- [ ] **Step 1: Write the failing tests** (pure, with a `Facts` literal of the invented factory "Paint app")

```rust
fn a_factory_tile_says_four_things()       // 30 x 6: rows contain "◆ 3 need you", "Write 2/2", "3 goals", "△ 1 late", in this order
fn the_smallest_tile_still_says_needs_you() // 6 x 1 free row -> ["◆3"]; 0 rows -> []; no row is wider than cols for cols 1..=40 and titles of 5,000 wide characters
fn nothing_to_say_is_calm()                // needs 0: the first row is "nothing needs you", not bold
fn old_status_is_not_shown_as_new()        // at_ms is 16 minutes ago: "? status is old · 16m"; stages, runs and loops are not shown; needs you from boxes still is
fn a_plain_group_uses_its_sessions()       // 2 working, 1 waiting: "◆ 1 needs you", "2 working"; no word about stages
fn a_state_is_never_only_a_colour()        // for each status and loop state: the row has a glyph and a word or number
```

- [ ] **Step 2:** Run `cargo test -p canvas-core --lib group_cards`. Expected: does not compile.
- [ ] **Step 3: Implement.** Needs you of a factory is `needs_total` plus the boxes of the group that need you and are in no `NeedView.node`. Texts lose their control characters first; then `paint::truncate` cuts them and counts wide ones. The lists are read up to what the rows can show.
- [ ] **Step 4:** Run again. Expected: PASS.
- [ ] **Step 5:** Commit: `git add crates && git commit -m "Say what a group does in a few rows"`

### Task 4: Tiles and frames in both canvas models

**Files:**
- Modify: `crates/canvas-core/src/group_cards.rs` (`frame_rows`, `cards`, `draw_cells`)
- Modify: `crates/canvas-core/src/view.rs:322-356` (field `cards: Vec<GroupCard>`), `:553` (`dump`, only when there are cards)
- Modify: `crates/canvas-core/src/ui_canvas.rs:348` (TUI), `:815` (model literal), `:1034` (`paint_model`)
- Modify: `crates/canvas-gui/src/canvas.rs:995` (test literal: `cards: Vec::new()`)
- Test: `crates/canvas-core/tests/canvas_levels.rs`, `crates/canvas-core/tests/view_snapshots.rs`

**Interfaces:**
- Consumes: Tasks 1 to 3
- Produces: `pub fn frame_rows(facts: &Facts, cols: u16, rows: u16) -> Vec<CardRow>`; `App::cards(&self, now: u64) -> Vec<GroupCard>`; `pub fn draw_cells(card: &GroupCard, area: Rect, buf: &mut Buffer)`

A frame has these parts, in this order: stages; one lane for each goal (title, then `●` and the run's title and age, at most 4 runs, then `+N`); loops; sessions (those that need you first); shelf (`≡ 38 finished · 4 subagents`). Each part gets one row first; rows that are left go to goals, then sessions. A part that is cut ends with `+N more`.

- [ ] **Step 1: Write the failing tests**

```rust
// group_cards.rs
fn a_frame_shows_every_part()              // 60 x 14: "Write", two goal lanes, "↻", "Sessions", "≡" are all there; the row count is at most 14
fn a_low_frame_keeps_one_row_for_each_part() // 60 x 5: exactly 5 rows, one for each part
fn a_run_in_no_goal_has_a_lane()           // goal None: lane "Other work", last
// canvas_levels.rs
fn the_same_rows_in_both_clients()         // Far and Middle: the texts of the cards in the GPU model equal those that the TUI screen shows
fn a_group_in_a_group_is_not_covered()     // Far: "g" is Outline with one row, "g-in" is Tile; no two Tile rects cross
fn near_has_no_cards()                     // Near, and every zoom with the lock Near: cards is empty, and dump() has no line "card"
// view_snapshots.rs: new "factory-far", "factory-middle" (BOTH); "demo-25" changes
```

- [ ] **Step 2:** Run `cargo test -p canvas-core group_cards` and `cargo test -p canvas-core --test canvas_levels`. Expected: does not compile, `cards` is missing.
- [ ] **Step 3: Implement.** The rows start below the title row, inside the border. Cards of a dragged group move with `drag_offset`, as groups do. Only groups in view get a card. The sizes in cells are those of `group_screen` for both clients, so both cut at the same place.
- [ ] **Step 4:** Run `cargo test -p canvas-core`. Expected: only `demo-25`, `factory-far` and `factory-middle` fail. Read each `.snap.new`; `demo-50`, `demo-70-continuous` and `demo-100` must not change. Then run with `UPDATE_SNAPSHOTS=1`, and again without it. Expected: PASS.
- [ ] **Step 5:** Commit: `git add crates && git commit -m "Draw groups as tiles from far and factories as frames"`

### Task 5: Rest and shelf

**Files:**
- Modify: `crates/canvas-core/src/group_cards.rs`, `crates/canvas-core/src/levels.rs`

**Interfaces:**
- Consumes: `Node.last_used_ms` (`doc.rs:84`), `canvas_model::visual::unused_text` (`visual.rs:58`), `AgentSummary.finished_ms`, `App::visual_now` (`visual.rs:329`)
- Produces: `pub const REST_AFTER_MS: u64 = 604_800_000; pub const SHELF_AFTER_MS: u64 = 86_400_000;`; `App::resting(&self, group: &Group, now: u64) -> Option<u64>` (the time of last use); `pub struct Shelf { pub runs: usize, pub agents: usize }`; `App::shelf(&self, group: &Group, now: u64) -> Shelf`

A group never rests if a box in it works, runs or has an open terminal, if no use was ever recorded, or if it is the automations group, the canvas agents' group or a demo. The use of a factory is the newer of its boxes' use and `last_activity_ms`.

- [ ] **Step 1: Write the failing tests** (the clock is `visual.clock_ms`)

```rust
fn a_group_rests_after_seven_days()        // last use NOW - 604_800_000 + 1: None; NOW - 604_800_000: Some; a subagent's or factory's newer use: None
fn a_box_that_needs_you_wakes_the_view()   // resting at Middle hides "o"; its session begins to wait: the next model has the box "o", a click hits it, "p" stays hidden
fn a_selected_box_shows_in_a_resting_group() // select "p" at Middle: drawn; at Far: not drawn
fn a_group_without_recorded_use_does_not_rest() // every last_used_ms None -> None
fn a_clock_that_goes_back_is_no_rest()     // last use later than now -> None, no overflow
fn the_shelf_counts_old_work_only()        // finished 86_400_000 ms ago and older: on the shelf; 1 ms less, unfinished or without a time: a session row, not on the shelf
fn rest_and_shelf_do_not_touch_the_document() // serde_json::to_string(&app.doc) is equal before and after 3 levels x 10 frames, and the receiver of app_on got no message
```

- [ ] **Step 2:** Run `cargo test -p canvas-core --lib group_cards`. Expected: does not compile.
- [ ] **Step 3: Implement.** At Middle a resting group has one row, `z resting · 6 boxes · unused 12d`, drawn dim; at Far the same row takes the place of the state row. A group with a box that needs you still rests, and only that box shows.
- [ ] **Step 4:** Run again and `cargo test -p canvas-core --test view_snapshots`. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -am "Let unused groups rest and put old work on a shelf"`

### Task 6: Mouse and keys at each level

**Files:**
- Modify: `crates/canvas-core/src/events.rs:761-817` (mouse down), `:1070` (press up), and the `Enter` and `Del` arms in lines 225-440
- Modify: `crates/canvas-core/src/app.rs:1356` and `:1398` (no resize corner at Far)
- Modify: `crates/canvas-core/src/remove.rs:45` (`confirm_remove` names boxes that are not drawn)
- Modify: `crates/canvas-core/src/group_cards.rs` (row hits), `crates/canvas-core/src/gesture.rs:445` (zoom to a group)

**Interfaces:**
- Consumes: `CardRow.action`, `Action::Open(String)` (`dialogs.rs:106`), `Action::OpenWorks` (plan 0)
- Produces: `App::card_row_at(&self, x: u16, y: u16) -> Option<Action>`; `App::zoom_to_group(&mut self, id: &str, level: Level)`; `App::unseen(&self, ids: &[String]) -> Vec<String>`

- [ ] **Step 1: Write the failing tests** in `canvas_levels.rs` and `events.rs`, each in both modes; the receiver of `app_on` shows what is sent

```rust
fn a_double_click_on_a_tile_goes_in()      // Far: level Middle and the group in view; no dialog, no ClientMsg that starts anything. At Near an empty body still opens the new session dialog
fn a_tile_moves_with_all_it_holds()        // drag the title by 8 cells at Far: the 5 boxes and "g-in" moved by 32 units, "z" did not; one undo puts all back
fn the_corner_of_a_tile_does_not_resize()  // press and drag the corner at Far: w and h do not change, the canvas pans
fn a_row_only_views()                      // click a session row: selected and viewed, nothing starts; a run row gives Action::OpenWorks; pressing and moving 5 cells pans and opens nothing
fn a_band_over_a_tile_takes_nothing()      // Far, band over all: selection == ["z"]
fn keys_never_act_on_what_you_cannot_see() // p, c, o selected at Near, then Far. Del: a dialog that says "3" and names them, the document is unchanged. Enter: Near with the box in view, nothing starts; Enter again starts
fn a_drag_leaves_unseen_boxes()            // "z" and "o" selected at Far, drag "z": "o" stays
fn a_right_click_on_a_tile_is_the_groups_menu()  // title and body at Far: group_menu("g")
```

- [ ] **Step 2:** Run `cargo test -p canvas-core --test canvas_levels` and `cargo test -p canvas-core --lib events`. Expected: the new tests FAIL (the double-click opens the new session dialog).
- [ ] **Step 3: Implement.** A row acts on release without movement, so a press on it can pan. `zoom_to_group` uses `animate_view` as `smart_zoom_at` does. If a lock is on, it only moves to the group and says "Level is locked (l)".
- [ ] **Step 4:** Run `cargo test -p canvas-core`. Expected: PASS.
- [ ] **Step 5:** Commit: `git commit -am "Keep clicks, drags and keys safe at every level"`

### Task 7: The GUI

**Files:**
- Create: `crates/canvas-gui/src/group_cards.rs`
- Modify: `crates/canvas-gui/src/main.rs:7` (module line), `crates/canvas-gui/src/canvas.rs:70-283` (one call after the groups), `crates/canvas-gui/src/hooks.rs` (`tree`: `level`, `locked`, `cards`)

**Interfaces:**
- Consumes: `CanvasModel.cards`
- Produces: `pub fn paint(p: &mut Painter, model: &CanvasModel, card: &GroupCard)`; in the test hook tree, `canvas.level` ("near"), `canvas.locked` (bool) and `canvas.cards[] { group, kind, rect, rows[] }`

- [ ] **Step 1: Write the failing tests**

```rust
fn rows_keep_one_text_size()               // scale 0.34, 0.28 and 0.0625: the text height of a row is equal, as for chips
fn nothing_leaves_the_tile()               // for scales 0.0625..=0.55 and 5,000 wide characters: each quad and text rect is inside the card's rect
fn a_tile_without_room_for_a_row_paints_none()  // 2 x 1 cells: the background only, no text
```

- [ ] **Step 2:** Run `cargo test -p canvas-gui group_cards`. Expected: does not compile.
- [ ] **Step 3: Implement** with the layers and `label()` of `canvas.rs`. No animation when the level changes; with motion on, the cards fade in for 120 ms, with reduced motion they do not.
- [ ] **Step 4:** Run again and `cargo clippy -p canvas-gui --all-targets -- -D warnings`. Expected: PASS, no warning.
- [ ] **Step 5:** Commit: `git add crates && git commit -m "Paint tiles and frames sharp at every zoom"`

### Task 8: 5,000 runs, the suites, the documents

**Files:**
- Modify: `crates/canvas-core/tests/canvas_levels.rs`, `src/gui_bench.rs:557-592` (`--perf-canvas factory`), `src/main.rs:91` (usage)
- Modify: `src/parity_visual.rs:247` (V4: chips stay; the tile's rows do too) and one new row; `src/selftest.rs:1844` only if its step looks for boxes of a group at 25 %
- Modify: `docs/PARITY.md` (visuals table, line 229), `docs/GUI.md`, `docs/DEVELOPMENT.md` ("Change the canvas drawing"), `README.md:402` and `:414`

**Interfaces:**
- Consumes: `FactoryPage` with all runs in `runs`, more than the service ever sends; `parity_visual::check_kind`
- Produces: the gate of section 13 for this plan

- [ ] **Step 1: Write the tests**

```rust
fn five_thousand_runs_add_no_node()        // a page with 5,000 runs: doc.nodes.len() and the document's JSON are equal before and after 3 levels x 20 frames in both modes; no DocEdit is sent
fn five_thousand_runs_make_the_same_model() // the cards of 50 and of 5,000 runs have equal row counts; dump() differs only in numbers
fn five_thousand_runs_keep_the_frame_time() // 41 frames each, alternating 50 and 5,000 runs: median(5,000) <= 1.5 x median(50) + 2 ms, at Middle and Far in both modes
```

- [ ] **Step 2:** Run `cargo test -p canvas-core --test canvas_levels five_thousand`. Expected: PASS if Tasks 3 and 4 are right. Then prove that the test can fail: let `frame_rows` make a row for each run in a scratch change, see it FAIL, and take the change back.
- [ ] **Step 3: Add the bench and the parity row.** `synthetic_factory()` is `synthetic_canvas()` with one factory of 5,000 runs, 7 goals and 12 loops. The parity row zooms with `-` twice, reads `canvas.level == "far"` and `cards`, double-clicks a tile, reads `middle`, and checks that no terminal started.
- [ ] **Step 4: Run the suites one at a time** after `cargo build --release`: `target\release\atelier.exe selftest --client gui --parity`, `selftest --golden`, `selftest --client gui`, `bench --client gui --perf-canvas factory`. Expected: green. `demo-zoom-50` does not change. The bench's p95 of `view_ms + scene_ms` is at most 1.25 times that of `synthetic`, plus 1 ms, at 100, 50 and 25 %. On macOS and Linux the same commands use `target/release/atelier`.
- [ ] **Step 5: Write the documents:** the three levels with their limits, the lock, rest, shelf, the behaviour table, and the new hook fields.
- [ ] **Step 6:** Run `cargo test --workspace` and `cargo clippy --workspace --all-targets -- -D warnings`. Expected: PASS, no warning. Commit: `git commit -am "Prove that 5,000 runs cost the canvas nothing"`

---

## Needs from plan 0

The canvas reads plan 3's `works::page::FactoryPage` and needs no wire message of its own. In `canvas-model`:

- **Two more fields in `FactoryPage`** (`#[serde(default)]`): `finished_total: u32` (finished runs, a count; the runs themselves are not sent) and `last_activity_ms: u64` (last start or end of a run, answer or loop).
- **Fields that this plan reads**, with the meaning of plan 3: `id`, `group` (the id of the canvas group), `name`, `source`, `fresh`, `needs` with `NeedView.node`, `needs_total`, `stages`, `goals`, `runs` with `goal`, `stage` and `since_ms`, `runs_total`, `loops` with `state`, `state`. A page is a factory when `source` is `Engine` or `Watched`; `Group` is a plain group.
- **`works::LoopState`** once, with `glyph()` (`○ ✓ △ ✗ ! Ⅱ`, unknown `?`) and `word()`.
- **`RunView.goal`** is the id of a `GoalView`, or empty.
- **`App`:** a field with the last `WorksPage` and the time it arrived (`app.works.page: WorksPage`, `app.works.service_now() -> u64`), also filled when the factory page is closed. Plan 5 only reads it; its tests fill it. Until it is there, every group is a plain group.
- **`Action::OpenWorks { factory: String, target: works::page::PageTarget }`** in `canvas-core/src/dialogs.rs`. Plan 0 adds it with an arm that selects the group; plan 3 makes it go to `NavTarget::Works`. `PageTarget` needs one more variant, `Goal { id: String }`.
- **From plans 2 and 3:** the service cuts lists and texts to plan 3's limits, never writes a run as a node, and sends no run through `DocEdit`. The canvas does not depend on the limits: it stays bounded with 5,000 runs in the list.
- **This plan adds itself:** `UiPrefs.level_lock` (`doc.rs`), because nothing else uses it.

## Touches

| Existing file | Change | Also touched by |
|---|---|---|
| `crates/canvas-model/src/doc.rs` | 1 optional field in `UiPrefs` | none expected |
| `crates/canvas-core/src/app.rs` | 1 field, 2 hit tests, `reveal_node` | plans 1, 3 |
| `crates/canvas-core/src/visual.rs` | `Conceal::Group` and 5 places that read it | none |
| `crates/canvas-core/src/ui_canvas.rs`, `view.rs` | 1 field, calls to `group_cards` | none |
| `crates/canvas-core/src/events.rs` | canvas keys and mouse, `every_zoom` | plan 3 (`Ctrl+4`) |
| `crates/canvas-core/src/actions.rs`, `dialogs.rs`, `ui.rs`, `lib.rs` | 1 action, menu items, 1 button, 2 module lines | plans 1, 3 |
| `crates/canvas-core/src/remove.rs`, `gesture.rs` | names in the question; zoom to a group | none |
| `crates/canvas-core/tests/view_snapshots.rs` | 2 new snapshots, `demo-25` changes | plan 3 |
| `crates/canvas-gui/src/main.rs`, `canvas.rs`, `hooks.rs` | 1 module line, 1 call, new tree fields | plan 3 |
| `src/gui_bench.rs`, `src/main.rs`, `src/parity_visual.rs`, `src/selftest.rs` | 1 probe, usage, 1 row | plans 3, 4 |
| `docs/PARITY.md`, `docs/GUI.md`, `docs/DEVELOPMENT.md`, `README.md` | levels | all plans |

Order: Tasks 1 and 2 need nothing of plan 0. Tasks 3 to 8 need `FactoryPage`. Plan 3 should add its toolbar and key changes after Task 1, because both edit the same lines of `ui.rs` and `events.rs`.
