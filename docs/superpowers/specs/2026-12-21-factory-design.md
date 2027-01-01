# Factory and Tasks: design

Status: built (approved by the owner on 2026-12-21), with the
limits below. This is the only current version. The plans are in
`docs/superpowers/plans/2026-12-21-factory-*.md`.

### Known limits (2026-12-23)

**Not proven**
- No run with a real agent program yet: every test uses a stand-in. So the real text of
  a usage limit, a denied tool, a continued conversation and the real use of a budget
  are not proven (plan 6, task 6; `tests/works_real.rs` is run by hand).
- A sign-out and a restart of a real computer while a worker runs.
- The phone's page over its WebSocket.
- GitHub: an account that can only read, a real rate limit, another repository under an
  old name, and the Sources screen of the GPU client. The rest of section 4 was tried by
  hand with the real GitHub in the TUI.
- The speed on a real graphics card.
- The look of the new screens on Windows: the new reference pictures were made only on
  Linux and macOS.

**Not built**
- `repeat_limit` for the calls of other programs than Claude Code: there only the output
  counts.
- A page for a factory in the iPhone app. There a person can accept, decline and finish
  todos, but not answer a question of the factory.
- `Op::ConnectTask` has no window.
- The Sources screen shows the newest 100 open tickets.
- Atelier reads no chat itself: a program of the owner hands the messages over. The
  window of a chat cannot see whether that program runs.

**What Atelier believes** (it guards against mistakes, not against a hostile program)
- The session id that a command names, also when a program reads it in a file.
- The account that a program names for a chat. With `accept: at-once` its messages start
  work without a click.
- `atelier factory export` from a command without a session: a handover to another
  engine needs it. The factory then starts nothing here.
- A program that detaches itself from its agent, or that has the secret of a paired device,
  counts as the person.
- Todos from before this version keep their state: what a command made or moved to the
  board of a factory earlier has no mark.

**One yes, one start: what is left**
- A crash in the moment before a start can ask once too often.
- Losing the state file or the claim file alone can mean one more question,
  not a second start on the same yes. Section 9 lists the combined losses.
- After a damaged state, loops and the Planner run again without a question, and what the
  person decided after the last good state can be lost. The factory then waits for *Resume*.
- A run whose claim cannot be read counts as alive until a person looks. Of two lost runs
  of one step only the newest is named.
- While a merge waits for approval or checks, GitHub is asked each minute, so a
  commit in the seconds before a merge may not be seen.
  The worker gets the approved commit and names it, and then the forge refuses another one.
  A worker that does not name it is not stopped.
- A second start is possible only when several files are lost together (section 9).

**Known faults**
- A pull request closed without a merge can be reopened and merged by hand
  before the next review check. That check is due after six hours, or sooner
  if the step changes. Closing alone is never proof of a merge.
- Cleanup can mistake two forward clock jumps of up to three days each for sleep.
- **Windows memory, 45 simulated days, about 3,000 retained runs.** Run
  `51443623113` failed the growth check: the last ten daily samples averaged
  72.4 MB against 68.1 MB for the preceding ten, a rise of 4.3 MB (limit 3 MB).
  Day 44 ended at 92 MB; the peak was 116 MB. About 100 MB at the end is an
  observation, not a ceiling. An earlier run (`51430255921`) averaged 72.5 vs
  70.7 MB with a wider daily limit, so it does not settle this.
  In a separate counting run (`51464122448`), from day 28 to day 44 the Windows
  heap in use rose from 100.2 to 101.9 MB while live blocks fell from 142,212
  to 138,020. Those figures include the counter's own tables. Windows may be
  retaining freed memory; the cause of the growth is still open.
- On Windows and macOS, a helper of a run can be refused after the clock was set back.
- A deleted ticket that no request uses can stay "open" for up to a day, or until
  *Check now*.
- Speed: the differences that were accepted are in plan 6, task 4.

## 1. Intent

A person who runs autonomous agents must often ask "status?", "what needs
me?" and "what is new to read?". Agent todos fill the task board, reports pile
up unread, and the canvas shows old boxes and not the live work.

After this update, Atelier can **run** a factory (a group whose agents work
without a master session) and show it on one calm page. Tasks, Factory, Canvas
and Notebook show the same goals, requests, steps, runs and loops.

