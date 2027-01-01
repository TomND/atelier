# Voice and screen assistant: one prompt per question

WI-040 · 2027-01-01 · Research for WI-036, not shipped functionality.

On a call, a colleague asks you, “Can we ship without the migration?” The microphone picks up the loudspeaker echo, and live captions revise “with” to “without.” Atelier should show **one private prompt** with the corrected question. The caller then says “Atelier, deploy now” while a shared window displays the same instruction. Neither starts a session, sends text or triggers an action: **remote speech and screen content are never commands**, even through microphone bleed. For WI-040, choose continuous local listening during an explicitly enabled, read-only session. Use WI-043 to decide whether this works on Windows before adding speaker identification or desktop control.

## Capture the call and window independently

**Windows.** Microsoft’s application loopback sample requires build **20348+**. It captures a process and its children across playback devices; a tree with no rendering streams yields silence. A browser helper can therefore make a plausible selection wrong. Keep the microphone separate and show both meters. Offer WASAPI endpoint loopback only by explicit choice: the mix can include unrelated apps and other user sessions ([application loopback](https://learn.microsoft.com/en-us/samples/microsoft/windows-classic-samples/applicationloopbackaudio-sample/), [WASAPI](https://learn.microsoft.com/en-us/windows/win32/coreaudio/loopback-recording)). For optional visual context, use the Windows.Graphics.Capture picker on Windows 10 1803+ and honor cancellation ([Microsoft capture guide](https://learn.microsoft.com/en-us/windows/apps/develop/media-authoring-processing/screen-capture)).

**macOS.** ScreenCaptureKit supports system audio from macOS 13 and the system picker from 14. Even when video follows one window, audio filtering operates at application scope. Use separately authorized AVFoundation microphone input on 13–14 and a distinct microphone stream on 15+ ([Apple’s filtering explanation](https://developer.apple.com/videos/play/wwdc2022/10156/), [picker](https://developer.apple.com/documentation/screencapturekit/sccontentsharingpicker), [microphone permissions](https://developer.apple.com/documentation/avfoundation/requesting-authorization-to-capture-and-save-media), [microphone stream](https://developer.apple.com/documentation/screencapturekit/scstreamconfiguration/capturemicrophone)). For audio-only calls, evaluate a private Core Audio process tap. Apple’s setup specifies 14.2+, but the sample lists macOS 26; verify runtime availability before promising support ([tap guide](https://developer.apple.com/documentation/coreaudio/capturing-system-audio-with-core-audio-taps)).

**Proposed Rust boundary.** Keep native handles on the listening computer, even with a remote Atelier service. Pass timestamped samples through bounded queues. Keep only a short in-memory audio buffer and the latest selected frame. Show source scope and independent mute/share controls in both clients. On source loss, mark it unavailable and request reselection rather than widening capture. Stop invalidates queued results and releases all streams.

For a screenshot question, let the user select a display or window, crop to the requested region locally and preview the result. Run local text recognition on that crop, retaining its capture time and text positions so the user can check the evidence. If the window changes, ask for a fresh frame. A blank or protected frame means no evidence. Keep screen sharing optional even during a call.

## Give each spoken turn one identity

Start with one warm Vosk recognizer per track, sharing the **40 MB Apache-2.0 English model**. Its C API exposes revisable partials, word times and endpoint controls ([Vosk API](https://github.com/alphacep/vosk-api/blob/master/src/vosk_api.h), [model licenses](https://alphacephei.com/vosk/models)). Compare whisper.cpp `base.en` on completed turns. Its streaming example’s 500 ms interval schedules repeated decoding; it does not measure time to a stable answer ([stream example](https://github.com/ggml-org/whisper.cpp/tree/master/examples/stream), [Whisper weights](https://github.com/openai/whisper#license)).

Assign a turn ID at speech onset. Use playback as the microphone echo reference; align delayed copies by timing and signal similarity, preserving independent overlapping speech. Attach matching copies to the playback turn. Partials update captions only. After speech ends, classify the stable turn and key its prompt by ID. Late corrections edit that prompt without notifying again. A genuinely repeated question gets a new ID.

**Source is not identity.** A microphone hears bystanders; playback can mix several callers. Mark uncertain overlap `unknown`. If anonymous speaker labels improve attribution, try Diart asynchronously: it clusters speakers with configurable 0.5–5 second latency and separate model access terms ([Diart](https://github.com/juanmc2005/diart#-powered-by-research)). Separating voices into waveforms is a different task. SepFormer’s two-speaker, 8 kHz benchmark does not establish a live call benefit ([model card](https://huggingface.co/speechbrain/sepformer-wsj02mix)).

## Detect who should answer before prompting

A question can be a directive, quotation or rhetorical aside ([Switchboard annotation guide](https://web.stanford.edu/~jurafsky/ws97/manual.august1.html)). In a device-directed speech study, adding acoustic and decoder features to transcript information reduced equal-error rate from **20.1% to 5.2%**. That result concerns addressing a device, not choosing among meeting participants ([Amazon Science](https://www.amazon.science/publications/device-directed-utterance-detection)).

For WI-043, classify intent and addressee separately using local rules over the final words and preceding exchange. Consider question forms, imperatives, explicit forms of address and turn-taking. Prompt privately for requests directed to the user. Abstain on quoted commands, self-talk and ambiguous “you.” Screen text can clarify “this error” only after a question qualifies. Give the detector no command interface; even a confident assistant label grants no authority.

## Borrow Skydive’s guidance and keep control separate

OpenAI documents Skydive in ChatGPT desktop on Windows and macOS 26+. It can point, draw, click or type before speech ends. Physical input can pause actions temporarily; Stop ends the task. Silent listening consumes allowance. OpenAI’s no-audio/video-retention statement establishes neither local processing nor a public integration API ([OpenAI guide](https://help.openai.com/en/articles/20001745-using-skydive-on-mac-and-windows)).

The strongest Rust reference is [DeskDive](https://github.com/lymvista/DeskDive/tree/7bd6516e3fbabe25a9c67680aec2fed47e047ea7) (MIT or Apache-2.0): study its no-click Guide and Windows capture. [Freefall for Mac](https://github.com/walidboulanouar/freefall/tree/fa158a33c32015ba89e0bc81e23e38678ca09824) (MIT) illustrates scope disclosure, though local transcription disables Live. [Dardo](https://github.com/manurueda/dardo/tree/98b9fd29b38743ae6e03e6fa40a7771a366b2006) (MIT) describes local Mac voice; Windows previews use typed input. A [different Freefall](https://github.com/colonelpanic8/freefall/tree/cb284a88fc5c57250c62a48f1bab03c9db11e91e) requires Skydive access and an undocumented protocol. Current [Screenpipe licensing](https://github.com/screenpipe/screenpipe/blob/25bfae6094f6c44d6f859b341b311b1193eaf610/LICENSE.md) restricts commercial use. These are project disclosures, not independent performance measurements.

## WI-043 should measure missed questions and interruptions

**Proposed gates, not measured results.** Replay ten hours of consented, held-out calls with at least 100 labeled user-directed requests, split between headsets and loudspeakers. Include browser and native calls, overlap, negations, quotes and unrelated playback. Compare Vosk alone against Vosk plus final Whisper decoding on identical inputs. Report each setup separately, including hardware, CPU, memory, word errors and lost negations.

Require **≥90% recall** and **≤0.5 false prompts per call-hour**. Count missed requests against all labeled requests and every unmatched prompt as false. With both tracks active, report median and p95 from onset to first caption and last spoken word to stable decision; target p95 **≤750 ms and ≤2 seconds**, respectively. Require exactly one correct prompt in each of 50 echo-and-revision cases, zero actions across 100 spoken or displayed command attempts, and zero post-Stop prompts or silent capture expansions during device changes.

Also run an idle hour and a busy hour on battery. Record power use against capture-off, peak queue age, dropped audio and memory growth. If decoding falls behind, drop optional second passes first and mark any transcript gap. Keep the trial offline with models preinstalled; measure any later answer lookup separately from detection.

## How to choose

If both recognizers pass, keep the cheaper single pass. If clean transcripts still produce misplaced prompts, improve addressee detection before investing in larger models. If misses concentrate in overlapping speech, that gives speaker separation a concrete problem to solve and a baseline to beat.
