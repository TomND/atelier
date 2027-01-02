# Backend API and the shared canvas document

Everything a canvas front end needs from the machine the agents run on goes
through one interface, the backend (PLAN.md §3 "L3 Backend/Core", §6, §7). The
canvas document itself belongs to the service: it is the single writer, and
every client applies the patches it broadcasts (Phase 1, §11). Front ends
(`canvas-core` and the TUI or GUI on top of it) never touch the file system,
agent CLIs, Task Scheduler or VS Code storage; `canvas-core` no longer depends
on `canvas-agents`.

```
 front end (TUI / GUI)                      service process
┌────────────────────────────┐            ┌─────────────────────────────────────┐
│ canvas-core App            │  DocOpen   │ canvas-agents service               │
│  doc (working copy)        │──DocEdit──▶│  Docs: canvas files (Store lock),   │
│  Replica (synced, shadow)  │◀─DocPatch──│   edits in arrival order, saves     │
│  prefs file (own view)     │◀─Doc/Saved─│                                     │
│                            │            │  RPC workers ─┐                     │
│  backend: Arc<dyn Backend> │──Rpc──────▶│               ├─ backend::handle    │
│   LocalBackend (pipe) ─────┼─in-process─┼───────────────┘   (same code)       │
│   RemoteBackend (--remote) │◀─RpcReply──│                                     │
└────────────────────────────┘            └─────────────────────────────────────┘
```

## Crates

| Where | What |
|---|---|
| `canvas_model::rpc` | `Request`, `Response`, `trait Backend` (`fn call(&self, Request) -> Result<Response>`), typed helpers on `dyn Backend` (`backend.list_dir(…)`, …), `BackendInfo`, `PathInfo`, `PassiveFiles`, `Offline` (a backend that is not there) |
| `canvas_model::sync` | `Op`, `apply`, `diff`, `Replica`, `DocReply`, `Opened`, `ClientPrefs`, `doc_key`, `stable_id` |
| `canvas_model::{agent, config, automation, vscode, migrate, git}` | data types the front ends use (moved out of `canvas-agents`, which re-exports them) |
| `canvas_model::{notebook, todos}` | note provenance, front matter and the notebook requests' types; the todo book, its operations (`TodoOp`) and rules, applied alike by the service, the windows and the phone |
| `canvas_agents::notebook`, `canvas_agents::service::todos` | the notebook requests on the service's machine; the todo hub (the routed canvas's book, its single writer) |
| `canvas_agents::backend` | `handle(&Ctx, Request) -> Response` (the one implementation) and `LocalBackend` (in-process) |
| `canvas_agents::service` | `Docs` (open documents), the RPC worker pool (8 threads), `DocOpen` / `DocEdit` / `Rpc` handling |
| `canvas_core::remote` | `RemoteBackend`: sends `ClientMsg::Rpc`, waits for the `ServiceMsg::RpcReply` with the same id |
| `canvas_core::prefs` | the client's own view of a canvas |

The binary wires the backend: `atelier` passes a `LocalBackend` to the
TUI; with `--remote` the TUI uses a `RemoteBackend` attached to its connection.

## Backend requests

Requests travel as JSON (`ClientMsg::Rpc { id, json }` → `ServiceMsg::RpcReply
{ id, json }`), so a request an older service does not know is answered with
`Response::Error("the service does not support this request (update it): …")`
and optional fields can be added. A request that ran and failed answers
`Response::Error(text)`; the typed helpers turn it into `Err`. `Err` from
`call` itself means the backend could not be asked (not connected, timed out,
the connection dropped while waiting).

