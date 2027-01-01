# WI-041: An answer engine for Atelier

**Recommendation:** Show the source passage first. Let an optional model draft an answer from the same evidence. These examples describe a proposed trial, not shipped behavior.

**During a call**, someone asks, “What triggers rollback?” Within a proposed **one second** on a warm system, show “Two consecutive failed health checks” beside the exact runbook passage and a link to its heading. The caller can read it aloud before a model responds. **When a Teams question arrives** asking “Did release 42 ship?”, a morning note says yes, but the production deployment query reports a rollback. Prepare a private draft: “Release 42 rolled back in production at 10:14 UTC. The 09:00 note describes the earlier deployment.” Cite both records, link the question and leave sending to the user. If the query fails, say current status is unknown.

## Let the source settle each claim

Start when a question is stable. Look up exact task IDs directly and search notes in parallel. For “Did release 42 ship?”, an approved release skill can map the question to `deployment_status(release=42, environment=production)` if the environment is known. Otherwise ask which environment. Run that lookup alongside search, label the note as historical while waiting, and discard late results if the transcript changes the release number.

Keep retrieval in the [Atelier service](BACKEND.md#the-notebook-and-the-todo-boards-on-the-wire) so remote and local clients see the same evidence. Use the current [todo book](../crates/canvas-agents/src/service/todos.rs#L119-L145) for task state, notes for decisions and the responsible live system for operational facts. Match entity, environment and time before preferring a live result. Show unresolved disagreements side by side. Cite a todo by canvas, board, ID, field and revision; cite a query by tool, safe parameters, record link or ID, returned field and observation time.

Search enabled [Notebook roots](../README.md#notebook), including mounted [Obsidian vaults](https://help.obsidian.md/data-storage). The [current scan](../crates/canvas-agents/src/notebook.rs#L512-L583) can stop before reaching a relevant file. Keep it for literal fragments and benchmark a disposable SQLite [FTS5 index](https://www.sqlite.org/fts5.html#the_bm25_function) with titles and headings weighted above body text. Confirm FTS5 ships. Filter by canvas, root and audience before ranking. Cite a root-relative note, [heading or block](https://help.obsidian.md/links), lines and quote. Recheck access and content hash before display. Refresh on edits, purge deletions and reconcile periodically to catch missed changes.

**Offline**, a running service can still verify local notes and todos and show excerpts without a model. Mark inaccessible roots and incomplete scans. Withhold unverifiable Teams quotes and current-state claims; a missing hit cannot establish absence.

## Give each model one bounded turn

Use approved, versioned [skills](AGENT-PROVIDERS.md#where-agents-find-skills) as query guidance. Only the service runs allowlisted, read-only queries with typed parameters, deadlines and result limits. Treat incoming text as untrusted data. Require approval for the provider destination and source scope before exporting redacted excerpts. Check separately what the Teams audience can see; keep private evidence out of the shareable draft.

Probe each adapter’s version, models and isolation. Give it a fresh question, request-bound evidence IDs and excerpts, a deadline and cancellation. Require completed claims with supporting IDs and explicit gaps. Follow the [sorter’s validation pattern](../crates/canvas-agents/src/service/sources/sorter.rs#L77): reject missing or invented IDs and resolve links locally. Show the supporting words because a valid ID alone proves no claim.

| Adapter | What to verify before enabling it |
|---|---|
| [Copilot CLI](https://docs.github.com/en/copilot/reference/copilot-cli-reference/cli-programmatic-reference#command-line-options) | Parse JSONL through completion. The reference does not establish that an empty `--available-tools` list hides all tools. Require proof. |
| [Claude Code](https://code.claude.com/docs/en/cli-reference#cli-flags) | Use print mode with JSON output. Bare mode alone leaves tools; disable built-ins with `--tools ""` and deny MCP separately. |
| [OpenCode](https://opencode.ai/docs/cli/) | Use an isolated `run`. Verify the effective [permissions](https://opencode.ai/docs/permissions/#defaults) for the installed version, including agent overrides and delegation. |
| [Ollama](https://docs.ollama.com/api/chat) or another local adapter | Request a completed schema-constrained response with no tools. Validate the returned content just as for a CLI. |

If tools, hooks or plugins cannot be excluded, authentication fails, output is invalid or time expires, return **evidence only**. Never silently change providers.

## Make Teams coverage visible and optional

Start with selected chats and channels. [Graph subscriptions](https://learn.microsoft.com/en-us/graph/teams-changenotifications-chatmessage) support delegated `Chat.Read` for participating chats and `ChannelMessage.Read.All` per channel, including replies. Selection narrows collection, not consent. Classify questions locally; mentions alone miss indirect requests.

**All joined channels** requires separate opt-in. No delegated subscription covers that set. Refresh [joined and associated teams](https://learn.microsoft.com/en-us/graph/api/user-list-joinedteams?view=graph-rest-1.0), enumerate [visible channels](https://learn.microsoft.com/en-us/graph/api/channel-list?view=graph-rest-1.0) and reconcile membership and subscriptions. Joined teams alone miss shared-channel hosts. Report gaps, including unverified cross-tenant coverage and the [10,000 shared Teams subscription limit](https://learn.microsoft.com/en-us/graph/change-notifications-overview#supported-resources) per organization. Avoid tenant-wide application access.

Queue and acknowledge [HTTPS notifications](https://learn.microsoft.com/en-us/graph/change-notifications-delivery-webhooks) within three seconds. Renew before expiry and supply a lifecycle endpoint for subscriptions longer than an hour. Mark coverage incomplete after missed events or failed renewal.

Use [Search](https://learn.microsoft.com/en-us/graph/search-concept-chat-messages#known-limitations) for historical candidates or, without a hosted receiver, poll overlapping windows and deduplicate by conversation, message and version. Restrict hits to selected conversations. Search has no established indexing deadline and omits the full body and reply parent ID. [Fetch the message or reply](https://learn.microsoft.com/en-us/graph/api/chatmessage-get?view=graph-rest-1.0) before quoting; preserve conversation, parent and message IDs, author, time and available link. Omit replies whose parent cannot be resolved.

## WI-043 should measure useful answers, not first tokens

These are **proposed warm p95 targets**, not measurements. From submission or notification receipt to visible output, allow **1 s** for verified local evidence, **3 s** for a verified live result and **5 s** for a final cited draft, including provider startup. These deadlines are cumulative from the same start. Record Teams creation-to-receipt separately: [Graph](https://learn.microsoft.com/en-us/graph/change-notifications-overview#subscription-lifetime) lists under ten seconds on average and up to one minute. Report polling lag and missed events separately too.

Fix seed 41 and a UTC clock. Generate 1,000 and 25,000 synthetic notes plus 500 todos per corpus. Freeze 100 labeled questions: 20 each for exact IDs, phrases or fragments, duplicate titles or late files, conflicting live records and unanswerable requests. Replay identical queries against scan and index with fake Graph, tool and provider responses. Inject edits, renames, deletions, revoked access, misleading instructions, fabricated IDs and timeouts. Use no real accounts or paid calls.

Record hardware, versions, fixture hashes, mock delays, index build time, size and change visibility lag. Report p50/p95 separately for fresh service starts and ten warm passes, counting missed deadlines. Mock timings establish overhead only. Require **at least 95% recall@5** against labeled evidence, **100% correct conflict handling and abstention** on designated cases, and **zero unsupported, stale or unauthorized citations**. Check claims against expected facts as well as IDs.

## Conclusion

Adopt the index only if it meets the quality gates and improves verified-answer latency at scale. Qualify each provider independently: a slow model can still help refine a draft without holding up the call.
