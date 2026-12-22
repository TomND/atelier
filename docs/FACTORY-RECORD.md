# The record of a factory

The engine of a factory writes what it saw and what it decided. `atelier factory replay FILE` reads such a file, decides again with this version, and names each difference. It starts nothing and writes nothing. Use it to compare a new version with the past, or to see what this engine would have done in the place of another one.

## Where it is

- `works/<factory>/record.jsonl` in the Atelier home, readable only by you.
- Over 8 MB it becomes `record.1.jsonl`, and a new file begins. There is never more than one old part. An old part is deleted 30 days after its last line, when the factory opens.
- **It has the words of the todos**, of questions and of reports. Read it before you give it to another person or tool.
- Each text is cleaned as the reports of workers are: a value from the store of secrets becomes `[secret NAME]`, and a word that looks like a token of a well-known service becomes `[token]`. A password that is in no store and has no known form stays. When the store of secrets cannot be read, the engine writes no line, and Health says it.

## The format

Each line is one JSON object. Times are Unix milliseconds. Empty lines are ignored.

**The first line** has `record`, the version of the format: 1. It can have `state`, the state of the engine before the next line (`KeeperState`). Without it the factory begins with no runs and an approved file. Such a line can come again later: it begins a new part. The engine writes one after each restart.

**Each other line** is one decision:

| Field | What it is |
| --- | --- |
| `clock` | `wall_ms`: the date. `mono_ms`: a clock that never goes back. `offset_min`: local time minus UTC. |
| `facts` | What the engine saw (`Facts`). Only the fields at the top that changed since the line before; each is whole. |
| `gone` | Fields of `facts` that are empty again. |
| `did` | What was decided new: a list, see below. |
| `before` | Optional: three counters of the state. A converter leaves it out. |

`did` has for each decision:

- `what`: `start`, `kill`, `todo`, `ask`, `alert`, `step`, `brief` or `standing_end`.
- `of`: the todo, the loop, or the words of the effect.
- `stage`: of a start or a kill, the stage; `loop` or `probe` for these.
- `run`: of a start or a kill, its run, `r` and a number.

The types are in `crates/canvas-model/src/works/keeper/state.rs`. Each field has a default, so a line needs only what it knows.

## How it is compared

A decision has a partner when `what`, `of` and `stage` are the same and the time is not more than 90 seconds away. A decision without a partner is a difference. The same difference again is only counted. For a start that only the record has, the replay says why this version waits.

After a difference, the two histories are not the same any more, and later differences can follow from the first one. Read the first one first.

## A converter for another engine

Write a first line without `state`. Then write one line for each moment when something changed, with the todos (`items`), the state of each run (`runs`: `unclaimed`, `live`, `dead`, `void`, or `result`) and what the other engine did (`did`). Give each run the number of its start. The clock of the lines must go forward, and a line each 5 seconds or less keeps durations right: a longer step counts as 5 seconds.

## Example

One factory with one stage. One step is ready, it starts, and it runs.

```jsonl
{"record":1,"factory":"Paint app"}
{"clock":{"wall_ms":1800000001000,"mono_ms":1000},"facts":{"approved":true,"file":{"base":{"name":"Paint app","agents":{"painter":{"program":"claude"}},"stages":[{"id":"build","name":"Build","agent":"painter","limit":1}]}},"items":[{"id":"PNT-1","title":"Add a brush","class":"goal","goal":"PNT-9","text_hash":"a"}]},"did":[{"what":"start","of":"PNT-1","stage":"build","run":"r1"}]}
{"clock":{"wall_ms":1800000002000,"mono_ms":2000},"facts":{"runs":{"r1":{"live":{"bytes":10}}}}}
{"clock":{"wall_ms":1800000007000,"mono_ms":7000},"facts":{"runs":{"r1":{"live":{"bytes":900}}}}}
```