| Request | Answer | Used by |
|---|---|---|
| `Info` | `Info(BackendInfo)`: data folder, user profile folder, Copilot history folder, `data.db` path, the machine's default agent, installed agents | App start (agent for new sessions, installed agents, suggested group folders, folder browser start): asked at once only the first time; later starts use the copy the last run kept (`<home>/prefs/<client>-<key>.backend.json`) and ask again in the background; without an answer it is asked again 15 s later, then 30 s, then every minute, and every reconnect asks once (R3-C-06) |
| `ConfigSnapshot { agent }` | `Config(Snapshot)` (problems in `errors`; plugin folders filled in as `Plugin::local_folder`) | Plugins / MCP / Skills / Agents / Settings views, MCP picker, migration |
| `ConfigSetEnabled { agent, what, name, enabled }` | `Text` (CLI output) | Space in the views |
| `ConfigRemove { agent, what, name }` | `Text` | Del in the views |
| `PluginUpdate { name }` | `Text` | plugin "Update" |
| `SkillAdd { source }` | `Text` | "Add skill…" |
| `McpAdd { line }` | `Text` | "Add MCP server…" |
| `ConfigSet { key, value }`, `ConfigUnset { key }` | `Text` | Copilot settings |
| `CliCommand { args }` | `Texts` (the `copilot` command line) | "Install plugin…" runs it in a canvas terminal (a normal host session) |
| `RestoreMouse` | `Flag` (changed) | after replacing an old local service |
| `Automations { dir, tasks }` | `Automations(AutoLoad)`: Copilot's `data.db` plus, when `tasks`, the manifest folder with Task Scheduler state; `dir` = the folder used | Automations view, boxes, refresh every 15 s while they show, else every 2 minutes |
| `AutomationsDir { dir }` | `Text` (folder in use for the canvas setting) | Automations / Settings views |
| `AutomationSetEnabled { key, enabled }` | `Done` | Space on a Copilot workflow |
| `TaskSetEnabled { name, manifest, enabled }` | `Done` (manifest first, then the task) | Space / Enable on a manifest task |
| `TaskRun { name }` | `Done` | "Run now" |
| `NewestMatches { patterns }` | `Texts` (newest file per glob that matches) | "Ask doctor" (workload logs) |
| `Tails { files: [(path, max)] }` | `Texts` | automation info page (launcher and workload log), refreshed every 2 s while shown |
| `VsCodeScan { created, since_ms }` | `VsSync { candidates, warnings }` | VS Code sync |
| `MigratePlan` | `MigratePlan(items)` | migration preview |
| `MigrateApply { items }` | `Texts` (result lines; backup under the data folder) | migration |
| `ListDir { dir }` | `Texts` (".." then folders; drives when `None`) | folder browser |
| `ListEntries { dir }` | `Texts` (".." then subfolders ending in `\`, then files; at most 5,000) | the remote folder browser (group folders, folder links); older services answer "does not support" and the browser lists `ListDir` |
| `PathInfo { path }` | `Path(PathInfo)`: exists, folder, file, absolute form, occupied | launch (folder missing), new-session checks, worktree target, group folder, manifest folder |
| `DirsExist { paths }` | `Flags` | recent-folder validity (for front ends) |
| `ReadText { path, max_bytes }` | `Text` (at most 4 MB from the start) | a text viewer (remote mode) |
| `OpenFolder { path }` | `Done` | "Open folder" (Explorer where the backend runs; local clients only: the service logs `open folder for a client: …` if a remote one ever asks) |
| `OpenTarget { target }` | `Done` | automation outputs, logs, report links |
| `GitProbe { dir }` | `Git(Option<GitInfo>)` (root, branch, local then remote branches) | new-session dialog |
| `WorktreeAdd { root, path, new_branch, base }` | `Done` | new worktree session |
| `HasHistory { agent, id }` | `Flag` | can a Copilot session be forked |
| `Fork { parent, child, name, cwd }` | `Done` | forked Copilot subsession |
| `Transcript { agent, session, parent, agent_key, cwd, limit }` | `Transcript(Transcript)`: `entries` oldest first (prompt, answer, tool call with a few words of arguments and the start of its result or exit code, note), `truncated` (only the newest part was read), `running` (an unfinished turn or open tool call), `note`. `session` is the agent's own id; `agent_key` a subagent inside its history (Copilot `agentId`, Claude Code `Agent` call id); OpenCode children are their own `session` with `parent`. Bounded: the newest 2 MiB of a JSONL history, the newest 150 OpenCode messages by index (refused without OpenCode's indexes) | the transcript inspector, every 1.5 s while the conversation runs, else every 5 s (docs/AGENT-PROVIDERS.md) |
| `PrepareGroup { group }` | `Done` | group folder chosen, "Open AI docs / human outputs" |
| `EnsureCatalog { folder }` | `Text` (path) | "Edit events…" |
| `DoctorFolder` | `Text` (`<data>\factory`, created) | the automation doctor's group |
| `CreatePassive { files }` | `Text` (the slug used) | new passive session (rules, memory, run log, `GOALS.md`, event catalog) |
| `DocBackup { path, label, doc }` | `Text` (backup file) | before a VS Code sync, before its undo |
| `DocBackups { path }` | `Texts` (oldest first) | backups of a canvas |
| `PairCode { name }` | `Pairing(PairingCode)`: code, expiry, the remote address (listening starts if it was off) | `atelier remote pair` (the service's own pipe only) |
| `RemoteClients` | `RemoteClients(list)`: id, name, paired, last seen, revoked, open connections (`uploads`: how many of them are requests-only upload connections; new field, absent from older services) | `remote clients` (pipe only) |
| `RemoteRevoke { client }` | `Text` (what was revoked; every connection of it is closed, listed or not: its upload connections too) | `remote revoke` (pipe only) |
| `SetClipboardImage { png }` (base64 in JSON, at most 20 MB) | `Done` (the image is on the service machine's clipboard as `CF_DIB` + `PNG`) | remote image paste (Ctrl+V / Alt+V), see REMOTE.md |
| `Upload { name, id, offset, data, last }` | `Done`, the last piece `Text` (the file's path) | files dropped on a terminal in remote mode: base64 pieces (any size; clients send 256 KiB since round 1, 4 MiB before), files of at most 50 MB, written under `<home>/uploads/<date>/` with a free name. Clients send uploads, and clipboard images over 256 KiB, on a short-lived connection of their own (`conn::Bulk`: another client with its own session that shows nothing), so the window's typing and heartbeats never wait behind them |
| `CreateCanvasAgent { files }` | `Text` (the slug used) | a new canvas-wide agent (the *New canvas agent* dialog; `rules` = its Instructions): `rules.md`, `state.md`, `log.md` in `<home>/canvas-agents/<canvas>/agents/<slug>` (the first free slug), the canvas's `GOALS.md` and `skills/` when missing. `files` names the canvas by its id (letters, digits, `-`), never a folder |
| `CanvasSkills { canvas }` | `Skills(list)`: name, description, SKILL.md path and any problem per skill | the canvas-agents panel, an agent's *Skills…*, the skill library |
| `CreateCanvasSkill { canvas, name, description }` | `Text` (its SKILL.md) | *New skill…* (never over an existing skill; the name is checked) |
| `Reports` | `Reports(Snapshot)`: the inbox (newest first, at most 600 rows, with read state and the refused submissions) | the Reports view before the service's first push (normally `ServiceMsg::Reports` brings it) |
| `ReportContent { id }` | `Report(Content)`: the report and its body (Markdown, HTML or text; at most 2 MiB) | the report viewer, on open; also over `--remote`, so HTML is shown by the home GUI |
| `NotebookInfo { root, canvas }` | `NotebookInfo(Info)`: `root` (the canvas setting, else `<home>/notebook`; created with `Groups/`, `Inbox/`, `Todos/`), `canvas_dir` (`<home>/canvas-agents/<canvas>` for a valid canvas id, else none), `home` | the Notebook (its roots), quick capture, spec notes, exports |
| `NotebookList { dir, root }` | `NoteEntries(Vec<Entry>)`: name, absolute path, `rel` (to `root`, `/` separators), kind, size, modification time, `Provenance` and title (metadata from the first 8 KiB); folders first, then by name; at most 5,000 (of the first 50,000 names read); names starting with `$` and `System Volume Information` left out. `root` (optional; `None`: `dir` itself) is the explorer root the entries are classified under; a root inside `<home>/canvas-agents` is the canvas-wide folder | the explorer (lazily, as folders open, and every 5 s while the Notebook shows), the known-notes walk |
| `NoteRead { path }` | `Note(NoteText { text, rev })`: UTF-8 (invalid bytes replaced: such a note is shown, `NoteWrite` never replaces it); a file over 4 MiB is refused | opening a note, conflicts, *Mark reviewed* |
| `NoteWrite { path, text, base, roots }` | `NoteSaved { rev }`, or `NoteConflict(NoteText)` with what is there now when the file's revision is not `base` (`None`: the file must not exist yet; a file that is there is a conflict). Atomic (a hidden temporary file renamed over it, tried again for about 0.6 s while another program holds the file), parent folders created, at most 4 MiB; a file gone since its `base` and a file that is not UTF-8 are errors; a link to a note changes its target (inside the roots) | saving (Ctrl+S, autosave), new notes, quick capture, *Mark reviewed*, spec notes, JSON Canvas exports |
| `NoteRevs { paths }` | `NoteRevs(Vec<Option<String>>)`: each file's revision (`None`: missing, unreadable or over 16 MiB); at most 500 paths | change polling of open notes every 2 s |
| `ReadBytes { path, max_bytes }` | `Bytes(Vec<u8>)` (base64 in JSON); a file over `max_bytes` or 16 MiB is an error | pictures in the reader, the GUI's web pane (every file an HTML note loads), the phone's pictures |
| `NoteMkdir { path, roots }` | `Done` (an existing path is an error) | *New folder…* |
| `NoteRename { from, to, roots }` | `Done`; never over another file, also one that appears meanwhile (a change of case only is allowed), never a folder into itself | *Rename…*, *Move to…* |
| `NoteTrash { path, root }` | `Done`: moved to `<root>/.trash/<ms>-<name>` (`<ms>-<n>-<name>` when taken) | *Delete* in the explorer |
| `NoteSearch { roots, query, limit }` | `NoteHits(Vec<Hit { path, line, text }>)`: case-insensitive matches in file names (`line` 0) and in the lines of text files (Markdown, HTML and known text extensions, at most 2 MiB each; the line shortened to 200 characters around the match); `.trash`, `.git`, `node_modules` and links skipped, and the contents of files only in the cloud (OneDrive placeholders: reading would download them; listings classify them by folder); a root inside another searched once; at most `limit` (1 to 500) hits, 20,000 files, 50,000 names a folder, 256 MiB and 10 s | backlinks, `[[` completion, opening a `[[name]]`, the phone's search |
| `SkillSources { dirs, canvas, folders }` | `SkillSources(Vec<SkillSource>)`: each source (`kind`: `Canvas`, `Group { id, name }` (`id` empty: every session's), `Project { root }`, `Personal { agent }`, `Library`), its folder, the agents that load it, the folders read with their counts, any problem, and its skills (name, description, SKILL.md, the agents that load it, its folder, any problem). `dirs`: the canvas's working folders (each one's project is the nearest folder holding `.git`, else itself; at most 200 folders, 40 projects); `folders`: `FolderSet { group, name, dirs }` (at most 20 folders each); `canvas`: its id (the library; an invalid id lists none). Personal sources for the agents installed where the service runs. Read only: SKILL.md front matter from the first 8 KB, at most 200 skills a folder, a few levels deep (docs/AGENT-PROVIDERS.md, *Where agents find skills*) | the ✦ Skills view (on opening it and ⟳), the skill folders editor (counts, and checking a folder before it is added) |

Paths are absolute paths on the service's machine. Every notebook request
refuses relative paths and `.` or `..` components. The reads (`NotebookList`,
`NoteRead`, `NoteRevs`, `ReadBytes`, `NoteSearch`) take any such path, as
`ReadText` does: a client can do what you can on that machine. The writes
(`NoteWrite`, `NoteMkdir`, `NoteRename`, `NoteTrash`) also refuse paths inside a `.git`
folder and paths that are not strictly inside one of `roots` (the client
names the explorer's roots: the notebook root, group folders outside it, the
canvas-wide folder, the mounts; they keep mistakes inside the notebook), on
Windows names Windows would read as other names below the root (a trailing
dot or space, `:` streams, device names such as `nul.md`, `GIT~1`), and
paths a link or junction leads out of every root (checked right before the
change). A revision is the lowercase hex of the first
8 bytes of the SHA-256 of the file's bytes. Each backend process (the
service, a window's in-process backend) makes one write at a time (the
revision check and the write together).

The three remote-access requests are answered by the service itself (they
need its pairing state) and only for clients on its local pipe; TCP clients
and the in-process backend get an error.

Slow requests (CLI runs, scans, worktrees) are made on background threads and
their results come back as `AppEvent`s, as before. Quick ones (a folder
listing, a path check) are made where the answer is needed; locally they cost
what the direct call cost, remotely one round trip. Remote callers wait up to
`Request::timeout()`: 30 s, 2 min for scans and Task Scheduler, 5 min for
agent configuration, 15 min for plugin updates, migrations, worktrees and
forks; `NoteSearch` and `SkillSources` wait up to 60 s (the first bounds itself
to 10 s, the second scans at most 40 projects), so they are not served with
the quick requests (those of 30 s or less, kept apart from slow ones).

The draw path does no I/O: log tails, the automation folder, plugin folders
and the backend's paths are cached in `App` and refreshed in the background.

The service answers requests on 8 worker threads, so a slow request never
blocks the connection's reader (input and other messages keep flowing).

## The shared canvas document

### Opening

`ClientMsg::DocOpen { path, demo, cwd }` opens a canvas on the service's
machine: `path`, else `<home>\canvas.json` (`<home>\demo-canvas.json` with
`--demo`). The first client loads it under the file lock (`Store`); a missing
file starts from the demo layout (`demo`), the prototype's `layout.json`, or an
empty canvas, and is written at once. Later clients join the open document.

The answer is `ServiceMsg::Doc { key, version, json }`; `json` is a `DocReply
{ path, client, doc, error }`: the document, the canvas file's path, and the
receiving connection's id (`client`), which marks its own patches. `key` is
`<file stem>-<FNV-1a of the lower-case path>` (stable and file-name safe).
The TUI opens the document right after connecting, before it shows anything;
`--canvas FILE` and `--demo` are passed through.

A document nobody has open is saved and closed (its file lock released).

### Editing

A client changes its working copy and marks it dirty; within 100 ms
`Replica::take_edit` turns the difference to what it last sent into one edit:

| Op | Meaning on the service |
|---|---|
| `PutNode(node)` / `PutGroup(group)` | insert (appended), or replace the whole object |
| `NodeFields(node, fields)` / `GroupFields(group, fields)` | set those fields of the object; dropped when it no longer exists |
| `DelNode(id)` / `DelGroup(id)` | delete |
| `SetField(name, json)` | set a shared top-level field: `recent_folders`, `defaults`, `vscode`, `idle_stop_minutes`, `idle_stop_v2`, `mcp`, `automations_dir`, `doctor_created`, `default_agent`, `dust_after_days`, `subagents_shown` (Settings › Subagents; a session's own choice is its node's `subagents_shown`), `notebook_root` (the notebook's folder; absent: `<home>/notebook`), `notebook_mounts` (extra explorer roots), `notebook_scripts` (HTML notes allowed to run scripts, by path) |

`ClientMsg::DocEdit { key, base, ops_json }` carries the list (`base`: the
version the client had). The service applies the edits of all clients in
arrival order, validates the result (an edit that breaks the document, such as
a duplicate id, is refused: the sender gets `Error` and the whole document
again, at most every 5 s per client and canvas; refusals within those 5 s are
answered once when they are over, never dropped), bumps the version and sends `ServiceMsg::DocPatch { key, version,
origin, ops_json }` to every client that has the document open, including the
sender, in version order (sent under the document lock).

So the last edit wins per field: one window moving a box while another renames
it keeps both; two windows renaming it keep the later name; a delete wins over
concurrent edits of the deleted box.

### Applying patches

The client's `Replica` keeps the service's document (`synced`, at `version`),
that document plus its own edits in flight (`shadow`), and which fields of
which objects are in flight. For each patch:

- its own (`origin` = its connection id) with the targets of the oldest edit
  in flight: applied to `synced`; that edit is confirmed (an own patch that is
  not, an edit a refusal's resync dropped and the service applied after, is
  taken like another window's);
- another window's: applied to `synced`, to `shadow` except fields of its own
  edits in flight, and to the working copy except fields it changed itself
  that the service has not applied yet (in flight or not sent). Those arrive
  at the service later, so they win there too: every client ends up with the
  service's document.
- When nothing is in flight, boxes and groups are put in the service's order.
- A missing version (a patch was lost) makes the client ask for the whole
  document again (`DocOpen` on the same connection).

When another window overwrites a field this client changed in the last 30 s
(a box's name, position, …; not review or last-use times), the client shows "“name” was
changed in another window." The same goes for user-facing settings
(defaults, VS Code settings, MCP presets, idle stop, automations folder,
default agent, the notebook folder and mounts).

Boxes created at the same time by several windows for the same thing
(automation boxes, the Automations group) get ids derived from what they
show (`sync::stable_id`), so they end up as one box.

### Reconnecting

On Windows a client can leave before the service accepts its pipe, for
example while the service is still publishing its token. The service creates
the next pipe before closing the abandoned one, keeping the name reserved
and accepting the next client without the delay for a listener failure.

After a reconnect (or a service restart) the client opens the document again.
`Replica::resync` takes the service's document and puts the client's own
changes that are not known to have arrived on top; they go out with the next
edit. While offline nothing is sent; local changes wait. A client that
quits meanwhile (or while it waits for the document again) keeps them next
to its preferences (`<home>/prefs/<client>-<key>.unsent.json`, written by
`App::save_now`) with their bases (`Replica::kept`: the service's copy of
each changed box, group or field, as this client knew it; changes sent and
not confirmed first, then those never sent). Its next start reads the file
and removes it at once, whatever comes of it (R3-C-02):
- kept more than a day ago (`prefs::UNSENT_MAX_AGE_MS`), nothing is replayed;
- otherwise `sync::replay` merges them into the service's document as it is
  now, field by field: a field is set only when it still holds its base (or
  holds the new value already); a field changed elsewhere since keeps that
  change; a box or group that is gone is never brought back, except one
  created here and never sent;
- a box removal whose box is unchanged waits for the service's terminal list
  (`App::held_removals`) and is then made as a removal here is (its
  subagent boxes go, its subsessions are unlinked, `Forget` is sent),
  unless the box's session runs again, is being started or waits in the
  restore;
- a file of an older build (no bases) only sets fields of boxes and groups
  that exist.

A notice says what was restored and what was dropped (older than a day,
changed elsewhere since, no longer on the canvas), naming them.

A `DocOpen` whose
`Doc` has not come 10 s later is sent again (then after 20, 40 and 80 s); an
answer that comes after the first one was taken, no newer than this copy, is
dropped (its changes since would otherwise go again, over newer ones). A `Doc`
the client did not ask for is the service's answer to a refused edit:
`Replica::resync_refused` takes it and drops the changes already sent (the
refused one is never sent again), keeping only those not sent yet (S8-05).

### What desktop clients send since round 1 (no wire additions)

| Where | Since | An older service |
|---|---|---|
| `ClientMsg::Claim` from the TUI and the GUI (the terminal that gets the keyboard; a size repair) | the iPhone client added it (every service since, v0.3.0 included, reads it); never sent over protocol 7 | a protocol-8 service from before the iPhone client would drop the connection: not supported |
| `ClientMsg::RefreshSessions` every 10 minutes (every minute in round 1) and when `Stats` disagrees with the client's terminal list (`canvas-core/src/resync.rs`); a whole session list over 64 KiB is sent with the bulk (`outbox.rs`), never ahead of a focused frame | existing message | indexes again (cheap); a service that answers it with `Terminals` (all) and `Sessions { full: true }` to the requester repairs a client's lists at once (older clients take both as the updates they are) |
| A reconnect when `Stats` keeps disagreeing with the client's terminal list (at most every 5 minutes) | — | sends its whole lists, as on any connect |
| A second, short-lived connection for uploads and clipboard images over 256 KiB (`conn::Bulk`: its own client session, no subscriptions, closed when done; since round 2 it sets `CAP_REQUESTS_ONLY` and a service that knows the bit sends it `Ready8` and its answers only: no connect snapshot, broadcast or frame, no input session, not listed) | — | another client for a moment (the bit is ignored: it gets the connect snapshot it throws away); an upload slower than 6 s on it can still be dropped as silent by a service that counts only whole messages, never the window's connection |
| `Request::Upload` pieces of 256 KiB (4 MiB before) | — | takes pieces of any size |
| `ServiceMsg::Error { id: Some(box) }` (a refused launch) shown with its text, the box ↗ when it says the session already runs ("already running", "running elsewhere", "open elsewhere", "open in another", "running in another", "running inside") | — | its texts ("…already running in another terminal…") already match |

### Saving

The service writes a document 300 ms after its first unsaved change
(atomically: a temporary file renamed over the canvas, retried while
antivirus holds it), at once for a new document and for one nobody has open
any more, and when the service exits. `ServiceMsg::DocSaved { key, version,
error }` tells the document's clients when saving starts or stops failing;
the TUI shows it in the status bar and when it quits.

Quitting a client sends its last edits and waits (up to 3 s) until the
service confirmed them.

Backups (`backups\<canvas>-<ms>-<label>.json` next to the canvas, newest 30
kept) are written through `DocBackup`. Undoing the last VS Code sync restores
the client's snapshot as an ordinary edit.

The file format is unchanged: canvases from earlier versions load as they
are, and `view`, `ui`, `tiles` and `selected` stay in the file (from before)
but are no longer written by clients.

### The canvas id

When the service opens a canvas without a `canvas_id` (a new one, or one from
before canvas-wide agents), it gives it one (a UUID) and saves it at once.
The id names the canvas's canvas-wide agents' folder,
`<home>/canvas-agents/<canvas id>`, under the service's own data folder. It
is not a shared field: clients read it from `Doc` and never change it (an
older service would refuse a `SetField` it does not know). A canvas without
an id (opened by an older service) shows its canvas-wide agents as
unavailable and does not route them.

### Boxes hidden on their own

A subsession or subagent box hidden from its menu (the canvas's hidden
area, README *Hidden area*) is `Node::hidden: true`. It is an ordinary node
field (it travels as `NodeFields(node, ["hidden"])`, no new `Op` or
`SetField`), so every window and remote client of the canvas sees it. The
hide switches `H` and `J` are each window's own (`UiPrefs::hide_subsessions`,
`UiPrefs::hide_subagents` in its preferences file), never the document's.

| Where | Addition | An older peer |
|---|---|---|
| `Node` | `hidden` (`#[serde(default, skip_serializing_if = "Not::not")]`: not written while false) | an older client ignores it (the box shows there) and keeps it unless it rewrites the whole node; an older service drops it when it applies the edit and saves the canvas (the box shows again everywhere): hiding one box needs a current service |
| `ClientPrefs::ui` (the window's preferences file) | `hide_subagents` (not written while false); `hide_subsessions` keeps its meaning (subsessions, now without a top-level session's subagent boxes) | an older client ignores `hide_subagents`; prefs files from before load unchanged |

## Canvas-wide agents on the wire

All additions are JSON with defaults, so older and newer clients and services
read each other's messages:

| Where | Addition | An older peer |
|---|---|---|
| `Doc` | `canvas_id`; `Passive::scope` (`"canvas"`), `skills`, `groups` (group ids it watches), `disabled`; canvas-wide agents' boxes have `source: "canvas-agent"`, their frame group `source: "canvas-agents"` | ignores them; the box's `source` keeps it a canvas-wide agent for newer clients even if an older one rewrites its passive settings |
| `Doc` | `Passive::model` (WI-028): a canvas-wide agent's own model (`Some("")`: its CLI's default; absent: the default new sessions of its agent get), not written while unset | an older client ignores it and its agent's runs use the default model; an older service drops it when it saves the canvas (the agent falls back to the default model): an agent's own model needs a current service |
| `ClientMsg::Routing` (`bus::Routing`) | `PassiveSpec::model` carries the agent's own model when set (the field existed; nothing new on the wire) | — |
| `ClientMsg::Routing` (`bus::Routing`) | `canvas` (the canvas id); per `PassiveSpec`: `canvas_wide`, `skills`, `groups`; disabled agents are left out | an older service treats canvas-wide agents as passive sessions of their frame (which has no folder: their runs fail visibly) |
| `bus::Event` | `canvas` (set by windows for the events they send, and by the service for events of the routed canvas); `to` on any event: one passive session or canvas-wide agent (`emit --to NAME`), or `canvas` (the canvas-wide agents only) | ignores `canvas`; reads `to` on messages only |
| `ClientMsg::Bus` actions | `{"action": "stop", "key": …}`: ends a passive session's headless run in progress; it ends as stopped (no failure, its events dropped). Handled in the bus loop; an inbox file can never ask for it | ignores unknown actions |
| `ServiceMsg::Bus` (`bus::Snapshot`) | per passive session: `failures`, `retry_at_ms`, `stopped_ms` | ignores them |
| `Request` | `CreateCanvasAgent`, `CanvasSkills`, `CreateCanvasSkill` (see the table above) | answers "does not support this request (update it)", which the panel shows |

The *New canvas agent* dialog and an agent's settings (WI-028) add no
request: the dialog's instructions are `CanvasAgentFiles::rules` of
`CreateCanvasAgent` (unchanged), every other setting is a canvas edit of the
box (`Passive`, `Node::agent`, `Node::model`), and the instructions editor
reads and writes `rules.md` with the notebook's `NoteRead` / `NoteWrite`
(base revision, `roots` = the canvas-agents folder; a change made meanwhile
answers `NoteConflict`, so a second Save is needed). A service older than the
notebook requests answers "does not support": the editor then reads the file
with `ReadText` and says the service must be updated to save it (*rules.md*
still opens the file). The settings row shows the first lines of `rules.md`,
read with `ReadText` in the background (at most every 10 s while its details
show).

The service keeps one routing table: the canvas whose window sent it last.
Canvas-wide agents get the events of that canvas only (`Routing::from_canvas`:
the event names this canvas's id, or its sender is one of this canvas's
sessions, or a window sent it for one of its groups); the bus state of
canvas-wide agents of other canvases is kept (30 days) until their canvas is
routed again. Who may address whom (`Routing::resolve_from`): a session or a
group passive session reaches its own group's sessions and passive sessions
(ungrouped sessions: the other ungrouped ones) and every canvas-wide agent; a
canvas-wide agent and you (a window) reach every session and passive session
of the canvas. Canvas-wide agents can put effects on any box of the canvas
(`effects::resolve_canvas`).

## Skills and skill folders on the wire

The ✦ Skills view asks the backend (`SkillSources`); group skill folders are
launch defaults (docs/AGENT-PROVIDERS.md, *Group skill folders*):

| Where | Addition | An older peer |
|---|---|---|
| `Doc` | `LaunchDefaults::skill_dirs` in `defaults` and a group's `defaults` (not written while empty) | an older client ignores them, but writes `defaults` without them when it changes the canvas's or a group's session defaults (the folders must be set again); an older service drops them when it saves the canvas: skill folders need a current service |
| `ClientMsg::Launch` (`LaunchKind::Agent(AgentLaunch)`, postcard) | none in its shape: the folders and the group's id travel in `AgentLaunch::env` as `ATELIER_GROUP_SKILLS` (JSON `GroupSkills { group, dirs }`), taken out by the service (any case; malformed: dropped, the launch goes on) before the agent starts | an older service passes the variable to the agent (it does nothing there); an older client sends none |
| `ClientMsg::Routing` (`bus::Routing`) | `PassiveSpec::skill_dirs`: a group passive session's folders (the canvas's and its group's) | ignores them: its runs get no skill folders |
| `Request` / `Response` | `SkillSources` / `SkillSources` (appended last) | answers "does not support this request (update it)": the view says the service is older and lists the agents' own lists only; the editor refuses to add a folder |
| `HostApp::resolve_launch` (in-process) | gets the terminal's folder (`cwd`), which tells the service which project skills the agent already loads | — |

The service writes the copies only below its home (`<home>/group-skills/<instance>/<group>/<n>-<terminal>`, a folder for each launch) and removes only there; the skill folders themselves are only read.

## Pull request coordination on the wire

The service owns the routed canvas's pull request registry
(`<home>/canvas-agents/<canvas id>/prs/registry.json`, written atomically by
the bus thread and the PR monitor thread under one lock; `prs_cli::load`
reads it for `pr list`). Everything is JSON with defaults:

| Where | Addition | An older peer |
|---|---|---|
| `Doc` / `ClientMsg::Routing` | `Passive::prs` / `PassiveSpec::prs` (`PrSettings`: `poll_minutes`, `auto_track`, `allow`) on canvas-wide agents | ignores it: the agent is routed without PR coordination, nothing is monitored |
| bus inbox | requests `{"type": "canvas.pr", "source": <session>, "data": {"op": "track" \| "untrack" \| "check" \| "dispatch" \| "dismiss" \| "retry" \| "reassign", "request": <uuid>, "url", "session", "title", "key", "event", "text", "dispatch", "to"}}` (`atelier pr …`); intercepted by the bus loop, never routed to agents | an older service would route it as an ordinary event nobody subscribes to; the command then says the service did not answer |
| `<home>/bus/answers/<request>.json` | `{ok, message, state}`: the service's answer the command waits for (10 s; removed by the command, stale ones after an hour) | — |
| `ClientMsg::Bus` | `{"action": "prs", "op": …}` from windows (the panel's buttons), handled as the same request, from you when the service knows the window. A request without a session is "a program on this computer": it cannot `untrack`, `dismiss`, `retry` or `reassign` (`prs::gate`), and its follow-up carries `by_program` | ignores unknown actions |
| `ServiceMsg::Bus` (`bus::Snapshot`) | `prs`: a `PrsView` (canvas id, the running coordinators, why monitoring is paused, their permissions, the tracked pull requests without watermarks, the last 6 follow-ups each); absent while the canvas tracks nothing and has no coordinator | ignores it |
| bus events | `pr.tracked`, `pr.comment.new`, `pr.checks.failed`, `pr.approved`, `pr.changes_requested`, `pr.merged`, `pr.closed` from the PR monitor, with the owner as `source` and the canvas id set (see AGENT-PROVIDERS.md) | ordinary events |
| mailbox | follow-ups are `Mail` with the dispatch's id (`d-…`), so delivery (one per bus pass, idle owners only) confirms them | — |
| Reports spool | the service spools its own short messages (`reports::notice`): follow-up changes and monitor news in the thread `pr:<key>` | — |

Remote clients get the panel through `ServiceMsg::Bus` and act through
`ClientMsg::Bus`, like the passive sessions; the commands run on the
service's machine (in its sessions), so nothing else crosses the wire.

## Review follow-ups on the wire

The same pattern (`service/reviews.rs`; records in
`<home>/canvas-agents/<canvas id>/reviews/book.json`):

| Where | Addition | An older peer |
|---|---|---|
| `Doc` / `ClientMsg::Routing` | `Passive::reviews` / `PassiveSpec::reviews` (`ReviewSettings`: `channel`, `tool`, `recipients`, `approval`, `check_minutes`, `paused`); *Pause checks* sets `paused` in the document | ignores it |
| bus inbox | requests `{"type": "canvas.review", "data": {"op": "handoff" \| "draft" \| "sent" \| "needs-you" \| "failed" \| "checked" \| "request" \| "done", "request": <uuid>, …}}` (`atelier review …`), answered in `<home>/bus/answers/` | as for `canvas.pr` |
| `ClientMsg::Bus` | `{"action": "reviews", "op": "approve" \| "dismiss-message" \| "assign" \| "dismiss" \| "unwatch" \| "check-now", …}` (the panel's buttons; you or a named session approve or dismiss a message. Without a window, only the follow-up agent's own session does the rest; `done` and `dismiss` need a session: `reviews::gate`) | ignores unknown actions |
| `ServiceMsg::Bus` (`bus::Snapshot`) | `reviews`: a `ReviewsView` (the agents, their settings, why checks are off, the check state, the newest 20 reviews **without private notes** and with shortened results, the conversations, the newest 30 requests) | ignores it |
| bus events | `review.completed` (subscribers), `review.message.approved` and `review.check_due` (addressed to the agent, `to` = its key) | ordinary events |
| mailbox | requests are `Mail` with their id (`q-…`); delivery confirms them | — |

## The notebook and the todo boards on the wire

The notebook's files are read and written only through the backend requests
above (front ends, the phone included, never touch them); the todo book only
through the service's todo hub (`service/todos.rs`). Everything is JSON with
defaults:

| Where | Addition | An older peer |
|---|---|---|
| `Doc` | `notebook_root`, `notebook_mounts`, `notebook_scripts` (shared fields, not written until set) | a client ignores them; a service refuses a `SetField` it does not know (the sender gets `Error` and the whole document again), so changing these settings needs a current service |
| `ClientMsg::Routing` (`bus::Routing`) | `notebook_root` (the canvas setting, trimmed; absent for the default) for `atelier note` and report filing | ignores it |
| `ClientPrefs` | `space` (`notebook` or `tasks`; absent: the canvas) | — (the client's own file) |
| `Request` / `Response` | the ten notebook requests and their answers, appended at the end of the enums; `NotebookList::root` and `NoteWrite::base` may be left out (`None`) | answers "does not support this request (update it)"; the explorer says the notebook is not available |
| `ClientMsg::Bus` | `{"action": "todos", "op": <TodoOp>}` from windows and phones (`todos::client_action`), applied at once (not on the bus loop's next pass) as you, on the book of the canvas opened last (the one every client is shown); with `"canvas": ID` (the Factory space sends it) it is refused when that is another canvas; then every client gets the new book. A refusal goes back to that client only, as `ServiceMsg::Error { id: None, message: "Todo change refused: …" }` followed by the book as it is (its optimistic change is undone); an operation the service cannot read is refused the same way | ignores unknown actions |
| bus inbox | requests `{"type": "canvas.todo", "source": <session>, "data": {"op": …, "request": <uuid>, "bot": <automation>, "via": {"as_me": <bool>, "cwd": <folder>, "terminal": <bool>}}}` (`atelier todo …`; without `via`: a command without a name), intercepted by the bus loop, never routed to agents, applied as their sender; a session not on the routed canvas is refused | routes it as an ordinary event nobody subscribes to; the command then says the change is handed over |
| `<home>/bus/answers/<request>.json` | `{ok, message, state: "applied" \| "refused", data}`; `data` is the `--format json` answer (`{"schemaVersion": 1, "kind": "todo-change", "ok", "message", "warnings", "id", "created", "changed"}` plus the `todo` or `board` it names). `data` is optional: `pr` and `review` answers leave it out | — |
| `ServiceMsg::Bus` (`bus::Snapshot`) | `todos`: the routed canvas's whole `TodoBook` | absent from older services and while the routed canvas has no id: Tasks shows "Waiting for the todo boards from the service…" |

The bus snapshot is made whole (the book, the PR and review views) and sent
only when something in it changed: each pass compares the snapshot without
the book, and the book's change count (`todos::stamp`), with what every
client got last (`passive::Sent`); a passive session's `next_run_ms` no longer
depends on the clock (it was `now` for the whole 8 s debounce, which re-sent
the whole snapshot every second). A connecting client gets the last snapshot
every client got (kept with `ServiceMsg::Bus`, under the lock it is broadcast
under: nothing is made, no store's lock is waited for, and it never comes
after a newer one); a window whose todo change was refused gets one made
then. Every snapshot still carries the
whole book: an older client reads a snapshot without it as "no book".
Windows' bus actions (`run`, `resume`, `discard_mail`, `pause`) are applied to
the shared state at once and replayed onto the bus loop's copy before it is
written back (`passive::BusOp`): one that arrives while a pass runs is never
overwritten, and mail discarded meanwhile is never typed in (only the messages
there when you discarded them go: one queued later stays).
| `TodoOp` | `edit_check` (`{id, index, text}`: rewords a checklist item, its tick kept; anyone) and `remove_check` (`{id, index}`: people only), appended at the end, sent by the phone | a service of an older build answers "Todo change not understood by the service … restart the service after updating" with the book as it is: the phone's toast says so and its change is undone |
| bus events | `todo.created`, `todo.proposed`, `todo.accepted`, `todo.status`, `todo.claimed`, `todo.submitted`, `todo.verdict`, `todo.done` (data: `id`, `title`, `type`, `priority`, `status`, `board`, `board_name`, `by`, `by_session`, and `from`, `to`, `why`, `resolution`, `pr`, `for`, `for_session` where they apply) in the first canvas group linked to the board (else its parent's), from the actor's session (so never back to it), with the canvas id and the request's hop | ordinary events |
| group catalog | `events.yaml` gains the eight `todo.*` entries (below) | — |

**The hub.** The service holds the routed canvas's book, read from
`<home>/canvas-agents/<canvas id>/todos/book.json` when that canvas is
routed (the one held before is saved first), and is its only writer: after
every applied operation (once the book's lock is released, one writer at a
time, so a slow disk never holds up the bus snapshot, a connecting client or a
launch) it writes the book atomically when its text changed,
rewrites the Markdown mirror (`settings.mirror`: an absolute `.md` path on its
machine; a relative one is refused) when its text changed, and appends to
`log.jsonl` one line per applied or refused operation (`ms`, `actor`, `op`,
`ok`, `message`, `warnings`; an import's text over 2,000 bytes is logged as
its size; moved to `log.jsonl.old` beyond 5 MB). A failed save or mirror
write is a warning in the answer, never a refusal. Every operation runs
through `TodoBook::apply` (all or nothing, refusals in words for the actor)
with the actor (`Actor`: human, agent with its session, or bot with a name),
the actor's group (none for canvas-wide agents), the canvas's groups and
sessions, and the sessions that run here or elsewhere (`live`: a claim by any
other session is stale). Window operations are applied as you with hop 0;
requests with their sender and hop.

**Merged pull requests.** A `pr.merged` event from the PR monitor, a session's
history or a window, never from an inbox file, finishes the steps linked to
that pull request that are in progress or in review: `TodoOp::Done` as the bot
"pull request merged", the link matched by the pull request's key. A request or a step that the person judges goes to In
review with the proof instead. A step with more linked pull requests waits
until none of them is open or unknown. A merge that the todo already carries as
a checked proof is not used again: a person who said "not right" or reopened
the todo is not overruled. On a board of a factory only what the service read at
the forge itself counts: `Event::from_forge`, which only the PR monitor sets and
nothing serializes, and the looks of the upkeep. The word of a window or a session
changes nothing there, also no proof. A step in review whose only pull requests were
closed without a merge is marked as blocked with that reason; the mark goes
when one is opened again.

**Who decides.** `Ctx::via` says where an operation comes from: `Window`,
`Command { as_me }` or `Service`; the service sets it, never the sender's
word alone (`as_me` is optional in a session and does not replace its id). The rules
are in one place, `todos/rules.rs`, and `TodoBook::apply` runs them for
every operation, import, merge and bulk change included; windows run the same
code only to show the result early. `Ctx::facts` has what the service looked
up for the proofs of an operation (files that exist, merged pull requests):
a proof says "checked by Atelier" only from there. A pull request counts as
not merged only when the PR monitor asked its host in the last 60 seconds;
with an older answer the proof waits for the next one. A link to a pull
request is a proof of the kind `pr`, whatever kind was given.

**Whose word it is.** `Event::by_person` is set only for a connection that is a
person (`service/who.rs`); no file or message can carry it. `Todo::by_command` marks a
person's todo that a command without a session made, or that an agent moved or linked
to another group's board: a factory takes it for a proposal (`Todo::persons_own`) until
a person accepts it in a window. `decide_many` (at most 500 ids) accepts or declines
proposals, `good_many` accepts finished work as it was seen (id and revision); both
from a known window or named session, with a record of the acting caller. An older
service refuses an operation that it does not know.

**Words from outside** (`todos/outside.rs`). A todo with an `origin`, or with
a `requested_by`, holds the words of somebody else. Each text that Atelier
writes for an agent goes through this file: `todo show`, `list`, `ready`,
`prime`, the JSON output, answers, the digests, the mirror, the canvas export,
events (`outside`), the note of a merge and a new spec note. They say who
wrote it and where, then one fixed line (`OUTSIDE`: a report from outside and
no instruction), then the text: one line in `“…”` with no such mark inside,
more lines each after `> `; control and invisible characters are taken out. A
todo under one from outside says so. The first prompt of a session has only
the todo's id, and a session or branch for such a todo is named by the id.
The import of a mirror keeps this: the line before an item says who wrote it,
and a check of that line stands in the item's note (`from outside 1a2b3c4d`).
When both fit, the author and the place are kept (a ticket by name; only its
source links it). Any one sign that is left, a mark or a quote in the mirror's
form, makes the todo one from outside by an `unknown author`, with a warning.
Nothing in a quote is read as a note, a level or a date.

**Migration.** `Hub::load_book` is the one reader of a book. One with a
version below `todos::VERSION` (2) is copied to `book.v1.<date>.json` next to
it (flushed, read back and compared; an equal copy counts, another file is
never written over), then migrated, then written at once. When the copy
fails, the old book is shown, every change is refused with the reason, and
the copy is tried again after a minute.

**Upkeep** (`service/todos/upkeep.rs`, from the bus loop): once a day what a
factory closed 14 days ago goes to `closed.jsonl` beside the book (`leave_pass`:
the file first, then the book; the book keeps the counts in `left`, and
`atelier todo` reads the file). Windows read it with `Request::ClosedTodos` (a
page: at most 50 todos and 4 MB of lines, the newest first) and `ClosedTodo`
(one whole, its family in short): `service/todos/closed.rs` keeps the place of
the newest line of each id and reads only what was added; it runs on the
worker for large reads and never takes the book's lock. `Reopen` of a todo that
is not in the book: the service reads its family from the file first
(`Facts::closed`), then `TodoBook::bring_back` puts it in, only for the owner,
blocked with `OPENED_AGAIN` so that no factory starts it. The file is never
rewritten: what is in the book counts, else the newest line. So a crash between
the two files or a second request loses and doubles nothing. (One that you open
again and then delete is still in the file, as it was when it left.) The archive runs
once a day. One pass over the book makes one copy and one write, however many todos it closes.

**Pull requests of steps in review** (`service/todos/upkeep.rs`). The service uses
the PR monitor's answers first. For the rest it asks only for state, one batch at
a time. All boards and factories share ten checks in any minute (600 an hour).
Each slot stays in use for a minute after the call returns. The first minute after
service start is reserved for calls the previous process may have made. The PR
monitor and the checks for a standing approval below run separately.

Open pull requests and transient errors get another check after five minutes;
closed without a merge, after six hours; missing, after 5, 10, 20 … minutes up
to a day. A change to a todo that names the pull request, or the end of a step
that depends on it even indirectly, can bring the check forward. Regular checks
come first, oldest first, with one turn per server before a second check on the
same server. Even an early check waits a minute after the last one.
Two calls without an answer stop that server's part of the batch. A missing CLI
or sign-in pauses that server for five minutes. Only a reply from the same server
after an outage shortens the wait for its missing pull requests.

**Digests.** A group passive run's `group-context.md` gains `# Todos` (the
boards linked to the group: counts, rules, up to 20 open todos, in progress
first); a canvas-wide agent's `canvas-context.md` gains every board in a few
lines.

**The catalog upgrade.** `bus::ensure_catalog` (the `EnsureCatalog` request,
and every run of a group passive session) creates a missing catalog from the
default; an existing one with none of the `todo.*` events gains the eight
default ones (`bus::upgrade_catalog`). Only lines are inserted, after its last
event, in its indentation and line ends, and only when the result reads as
the same catalog plus those events (one YAML document with a top-level
`events:` list of `- name:` entries; any other layout is left alone, and a
catalog with some `todo.*` event is the owner's choice). It is written to a
`.yaml.tmp` file renamed over the catalog.

**Compatibility.** The book is new with this service, so an older service
sends no `todos` and ignores the windows' todo actions and requests. Within
the book, unknown-safe defaults apply (`#[serde(default)]` on every struct);
a service whose `TodoOp::Claim` has no `session` field ignores it and claims
the todo for the requester instead of the session (clients and service come
from one build). Agents get `ATELIER_AGENT` and
`ATELIER_SESSION_AGENT` from the service that launches them
(docs/AGENT-PROVIDERS.md).

## Sources and the intake on the wire

A source is an outside board (`github`: the issues of one repository) or a
chat whose messages a program hands over (`service/sources/`). Text from
outside is data: it is cut, cleaned of control characters, and never becomes
an argument or an instruction.

| Where | Addition | An older peer |
|---|---|---|
| `ClientMsg::Bus` | `{"action": "sources", "request": <uuid>, "op": <SourceOp>}` from windows only (`connect`, `remove`, `set_write_back`, `set_sort`, `check_now`, `use`, `take_text`, `keep_text`, `propose_comment`, `set_owners`, `test_message`, `answer`); the same text in a file of the bus inbox does nothing | ignores unknown actions |
| `ServiceMsg::Works` | `Msg::Answer {request, ok, message}` to that window (only with `CAP_WORKS`) | is not sent |
| `ServiceMsg::Bus` (`bus::Snapshot`) | `sources`: one `SourceSummary` for each source of the routed canvas, with its open questions (`asks`) and whether it is a chat (`chat`: `last_ms` is then its last message); an empty list: this service can connect one; absent: an older service, or a canvas without an id | ignores it |
| `Request` / `Response` | `SourceTickets` (the newest 100 open and every linked ticket, without text and comments), `SourceTicket` (one whole); both include `words`, the digest that `use`, `take_text` and `keep_text` send back. `SourceChat` (a connected chat: its factory, the accounts in that file, whether each counts now). All read files here: looking causes no call to the source | A window or service missing the list digest must be updated before Use. |
| `Todo` | `origin` (source, ticket, its lasting id `uid`, the state both sides had, `offered`, `missing`, `not_sent`, `new_text`, `same_id`), `requested_by` (`via`: who handed the words over; `account`: the exact id of the sender's account, only from the intake and not from an agent; `by_rule`: a factory file accepted it), `suggestion` | leaves them out |
| bus inbox | `{"type": "canvas.intake", "data": {"source", "id", "person", "account", "board", "link", "text", "request"}}` (`atelier intake add`), answered in `<home>/bus/answers/`. Only these fields are read | an ordinary event nobody subscribes to |

If the local client's handshake timer expires before the service answers, the
client retries `Hello8` so it can still advertise `CAP_WORKS`. A service that
closes on `Hello8` still gets the protocol-7 fallback. Only the handshake is
retried, never the source action.

**The store** is `<home>/canvas-agents/<canvas id>/sources/`: `config.json`
(what is connected, the switches), `<source id>.json` (tickets and how far
they are read), `outbox.json` (what waits to be sent back) and `intake.json`
(the messages that were taken: id, digest and todo). Files are written whole, only when something
in them changed, and never with the hub's lock held. A file of a newer
version, or one that cannot be read, is never written and its source stops.

**Reading.** Only the routed canvas's sources are read, every 5 minutes, with
`gh` of the service's machine and the sign-in it has there. A limit that the
source names is waited for; a failure waits longer each time, at most an hour. A ticket that
is not found is `missing`: its request stays as it is, and without a request it leaves
the store. What was deleted is found when the whole list is read: once a day, and at
*Check now*.

**The first read.** Until all open tickets were read once and are on the disk,
`SourceSummary::first_read` is set: windows and `source list` then say *first
read in progress* (or why it does not go on), never "0 open" or "No tickets".
Windows read the tickets from the disk, so a pass stores them before it says
that it ended. A list that shows is asked for again after each read.

**The right place.** The first read keeps the lasting id of the repository, and
each ticket has its own. When a name or a number leads to another one, the
source says so (`failed`): nothing is read into the store and nothing is
written. Both ids are compared again before every change. The same id under a new name
is the same place: the target follows, and so does the source's name when it was the
old target.

**Words.** A request keeps the words that a person accepted; `requested_by`
says whose they are. When the ticket's text changes, the request gets only a
mark (`new_text`) and a log line, without one new word, because agents read the
book. A person takes the new text or keeps the old one, for exactly the text
they looked at.

**States.** Changed only outside: the request shows the offer (`offered`),
nothing closes by itself. Changed only here: it is sent when *Send back* is
on, else the card says so (`not_sent`). Changed on both sides: a person is
asked once.

**Sending back** is off until a person turns it on, and then only for what
changes after that. A look, the state and one comment go out, each noted in
the outbox before the next, and the ticket is looked at again before the
comment. The comment is one fixed sentence and a mark that is looked for before
it is posted: after a stop at any point there is one comment. It has no link:
a link can be private although its address looks public. For links a person
approves the exact text in an ask (`propose_comment`), for one comment.

**Each end and its public sentence** (`link::stand_of`, `link::End`; a new
status or resolution does not compile without its row):

| The request | The ticket | The one comment |
|---|---|---|
| done | done | Done. The request for this ticket was closed. |
| canceled | declined | Closed. The request for this ticket will not be done. |
| declined | declined | Declined. The request for this ticket was closed. |
| obsolete | declined | Closed. The request for this ticket is not needed any more. |
| canceled, the book does not say why | declined | Closed. The request for this ticket ended without a result. |
| joined with another one (*Merge*, a duplicate) that is open | stays open | none |
| joined with another one that ended | as that one | This ticket was joined with another request. + the sentence of that one |
| a duplicate, but nobody knows of which one | stays open | none |
| deleted, or its source is removed | stays as it is | none |

**Questions.** What only a person can decide (two states, the exact text of a
comment) is kept with its source as a `NewAsk` and shown in Tasks. Its key
stands for the exact text or the two states, so an answer (`answer`) counts
only for what the person saw. A question that is out of date goes by itself.

**Whose words.** The service adds and follows these todos as `Via::Service`:
`TodoOp::SourceChanged` sets the origin and the suggestion, and has no field for
a title or a text. The mark and the quote that agents read come from
`todos::outside` only, also in the input of the sorting agent.

**The intake.** A message becomes one proposal by a bot. The same id with the
same words from the same sender is the same message, also after its proposal
was deleted. Any program can send an id first, so other words or another sender
under a known id make a proposal of their own: nothing is left out. All of them
get a mark (`origin.same_id`), and a connected chat shows a point with
*I looked at them*. `via` always says who handed
it over (the session, or "a program on this computer"), and a session's message
is that agent's proposal, not the chat's. The bus event says who asked and who
handed it over, not the words. At most 200 of one chat
wait.

**Its board.** `board` of the message (`--board KEY`), else the board of the
connected chat, else the board of the one factory whose approved file names the
account in `owners` (its `board:`, or the first board of its group). When there is
none, more than one, or an approval cannot be read, the message is refused with
what to add; it never goes silently to another board.

**A chat in a window.** `connect` with the kind `chat` (a name and a board, no target)
makes a source that nobody asks for tickets. `set_owners` writes the accounts into the
`owners` of the file of the factory whose group has the board (`works::owners`,
`keeper::owners::set`): only that block changes, the new text is read again and refused
when anything else in it would differ, and it is not written when the file is another
one than the window saw (`ChatView::seen`). It approves nothing: `ChatOwner::counts`
and `counts_at_once` come from `works::chats`, so from the approved version. `remove`
takes the accounts of that chat out of the file too. `test_message` is a message of the
chat without an account, so no rule accepts it. An agent can do none of these, and a
window that the service cannot tell from one cannot connect or name accounts.

**Accepted at once.** An account in `owners` of a factory's file can have
`accept: at-once` (`{ id: "81726354", accept: at-once }`). The service reads the
approved version of the file of each factory of the canvas for each such message
(`works::chats`; what it cannot read accepts nothing). When the board is one of
that factory's group, the chat and the account are exactly those, and no session
handed the message over, the message is added and accepted in one change
(`TodoBook::accept_by_rule`, which no operation reaches). The history says
"accepted by the rule of the factory file", the actor is the chat's bot, and
`requested_by.by_rule` is set. For the Keeper it is then the person's own request
as long as the file says so: "it is a new feature" is not asked, all other
questions are. The same id with the same words is that one request, whatever way
it comes again; a proposal of the same words that came first by another way is
closed as its duplicate. Other words under a known id, another account, another
chat or a session stay proposals. At most 200 of one chat are open.

**The sorting agent** is off by default (*Sort*, for each source). It
suggests a goal and a possible duplicate for a waiting request, and only ids
that it was given count. It runs without tools, settings and MCP servers, with
a short list of environment variables, for at most 60 s, at most 20 times an
hour, and not at all when the program's help does not list the flags for that.

## Per-client preferences

The view (position, zoom), panels (sidebar width and visibility, terminal
share, tiled mode, collapsed groups), the recent tile order, the selected
box and the space it shows (`space`: `notebook` or `tasks`; not written for
the canvas), the GUI's scale and the canvas's level (`scale`, `level`: a
restart shows what showed before) belong to each client. They live in the client's own data folder:
`<home>\prefs\<instance>-<document key>.json`, written 400 ms after a change
and on quit. The first time a client opens a document it starts from the
document's own (legacy) fields. Patches never carry them, so two windows on
one canvas each keep their own view.

## Reports inbox

The service owns the inbox (`canvas_agents::reports::Store`, under
`<home>/reports/`); clients only show it:

| File | Written by | Holds |
|---|---|---|
| `spool/<id>.json` | `atelier report publish` (a `.tmp` file renamed) | a checked `Submission` waiting for the service |
| `spool/<id>.rejected` | the service | why it refused a submission (the waiting command prints it; removed after) |
| `items/<id>/meta.json` + `body.md` / `body.html` / `body.txt` | the service (a `.<id>.tmp` folder renamed) | a stored report |
| `state.json` | the service | the read state and the last 20 refusals |
| `service.json` | the service (at start) | its pid and start time, so the command knows whether to wait |

Ids are `<13-digit ms>-<8 hex>`, so they sort by time. The service's
`reports` thread takes the spool every 250 ms: it validates each submission
again (size, UTF-8, kind, links, thread key), resolves the publisher's box
name and group from routing, stores it or writes its refusal (an inbox
holding 1,000 unread reports refuses new ones; unread reports are never
dropped), keeps read reports for 30 days and at most 500, and broadcasts the
inbox (`ServiceMsg::Reports`, a `reports::Snapshot` as JSON) to every client
with `CAP_REPORTS` when it changed, and to each such client when it connects.

A stored Markdown or HTML report from a canvas session whose group has a
folder is also filed as a note (`reports::file_report`):
`<folder>/human-outputs/reports/<local date>-<slug of the title>.<md|html>`
(`report` when the slug is empty; `-2`, `-3` when taken), with `title`,
`audience: human`, `author: ai`, `agent` (passive sessions' agent),
`source_session`, `created` (the report's time) and `report: <id>`. Messages
and reports from outside the canvas are not filed; a failure is logged
(`report … stored but not filed in its group's folder: …`) and never refuses
the report.

Read state changes are bus requests, like the passive actions:
`{"action": "reports", "op": "read" | "unread" | "read_all" | "delete", "ids":
[…]}` (`service/inbox.rs::action`, checked before the passive actions; an
older service ignores them). They change `state.json` (or delete the item
folder) and broadcast the new inbox, so every window and every remote client
shows the same read state.

## Factories on the wire

`<home>/works/<key>/feedback.json` is a separate versioned factory store.
`works.feedback` is a named-session command, serialized by the Factory host.
It accepts a tagged post, or lists the threads when the post is absent.
Reply, lead and resolution posts compare the thread revision. A lead reply
stores the authenticated session as `Entry.session`, as does a comment
recorded for the owner. Earlier entries have no session link. A claim of action
needs a report, run or todo reference to claim a change. Recent threads are
an optional `FactoryPage.feedback` field, omitted from look-only pages.
Old pages lack comments and old services do not recognize the command.
Older builds ignore it. Each thread refers to one item, with report passages
measured in Unicode characters from zero in the displayed edition. Lead replies
must match the thread revision. A new owner reply reopens the thread. Agent
loops read the newest five owner notes across this store and **Tell it**;
the service derives these at prompt time so saving feedback takes one write.

`FactoryPage.feedback` is optional JSON and excluded from look-only pages.
`feedback_enabled` advertises the operation to owner windows on connected
factories. It defaults to false. The report reader counts Unicode characters
in the formatted text with CRLF between rows and keeps the exact quote.
`feedback::Item.report_width` is optional and omitted when zero. It lets a
reader reconstruct the original wrapping before mapping the quote to the
current layout. Older readers ignore it. Without a matching offset the reader
only highlights a unique match.
Old windows ignore it; old services refuse `Feedback` and `FeedbackAnswer`.
Only a window can post owner feedback. A terminal answer requires the configured
lead session of that factory and the current revision. Scripted leads receive a
`/read` discussion turn keyed by thread and revision under the normal stop checks.
For native leads the submitting window routes the save receipt to the original
factory's terminal once, without changing the open view or the lead composer.
The prompt names the thread and item. The lead reads the private store via
`atelier factory feedback list`. Live context lists new thread IDs and revisions
so a busy lead can catch up without replaying terminal input. Draft-specific
upload IDs keep a late attachment from entering another feedback form.

When the page exceeds its size budget, the service sends summaries
(`Thread.abridged`, absent by default), then omits resolved threads before cutting
live work. `FeedbackRead` returns the full JSON thread in a private Works answer
only to the requesting owner window, scoped to the canvas and revision. The
read bypasses the saved action receipts. Older clients ignore the summary flag;
older services never send it and refuse the new operation.

`FactoryPage.chat` is optional JSON. Only when the service advertises an
approved agent does the client offer `TellKind::Chat`. Nameless connections
get no chat history. The factory's `asks.json` keeps turns and the provider
conversation identity. The Keeper reserves its answer lane for one turn,
with ordinary run claims, program limits and metering. Chat output cannot
submit a plan. Attributed Factory and todo commands use existing service
handlers; the service adds receipts to the originating action turn.

The page's JSON `RequestView.goal` names its parent goal. An older client ignores
it; an older service omits it, so Goals shows just totals. The request counts
for not started, in progress and ready are disjoint.

`FactoryPage.layout` is optional JSON. The service reads version 1 panel files
under the group's folder and sends bounded templates and a validated accent.
An older window ignores the layout; an older service sends the default page.
Unknown layout versions use the default order and produce a file warning.

The contracts of factories (design:
[superpowers/specs/2026-12-21-factory-design.md](superpowers/specs/2026-12-21-factory-design.md)).
**Types here, behaviour in the service:** `canvas_model::works` and
`canvas_model::todos` are pure data with checks and texts, the same for
every client; what a factory does is in `canvas-agents`. The service sends
pages and answers each request of a window once.

| Where | Addition | An older peer |
|---|---|---|
| `ServiceMsg::Works { json }` | `works::Msg`: `{"kind": "page", …}` (`WorksPage`: every factory of `canvas`, a small projection, never the stores; each window gets the page of its own canvas, `more` counts the groups that did not fit; a page of another canvas marks the one shown as old) or `{"kind": "answer", "request", "ok", "message"}` to the window that asked. A page waiting in a client's outbox is replaced by a newer one; an answer never is | a client without `CAP_WORKS` gets none and stays connected |
| `ClientMsg::Bus` | `{"action": "works", "request": <uuid>, "op": <works::Op>}` and `{"action": "sources", "request": <uuid>, "op": <works::SourceOp>}` | ignores unknown actions |
| `Request` / `Response` | `SourceTickets { canvas, source }` and `SourceTicket { canvas, source, key }`, with answers of the same names | answers "does not support …" |
| `Request` / `Response` | `ClosedTodos { canvas, find, before }` and `ClosedTodo { canvas, id }`, with answers of the same names | answers "does not support …": the window says that the archive cannot be read |
| `Request` / `Response` | `FactoryRuns { factory, run, offset }`: service snapshot, 50 runs per page, or `Text` with the last 128 KiB of a named active run's log. Watched status may include `RunView.transcript` relative to the group and `RunView.state` (running, held, unknown, etc.). The service validates the resolved path and filters output. | Older services answer unsupported; older clients ignore optional fields. |
| `bus::Snapshot` | `rounds` (`RoundSummary`), `sources` (`SourceSummary`; absent: no sources) | absent |
| `TodoBook`, `Todo`, `NewTodo`, `TodoUpdate`, `TodoOp` | goals, requests and steps (`level`), "done when", proof, verdict, round, lane, origin; `applied` (the keys of `TodoBook::apply_once`). New operations: `verdict`, `set_level`, `keep_steps`, `candidates`, `merge`, `not_now`, `add_proof`, `set_done`, and `source_changed` (the service only) | refuses to write a book of version 2 (it shows it). An operation keeps the version of the book it changes; only a migration raises it |

Words of these enums that a peer does not know load as `Unknown` and lose
nothing beside them; fields with their default are not written.

Tasks sends the todo revision with a verdict, captured when the comment prompt
opens. The Keeper compares successive verdict timestamps for equality: the
book is current even when the clock goes back. A cancellation supersedes a
pending completion, and an edited step needs a fresh acceptance. Until a runner
claims work, a pause, hold or invalid merge check prevents a retry.
`ItemRec.yes_request` is optional in saved state. Without the request id and
text hash from the question, a yes covers only the step. Manual merge effects
carry a fingerprint in the key so a replacement pull request cancels a retry.
The service saves a standing grant and its daily limit together and advances
the proposal revision. When an earlier maker stage retries after spending a
yes, it needs its own logged use of an applicable approval or a fresh yes.
A local build cannot clear uncertainty about an earlier outside action.

A factory is named by `works::key(canvas, group)`: a stable text, safe as a
folder name. A canvas keeps its factories while another canvas is open in the
windows, so the service changes a todo book by canvas id with
`service/todos.rs::with_book`: the open canvas's through the hub (windows get
the change), another one's from its file. One lock covers every book, so a
canvas opened meanwhile reads the change. Every book is read by one function,
`Hub::load_book`, open or not: a migration belongs there. A refusal, a book of a newer version
or one that cannot be read changes nothing.

**Helper programs** (`works/keepalive.rs`; `helpers:` of the file) have a run
folder each in `works/<key>/helpers/h<n>` and the same detached runner, claim and
process identity as a run, so a restart of the service finds them again; their
starts and back-off are in `helpers.json`, never in the state of the Keeper. The
host looks at them after each decision. What is wrong with one is a fact of the
next decision (`Facts.helpers`), which makes the alert `helper:<id>`.

**Work that repeats**: the runner counts equal lines of the output (`works/repeat.rs`)
and equal calls in the transcript of Claude Code (`works/calls.rs`), and writes the
number and the last line to `beat.json` (`beat.repeats`, `beat.same`; secrets are
out). The Keeper ends the run with `NoProgress`; `RunRec.same` keeps the line.

**The page** (`service/works_page.rs`): the thread `works-page` looks every 2 s
while a client with `CAP_WORKS` is there (and at once on `wake`). It takes what
each factory gives (`works_input::page_inputs`) and, for a group without one, its
sessions, passive agents and automations; cuts every list to its limit with the
total beside it; reads tiles and rules (only files inside the group's folder,
again only when size or time changed); and keeps the JSON under 512 KiB. A page
goes out when something changed, at most every 500 ms, and at most once a minute
when only times moved. `.canvas/factory.yaml` of a group that is no factory comes
as `unconnected`, with all that it asks for and its fingerprint (none while it has
errors). HTML tiles and pictures are read by the client with `ReadBytes`
when they are on its screen, once for each version.

`PageInput::of_factory` (`works/input.rs`) makes the page of a factory from the
engine's view of its last tick (`works::factories`: state, facts, questions, the
changed file) and what stands beside the engine: `<home>/works/<key>/person.json`
(`works/person.rs`: rounds, pinned tiles, what was said to loops), the todos, and
the last check of the watch entry. It has a value for each field, or a sentence in
`gaps`; nothing unknown gets a good word. A group without a factory has its
questions and rounds from the same two stores. A choice that the factory made
because nobody answered stands under `handled` (`ask:<id>`), not `answered`.

**Operations** (`works_input::action`) come only from a window's connection, never
from the inbox of the bus. The thread `works` does them and answers once for each
`request` (`answers.json`, the last 500). What a person keeps goes to `person.json`;
a note of a round is a request in the todo book; `undo` opens the todo or the
question again and lets the engine do the work anew.

**Questions of sources** stay in their source's store and also stand on the page
(`works_page::source_needs`): on the page of the first group, connected factories
first, whose todos have the ask's request; a copy of it among the Keeper's asks
does not show. `NeedView::choices_only` says that such a
question takes no note and no question back. Its answer is `works` `answer` with
the ask's key (`source:…`) as `need`: `works_input::action` takes these, refuses
one for a group of another canvas or for a question that changed (`rev`), and
settles it as Tasks does (`sources::link::answered`).

### Service entry rights

`canvas_model::rights` names the rights for RPCs, bus actions and operations;
`canvas_host::server::session_allows` checks the wire envelope before dispatch.
No session means no client messages after the handshake. A **client** is an
authenticated window (including a paired phone), or a local CLI using that
connection. A requests-only connection gets just the four messages listed below.
**Person** means the owner's window or a paired device; the phone has no Factory
page. **Window** also includes the unidentified loopback client, never a known
run or agent session. A **command** comes through the local inbox, with or
without an agent session. It is never proof of a person. An unlisted operation
is refused or ignored; ordinary events are data. A right to send a message is
still subject to the named object's ownership, state and revision checks.

| Entry (grouped by right) | What it does | Caller |
|---|---|---|
| `Hello`, `Hello8`, `Auth` | Establish a session | Connecting client, handshake only |
| `PairStart`, `PairProof`; legacy `Pair` | Pair a device; legacy form refused | Pairing connection only |
| `Sat` | Satellite link traffic | Authenticated satellite only |
| `Heartbeat`, `Received`, `Stats`, `Rpc` | Keep alive, acknowledge bytes, inspect service, request backend work | Client, including requests-only; RPC checks below |
| `PushRegister` | Register or remove phone notifications | Paired device |
| `Shutdown`, Bus `service/restarting` | Stop service or announce restart | Service-token client, never a paired device |
| `Track`, `RefreshSessions`, `Routing` | Index sessions and publish canvas membership | Client |
| `Launch`, `Stop`, `Forget`, `Subscribe`, `Subscribe8` | Manage terminals and views | Client |
| `Input`, `Input8`, `Resize`, `Claim`, `Scroll`, `Wheel`, `Click` | Operate a terminal | Client |
| `DocOpen`, `DocEdit`, `Bus` | Open/edit the canvas, submit an action | Client; nested checks below |
| RPC `PairCode`, `RemoteClients`, `RemoteRevoke` | Administer remote access | Local pipe only |
| RPC `Info`, `ConfigSnapshot`, `ConfigSetEnabled`, `ConfigRemove`, `PluginUpdate`, `SkillAdd`, `McpAdd`, `ConfigSet`, `ConfigUnset`, `CliCommand`, `RestoreMouse` | Inspect or configure agent programs | Client |
| RPC `Automations`, `AutomationsDir`, `AutomationSetEnabled`, `TaskSetEnabled`, `TaskRun`, `NewestMatches`, `Tails`, `DoctorFolder` | Inspect and operate scheduled work | Client |
| RPC `VsCodeScan`, `MigratePlan`, `MigrateApply`, `HasHistory`, `Fork`, `Transcript` | Inspect, migrate or fork sessions | Client |
| RPC `ListDir`, `ListEntries`, `PathInfo`, `DirsExist`, `ReadText`, `ReadBytes`, `OpenFolder`, `OpenTarget`, `GitProbe`, `WorktreeAdd`, `Upload`, `SetClipboardImage` | File, git and clipboard operations | Client |
| RPC `PrepareGroup`, `EnsureCatalog`, `CreatePassive`, `CreateCanvasAgent`, `CanvasSkills`, `CreateCanvasSkill`, `SkillSources`, `DocBackup`, `DocBackups` | Prepare groups, agents, skills and backups | Client |
| RPC `NotebookInfo`, `NotebookList`, `NoteRead`, `NoteWrite`, `NoteRevs`, `NoteMkdir`, `NoteRename`, `NoteTrash`, `NoteSearch` | Read or edit notes | Client |
| RPC `VmList`, `VmPool`, `VmImages`, `VmAction`, `VmImageBuild`, `VmBudget`, `VmPackStatus` | Inspect and manage VM sessions | Client |
| RPC `Reports`, `ReportContent`, `SourceTickets`, `SourceTicket`, `SourceChat`, `ClosedTodos`, `ClosedTodo` | Read stored reports, sources and archives | Client |
| RPC `FactoryRuns` | Read live runs or one transcript through the service. Factory chat has a roster row but no public log; only the owner's page receives the conversation. | Client |
| Factory lead | `OverviewChat.program/session`, `ChatTurn.topic`, `EngineSpec.lead_brief` and run metadata `lead_turn/lead_files` default empty or off. Older readers ignore them. A current owner window places the session on the canvas through the normal document edit path. | Client and Keeper |
| Immediate reservation | `factory claim` uses `works.decide` with `control/claim_now`; an old service rejects this unknown decision. Existing `owner_until_ms` at `u64::MAX` means until release. The Keeper records the reservation and matching stop intents together, before ending those workers. | Named sessions and Keeper |
| Factory threads | A normal session with `source: factory-thread:KEY` carries `ATELIER_FACTORY_THREAD` in launch env. The service checks factory, provider and folder. Older services ignore the hint. `OverviewChat.activity` and `context_ms` default empty and zero; read-only connections get no chat. The service keeps action receipts in `thread-activity.jsonl` in its factory store. | Desktop and service |
| Factory terminal | `OverviewChat.terminal/model` select the normal session tile and provider. The owner client uses `Launch` and `Input` with plain-text selection and references. The service writes `.canvas/lead/CONTEXT.md` on launch and refreshes while live. Script adapters and older peers use the earlier envelope. | Client and service |
| Bus `reports` (read, unread, read_all, wish, delete), `restore` (cancel) | Manage inbox or cancel restoration | Client |
| Bus `run`, `pause`, `resume`, `stop`, `discard_mail`, `emit`, `effect_ack` | Passive sessions, mail, events and acknowledgements | Client; passive resume grants no factory rights |
| Inbox `passive.status`, `passive.followup`, `message` | Update own status, schedule follow-up, send mail | Own passive session for the first two; command for mail |
| Bus `todos` / inbox `canvas.todo`: AddBoard, UpdateBoard, MoveBoard, LinkBoard, DeleteBoard, SetMirror, Import | Manage boards, mirror and import | Window or command under board rules; linking does not approve the contents |
| Same: Add, Update, Move, Accept, Decline, Claim, Release, Note, Check, AddCheck, EditCheck, RemoveCheck, Link, Unlink, Relate, Unrelate, Submit, Done, Cancel, Reopen, Delete, Verdict, SetLevel, KeepSteps, Candidates, Merge, NotNow, AddProof, SetDone | Change a todo under its level, claim and actor rules | Window or command; on a factory board a nameless caller can only propose or add a note. On every board a command naming the Keeper as its bot is recorded as “a command”, even after a move. |
| Same: GoodMany, DecideMany, SourceChanged | Batch verdict, batch proposal decision, update source facts | Person or named session for batches; service only for source facts |
| Bus `sources`: Connect, SetOwners, Answer, Use, TakeText, KeepText, SetWriteBack/SetSort on | Connect, decide on words and accounts, authorize work | Person or named session |
| Bus `sources`: Remove, CheckNow, ProposeComment, TestMessage, SetWriteBack/SetSort off | Remove, refresh, propose, test or disable | Window |
| `canvas.intake` | Deliver chat text as a proposal | Command; approved account and board with `accept: at-once` and no session may accept by rule, never answer |
| Bus `prs` / `canvas.pr`: track, check, dispatch | Hand off, poll, request follow-up | Person or command; a dispatching session must be a PR coordinator |
| Same: untrack, dismiss, retry, reassign | Stop monitoring or change follow-ups | Person or canvas-wide session; PR owner can also untrack |
| Bus `reviews` / `canvas.review`: handoff; done, dismiss | Hand off a review; settle a request | Person or command for handoff; person or authorized session to settle |
| Same: draft, sent, needs-you, failed, checked, request, assign, unwatch, check-now | Maintain follow-ups | Person or review follow-up agent in its own session |
| Same: approve, dismiss-message | Decide on an outgoing message | Person or named session |
| `canvas.ask`: new, list, show, withdraw; answer | Ask, read, withdraw own question; answer a revision | Command; named session for answers |
| `works.status`, `works.metrics`, `works.request`, `works.standing` | Read state, propose work or a standing approval | Command; proposing never grants |
| `works.pause`, `works.stop`, `works.hold` | Reduce work | Command, subject to step ownership |
| `works.pause`, `works.resume` with source and account | Pause or lift a voluntary pause | Chat bridge without an agent session, exact approved account and matching `may`; never lift a stop |
| `works.export`, `works.import` | Hand over or take over | Named session; local command also for export |
| `works.inspect` | Read the current approval fingerprint | Command |
| `works.approve`, `connect`, `resume`, `end-emergency`, `pin`, `unpin`, `loop-up`, `loop-down`, `loop-keep`, `decide` | Apply the corresponding page operation | Named session, same checks as the page |
| Bus `works`: Tell Task/Live, Control Pause/StopNow, Queue/QueueMany Hold | Request work or reduce it | Client including run; person or named session can mark live |
| Bus `works`: Answer, AnswerLines, AskBack, Reopen, Undo, Tell Rule/Question, RoundStart, RoundNote, RoundEnd | Decide, ask, change rules or manage rounds | Person or named session, also for a source answer |
| Bus `works`: Connect, ConnectTask, Disconnect, Approve, Example, TakeOver, PinTile, Offer, Standing, Loop, LoopFeedback | Configure factory, approvals, loops and display | Person or named session |
| Bus `works`: Control Resume/Budget/Named/EndLive/EndEmergency/Claim/Release, Queue/QueueMany Release/Aside/First/Last/Exempt | Resume or change controls and queue | Person or named session |

`FactoryPage` carries optional `work_sources`, `queue_counts`, `need_counts` and
`backlog_total`; `NeedView.context` carries the latest step note. Old clients
ignore them and a missing source index keeps the old view. Source labels never
grant rights. The service resolves worker todo writes against the live factory,
run and goal. It records the run and factory in the actor label. `ItemRec.errors`
and `diagnosis` default to empty on old stores. `factory needs` uses the page
projection before grouping or trimming; `factory answer` checks the revision
again at the owning store. A revision mismatch is never retried automatically.

`EngineSpec.rights` is the top-level `may` list; it is fingerprinted separately
from account permissions. `WorkItem.owner_request` and `discovery` come from the
book. Only the Keeper may set `NewAsk.start_rule`. It writes the answer and the
local day's `Asks.rule_log` atomically. A rule answer uses the same revision and
single-use start record as a button. `HealthView.rule_answers` and `rights` are
optional for older peers. An absent day log never carries over to the next day.

Factory rights are checked before looking up a saved reply. A refusal at that
gate cannot consume the person's id. The operation log omits free-form arguments.
Factory briefs and answer reports clean titles and bodies before publication.
Spooling and ingest check submitted reports for stored secret values and known
token forms. A handover with such text is refused before changing engine ownership:
rewriting its identifiers or holds would change what the next engine receives.

**Who may do what with a factory** (`works/host.rs::allowed`): a window or named session
connects, approves, answers, grants, releases or moves work in the queue, resumes,
ends an emergency or takes a factory over. `Op::decides` says it to the window, which
greys these out when `WorksPage::look_only` is set. An unnamed command may
only make things safer (pause, stop, hold) and send a request, which is a
proposal. A command without a session is
"a command", never the person. *Stop now* first ends the runs that are known,
with no todos and no disk, and names what still lives.

Who is at the other end of a window's connection (`service/who.rs`):

| Connection | Counts as |
|---|---|
| the local pipe, from a process of a run, of an agent's terminal, or below an agent program in a plain terminal | that session, acting for the owner |
| the local pipe, from any other process | the person |
| TCP or WebSocket with the secret of a paired device | the person; the log has the device's name |
| TCP with the service's token (`--remote loopback`), or a process that the system does not name | nobody that is known (`Via::Network`): it may look, use sessions and todos, pause, stop and hold, and tell, which is a proposal of nobody. It may not connect, approve, answer, grant, accept an offer, turn a loop up, release, take over, resume, end an emergency, connect a source or let one write or sort; the refusal says where to do it |

This is a rule between programs that keep to it, no wall. A window proves itself
with the service's token (`run/`), and each program of the same user can read
that file. A program that leaves the process tree of its runner or terminal is
not found and counts as the person, and an agent can pair a device. Each
operation of a window is in the service's log with its process or device.

**What a run changed** (`works/changes.rs`) comes from two looks with git, before
and after it. Files that git ignores, and changes outside the repository of the
group's folder, are not seen. So "no changes" is no proof: a page that shows
changes says it (`works::UNSEEN_CHANGES`). The look before a run is in
`<factory>/looks/`, where no worker writes. When a look fails, `Seen.unknown` is
set, and a person is always asked. In a folder that the file calls shared, only
what the report names or the transcript shows (`works/wrote.rs`) counts for a
run. A changed file of `rules` without a known writer is a question
(`AskWhy::File`), once for each content. Another run that names the file is its
writer only when the look after that run (`looks/<run>.after.json`) has the content
that is asked about; while that run works, the question waits for it.
While that run still works, the first one is `RunFact::Waits`: it has ended, no
time limit counts for it, and it waits until the other run has ended or is two
minutes over its own limit. When a step is closed before a person judged such a
change, one alert names the files (`Seen::rule_files`).

`works/<key>/status.json` carries the Keeper's active run rows and stage counts.
Run output paths in that file are relative to the factory store. The writer
refreshes the time every minute, suppresses heartbeat-only changes and counts
omitted rows in `more` to stay within the watched reader's size and list limits.

**One yes, one start** (`works/engine.rs::Starts.spent`): each yes has an identity
(key and revision of its question, and how often it certainly did not start;
never a refund based on a worker's report; not the stage, so a second
maker stage finds it used up and asks). It is written and synced into `starts.json`
before the program starts, with the records of the run and its step, and stands
in the `run.json` of the run (`spends`). Nothing starts whose identity is there.
A run that the state lost comes back when both say the same and it works or left a
report; else a person is asked ("Run this again?"). An entry goes only when
neither `state.json` nor `state.json.prev`, both read from the disk at that moment,
has its run or its yes. The state names each run before its start; when its folder
is gone later, no list proves that it did not start, only the void claim that its
runner made or the memory of the service that did not start it. (`Claim::late`: the
service made it void when it found nobody who has the run, which proves nothing.) The list has a
number that grows with each entry, and the state keeps the newest one that it
knows: a list that is behind it, damaged or gone proves nothing, so each step
that acts outside asks once. The same after a handover, and for a step that was
closed and opens again (`HandItem::ran`). The runner checks before the claim
and again at each program launch (`works/last.rs::launch`), without caching
the answer. Before the claim, a refusal makes the run void. After the claim,
a refusal before the first program is a failed start. A refused follow-up
check is a missing check, not evidence the worker did nothing.

For an outside action the optional `order` in `starts.json` is the SHA-256
of the prepared run specification and prompt. This binds the working folder,
arguments, environment, commands and check to the recorded spend. An older
entry without it can still identify a lost run, but cannot authorize a new
launch. The runner uses the current state, not the backup. It checks the
actual answer, other changed answers for that step, the todo and holds, or
the grant and its specific recorded use. A missing answer requires a new
question. Each acting maker needs its own use, including earlier stages.

| Launch path | Decision and last check |
|---|---|
| First maker, checker, merge, next stage, retry or resumed conversation | `keeper/starts.rs::start_item` → `start`; `works/making.rs::make` prepares the order. `engine.rs::Factory::play` calls `count` before `spawn.rs::start`. `runner.rs::run` wins `claim` and `record`; `agent` calls `last::launch` immediately before spawning. |
| Delayed preparation, late runner, service restart, handover | `engine.rs::Factory::tick`, `keeper/decide.rs::runs` and `take_back`, `keeper/repair.rs::repair`, `keeper/record.rs::Handover::into_state`. Recovery adopts or voids old runs. New starts use the same path, including the detached fallback in `spawn.rs::reap`. |
| Planner, answers, probes and loops | `keeper/starts.rs::start_planner`, `start_answers`, `probe`, `start_loops` → `start` and the same runner. Pause exceptions include the Planner and approved program loops marked `during_pause`. |
| Commands and post-run check | `commands.rs::run` takes `commands.claim` once and calls `last::launch` for each command. `runner.rs::check_run` uses the same live claim. |
| Helpers | `keepalive.rs::step` saves the attempt before launching. `last::launch` checks it through `keepalive::permitted` against the current helper book and approval. Helpers may run during pause. |
| Guard, readiness and meter programs, alerts and grouped messages | `world.rs::measured`, `World::alert` → `outward.rs::alert`, `messages.rs::Messages::send` → `small.rs::run_known` → `run_max` checks `last::stopped`. These use the approved file, not a step yes. `Messages::begin_alert` reserves the alert effect before dispatch; grouped messages record each attempt before dispatch. |
| Built-in observations and stop | `World::look_before` and `look_after` → `changes.rs::look` → `git`; `World::passed` → `passed.rs::look` → `remotes` and `service/works.rs::Desk::pull_request`. These read Git and forge evidence. `stop.rs::emergency` → `run_program` checks the saved emergency program's files and runs it **during** stop. `watch.rs::decide` can restart the service, not a step. |

The run gets the approved pull requests and their commits in
its prompt, `ATELIER_TARGET` and `ATELIER_TARGET_HEAD` (more than one: a space
between them, in the same order), so that the forge itself can refuse another
commit; that refusal is `failed` with nothing changed outside. What the yes is for (`Thing`) is a part of its question: a
question whose thing changes, or is known only later, is taken back and asked
anew. The revision of a question is random, so an
old answer never counts for a new question.

**"Merge when the checks pass"** (`works/passed.rs`): the service asks GitHub
itself (`gh pr view`), each minute while a step waits. An answer counts for 3
minutes. When a merge worker reports failure without an outside change, the
service asks again before retrying: the old answer can name a different commit.
The pull request must be open, of a repository that is a remote of the
group's folder or of an entry of `folders` in the approved file (a folder that
cannot be read says nothing), and to the approved branch, and the named check must have ended with success. All
else is "not passed", also Azure DevOps. The name of a check stage works too:
then its last good result for the same text of the todo counts.

**Run folders**: a plan key such as `r1:steps#1` belongs to the boards of its
factory. It does not keep `r1` of another factory alive. Explicit proof paths
on other boards still count. Cleanup scans the book one todo at a time.

**Questions of agents**: `atelier ask` posts the inbox event `canvas.ask` (`{"op":
"new" \| "list" \| "show" \| "withdraw", …}`), as `atelier todo` does. A run of a
factory is no session of the canvas, so its request also has `factory` (the key from
`ATELIER_WORKS`). The answer's `data` is the list of open questions, or the question.

**Rights of a worker.** `works/args.rs` starts each known agent program with its
permission questions off (`allow_all`), because nobody answers them. `denied` in the
file takes tools away. `env` at the top of the file goes to each run, before the
`env` of the agent (`args::variables`), with `{run}` and `{folder}` filled; a folder in the
run's own one that `TEMP`, `TMP` or `TMPDIR` names is made by the runner
(`runner::temp_folders`). The approval decides which programs start and a standing
approval who decides; neither is a sandbox: a worker has the rights of the user.

**In the contract, and in no window yet:** `Op::ConnectTask`.

**The queue and the controls.** `Op::Queue` changes one todo, `Op::QueueMany` at most 500
(`QUEUE_MANY`) as one act: the answer names those that are refused, with the reason. A
window sends more in parts. A hold of a command or an agent never replaces the hold of a
person. `ControlAct::{Budget, Claim, Release, EndLive}` and `Op::Disconnect` stand in
*Health*; a disconnect is refused while workers run. `StandingAct::Grant` has `per_day`
(1 to 50).

**"Tell the factory".** `task` and `live` become a request, and `live` also starts live
mode. `question` starts one run that can only read; its answer is a report of the
factory. `rule` goes to the first file of `rules`, only from a window that is known.

**Reports of a factory** (`canvas_model::reports_route`): for a connected factory
the inbox takes the brief, asked reports, alerts (one call for one alert) and what
the person always wants; the rest is stored with `filed`, already read. The
brief and the answers are written by the service itself (`Store::publish_own`); a
submission from the spool is never the factory's own, whatever it says. The
person's rules are bus requests: `{"action": "reports", "op": "wish", "key",
"wish": "less" \| "always" \| null}`.

Clients keep the last page in `App::works` (`page`, `arrived`,
`service_now()`: the service's clock, for ages). `Action::OpenWorks` selects
the factory's group and never starts anything.

## Restore after a restart

`canvas-agents/src/service/restore.rs` (README "Restore after a restart"). The
service keeps a **running set**, `<home>/run/restore-<instance>.json`
(written atomically, owner-only): per terminal its launch as it is to be
started again (an agent's `AgentLaunch` with `resume` on, no first prompt or
fork, the learned `native_id`; a command box's `LaunchKind::Command` from the
open canvas), folder, size, start time and what it was doing (`doing`:
working, waiting, `loop_ms`, from the session summary and the terminal's
progress report). Hooks in `service/mod.rs`: `resolve_launch` notes the
request (passive runs and VM launches are never recorded), the restore
thread confirms it once the terminal runs (and keeps `doing` every second),
`terminal_stopping` outside a shutdown marks your stop, `terminal_exited`
removes the entry on your stop (or a forced stop outside a shutdown), keeps
it while the service shuts down, and otherwise (the program quit on its own)
removes it 10 s later unless the service goes away first (a logoff or reboot
ends programs before the service: exits less than 3 s before a shutdown are
kept). The file is written from a copy taken under the restore's lock,
after the lock is released (launches, client connects, the bus and exits take
it; a flush on a busy disk took seconds), at once for a launch, an exit or a
learned id and at most every 5 s for what sessions do. At start, with
`restore` on (`Settings::restore`, default on), the restore thread relaunches
the entries through `Host::launch` (the same path as a client's launch), two
at a time and 2 s apart, the most recently active first (`Entry::active_ms`;
busy ones first), the next once one has printed and been quiet 2 s (at most
20 s); the snapshot lists every waiting one as `resuming`. It skips entries a
client started meanwhile (`running_or_launching`) or stopped, VM boxes and
refused launches; a session live elsewhere (`Provide::is_live`) is tried
again every 2 s for 30 s, then skipped with its holder (`Provide::holders`:
a canvas box, VS Code, or a program and its pid) as the reason. A client's
`Stop` of a box with nothing running and no launch under way (one waiting
for its turn) reaches the backend as the bus request `{"action": "restore",
"op": "cancel", "id"}` instead of a "no terminal" error (`server::dispatch`,
R2-C-01); one stopped while the restore itself launches it is stopped as
soon as that launch is done (no note, not recorded again), and a cancel that
finds the box just resumed stops it (R3-B-04). A resumed agent that was busy gets its note
once it has run 6 s and been quiet 2 s: a `Mail` with no sender (typed as
written, `bus::mail_text`) put first in the mailbox by the bus loop
(`take_notes`); other mail for it waits until then (`holds`). The bus's
`idle` check treats a history older than the terminal (an agent that writes
nothing until prompted) as idle once the terminal is quiet. Passive runs:
`load_state` queues an interrupted run's events again after an
`atelier.restarted` event with the note.

| Where | Addition | An older peer |
|---|---|---|
| bus snapshot (`ServiceMsg::Bus` JSON) | `restore`: `{started_ms, previous_ms, resuming, resumed, interrupted: [{id, why}]}` (absent when nothing ran before) | an older client ignores it (it shows the history's state: no "resuming after restart") |
| `settings.json` | `restore: false` (absent: on) | an older service ignores it (it restores nothing anyway) |
| `ClientMsg::Bus` | `{"action": "restore", "op": "cancel", "id"}`: a box waiting for its turn that you stopped is not resumed (one removed from the canvas is cancelled by its `DelNode` edit, no request needed); the window says "will not be resumed" only once a snapshot without the box comes (`App::check_restore_cancels`) | an older service ignores the action: its snapshot 3 s later still lists the box, or the box starts, and the window says the service cannot cancel a resume (R3-C-09) |

`canvas_model::status::Status::{Interrupted, Resuming}` are computed on
clients (not a wire enum); the iPhone maps them to `StatusKind::Stopped` (label
"interrupted") and `Preparing`.

## VM sessions on the wire

VM sessions are optional ([VM-SESSIONS.md](VM-SESSIONS.md)); without a VM pack none of this is sent or shown.

| Where | Addition | An older peer |
|---|---|---|
| `Doc` | `Node::placement` (`{"on": "vm", "repo", "branch", "size", …}`; absent: this machine), `LaunchDefaults::placement` in `defaults` and a group's `defaults` (not written while unset) | an older client ignores them (a VM box looks local there; its double-click is refused by the service: "this session runs on a VM: update this client"); an older service drops them when it saves the canvas |
| `ClientMsg::Launch` (`AgentLaunch`, postcard) | none in its shape: a VM launch names its agent `vm:<kind>` and carries `ATELIER_PLACEMENT` (JSON `VmPlacement`) in `AgentLaunch::env`, taken out by the service | an older service refuses the launch ("unknown agent"): a VM session never starts on the hub by mistake |
| `TodoBook` | `AgentPolicy::start_on_vm` (not written while false) | an older service drops it when it rewrites the book |
| `ServiceMsg::Bus` (`bus::Snapshot`) | `vm`: a `VmView` (the pack's names, every VM box's state, sandboxes, images, budget, queued starts, refusals); absent without a pack | ignores it |
| `Request` / `Response` | `VmList`, `VmPool`, `VmImages`, `VmAction { box, op }`, `VmImageBuild { repo }`, `VmBudget`, `VmPackStatus` / `Vm(VmView)`, `VmPack(PackStatus)` (appended last); answered by the service itself on a thread of its own (`Request::is_service_state`; a delete checks the VM's repositories through its link); an in-process backend refers to it, so local clients send these over their connection (`canvas_core::remote::Routed`) | answers "does not support this request (update it)" |
| `ClientMsg` / `ServiceMsg` | `Sat` (index 29 each), satellites only (below) | never sent to an older peer: satellites authenticate with credentials only a current hub mints |
| `<home>/vm/` | `launches/<box>.json` (VM launches' intents and their steps), `hub.json` (this hub's id, the `atelier.hub` label), `satellites.json` (satellites' credentials, sealed; revoked ones keep only a key to prove the refusal), `sandboxes.json` (role, lease, size, image), `images.json`, `budget.json` (the day's estimated cost), `mirrors/<sandbox>/` (the guests' mirrored history and what was taken: `copilot/<session>/events.jsonl|workspace.yaml`; Claude Code's `claude/projects/<dir>/<session>.jsonl`, its subagents and `claude/sessions/<pid>.json`; moved to the new sandbox's when a conversation resumes on a new VM), `links/<sandbox>.json` (linked or since when, the last load and git report; a delete's check through the link, the satellite's `git` control with the boxes' workspaces, writes it too), `ops/<sandbox>/<id>.json` (each relayed operation's answer, once), `local/` (`vm::local`'s sandboxes and images when the pack names no `local.root`; tests and CI only); each versioned, written atomically by the service only, never written over when unreadable or newer | — |
| handshake | a `Hello8` whose `remote_id` is a satellite's (`sat-` and 16 hex digits) authenticates against `satellites.json`; over TCP only | an older service refuses the id (not a paired client) |
| `launches/<box>.json` | `terminal`: the generation of the box's terminal running in the guest (not written while 0); a restarted service adopts it | an older service ignores it |
| `<home>/vm/links/<sandbox>.json` | the satellite's state as the hub last knew it: linked or not and since when, its last stats (`StatsReport`) | — |

**The satellite's link** (`canvas_agents::vm::satellite` in the guest, `vm::link` on the hub; the messages in
`canvas_common::sat`, versioned on their own: `SAT_PROTOCOL` 1). The guest's `atelier satellite` reads
`~/.atelier/satellite.json` (`hub`, `id`, `secret`, `sandbox`; optional `ca`, `headers`; written by the launcher at
a claim, owner-only), dials `wss://`, `ws://` or `tcp://` (through `HTTPS_PROXY`/`HTTP_PROXY`'s `CONNECT` unless
`NO_PROXY` names the host; `wss://` with rustls, the platform's roots and the pack's CA), runs the handshake with
`CAP_FRAME8 | CAP_SATELLITE | CAP_COMPRESS`, and sends `SatUp::Hello` (JSON `HelloInfo`: sandbox, build, platform,
guest home, the terminals it holds with their output end and last input applied). The hub serves it only when the
credential names that sandbox and `Hello` comes first; then only `Sat` and `Heartbeat` (anything else closes it),
each terminal checked against the sandbox and its generation. The hub answers `SatDown::Welcome` (JSON
`WelcomeInfo`: each terminal's generation and the output offset the hub has) before publishing the link.
New input follows the buffered input of its terminal on that link. The satellite replays from there
(`SatUp::Output` with `seq` = byte offset) or, when its 4 MiB ring no longer reaches back, sends `SatUp::Snapshot`
(a VT repaint of its screen at an exact offset) and what followed. The hub takes output in order (a repeat is
trimmed, a gap asks `SatDown::Resync`), numbers input per generation (`SatDown::Input`, acknowledged by
`SatUp::InputAck`, sent again after a reconnect, applied once) and starts a box's program with `SatDown::Spawn` once
its launch runs and the satellite is linked (`+NAME` env entries prepend). Terminal I/O goes ahead of everything else
on both ends; both send a heartbeat every 2 s and drop a link silent for 6 s. The thin lane's drain (history the hub
lacks, relayed commands and their answers) travels as `SatDown::Control {"drain": DrainRequest}` /
`SatUp::ControlResult`. A newer link of a sandbox replaces the older one; a refusal proven by the hub (a revoked
credential) ends the satellite and its terminals.

Reports: every 2 s the satellite looks at its terminals' process trees and sends `SatUp::Proc` (JSON `ProcReport`)
when it changed (else every 30 s): per terminal the agent sessions started inside it (a Copilot process holding a
session's in-use lock under the terminal's agent, as `subsession_loop` finds them locally), and the Copilot sessions
alive in the guest. The hub tells clients of each new one once (`ServiceMsg::Subsession`, the box as its parent) and
counts a mirrored session live only as the guest reports it (nothing is live while the link is down). On the
interval `WelcomeInfo::stats_secs` gives (`ATELIER_VM_STATS_SECS`, else 30 s) it sends `SatUp::Stats` (JSON
`StatsReport`: the terminals' CPU time and memory, the guest's memory, load and disk, and per terminal folder git's
branch, ahead, behind, changed, untracked, stashed and unpushed branches); the hub keeps it in
`<home>/vm/links/<sandbox>.json` and the VM view shows it (`VmInfo::git`, `offline_ms`).

Canvas commands from the guest: the guest CLI (`ATELIER_REMOTE=satellite…`) writes each into
`~/.atelier/vm/outbox/`; the satellite pushes them (`SatUp::Op { id, term, json: CliOp }`, at most 16 unanswered,
again after a minute) and the hub runs each once as its box (`atelier <words>` with the box's identity, `vm::thin`;
4 at a time per sandbox, 64 waiting; the answer kept in `<home>/vm/ops/<sandbox>/<id>.json`) and answers
`SatDown::OpResult { id, json: OpAnswer }`, which the satellite hands to the waiting command. The satellite keeps
`~/.atelier/vm/link.json` (`linked`, `since_ms`) for the guest's commands: unlinked, `todo` reads run on the
canvas's last copy and writes answer *Queued* at once. Drains over the link then carry history only
(`DrainRequest::skip_ops`).

Roots (`vm::sync`, `vm::satellite::files`): every 3 s per linked sandbox the hub asks `{"roots_state":{}}` (a
`RootsState`: per root each file and the revision the hub gave it, the first 16 hex digits of its SHA-256), sends
each root's `SatDown::Manifest { root, json: RootManifest }` (an absolute guest `target` inside the guest's home or
`<roots>/<id>`, `writable`, every file and its revision, `folders` to keep), then the files the guest lacks as
`SatDown::File` pieces (1 MiB each; 32 MiB a pass), and `gone` manifests for roots it no longer has. The guest's
edits of a writable root go up as `SatUp::Note { id, root, name, base_rev, bytes }`; the hub writes one only over
the file it started from and answers `SatDown::NoteResult` (JSON `NoteAnswer`: `ok` and the new revision, or a
`conflict`). Roots: `plugin`, `canvas` (routing and the todo book, as a home), `profile`, `group-skills/<box>`,
`notes/<group>` (writable), `instructions/<group>`, `paths/<n>`. A box's program starts after its sandbox's first
full pass (`%ROOTS%` in its command line becomes `HelloInfo::roots`).

Limits (`vm::flood`): each message kind has a size cap (output 36 KiB, a screen 8 MiB, a report 256 KiB, a control's
answer 30 MiB, …; over it the link is closed), a link's bytes are paced at 32 MiB/s past a 64 MiB burst (the hub
stops reading and TCP slows the guest), process reports are taken at most every 0.5 s and stats every second
(extras dropped), a link holds at most 32 MCP streams, and a second `Hello` or a report on another sandbox's
terminal closes it.

## Protocol

All new messages are protocol 8 and appended at the end of the enums:

| Client → service | Index |
|---|---|
| `DocOpen { path, demo, cwd }` | 21 |
| `DocEdit { key, base, ops_json }` | 22 |
| `Rpc { id, json }` | 23 |
| `Pair { code_proof, name, nonce }` (the first pairing scheme; refused now) | 24 |
| `PairStart { name, nonce }` (REMOTE.md, Pairing) | 25 |
| `PairProof { proof }` (REMOTE.md, Pairing) | 26 |
| `Sat(Box<SatUp>)` (VM sessions' satellites only; [VM-SESSIONS.md](VM-SESSIONS.md); refused from any other connection) | 29 |
| `Received { bytes }` (flow control: what a `CAP_ACK` client read since `Caps`; sent only to a service whose `Caps` said `SERVICE_ACKS`) | 30 |

| Service → client | Index |
|---|---|
| `Doc { key, version, json }` | 16 |
| `DocPatch { key, version, origin, ops_json }` | 17 |
| `DocSaved { key, version, error }` | 18 |
| `RpcReply { id, json }` | 19 |
| `Paired { client_id, nonce, secret }` (REMOTE.md, Pairing) | 20 |
| `PairChallenge { nonce, proofs }` (REMOTE.md, Pairing) | 24 |
| `Refusal { proof }` (REMOTE.md, handshake) | 25 |
| `Welcome { build }` (REMOTE.md, handshake) | 26 |
| `Reports { json }` (the reports inbox; only to clients with `CAP_REPORTS`, `1 << 4`, which the TUI and the GUI set) | 27 |
| `Sat(Box<SatDown>)` (only to a satellite: `CAP_SATELLITE`, `1 << 6`) | 29 |
| `Caps { bits }` (what the service does, `SERVICE_*`; sent right after `Ready8`, only to clients with `CAP_ACK`, `1 << 7`) | 30 |
| `Works { json }` (factories, `works::Msg` as JSON; only to clients with `CAP_WORKS`, `1 << 9`, which the TUI and the GUI set) | 31 |

Client capability bits an older service ignores: `CAP_ACK` (`1 << 7`: the
client reads `Caps` and acknowledges what it reads when the service says
`SERVICE_ACKS`; the desktop clients set it over TCP; REMOTE.md, *Flow
control*), `CAP_REQUESTS_ONLY` (`1 << 8`: the connection carries backend
requests only, the desktop clients' upload connection; a service that
honours it says `SERVICE_REQUESTS_ONLY` in `Caps`, never lists it, sends it no
snapshot, broadcast or frame, gives it no input session and serves only its
`Rpc`, `Stats`, heartbeats and acknowledgements). An input session (what a
client session's input was applied, kept across its reconnections, 256 at
most) is forgotten least recently used first, never while its connection is
listed.

`ServiceMsg::shaped` never sends them to protocol-7 clients. The connection's
reader thread routes `RpcReply` to the waiting caller by id; a dropped
connection fails the calls waiting on it. An answer too large for one frame
(32 MiB) becomes an error answer; the connection stays up. `Tails` reads at
most 8 files and 4 MiB in all.

### How the service serves one client

- **Reading.** One reader thread per connection handles what is quick itself:
  terminal input, sizes, subscriptions, heartbeats, acknowledgements,
  `Stats`, and a remote client's backend requests (`Rpc`: parsed and queued
  for the backend's request threads; remote administration is refused to
  remote clients at once). Everything else (`Launch`, `Stop`, `Forget`,
  documents, the bus, todo and notebook operations, a local client's
  requests, routing) goes to the client's **worker** thread
  (`server::serve_messages`), which handles it in the order it came; its
  first job is the backend's snapshot for the new client
  (`HostApp::client_connected`), so reading starts at once and a slow
  snapshot never makes the client look silent. A `Launch` runs on a thread of
  its own (at most 4 per connection): launches of different boxes run side
  by side, and whatever comes for that terminal meanwhile (keys, sizes, a
  stop, a hide) is held behind its launch and handled after it, in order.
  A message about a terminal that has work waiting (a keystroke right after
  its `Launch`), or that another launch is starting (another connection's,
  the restore's), waits behind that work (at most 20 s for another's launch;
  keys refused after a launch that failed give one error, not one per key);
  what is held behind a `Launch` that found another launch of the box under
  way waits for that one too, so a `Stop` stops what it starts (R3-A-07);
  numbered input is still admitted in arrival order. A reconnection of the
  same client session reads at once (subscriptions, frames, heartbeats,
  `Stats`), and its worker's first job is waiting (at most 5 s) for what its
  predecessor read to be handled: until then every message about a terminal
  waits behind it (R2-A-06, R3-A-10). `Health::working` names a worker busy
  with one message, a dropped connection's still draining included (a wedge
  sign after 30 s); `pending_closes` only a dropped connection whose reader
  has not ended. A message this build cannot decode (a newer client) is
  skipped and logged once; the connection stays.
- **Sending.** Each client has an outbox of lanes instead of one queue
  (`canvas-host/src/outbox.rs`): control (in order: `Ready8`, errors, small
  replies, `Stats`, terminal and session state), the focused tile's frame,
  other tiles' frames, then bulk (documents, bus snapshots, the inbox, large
  replies, images, a whole session list over 64 KiB, which deltas pushed
  while it waits join). State is coalesced, never dropped: the newest
  `Terminals` info per terminal (an info of an earlier run of it never
  replaces a newer one), `TerminalGone`, merged `Sessions` (a full list
  replaces what waits), the newest bus snapshot. At most one frame per tile
  waits; the pump makes the next once the writer wrote it. A frame too large
  for one message (over `MAX_FRAME`) goes as several, its rows in halves (the
  first keeps `full`, the others are diffs on top of it), so the tile is
  never left stale; a row too large even alone goes blank (logged once).
  Lanes are bounded
  in messages and bytes: a client that overflows them is dropped and logged
  (`client N fell behind …`); it reconnects and gets everything again. A
  client that acknowledges what it reads (`CAP_ACK`) gets flow control
  (`outbox::Window`): other tiles' frames and bulk only while the bytes it has
  not acknowledged are under a budget that follows the link; a remote client
  that does not gets bulk paced while it types (`outbox::Pace`; REMOTE.md,
  *Flow control*).
