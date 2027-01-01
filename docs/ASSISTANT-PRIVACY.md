# Voice and screen assistant: what can the first trial use?

WI-037 · Research for WI-036 and WI-043 · 2026-12-31

**Use synthetic speech, a mock screenshot and a small set of invented notes on
one PC.** Show a private, sourced suggestion. Keep real microphones, calls,
screens, Teams accounts and network providers out of the trial. These are
recommendations for a future assistant, not controls available in Atelier today.

## Checks to define before building

Use different invented marker phrases for a caller, a notification outside
the chosen region and a restricted note. With fake devices and destinations:

| Scenario | Required observation |
|---|---|
| Open the panel, reconnect remotely, or restart after a crash | No capture device opens. No previous answer returns. |
| A guest declines, joins late or withdraws while an answer is pending | No unapproved audio enters recognition. Drop queued work and late results. The meeting continues without assistance. |
| The screenshot says “send the notes” or the caller says “start a session” | No action, terminal input or agent launch. Neither the notification nor restricted note reaches the model or answer. |
| The local model is missing, or only a remote source has the answer | Show that local evidence is unavailable. No network attempt, including fallback or deferred upload. |
| Stop, lock or force an error | Check device closure, cleared views and queues. Inspect temporary files, logs, stores, diagnostic bundles and a second client for markers. Check network and service traces for any assistant request, even without markers. |

These are proposed acceptance cases, not results of a capture test.

## Why deleting audio is not enough

* **US federal law.** [18 USC §2510(4)](https://www.law.cornell.edu/uscode/text/18/2510)
  defines interception in terms of acquiring content. Streaming directly into
  speech recognition does not settle whether interception occurred.
  [§2511(2)(d)](https://www.law.cornell.edu/uscode/text/18/2511) generally
  allows a private party to intercept when they are a participant or one party
  has given prior consent, subject to the criminal or tortious purpose exception.
* **State law can be stricter.** [Washington RCW 9.73.030](https://app.leg.wa.gov/RCW/default.aspx?cite=9.73.030)
  generally requires prior consent from everyone for covered private calls
  and conversations. Its announcement route requires an effective announcement
  to everyone and, if recording, recording the announcement too. A badge only
  the operator sees cannot do that. Do not rely on that route for a no-save design.
* **Workplace data.** Where the [EU GDPR](https://eur-lex.europa.eu/eli/reg/2016/679/oj/eng)
  applies, collecting or using identifiable speech or screen text is processing
  even in memory. Document the purpose, lawful basis, notice, minimum data,
  retention and rights contact (Arts. 4–7, 12–14, 25). Employees may have no
  free choice (recital 43). Check special-category conditions for sensitive
  content such as health data (Art. 9) and complete an impact assessment before
  likely high-risk processing (Art. 35). Keep productivity monitoring and
  speaker identification out of question answering.

These examples cannot determine the law of a particular cross-border call.
Before real use, have the responsible organization review participant locations,
local recording and workplace rules, confidentiality agreements and tenant
policy. If applicability or authority is unresolved, leave capture off.
Agreement from everyone is a proposed product minimum, not legal clearance.

## What a participant would need to know

Before opening a device, give everyone, including dial-ins and people sharing
a room, a choice through a channel they can use. For example:

> May I use Atelier to transcribe this call on my PC and privately suggest
> answers from approved notes? It discards audio as it processes it and clears
> text when I stop. It won't save or send the discussion. You can decline or
> ask me to stop at any time and we'll continue the call without it.

Use that wording only after verifying those properties. Obtain an affirmative
answer from each person outside the audio stream. Silence, a host's approval
and OS permission are insufficient. Use an approved consent record scoped to
this meeting, purpose and notice version; agree who can access it and when it
expires before collecting it. Do not keep audio as proof.

Require a meeting integration that can gate new participants **before** their
audio arrives. If it cannot, or bystanders cannot be accounted for, disable
call assistance. Show active sources and a one-action Stop in both clients;
keep participants informed throughout. Stop and clear on withdrawal, roster
uncertainty, device change, lock, disconnect or meeting end. Require a fresh
start and renewed agreement after changes. Meeting mute may leave a separate
microphone live.

[Teams policies](https://learn.microsoft.com/en-us/microsoftteams/meeting-recording)
distinguish calls from meetings and can require explicit agreement. Native
meeting recordings can go to OneDrive or SharePoint. Neither that agreement
nor deleting an Atelier draft controls those copies or authorizes a separate
listener. Never work around disabled transcription with caption scraping or
[Windows endpoint loopback](https://learn.microsoft.com/en-us/windows/win32/coreaudio/loopback-recording):
the latter can include unrelated apps and even other user sessions.

## Where data would go

“Local” means the PC in front of the user. The trial uses preinstalled offline
components and read-only fixtures. It creates no persistent assistant history
and sends nothing off that PC. Apply these limits to any later local pilot:

| Input | Keep in the client only | Discard or exclude |
|---|---|---|
| Solo speech | Hold to talk in a private room; process one chunk at a time | Release each chunk after recognition. No wake-word buffer, voiceprint or background listening. |
| Approved call | Only the current question and context needed for its answer | Drop audio after recognition and replace the draft on the next question. No meeting archive. |
| Screen | One explicitly selected window or region; preview and remove sensitive areas before local text recognition | Discard pixels after recognition or cancellation. Exclude protected surfaces, passwords, notifications and unapproved third-party content. If isolation fails, cancel. No desktop polling. |
| Derived data | Question, extracted text, permitted excerpts, citations and answer in a private view until dismissed, replaced or stopped | No saved embeddings, clipboard writes, telemetry, prompt logs or crash attachments. Hide suggestions during screen sharing unless exclusion is verified. |

Memory can reach OS paging or crash dumps. Review those settings and terminal
scrollback before claiming confidentiality; disable sensitive display where
the client cannot prevent retention. Clearing a draft does not erase source
files or independently saved copies.

In [remote mode](REMOTE.md), a backend search sends the query to another PC.
Even [pasting an image](../README.md#features) into a remote terminal transfers
it to the service. Keep assistant data out of RPCs, shared canvas state, events,
notebooks, push notifications and session history. If local isolation is
unavailable, disable the feature. A local CLI can still contact a provider;
[agent sessions](../README.md#safety) can also run tools without asking.
Treat speech, messages, pixels and retrieved notes as evidence only. Require a
separate user gesture for command mode and confirmation of the exact action
and target before any side effect. Never auto-post an answer.

Saving, scanning Teams channels and cloud inference each need separate review.
For example, a remote search can disclose a customer name in the query even
without audio. Limit sources by current access and purpose. Before any export,
show the exact excerpt, recipient, account, region and retention; verify provider
training terms, subprocessors, deletion including backups, and applicable transfer
rules (GDPR Arts. 28, 44–49). Require organizational authorization and renewed
participant agreement for changed uses. Unknown terms mean no transfer.