**It is generic.** A factory can make software, notes, research or anything
else. It needs no git, no pull requests and no specific agent program. A
project's words, stages, checks and tiles are in that project's files, never in
Atelier.

### Goals
1. One page tells the owner what is ready for them, what needs them, what went
   wrong, and that the rest is normal, in about one minute.
2. Tasks shows what people asked for. Agent steps are one click away.
3. A factory continues after a crash, a sign-out, a restart of Atelier or of
   the computer, without a person and without double work.
4. The owner approves only work that can surprise them or cannot be undone.
5. The canvas stays readable with thousands of runs.
6. A factory adjusts its page with files that an agent can write and check.
7. Windows and macOS are both complete. Linux must build and pass its tests.

### It is a failure if
- viewing starts or changes something;
- an agent can put items in the people's list, or answer for the owner;
- old status looks new, or bad news is left out;
- two engines start the same work;
- a factory file or outside text can make Atelier run a command that the owner
  did not approve.

### Later, not in this update
Voice, Teams, new phone screens, more chat bot functions, a check from outside
the computer.

## 2. Names

| Term | Meaning |
|---|---|
| Factory | A group with a factory file. Code name: `works`, because `Automation.factory` and `canvas-agents/src/factory.rs` already exist for scheduled tasks and do not change. |
| Goal, request, step | The three levels of a todo |
| Round | A feedback round: notes that the owner made in one session. The factory file gives the label (default "Feedback round"). |
| Loop | A repeating job: watcher, maker or reporter |
| Run | One execution of an agent or program |
| Ask | A question that only a person can answer |
| Keeper | Fixed code in the service that runs one factory. No AI. |
| Planner | A short AI run that turns goals and notes into steps |
| Owner | The person who uses this Atelier |

## 3. Work: goals, requests, steps

New optional `Todo` fields:

| Field | Meaning |
|---|---|
| `level` | `goal`, `request`, `step`. Missing: `step`, but `request` when a person's window or phone made it. |
| `requested_by` | Person, source kind, link, original words |
| `done_when` | Goal only: lines with `open`, `partly`, `proven` and a proof |
| `proof` | A list of `{kind, target, checked_ms, checked_by}`. Kinds are open text: `pr`, `test`, `report`, `file`, `link`. Atelier verifies `pr` (merged) and `file` (exists). Others show "not checked by Atelier". |
| `archived_ms` | In the archive, still in the book and in search |
| `round`, `verdict` | Round id. Verdict `good` or `not_right`, with a comment |
| `lane` | `do`, `show`, `ask` (section 6) |
| `try_it` | One line: how the owner can try the result |

`parent` makes the chain: a goal has none, a request can have a goal, a step
has a goal, request or step.

### Rules (the service enforces them)

| Action | Person | Everyone else (agents, bots, automations) |
|---|---|---|
| Add a goal or request | Yes | Propose. Or record a person's words with `requested_by` and a source link (mandatory); the card says who recorded it. |
| Add a step | Yes | Yes, with a parent. Without a parent it becomes a proposal. |
| Close a goal or request, give a verdict | Yes | No, only submit for review |
| Close a step | Yes | Yes, with `proof` |
| Cancel a step | Yes | Yes, with a reason |
| Accept, decline, delete, import | Yes | No |

- Today the rules check only `is_agent()`; bots are exempt. The new rules apply
  to every actor that is not a person. The merge check may close a step, with
  the pull request as proof; a goal or request only moves to In review.
- The board switch "agents may close" goes out of the menu. Its stored value stays.
- A command with no session and no automation name counts as a person today. A
  goal or request from it goes to Proposed, except with `--as-me`. The log keeps
  the command's source.
- Archive: a step in Backlog or Todo with no change for 14 days, no claim, no
  block and no open child. Once a day, one log line. Never goals or requests.

### Migration of an old book
Dated copy first. Every todo gets `level: step`; `created_by` stays. The clock
of the archive starts at the migration. The person gets one list of candidates
to lift (chosen by labels that they give) and accepts or declines them. Old
steps in review with a merged pull request are closed with that proof, in small
batches. The book gets a new version, so an older service refuses to change it.