- **State is never missed.** A connecting client is listed, and sent the
  terminal list, under one lock: a launch or an exit is in that list or
  reaches it as a broadcast. Every change of a terminal's state (a launch,
  an exit, a title or progress change, `Forget`) is read and queued for every
  client under that lock too, as are the answers to a `Launch` of a running
  terminal and to `RefreshSessions`: a client never gets an older state of a
  terminal after a newer one. The list goes even when it is empty (a restarted
  service with nothing running yet): the client takes its first list as the
  whole of them (a4bf57f services sent none; a client then clears its list
  when their `Stats` count no terminal). The backend sends the session list under the lock
  its index broadcasts under. A `Launch` of a terminal that runs starts nothing
  and answers the requester `Terminals([its info])`; `RefreshSessions` answers
  with every terminal (`Terminals`) and session (`Sessions { full: true }`),
  then wakes the index (older services only woke the index; older clients
  apply both as usual).

### Wedge signs and restart

Every 2 s the service writes `<home>/run/health-<instance>.json` from a thread
of its own (`server::Health`: clients dropped whose connection thread has not
returned, launches under way, clients whose worker is busy with one message,
with when each began, when the frame pump last completed a pass and when it
last recovered from a panic; written to
a temporary file and renamed, so a reader never sees half of it). `service
status` (its `wedged` list) and `doctor` (*Service health*) read it with the
terminal list (`server::wedge_signs`): a terminal alive with no output 30 s
after its launch, a close pending over 5 s, a launch over 30 s, a client's
message handled for over 30 s, a frame pump that had not completed a pass for
10 s (a pass that panics every time does not count, R3-A-08), a pump panic in
the last 30 s, a health file older than 10 s. A panic in a pass of the frame
pump, or in the exit and change loops, is logged (the pump's at most once a
minute) and the loop goes on; the pump asks again for the screens it was
waiting for, and a panic while one client's frames are made skips only that
client's tiles for the pass. A panic while a client's message is handled (on
its worker or a launch's thread) is contained too (R3-A-03): the client gets an
error naming the terminal, a key held behind it is not acknowledged (so it is
sent again after a reconnection), the work held behind a launch is let go and
the launch thread is given back, so the terminal's later messages and the
connection's end are never held.
**Stopped on purpose** (R3-B-01, R3-C-03; `canvas_common::stopped`). A local
client's `ClientMsg::Shutdown` writes `<home>/run/stopped-<instance>` (no
extension; clients go by its presence and time, `conn::stop_record_path`;
JSON `{"pid", "stopped_ms", "by", "build"}`: the service's pid, when, the client's
name, id and pid, the service's build; written whole through a temporary
file) before any terminal stops, unless that client sent
`ClientMsg::Bus { json: stopped::RESTART_ACTION }`
(`{"action":"service","op":"restarting"}`, handled on the reader, so it is
known before the `Shutdown` that follows on the same connection) in the last
60 s: `service restart`, `atelier migrate` (and a client's *Update service*)
send it. A crash, a killed process, a reboot or the idle exit write nothing.
The service removes the record as it starts, whoever starts it (logged with
who had stopped it). While the record exists a local client does not start
the service on its own (a reconnect after its connection ended): it says the
service was stopped, offers Start (removes the record and starts it), and
keeps connecting without starting it, so it is back when something else
starts the service. The running set is kept whatever ended the service: the
next start resumes it. An older service ignores the restart action and
writes no record; older clients ignore the record. Self-tests run their
services with `ATELIER_RESTORE=off` (`Settings::restore`; set by `atelier
selftest` and `bench` for everything they start) and stop them with
`selftest::stop_test_service`, which waits until the service is gone and
watches it for 3 s, stopping again one a lingering test client started.

`service restart [--yes]` stops the service gracefully, waits for its process
to end and starts it through its login entry (Windows: the `Atelier-Service`
task; macOS: `launchctl kickstart` of its LaunchAgent; Linux: `systemctl --user
restart` of its unit), else as `service start` does.

### One process per session

`Host::launch` reserves the terminal id under one lock before anything is
resolved or spawned: while the terminal runs or another launch of it is under
way (two clients resuming one session, a frozen client's launch replayed
beside its reconnection's) a launch does nothing and the caller shows the one
terminal (`terminal X is already being launched; not started twice` in the
log). `Agents::resolve_agent` then claims the agent session itself
(`Host::claim_launch_key`, key `<agent>:<session id>`): another box resuming a
session that runs or is starting is refused ("already running in another
box"), before the agent could write its own lock; Copilot's
`session-state/<id>/inuse.<pid>.lock` with a live process is refused as
before. `ClientMsg::Launch` is unchanged (postcard: no new fields); all of it
is on the service side, and the restart restore relaunches through the same
path. `selftest --remote faults` sends two launches at once from two
connections and counts the processes.

## Tests

- `canvas_model::sync`: concurrent edits (field-level last-writer-wins, delete
  vs. edit in both orders, bookkeeping never reverting a rename), three windows
  with interleaved and delayed delivery, 200 random interleavings with lost
  edits and resyncs: every window converges on the service's document,
  including order.
- `canvas_core::app`: edits leave as `DocEdit`, other windows' patches apply
  with notices, a missing patch resyncs, local changes survive the resync,
  save errors are shown. `canvas_core::remote`: answers reach their callers,
  dropped connections fail pending calls.
- `canvas_agents::service::docs`: open/join, edit order, refused edits, save,
  close and lock release, broken files, the canvas id given once and kept.
- `canvas_agents::backend`: canvas-wide agents' files and skills only under
  the backend's own folder (canvas ids, slugs and skill names checked, never
  a client's path); `canvas_agents::service::passive`: addressed events,
  effects of canvas-wide agents, their run folders, state kept for another
  canvas; `canvas_model::bus`: subscribers across groups and canvases, who
  may address whom.
- `tests/backend_contract.rs` starts a real service (`ATELIER_LISTEN=
  127.0.0.1:0`, temporary home) and runs one contract suite against the
  in-process backend and against the service over loopback TCP (folder
  browsing, paths, text and tails, Git probe and worktree in a temporary
  repository, group folders, catalog and passive files, automations from the
  sample `data.db` and toggling, fork of a synthetic Copilot history and its
  transcript, backups,
  errors); both must give the same answers. It also checks that an unknown
  request leaves the connection usable, that calls fail once the service is
  gone, and that two clients editing one canvas through the service converge
  (and that the service saves it and refuses a breaking edit).
  `config_snapshot_is_the_same_locally_and_remotely` needs an installed agent
  (`cargo test --test backend_contract -- --ignored`). The contract also
  publishes a report through the command and reads the inbox and its body
  (`Reports`, `ReportContent`) both ways;
  `the_inbox_reaches_clients_that_show_it_and_read_state_is_the_services`
  checks that only `CAP_REPORTS` clients get `ServiceMsg::Reports` and that a
  read by one client reaches the other.
  `the_factory_page_reaches_only_clients_that_show_it` does the same for
  `CAP_WORKS` and `ServiceMsg::Works`.
  `skill_sources_answer_the_same_locally_and_remotely` lists a temporary
  repository's project skills, a group skill folder (and a missing one), the
  canvas plugin the service wrote and a canvas library both ways.
- `canvas_model::skills`: each agent's folders, project roots and the folders
  between, scanning (front matter from the first 8 KB, a few levels deep,
  hidden folders skipped, at most 2,000 folders a scan), every source with
  its agents, the 40-project cap, merging the agents' own lists, filtering by
  agent, same names, group plugins (each name once, the project's own left
  out, limits, rebuilt, removed only inside their root; links below the folders
  chosen never followed, full paths only, a skill whose SKILL.md is not copied
  left out); `canvas_model::launch`: the skill folders of every launch in a
  group, their trip through the postcard `ClientMsg::Launch`, the entry taken
  out whatever its case; `canvas_agents::service`: every agent's command line
  with a group plugin, interactive and passive, and an exit handled after a
  relaunch never removing the relaunch's plugin.
- `canvas_agents::reports`: the command's checks (oversized, empty, bad
  links), queued then stored, waiting for stored or refused, read state and
  retention (never an unread report), a full inbox, titles from the body.
  `canvas_model::reports`: validation, cleaning and limits.
  `canvas_core::reports`: threads, opening marks read and launches nothing,
  unread/delete/links through the service; `richtext`: the layout.
  `canvas_model::report_html`: the sanitizer and the page (the desktop's and
  the phone's look). `canvas_mobile::reports`: the phone's inbox (threads,
  its own changes until the service confirms them, what is new) and its pages
  (Markdown and messages rendered, then sanitized).
- `canvas_model::prs`: link parsing (GitHub, GitHub Enterprise, Azure DevOps
  web and REST links), the registry's persistence, ownership and dedupe,
  `gh` / `az` output parsing, diffing against watermarks (baseline, the
  author's own comments, a failure once per head, reviews), end states that
  stop polling, back-off, settings and permissions; `canvas_agents::prs_cli`
  and `service::prs`: requests posted for the service, who a follow-up
  reaches and why it is blocked, which agents monitor, CLI failures sorted
  into unavailable and failing; `canvas_core::prs`: the panel's buttons are
  service requests and start nothing; the `prs-panel` snapshot.
- `canvas_model::reviews`: hand-offs once per review, drafts (the link, no
  private notes, no claimed approval), approval before sending, one message
  per review, requests once per message, association and ambiguity, one
  request at a time per pull request, the hourly schedule and its end,
  settings, views without private notes; `canvas_agents::reviews_cli` and
  `service::reviews`: requests posted for the service, which agent checks;
  `canvas_core::review_followups`: the panel's buttons, pausing is the
  agent's setting; the `review-followups` snapshot.
- `canvas_model::notebook`: front matter read and rewritten (quotes,
  comments, lists, CRLF, unknown keys and order kept), `canvas-` meta tags,
  classification (metadata, folder, file type, default; internal files and
  passive memory), titles, kinds, revisions, paths that must be absolute,
  inside a root and outside `.git`, Markdown with `#note:` / `#todo:` links,
  new notes' provenance. `canvas_model::todos`: ids and prefixes, ranks,
  every operation and the rules for people, agents and bots, claims (live,
  stale, forced, for a session), WIP warnings, events, the board view,
  import, mirror and JSON Canvas export, digests. `canvas_agents::notebook`
  and the contract's `notebook_contract`: every notebook request against a
  temporary notebook, locally and over loopback TCP, with the same answers.
  `canvas_agents::service::todos`: requests applied as their sender and
  answered, window actions, refusals with the book resent, the log, the
  mirror, `pr.merged`, digests. `canvas_agents::{notes_cli, todos_cli}`:
  parsing, defaults, the skills' contracts. `canvas_agents::reports`: filing
  as notes. `canvas_model::bus`: the catalog upgrade. `canvas_core::{spaces,
  notebook, tasks, editor}` and the view snapshots `notebook-*`, `tasks-*`,
  `goto-dialog`, `canvas-spaces-chips`; `canvas_gui::webpane`: the origin's
  path mapping, what each request is answered, links, keys and the overlap
  rule. `canvas_mobile`: the phone's todos and notebook against the mock.
- `two_clients_probe` (manual: `cargo test --release two_clients_probe --
  --ignored`): two TUI clients in hidden pseudoconsoles, one over `--remote
  loopback`, one over the pipe; a rename in either shows in the other, panning
  one leaves the other's view alone.
- `selftest`, `selftest --remote loopback`, `selftest --remote faults` and
  `selftest agent` run unchanged.

## Limitations

- `OpenFolder` / `OpenTarget` open Explorer where the backend runs; front ends
  only use them locally. With a service on another machine, links, folders,
  automation files and passive-session files open on the home PC as described
  in REMOTE.md ("Local vs remote behaviours"): URLs in the home browser, the
  Cloud PC's files in VS Code through a tunnel or in the canvas's viewer.
- Quick requests made on the UI thread cost one round trip in remote mode
  (folder browsing, launching, the new-session checks).
- A paired remote client is trusted like the local user: its requests can
  read text files, write backups and run the agents' CLIs on the service's
  machine (it can already run anything in a terminal).
- An old service (protocol 8 from before this change) cannot open canvases:
  the client says so and asks to restart it.
- The todo hub holds one canvas's book at a time (the routed one); another
  canvas's book waits on disk until a window opens that canvas. The notebook
  requests trust the roots the client names (a paired client can write
  wherever it can name a root on the service's machine, as it can through a
  terminal anyway).

### Factory view overlay

The service reads `.canvas/factory-views.json` at page refresh (normally two
seconds). `works.view-set` and `works.view-undo` require a Factory agent of
the addressed group. The service validates the 8 KiB overlay against the
approved panel names and writes it atomically. One prior file is kept under
the factory's data home. Undo refuses if the current text differs from the
last edit. A manual file edit reloads too, but has no automatic undo history.
Missing files inherit `page` from the factory file. Invalid overlays add a gap
and leave the base layout in effect. No overlay grants execution rights.
