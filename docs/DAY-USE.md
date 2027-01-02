# WI-039: Where the day goes

Research proposal for Atelier’s optional voice and screen assistant. No usage tracking ships with this note.

**Acceptance check:** From 09:00 to 10:00, you spend 20 minutes reviewing a change in Atelier, 15 reading a browser reference and 15 on a call. The last 10 minutes are a gap. Two agents run throughout the hour. The draft marks the final 12 minutes of reading as idle and misses the call. After you extend the reading block and add the call, “Where did my hour go?” should return **50 minutes accounted for, 10 unknown**, with two parallel agent runs shown separately. If the call resolved a design question, you should be able to record that outcome beside it. Build this editable, device-local review first, then use it to choose one change worth trying tomorrow.

## Start with what the person can correct

Open Today on the selected device and local date. Show the day as blocks with a time range, broad activity, optional project and source. Let the user enter a block from memory, then **confirm, relabel, split or exclude** any suggestion. A confirmed interval replaces overlapping estimates. If two confirmed entries conflict, ask where to split them. Keep exclusions out of suggestions and distinguish them from gaps. Show how much of the selected period the draft covered before corrections, so a convincing final total cannot hide poor observation.

Three existing tools suggest a practical division of work. Timewarrior lets people backfill tagged intervals and correct mistakes ([Timewarrior commands](https://timewarrior.net/docs/)). RescueTime combines automatic entries, offline work and meetings in a reviewable timeline ([Solo Timesheets](https://www.rescuetime.com/features/bundle/solo)). Borrow those interactions. For the first optional import, use ActivityWatch: its Windows watcher records app and window title, while its default idle rule flags three minutes without keyboard or mouse activity ([ActivityWatch watchers](https://docs.activitywatch.net/en/latest/watchers.html)). That explains the reading error in the example. A title still cannot tell whether the reference helped resolve the design question.

Query one day from an already running tracker on the chosen desktop. Use a read-only query, aggregate locally and discard titles, URLs and raw events before preview. ActivityWatch’s API defaults to unauthenticated localhost access ([REST reference](https://docs.activitywatch.net/en/latest/api/rest.html)). Pointing the query at a remote Atelier service’s localhost could describe an entirely different computer.

## Atelier can explain progress better than elapsed time

Atelier keeps a shared latest-access timestamp per session and throttles repeat touches. A separate last-used value includes terminal output. Subtracting successive timestamps could assign an unattended run to the person who opened a box hours earlier ([recent sessions](../crates/canvas-model/src/recent.rs#L1-L36), [access updates](../crates/canvas-core/src/recent.rs#L24-L57), [activity calculation](../crates/canvas-core/src/visual.rs#L397-L424)). Instead, show recent sessions and available agent milestones beside the timeline as memory cues. Let the person link a block to a project and answer **“What became clearer, shipped or got unblocked?”**

Put the keyboard controls and text summary in [canvas-core](../crates/canvas-core) so the TUI and GUI offer the same review. Label it “This device” even when agents run remotely. Keep the draft in memory on the client, outside the shared canvas, Reports inbox and agent prompts ([Atelier architecture](../README.md#architecture)). Opening Today should start neither a tracker nor an agent.

## Measure only what the desktop can establish

If the pilot shows that manual entry costs too much, try one optional Windows sampler per interactive session. Start with Atelier foreground time; ask separately before classifying other apps. Display the sampling interval and idle cutoff. Count only short intervals between matching observations, once across windows. Show **foreground with recent input, idle and unknown** separately. Windows can return no foreground window, and last input belongs to the session, potentially to the previous app ([GetForegroundWindow](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getforegroundwindow), [GetLastInputInfo](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getlastinputinfo)).

Break intervals on pause, lock, disconnect, sleep or missing samples. Resume with a fresh observation after confirming the session is active and unlocked ([Windows session state](https://learn.microsoft.com/en-us/windows/win32/api/wtsapi32/ns-wtsapi32-wtsinfoex_level1_w), [awake elapsed time](https://learn.microsoft.com/en-us/windows/win32/api/realtimeapiset/nf-realtimeapiset-queryunbiasedinterrupttime)). A remote desktop viewer identifies only the viewer. Keep any separately authorized host timeline alongside the local one without adding their minutes.

## Let the assistant answer without watching

The optional voice or screen assistant should answer the opening question locally from the same reviewed totals. With no history, say what is missing and offer manual entry. **Usage collection, microphone access, screen sharing and disclosure to a model need separate permission**, all off by default. Show collection status, pause, exclusions and deletion. Preview exactly what would leave the device before sharing.

Keep only coarse daily totals for a proposed seven days. Discard the draft after review. Omit paths, titles, keystrokes, clipboard contents, screenshots, audio and transcripts from the usage history. Local storage alone cannot promise isolation from agents running with the same user’s permissions ([Atelier safety](../README.md#safety)).

## Pilot one change over ten mornings

The SPACE framework treats activity as only one dimension of productivity ([SPACE](https://www.microsoft.com/en-us/research/publication/the-space-of-developer-productivity-theres-more-to-it-than-you-think/)). In **5,971 survey responses**, developers described interruptions and meetings differently during implementation than during planning or release ([Today Was a Good Day](https://www.microsoft.com/en-us/research/publication/today-was-a-good-day-the-daily-life-of-software-developers/)). That makes a protected hour worth trying on implementation mornings. The survey cannot predict whether it will help a particular person.

First compare one imported day against independently recorded blocks. Measure missed minutes, wrong labels and correction time. Then alternate five ordinary implementation mornings with five that protect the first hour. Name a comparable milestone before each morning. At lunch, record whether you reached it, how much control you felt and whether anyone waited for help. Time the daily review too.

## How to decide

Keep the protected hour only if milestones or perceived control improve without unacceptable delays for others. Use **a median review under two minutes** as a proposed usability target. If most corrections concern why work mattered, improve the outcome prompt. More desktop observation cannot answer that question.