For all steps in review, the service uses the PR monitor's answers first. It checks
the remaining open pull requests about every five minutes, starting a minute after
service startup. A changed step or the end of a dependent step can prompt an early
check. These checks share ten requests a minute across all factories and boards
(600 an hour; 30 open pull requests normally need 360). Above about 50 open pull
requests, or while a forge is slow or unavailable, checks can take longer.

### Tasks screen
Opens on **People**: goals, requests, rounds, one open item with *Accept as
done*, *Not right*, *Change goal*. **Agents** is the existing board, steps only,
with a line for steps with no parent. **Intake** holds proposals and outside
asks: *Accept*, *Merge*, *Not now*, *Decline*. **Sources** shows connected
boards.

## 4. Sources

One connection contract: list, get, changes since, set state, comment. The
core knows no source by name. GitHub Issues is the first connection; a chat
connection delivers messages through the same Intake.

- An outside ticket becomes a linked request when a person uses it. The source
  owns title, text and comments; Atelier owns goal, steps and agents.
- Write-back is only the state and one result comment, off by default, a switch
  for each source. If both sides changed the state, that is an ask.
- A missing ticket is shown as missing, not deleted. Pull requests in an issue
  list are filtered out. Rate limits are respected.
- Outside text is data. The agent that sorts it gets no tools, files or secrets.

## 5. Files of a factory

`<group folder>/.canvas/factory.yaml`. Only `name` is mandatory. Paths are
relative to the group folder. An unknown key is a warning; a wrong value is an
error with line number, and the last good version stays active.

```yaml
name: Weekly digest
labels: { round: Review, ready: Ready for you }
board: DIG
rules: [ai-docs/RULES.md]
agents:                       # how to start a worker
  writer: { program: claude, model: sonnet, args: [], cwd: . }
stages:
  - { id: write, name: Write, agent: writer, limit: 2 }
  - { id: check, name: Check, agent: writer, limit: 1, checks: write }
guards: { disk_free_gb: 10, memory_free_gb: 4 }
budget: { reserve: 0.05, turbo_until: "2026-12-25T08:00:00" }
limits: { goals: 7, archive_days: 14, findings_share: 0.25, tries: 3 }
brief: { at: "08:00", words: 150, send: [] }
loops:
  - id: links
    name: Broken links
    kind: watcher             # watcher, maker, reporter
    why: Readers found dead links.
    every: 24h                # or cron, or event
    grace: 6h
    run: { agent: writer, prompt: prompts/links.md }   # or program: [exe, arg]
tiles:
  - { type: graph, title: Links checked, data: out/links.csv, view: working }
status: out/status.json       # only for a factory that another program runs
```

- **Trust.** A file can start programs, so the owner approves the programs,
  arguments, folders and controls when the factory is connected. Atelier stores a
  fingerprint of these parts, outside the group folder. If they change, the
  factory continues with the approved version and an ask shows the difference.
  Agents of the factory cannot approve.
- A loop without `why` is an error for that loop only.
- **Watched factory:** if `status` is set, another program is the engine and
  Atelier only reads. The file has `at`, `state`, `summary`, `stages`, `runs`,
  `waits`, `loops`, `requests`. Older than 15 minutes: "Status is old", state
  unknown. Its controls can only create or delete one approved file.
- A group with no file also has the page, from its sessions, passive agents and
  automations.

## 6. Who decides

| Lane | When | The owner sees |
|---|---|---|
| `do` | It restores decided behaviour or no user of the product sees it, has a proof and a check, is easy to undo, is small | A count, with a list and *Undo* or *Log* |
| `show` | The owner must judge the result; inside an accepted goal or note; easy to undo | A line in "Ready for you": *Good*, *Not right* |
| `ask` | New feature, change of an earlier decision, money, deletion that cannot be undone, publishing outside, rules or rights, large work | An ask |

- The agent suggests the lane, the Keeper checks what code can check, the
  checker agent confirms. Unclear and easy to undo: `show`. Unclear and not
  easy to undo: `ask`.
