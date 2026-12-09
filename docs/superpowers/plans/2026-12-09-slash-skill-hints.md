# "/" skill hints Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Typing `/` at the start of a word in a focused agent terminal shows the skills that session has, narrowed by name as you type.

**Architecture:** A pure per-session filter in `canvas-model` (`skills::for_session`) over the Skills view's existing listing; a client-side line record and hint state in a new `canvas-core` module `slash.rs`, fed from `terminal_key` / `on_text` / pastes; drawn after the terminals (TUI cells, GUI overlay); a click types the rest of the name.

**Tech Stack:** Rust 2024 workspace; ratatui `Buffer` cells; existing `Request::SkillSources`.

**Spec:** `docs/superpowers/specs/2026-12-09-slash-skill-hints-design.md`

## Global Constraints

- No new `ClientMsg`, `ServiceMsg`, `Request`, `Response`, document field or `NodeKind`.
- `canvas-model` stays portable: paths compared as text (no `Path` parsing of service paths).
- Never send Enter; never intercept a key (every key still goes to the program).
- Glyphs one cell wide in the Windows console (`✦`, `╭`, `…` are already used); no emojis.
- Clippy `-D warnings` clean; no rustfmt; match surrounding style.

## Review Focus

- `/` inside a path (`src/`) must not open: the record does not end in whitespace.
- A key the client cannot follow (Up recalls history) then `/` must not open until whitespace or Enter.
- Older service (`SkillSources` unsupported): reason shown only while the query is empty, never an endless refresh loop.
- Leaving the terminal, another tile, a dialog: hint not drawn and closed.
- Narrow tiles (< 24 columns) and long names/descriptions: nothing drawn outside the terminal area.

---

### Task 1: `for_session` in canvas-model

**Files:** Modify `crates/canvas-model/src/doc.rs` (`dir_key`, `same_dir` uses it), `crates/canvas-model/src/skills.rs` (+ tests).

**Interfaces:**
- Produces: `pub fn dir_key(p: &str) -> String` (doc.rs); `pub fn for_session(sources: &[SkillSource], agent: AgentKind, cwd: &str, group: Option<&str>, given: Option<&[String]>) -> Vec<SourceSkill>` (skills.rs).

- [ ] Test `for_session_keeps_what_the_sessions_agent_loads`: canvas skill kept; `Group{id:""}` and `Group{id:"g1"}` kept for group `Some("g1")`, `Group{id:"g2"}` dropped; project skill in `C:\repos\app\.claude\skills` kept for Claude in `c:\REPOS\app\sub`, one in `C:\repos\app\other\.claude\skills` dropped; Copilot's `.claude/skills` of a middle level (`C:\repos\app\sub\.claude\skills` for cwd `C:\repos\app\sub\deep`) dropped (Reach::Ends); another agent's personal source dropped; disabled (`enabled: Some(false)`) dropped; library only with `given` and only given names; duplicate names once (first kept); a project whose root is not above the cwd contributes nothing.
- [ ] Implement with text levels (cwd → parents up to the root, by `dir_key`) and `project_folders(agent)` reach rules, mirroring `project_skill_dirs`.
- [ ] `cargo test -p canvas-model skills` passes.

### Task 2: line record, hint state, ranking, pick (canvas-core `slash.rs`)

**Files:** Create `crates/canvas-core/src/slash.rs`; modify `lib.rs`, `app.rs` (field `pub slash: crate::slash::SlashState`, close in `set_focus`), `events.rs` (`terminal_key`, `on_text`, `mouse_down`), `actions.rs` (`paste_text`, `paste_key`), `skills.rs` (`SkillsState::listed_at`).

**Interfaces:**
- Produces: `SlashState { lines, pub open: Option<Hint> }`, `Hint { pub term: String, pub query: String }`, `App::slash_key(&mut self, id: &str, key: &KeyEvent)`, `App::slash_char(&mut self, id: &str, c: char)`, `App::slash_unknown(&mut self, id: &str)`, `App::slash_hint(&self) -> Option<&Hint>`, `App::session_skills(&self, id: &str) -> Option<Vec<SourceSkill>>`, `App::slash_matches(&self) -> Vec<SourceSkill>`, `App::slash_pick(&mut self, index: usize)`, `pub fn rank(skills: Vec<SourceSkill>, query: &str) -> Vec<SourceSkill>`, `pub const MAX_ROWS: usize = 8`.

- [ ] Tests (events-style fixture with an agent session box "t", cwd `C:\repos\app`, a listing set directly): `/` on an empty line opens; `can` narrows (`canvas-notes` before `review`-like names not containing it excluded); Backspace widens then erasing `/` closes; Space/Enter/Esc/Tab/Up close; `src/` never opens; Up then `/` does not open, ` /` after a space does; every key still reaches the terminal (inputs unchanged in count); a shell box (`command` set) never opens; click pick sends Backspaces over the query then the name, no Enter; leaving the terminal closes; `rank` tiers (prefix, word start, contains, alphabetical); opening with no listing asks `SkillSources` once.
- [ ] Implement; staleness 120 s via `SkillsState::listed_at`.
- [ ] `cargo test -p canvas-core slash` passes.

### Task 3: drawing and click target

**Files:** `slash.rs` (`pub fn draw(app: &mut App, buf: &mut Buffer)`), `ui.rs` (call after the link scan, before status/modals; overlay in GPU mode), `dialogs.rs` (`Hit::SlashSkill(usize)`), snapshot test `slash_skill_hint` in `crates/canvas-core/tests/view_snapshots.rs`.

- [ ] Snapshot: focused agent tile, listing with several skills, query `can` → box at the tile's top-right with `✦ /can`, count, rows, `+N more` when over 8; second snapshot state loading (`Loading skills…`).
- [ ] `UPDATE_SNAPSHOTS=1 cargo test -p canvas-core --test view_snapshots slash`, read the `.snap`.

### Task 4: parity row, docs

**Files:** `src/parity_skills.rs` (new row, next free number), `src/parity.rs` registration if needed, `README.md` (Features row near *Skills view*, Controls), `docs/PARITY.md` (row, Last run), `crates/canvas-core/src/ui_modals.rs` (help row), `docs/AGENT-PROVIDERS.md` (one line in the skills section).

- [ ] Row: open an agent box (stand-in Copilot), type `/canvas-n`, wait for `canvas-notes` in the screen and no `canvas-events`; type a space, wait for it gone; nothing launched.

### Task 5: verify, commit, push

- [ ] clippy, tests, release build, selftests, GUI parity (subset then full), goldens, hardening, corpus, portable clippy; commit; push.
