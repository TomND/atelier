# "/" skill hints in agent terminals: design

Short design (a small change), approved by the owner on 2026-12-09.

## Intent

When the owner types `/` in an agent session's terminal on the canvas, a small
list of the skills that session has appears and narrows as they type, by skill
name. It is a reminder of skill names while working, not a new way to run
them.

## Goals

- `/` at the start of a word in a focused, running agent terminal (Copilot
  CLI, OpenCode, Claude Code; canvas-wide agents too) opens the list; every
  further name character narrows it, Backspace widens it again.
- Only the skills that session's agent loads: the canvas plugin, the skill
  folders of every session and of its group, its own repository's folders the
  agent reads at or above its working folder, that agent's personal skills
  (and its CLI's own listing when already loaded, minus skills switched off);
  a canvas-wide agent gets the library skills given to it and no skill
  folders (as its runs). One row per name, written as the agent calls it
  (Claude Code: `plugin:name` for a plugin's skills).
- Both clients (TUI and GUI), local and remote.

## Non-goals and anti-goals

- It never takes a key: everything still reaches the agent, so the CLIs' own
  `/` menus keep working (Up/Down/Tab/Enter stay theirs).
- It never starts or submits anything (no Enter is ever sent).
- No new protocol message, request, document field or store.
- It does not run agent CLIs to list skills (the Skills view still does).

## Approaches considered

1. **Hint only (picked by the owner).** A passive list; keys pass through;
   a click on a row types the rest of the name.
2. Interactive completion (Up/Down/Tab/Enter while open, like the notebook's
   `[[` list): rejected, it fights the CLIs' own `/` menus for the same keys.
3. Every skill on the canvas instead of the session's own: rejected by the
   owner; the session's own list is what it can actually use.

## Design

- **Line record (client side).** Per terminal, what this client typed since
  the last Enter or Ctrl+C. Keys it cannot follow (arrows, Tab, Home/End,
  Delete, other Ctrl/Alt chords, pastes, dropped files) make it "unknown
  text", which Backspace never erases. `/` opens the hint when the record is
  empty or ends in whitespace.
- **Query.** Name characters typed after `/` (letters, digits, `-`, `_`, `:`,
  `.`). Backspace removes one; erasing the `/` closes. Anything else closes
  it: Space, Enter, Esc, Tab, arrows, a paste, a click elsewhere, leaving the
  terminal, another terminal. A dialog hides it while it is open.
- **Ranking.** Case-insensitive, on the name and on what the agent calls it:
  names starting with the query, then names with a word (split on `-` `_`
  `:` `.`) starting with it, then names containing it; alphabetical within
  each. Hidden when nothing matches.
- **Look.** A rounded purple box as wide as its rows need (at most 64
  columns): `✦ /query` and the match count in its top border, up to 8 rows of
  name and muted description, `+N more` below. Panel background over the
  terminal text. "Loading skills…" while the first listing runs; when the
  listing failed (an older service), its reason while the query is empty.
  Not drawn in a terminal narrower than 24 columns or lower than 5 rows. A
  press on the box outside a row stays there.
- **Placement (builder's call, owner asked for "above the prompt").** The
  CLIs hide the terminal cursor and draw their own, so the prompt row is
  found as the cursor's row or else the terminal's last row with text, once,
  when the hint opens (before the CLI's own menu is drawn). Top-right corner
  when the input is far enough below it; bottom-right when the input is near
  the top (a short conversation of Copilot or Claude Code, which draw below
  what was said) and the rows under it are free. Claude Code and Copilot draw
  their `/` menu under the prompt and OpenCode above it; in a small terminal
  the hint may cover part of that menu, never the input line when it can
  help it.
- **Click.** A click on a row sends Backspaces over the query and then what
  the agent calls the skill, so the line reads `/<name>` (Claude Code:
  `/<plugin>:<name>` for the canvas plugin `atelier`, the group plugin
  `canvas-group-skills` and a canvas-wide agent's `canvas-agent-<slug>`); no
  Enter. Offline it types nothing and says so. The hint closes.
- **Data.** The Skills view's listing (`Request::SkillSources`), asked in the
  background when the hint opens with no listing, one older than 2 minutes,
  or (10 s after the last) one with no project for the session's folder.
  The per-session filter is pure and portable
  (`canvas_model::skills::for_session`), comparing paths as text so a client
  on another system than the service can apply it; only the session's own
  repository (the deepest project root at or above its folder) counts.
- **Drawing.** `canvas-core` draws it after the terminals and the link scan:
  into the cells in the TUI, into the overlay buffer in the GUI (above the
  terminal grid). Not in the demo, not in shell boxes.

## Left to the builder

Exact colours from the palette, the module layout, test names.