- **A report must say** if the change is easy to undo, and give a proof. When a
  finished report does not, its worker gets one short request in the same
  conversation (at most 5 minutes, no try; the history of the step says "asked
  for proof"). Work that merges, publishes or has another hard limit, or that
  used a yes or a standing approval, is never sent back, and nobody does the
  work a second time for this. The finished work waits at most 10 minutes for
  the words.
- **What closes without a look:** a step that the owner did not write by name,
  with a proof, easy to undo, when the worker *and* the checker say
  `hint.visible: false` (no user of the product can see or notice it). Only one
  of them, `true`, or no word: the owner looks. A step inside an open request is
  looked at with its request. A kind of work that the owner moved to `do`
  (below) needs no such word. A yes to an action, and a standing approval, is no
  look at its result: a change that a user sees, and that the owner did not see
  yet with its step, its pull request or its request, comes to the owner one
  time. Hard limits, new features and large work ask as
  before.
- When they are still missing, a step inside an open request does not ask: the
  steps after it go on, and the finished request says "No proof given for N
  steps." where the owner judges it. A step that says that it is *not* easy to
  undo, or that has another reason of the table to ask, still asks. A step
  without a request above it asks as before.
- Money, publishing, deletion, rights and rules are always `ask`. No file,
  agent or learning can change that. Only the owner can, with a **standing
  approval** (section 7.1).
- An account of the owner in a chat can have `accept: at-once` in the approved
  file: its messages are then accepted requests of the owner without a click,
  and every other row of `ask` above still asks.
- After 10 equal answers of one kind, Atelier offers to move that kind one lane
  down; only the owner accepts. One *Not right* or *Undo* moves it back.
- Audit findings are steps under the standing goal "Keep it healthy". They get
  at most `findings_share` of the places, none at a stage where an owner item
  waits, and they expire with the archive.

## 7. The Keeper

- **Chain:** system watch entry (sign-in and every 5 minutes; Task Scheduler,
  launchd, systemd) → service → one Keeper for each factory → Planner → workers.
- **It owns** queue, stage limits, order, schedule, budget, usage pauses,
  guards, retries, repair, brief. State is on disk, written before each action
  (intent, then act, then result), so that a crash at any point is repaired.
- **Every start:** look, repair, run missed loops one time, then start new work.
- **Workers** are separate processes that survive an update of Atelier. The
  Keeper finds them again by process id **and** start time. Each run has a folder
  with task, prompt, output and result.
- **One engine:** an exclusive lock with owner id for each factory.
- **Order of work:** 1 live request (the owner is here), 2 notes of the open
  round, 3 other requests of the owner, 4 goals in the owner's order, 5 findings.
  One place always stays for goals.
- **Failures:** 3 tries, then an ask. A usage limit or shutdown is not a try.
  Many failures of different tasks in a short time pause the factory with an
  alert. No progress for the stage's time: stop the run and count a try.
- **Budget** is for each agent program: normal, turbo (use all until a time or a
  reset, then again), slow, hold. A reserve stays for the owner. It never buys
  usage.
- **A limit can end early.** When the meter shows much less use than before (5
  points), the Keeper does not wait for the named time: one small run tries the
  program at once.
- **A meter that says nothing** is not a free budget. An estimate takes its
  place. When the last value was already in the reserve, only the owner's work
  starts until the named reset or the next value of the meter. "Try now" and a
  higher share do not open the reserve; only a smaller `reserve` in the file
  does. The owner hears one time that the meter is silent.
- **The maker does not check its own step.**
- **Freedom of a loop:** 1 proposes, 2 works with a checker, 3 works alone. Up
  only by a person, down automatically after a failure.
- **Stop:** pause (runs finish), stop now, and an emergency stop command that
  works when the service is dead.

### 7.1 What a real engine needs

These points come from a study of an engine that ran for weeks. All are part of
this update; those marked (s) come last and may move to a follow-up if they
delay the switch.

**The owner and the engine**
- **Standing approval:** the owner approves one kind of action (publish to a
  named place, delete with a copy, merge after a named check, push) with scope,
  end date and a log of each use. It is part of the trusted settings; an agent
  can only propose one. Money cannot have one. After two equal yeses to one
  exact merge or push, the next question about it also offers "always, for this
  kind" (30 days, one time for each); publishing and deletion never get this
  offer, and only an answer in a window of the owner grants it. It counts at most
  10 times in 24 hours, or another number from 1 to 50 that the owner says when
  they grant it; no proposal, run or file changes the number.
  When a run is done and does not say where it acted, a run that only reads looks
  for it, one time. It counts when it names exactly the approved action with a
  proof, and the page says which run said it. Else the owner gets one question
  about this run. Until then the approval starts nothing more, and it stays. It ends when the report names another action or place, when the owner
  answers "It was something else", or when the owner ends it, and it says which.
  While only the named check is missing, the step waits for it, at most 60 minutes
  from the moment that it was ready; then, or at once when the check failed, the
  owner gets one question that names the check. The question goes when the check
  passes; an answer that came first counts. If the approval stops covering the
  step before it starts, the next question explains why the first went away.
- **The owner is away:** an ask can have a time limit and a safe default that its
  author wrote. The Keeper takes it only if it is easy to undo or covered by a
  standing approval, and logs "taken by the factory", never "answered". Before a
  step with 3 failed tries becomes an ask, the Planner may plan it again once.
- **Requests always work:** in a pause, in low budget and at a held stage the
  Planner still reads owner requests. In a usage pause the sender gets the time.
  If the plan omits a new request while planning others, or the step limit cuts
  off part of its work, that request waits for the next plan. After three such
  plans the owner is asked. No partial set of steps starts for the request.
- **Live mode:** starts with a request from the owner, ends by time (45 minutes)
  or by word. It holds long work, gives extra places to owner steps, never a
  second user of a one-user resource, never stops an urgent guard's repair, and
  makes one clean-up step at the end. Items from agents do not start it.
- **Fast lane (s):** a small request starts a worker at once, one time only. The
  time from request to "ready for you" is measured against a target. Small: at
  most 400 characters, no picture, and no word that sounds like a hard limit;
  only a "Do it now" of the owner in a window. After one failure the Planner
  takes it.

**Planning and the queue**
- **Planner starts** on a result, a free place, an empty queue, a request,
  slowness, or an interval; with a minimum gap, a back-off, a time limit. Work
  that waits for the owner is no reason: a request then calls no Planner, and a
  goal is looked at after 2, 4 and then each 8 hours until the book changes.
- **Exclusive role:** one kind of action (for example merge) belongs to one role.
- **Dependencies:** a step waits for steps or for a time; a loop for a loop. If
  the needed step failed, is cancelled or does not exist, the waiting step is
  shown with that reason and goes to the Planner, never waits in silence.
- **Queue control:** hold with a reason and a condition, cancel, new order, put a
  broken item aside; an alert for a long wait that a retry does not reset.
- A worker can put itself back (s) without a try, at most a set number of times
  in a row; once more is a failed try. Without a number, a person is asked.
- Work mix (s): shares of kinds; no new work while more than N items wait for a
  check. Shares change only the order inside one class of the order of work, so
  no place stays empty; the owner's work never waits for a check of others.
- Program stage (s): a stage runs approved programs in place of an agent; the
  first that fails ends the run, and Atelier writes the report.
- Checklist (s): each open line of a file of the project becomes one step like a
  finding, at most 20 at a time. Its text is data; words that sound like a hard
  limit ask first.
- **Settings of a step:** program, model, effort, time limit, folder, priority,
  over the values of its stage.

**Runs**
- **Prompt:** role template, rules, step, with placeholders; one for each stage.
- **Environment:** variables of an outer session are removed; values for "no
  questions"; secrets by name from the system store, never in files or logs; run
  id and folder; extra folders; denied tools; prompt by standard input; priority.
- **Result contract:** a file with `done`, `partial`, `blocked`, `failed` or
  `deferred`, links and free fields. No file is a crash. A check program can read
  a run and flag it.
- **Continue** an interrupted conversation in the same folder with the reason;
  start fresh if it cannot continue.
- **Children of a run:** declared helpers whose sign of life counts as progress;
  clean-up at the end; a list of programs that are never stopped; process ids are
  checked with their start time.
- Repeated-call detection (s): output without progress.

**Resources**
- **One-user resource:** a program, device or folder with one user at a time
  across stages and loops, including programs outside the factory; a claim by the
  owner; a repair step when it is not ready.
- **Guards:** a floor for each drive, an early level, a fast fall, memory commit,
  any check program; for each stage, with exemptions; a guard can start a loop.
- **Care place:** a place outside the limits for repair work when others are held.
- **Budget:** speed of use against the time left, samples with an age limit,
  hysteresis; places, Planner interval and models for each mode; an override with
  an end and a cap; an exemption for a step.
- **Usage limit and login:** reset time from the output, back-off, one small test
  before all start again; a login fault is its own alert and pause.

**Seeing and connecting**
- **Slowness:** the engine names its own causes (free places, long wait, held
  resource, empty Planner runs, the same failure again) as one incident.
- **For other programs:** a stable status file of each factory that Atelier runs,
  and commands for request, pause, resume. A chat bot needs nothing else.
- **Alerts out of the app:** an approved program for named alert kinds, with a
  repeat time. A helper program can be watched and started again (s).
- **Emergency stop stays** after a restart until a person ends it, and can run one
  approved program.
- **Handover:** the decision core takes clock and facts as input, replays a record
  and writes no real file. Import and export of queue, tries, loop times and alert
  times, so that another engine can hand over and take back.
- Machine health, retention by kind, a program stage with a list of commands, a
  checklist file as a source, metrics export (s).

## 8. Loops

One list from factory files, passive agents, automations, and system tasks
that the owner connects. States, each with a glyph: New `○`, On time `✓`, Late
`△`, Missed `✗`, Failed `!`, Paused `Ⅱ`. Default grace: 25 % of the interval, at
least 10 minutes. Event loops are never late. Results: `found`, `nothing`,
`failed`, one line, optional number. Atelier keeps 60 results and 200 numbers
for each loop. A maker with 50 times `nothing` in at least 14 days gets "Keep
it?" once.

## 9. Asks, rounds, brief, reports

- **Ask:** kind (`decide`, `approve`, `do`), title, reason, up to 4 choices, a
  recommendation, "with no answer" as text. `atelier ask`. Only a person answers.
  The answer is an event for the group and a record for the Keeper.
  "Needs you" also shows proposals, items in review, waiting messages and missed
  loops, without copies.
- **Many asks of one kind:** from 5 open asks of the Keeper of one kind (with
  equal choices), the owner sees one question with a list of at most 20 lines
  and the number of the others. Each line is an ask of its own. The owner
  answers one line, or all lines that are shown; a line that comes later or
  changes is not in that answer. Each todo keeps its own answer, and what waits
  for it goes on at once. When nothing else can go on before these answers, the
  list is first in "Needs you". A hard limit, and "Start this?", are never in a
  list: a yes is for exactly one thing.
- One yes, one start: a later no cancels an earlier yes. When several stages make something, the first one uses the yes
  and the next one asks. Again without a question only when the start is proven not
  to have happened. A worker reporting no outside change still consumed the yes
  (owner decision, 31 December). A proof is the word of its runner that it did not begin, or the memory
  of the service that it did not start it. A claim that the service itself makes void
  during a recovery, because it finds nobody who has the run, proves nothing.
  A step does not act while nobody can read the pull request that its yes or its
  approval is for; after 60 minutes one alert names all these steps together. A pull
  request that somebody merged by hand into the named branch ends the step without a
  question. One that somebody closed is one question (end the step, or build it again),
  and an earlier yes is over. A step whose proof is an open pull request is closed only by
  the merge; nobody waits for a merge that can only come after itself: the step that merges
  starts when the work and the review are over, and so does a step that each such merge
  comes after. All others wait. A yes or "Good" to the work is no merge. Work that waits only for other waiting work is told one
  time, after 10 minutes, with its names. With a standing approval, a run that ended without a clear result is
  no question when the factory knows that run and its end: the next run is another use,
  and it is told to look first if the work is done. When files are lost, a person is
  asked, also with a standing approval:
  one question too many is better than a second start. Known limits:
  - The state, the list of the starts and the folder of the run are lost, and
    right after that the state once more; or the whole folder of the factory goes
    back to an earlier time: a second start is possible.
  - The claim and the result of a run are both lost in its first seconds, while
    the service works and before it saw the run: a second start is possible.
  - Of two lost runs of one step only the newer one is named.
- **Round:** start, add notes (words, picture, build), end. A note is a request
  with states received, question, in work, ready, accepted, not right. An open
  round is first on the page until every note has a verdict or the owner closes
  it. At most two open rounds show; older open notes become normal requests.
- **Brief:** the calm page as text, once a day, about 150 words: round, needs you
  (3 at most), went wrong, handled without you (one line), goals (one line). Code
  fills "went wrong", and it shows "nothing" when empty. Once a week it shows two
  random `do` items for a check.
- **Reports:** an agent report is attached to its goal, round or loop. Only four
  things go to the inbox: the brief, a report that the owner asked for, an ask,
  an alert that cannot wait. Equal alerts fold. Unread for 7 days: archive.
  "Less of this" and "always show this" on each line.
- Notes and reports take `--goal`, `--loop`, `--round`; an agent on a step gets
  its goal automatically.

## 10. Factory page

`Ctrl+4`. Screens: Overview, Round, Needs you, Goals, Loops, Rules & skills,
Outbox, Health.

- **Calm view (default):** one state sentence; the open round; needs you; went
  wrong; handled without you; one line of goals. At most 3 lines in a list.
- **Working view:** stages with runs and limits, waits with reasons, loops, tiles.
- **Health:** Keeper, last start and repair, budget, guards, runs that failed.
- **Tell the factory:** one line to send a task, a question or a rule. A
  question gets one run that can only read; it never becomes work, and its
  answer comes to the line and into the Outbox. A rule goes, word for word and
  with the date, to the first file of `rules`; only a window of the owner can
  send one.
- **Tiles:** number, graph, table, list, progress, text, gallery, compare,
  answer buttons; plus an HTML tile without scripts in the locked-down view
  (GUI; the TUI shows its text). A tile cannot hide or imitate Needs you, the
  state or the controls. Only a person puts a tile on the calm view.
- **For agents:** the skill `canvas-factory`, `atelier factory check`,
  `atelier factory preview`.

## 11. Canvas

| Level | Shows |
|---|---|
| Far | One tile for each group; a factory tile shows stages, needs you, goals, loops |
| Middle | A factory frame: stages, a lane for each goal with live runs, loops, sessions, shelf |
| Near | The boxes as today |

The TUI's steps 1, 1/2, 1/4 are Near, Middle, Far. The GUI changes by zoom with
hysteresis, and a lock. Runs are never saved as nodes and no `NodeKind` is
added. The shelf (finished runs, subagents ended over 24 hours ago) is a view.
A group rests after 7 days without use; a box that needs the owner always shows.

## 12. Technical rules

`AGENTS.md` applies: one writer, both clients, remote mode, wire and store
compatibility, portable crates, one-cell glyphs, documentation and tests with
every change. Also:
- State has a glyph or letter, never only a colour, and never red against green.
- The service sends summaries to the page, not the todo book.
- Tests never start paid models; workers in tests are a fake agent program.
- The source contains no word of any project that uses it. The repository is
  public: no private paths, names or project facts in code, tests or documents.

## 13. Parts and order

| Plan | Content | Ready when |
|---|---|---|
| 0 contracts | Shared types and stores in `canvas-model`, wire messages, capability flag, repo name | The other plans compile against it |
| 1 tasks | Section 3, Tasks screen, Intake | A bot cannot close a request; an old book migrates and restores |
| 2 keeper | Sections 5, 6, 7, 8 without screens; watch entry; emergency stop | The fault tests pass on Windows and macOS |
| 3 page | Sections 9, 10, tiles, skill | Both clients show the three test factories |
| 4 sources | Section 4 | Contract tests pass with a fake server |
| 5 canvas | Section 11 | 5,000 runs add no node and keep the frame time |
| 6 proof | Three factories, faults, long run, packages for Windows and macOS | All suites of `AGENTS.md` and CI are green |

Plan 0 is first. Then 1, 2, 4 and 5 run in parallel, 3 follows the summary
types of plan 0, and 6 is last. A migration from another engine is not part of
this repository; its owner keeps that plan.

**Three test factories:** a software factory with a build and a check stage; a
todo bot; and a notes digest with no code and no git.
