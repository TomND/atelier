//! The record of the decisions of a factory, and its replay
//! (`docs/FACTORY-RECORD.md` has the format). The replay decides again on
//! what was true then, starts nothing and writes nothing: so a new version,
//! or this engine in the place of another one, is compared with the past.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};

use canvas_model::todos::TodoOp;
use canvas_model::works::keeper::decide::{decide, waits};
use canvas_model::works::keeper::record::{Tick, line};
use canvas_model::works::keeper::talk::StepSettings;
use canvas_model::works::keeper::state::{Action, Beat, Facts, KeeperState, Role, RunFact, RunRec, STATE_VERSION, What};
use canvas_model::works::keeper::Clock;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::engine::without_times;
use super::secrets::Redactor;

pub const RECORD: &str = "record.jsonl";
/// The part before it.
const OLD: &str = "record.1.jsonl";
const VERSION: u32 = 1;
/// A part that is larger is the old one, and a new one begins.
const MAX_BYTES: u64 = 8 << 20;
/// While only times and signs of life change, a line comes this often.
const QUIET_MS: u64 = 30_000;
/// The same decision this much earlier or later is no difference, when
/// nobody says another time.
pub const NEAR_MS: u64 = 90_000;

/// One tick of the engine.
pub struct Decided<'a> {
    pub before: &'a KeeperState,
    pub after: &'a KeeperState,
    pub facts: &'a Facts,
    pub clock: &'a Clock,
    pub actions: &'a [Action],
}

/// One thing that was decided, in words that do not depend on the engine.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Did {
    /// `start`, `kill`, or an effect (`todo`, `ask`, `alert`, …).
    pub what: String,
    /// The todo, the loop, the question or the alert.
    pub of: String,
    /// Of a start or a kill: its stage or kind, and its run.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub stage: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub run: String,
}

impl Did {
    fn same(&self, other: &Did) -> bool {
        (&self.what, &self.of, &self.stage) == (&other.what, &other.of, &other.stage)
    }

    fn words(&self) -> String {
        [self.what.as_str(), &self.of, &self.stage].iter().filter(|word| !word.is_empty()).copied().collect::<Vec<_>>().join(" ")
    }
}

/// What the state before a decision had, that lines which were left out would
/// have changed.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
struct Before {
    seq: u64,
    active_ms: u64,
    last_mono_ms: u64,
}

/// What a run is for, for the word and the limits of its start.
pub(super) fn subject(run: &RunRec) -> (String, String) {
    let of = run.item.clone().or_else(|| run.loop_id.clone()).unwrap_or_else(|| run.program.clone());
    match run.role {
        Role::Maker | Role::Checker => (of, run.stage.clone()),
        Role::Loop => (run.loop_id.clone().unwrap_or(of), "loop".into()),
        Role::Planner => ("planner".into(), String::new()),
        Role::Probe => (run.program.clone(), "probe".into()),
    }
}

/// The new decisions of a tick: a start that is asked for again, and an
/// effect that waits (`told`), are not new.
fn dids(before: &KeeperState, after: &KeeperState, actions: &[Action], told: &mut BTreeSet<String>) -> Vec<Did> {
    let of_run = |what: &str, id: &str| {
        let (of, stage) = after.runs.get(id).map(subject).unwrap_or_default();
        Did { what: what.into(), of, stage, run: id.to_owned() }
    };
    let mut all = Vec::new();
    for action in actions {
        match action {
            Action::Start(id) if before.runs.contains_key(id) => {}
            Action::Start(id) => all.push(of_run("start", id)),
            Action::Kill(id, _) if before.runs.get(id).is_some_and(|run| run.kill.is_some()) || !told.insert(format!("kill {id}")) => {}
            Action::Kill(id, _) => all.push(of_run("kill", id)),
            Action::Apply(effect) if told.insert(effect.key.clone()) => {
                let one = |what: &str, of: &str| Did { what: what.into(), of: of.into(), ..Did::default() };
                match &effect.what {
                    What::Todo(ops) => all.extend(ops.iter().map(|op| one("todo", &format!("{} {}", op.word(), todo_of(op))))),
                    What::Ask(new) => all.push(one("ask", &format!("{} {}", new.todo, new.title))),
                    What::Alert { fold, .. } => all.push(one("alert", fold)),
                    What::Brief(day) => all.push(one("brief", day)),
                    What::Steps { steps, by, .. } => all.extend(steps.iter().map(|step| one("step", &format!("{} by {by}", step.title)))),
                    What::StandingEnd { id, .. } => all.push(one("standing_end", id)),
                    // They follow from the others.
                    What::Taken(_) | What::LoopEvent { .. } | What::StandingLog(_) | What::TellSender { .. } | What::Propose { .. } | What::Withdraw(_) | What::AnswerBack { .. } | What::Unclear { .. } => {}
                }
            }
            Action::Apply(_) => {}
        }
    }
    told.retain(|key| key.strip_prefix("kill ").is_some_and(|id| after.runs.get(id).is_none_or(RunRec::active)) || after.outbox.iter().any(|effect| effect.key == *key));
    all
}

/// Effects that were decided before the first line of a part.
fn waiting(state: &KeeperState) -> BTreeSet<String> {
    state.outbox.iter().map(|effect| effect.key.clone()).collect()
}

fn todo_of(op: &TodoOp) -> &str {
    match op {
        TodoOp::Done { id, .. } | TodoOp::Submit { id, .. } | TodoOp::Cancel { id, .. } => id,
        _ => "",
    }
}

/// Writes the record of one factory.
#[derive(Default)]
pub struct Recorder {
    dir: PathBuf,
    /// The tick of the last line; `None`: the next line needs the state first.
    last: Option<Tick>,
    quiet: KeeperState,
    told: BTreeSet<String>,
}

impl Recorder {
    /// `dir`: `<home>/works/<key>`.
    pub fn new(dir: &Path) -> Recorder {
        Recorder { dir: dir.to_owned(), ..Recorder::default() }
    }

    /// A line when something changed. After an error the next line begins
    /// with the state again, so that nothing is missing without a sign.
    /// `clean` gives what takes secrets out of each text.
    pub fn add(&mut self, tick: &Decided, clean_with: impl FnOnce() -> Result<Redactor, String>) -> io::Result<()> {
        if self.last.is_none() {
            // Also after an error: a part that is too large gets no line more.
            self.turn()?;
            self.told = waiting(tick.before);
        }
        let did = dids(tick.before, tick.after, tick.actions, &mut self.told);
        let mut facts = tick.facts.clone();
        // Old runs decide nothing, and there are many.
        let active = |id: &String| [tick.before, tick.after].iter().any(|state| state.runs.get(id).is_some_and(RunRec::active));
        facts.runs.retain(|id, fact| active(id) || matches!(fact, RunFact::Live(_) | RunFact::Unknown(_) | RunFact::Unclaimed | RunFact::Waits(_)));
        let quiet = without_times(tick.after);
        let same = self.last.as_ref().is_some_and(|last| did.is_empty() && tick.clock.mono_ms.saturating_sub(last.clock.mono_ms) < QUIET_MS && quiet == self.quiet && calm(&last.facts) == calm(&facts));
        if same {
            return Ok(());
        }
        let now = Tick { clock: *tick.clock, facts };
        let last = self.last.take();
        let redactor = clean_with().map_err(io::Error::other)?;
        let mut text = String::new();
        if last.is_none() {
            // The end of a line that a crash cut.
            text += "\n";
            text += &redactor.texts(json!({ "record": VERSION, "factory": now.facts.file.base.name, "at_ms": now.clock.wall_ms, "state": tick.before })).to_string();
            text += "\n";
        }
        let mut one: Map<String, Value> = serde_json::from_str(&line(&last.unwrap_or_default(), &now))?;
        one.insert("before".into(), json!(Before { seq: tick.before.seq, active_ms: tick.before.active_ms, last_mono_ms: tick.before.last_mono_ms }));
        one.insert("did".into(), json!(did));
        text += &redactor.texts(Value::Object(one)).to_string();
        text += "\n";
        let path = self.dir.join(RECORD);
        let mut file = match canvas_sys::fs::create_private(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => File::options().append(true).open(&path)?,
            Err(e) => return Err(e),
        };
        file.write_all(text.as_bytes())?;
        let size = file.metadata()?.len();
        drop(file);
        if size > MAX_BYTES {
            self.turn()?;
        } else {
            (self.last, self.quiet) = (Some(now), quiet);
        }
        Ok(())
    }

    /// A part that is too large becomes the old one.
    fn turn(&self) -> io::Result<()> {
        let path = self.dir.join(RECORD);
        match std::fs::metadata(&path) {
            Ok(meta) if meta.len() > MAX_BYTES => std::fs::rename(&path, self.dir.join(OLD)).map_err(|e| io::Error::new(e.kind(), format!("it is full, and its old part cannot be replaced, so nothing more is recorded: {e}"))),
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// `facts` without signs of life.
fn calm(facts: &Facts) -> Facts {
    let mut facts = facts.clone();
    for fact in facts.runs.values_mut() {
        if let RunFact::Live(beat) = fact {
            *beat = Default::default();
        }
    }
    for sample in facts.meters.values_mut() {
        sample.at_ms = 0;
    }
    facts
}

pub(super) fn clean(dir: &Path, now_ms: u64, keep_ms: u64) -> io::Result<()> {
    let old = dir.join(OLD);
    match std::fs::symlink_metadata(&old) {
        Ok(meta) if meta.is_file() && super::retention::plain(&meta) => {
            if let Ok(at) = meta.modified()?.duration_since(std::time::UNIX_EPOCH)
                && at.as_millis() < u128::from(now_ms.saturating_sub(keep_ms)) {
                std::fs::remove_file(old)?;
            }
            Ok(())
        }
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[derive(Deserialize)]
struct Header {
    record: u32,
    #[serde(default)]
    state: Option<KeeperState>,
}

#[derive(Deserialize)]
struct Line {
    clock: Clock,
    #[serde(default)]
    facts: Map<String, Value>,
    #[serde(default)]
    gone: Vec<String>,
    #[serde(default)]
    before: Option<Before>,
    #[serde(default)]
    did: Vec<Did>,
    /// By todo, what another engine started it with. The own engine has it
    /// in its state, and writes none.
    #[serde(default)]
    settings: BTreeMap<String, StepSettings>,
}

/// A decision that only one of the two made.
#[derive(Clone, Debug, PartialEq)]
pub struct Difference {
    pub at_ms: u64,
    pub did: Did,
    /// Only in the record; else only in this version.
    pub recorded: bool,
    /// Why this version does not start it.
    pub why: String,
    pub times: u32,
    /// The last time of the same difference.
    pub last_ms: u64,
}

#[derive(Debug, Default)]
pub struct Replay {
    pub lines: usize,
    pub decisions: usize,
    /// Lines that a crash cut.
    pub cut: usize,
    /// The same decision so much earlier or later was no difference.
    pub near_ms: u64,
    pub differences: Vec<Difference>,
}

impl Replay {
    /// For a program: one JSON object on each line, a difference or, last,
    /// the totals.
    pub fn json_lines(&self) -> String {
        let one = |d: &Difference| json!({ "at_ms": d.at_ms, "last_ms": d.last_ms, "times": d.times, "recorded": d.recorded, "what": d.did.what, "of": d.did.of, "stage": d.did.stage, "run": d.did.run, "why": d.why }).to_string();
        let totals = json!({ "lines": self.lines, "decisions": self.decisions, "cut": self.cut, "differences": self.differences.len(), "pair_seconds": self.near_ms / 1_000 });
        self.differences.iter().map(one).chain([totals.to_string()]).collect::<Vec<_>>().join("\n")
    }
}

impl std::fmt::Display for Replay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for d in &self.differences {
            let at = canvas_common::paths::format_rfc3339_ms(d.at_ms);
            let who = if d.recorded { "only in the record" } else { "only in this version" };
            let why = if d.why.is_empty() { String::new() } else { format!(" (here: {})", d.why) };
            let times = if d.times > 1 { format!(" ({} times, the last at {})", d.times, canvas_common::paths::format_rfc3339_ms(d.last_ms)) } else { String::new() };
            writeln!(f, "{at}  {who}: {}{why}{times}", d.did.words())?;
        }
        if self.cut > 0 {
            writeln!(f, "{} lines were cut and are left out.", self.cut)?;
        }
        write!(f, "{} lines, {} decisions in the record, {} differences. The same decision up to {} seconds earlier or later is no difference. Nothing was started or written.", self.lines, self.decisions, self.differences.len(), self.near_ms / 1_000)
    }
}

/// The runs that only this version started have numbers from here on.
const OWN: u64 = 1_000_000_000_000;

fn is_own(id: &str) -> bool {
    id.strip_prefix('r').and_then(|n| n.parse().ok()).is_some_and(|n: u64| n >= OWN)
}

/// `value` with other names for runs, also in keys such as `r5:steps`.
fn renamed(value: Value, names: &BTreeMap<String, String>) -> Value {
    let name = |text: String| {
        if text.split(':').any(|part| names.contains_key(part)) { text.split(':').map(|part| names.get(part).map_or(part, String::as_str)).collect::<Vec<_>>().join(":") } else { text }
    };
    match value {
        Value::String(text) => Value::String(name(text)),
        Value::Array(list) => list.into_iter().map(|one| renamed(one, names)).collect(),
        Value::Object(map) => map.into_iter().map(|(key, one)| (name(key), renamed(one, names))).collect(),
        other => other,
    }
}

/// The names that runs of this version get, so that the facts of the record
/// speak of the right ones: a start that the record has too, now or a little
/// earlier or later, has its number, and each other one a number that no
/// record has.
fn names(before: &KeeperState, next: &KeeperState, did: &[Did], theirs: &[Difference], own: &mut u64) -> BTreeMap<String, String> {
    let mut free: Vec<&Did> = did.iter().chain(theirs.iter().map(|d| &d.did)).filter(|did| did.what == "start" && !did.run.is_empty() && !before.runs.contains_key(&did.run)).collect();
    let mut names = BTreeMap::new();
    for (id, run) in &next.runs {
        let made = !before.runs.contains_key(id);
        if !made && !(is_own(id) && run.active()) {
            continue;
        }
        let (of, stage) = subject(run);
        let name = match free.iter().position(|did| did.of == of && did.stage == stage) {
            Some(n) => free.remove(n).run.clone(),
            None if made => {
                *own += 1;
                format!("r{own}")
            }
            None => continue,
        };
        if name != *id {
            names.insert(id.clone(), name);
        }
    }
    names
}

/// Decides again on a record. It only reads `text`. `near_ms`: the same
/// decision so much earlier or later is no difference.
pub fn replay(text: impl BufRead, near_ms: u64) -> Result<Replay, String> {
    let mut all = Replay { near_ms, ..Replay::default() };
    let mut state: Option<KeeperState> = None;
    let mut known: Map<String, Value> = Map::new();
    let mut told = BTreeSet::new();
    // The last number of an own run, and when each of them began.
    let (mut own, mut began) = (OWN, BTreeMap::<String, u64>::new());
    // Without a partner yet: from the record, and from this version.
    let (mut theirs, mut ours): (Vec<Difference>, Vec<Difference>) = (Vec::new(), Vec::new());
    let mut cut: Option<String> = None;
    for (n, text) in text.lines().enumerate() {
        let text = text.map_err(|e| format!("the record cannot be read: {e}"))?;
        if text.trim().is_empty() {
            continue;
        }
        if let Ok(header) = serde_json::from_str::<Header>(&text) {
            if header.record != VERSION {
                return Err(format!("this record has the version {}, and this program knows {VERSION}", header.record));
            }
            // Only a cut end of the part before it may be unreadable.
            all.cut += usize::from(cut.take().is_some());
            let fresh = || KeeperState { version: STATE_VERSION, approved: true, ..KeeperState::default() };
            let first = header.state.unwrap_or_else(fresh);
            (known, told) = (Map::new(), waiting(&first));
            began.clear();
            state = Some(first);
            continue;
        }
        if let Some(why) = cut {
            return Err(why);
        }
        let line: Line = match serde_json::from_str(&text) {
            Ok(line) => line,
            Err(e) => {
                cut = Some(format!("line {} is not readable: {e}", n + 1));
                continue;
            }
        };
        let mut before = state.take().ok_or_else(|| format!("line {}: a record begins with a line that has `record`", n + 1))?;
        known.retain(|key, _| !line.gone.contains(key));
        known.extend(line.facts);
        let mut facts: Facts = serde_json::from_value(Value::Object(known.clone())).map_err(|e| format!("line {} is not readable: {e}", n + 1))?;
        if let Some(b) = line.before {
            (before.seq, before.active_ms, before.last_mono_ms) = (b.seq, b.active_ms, b.last_mono_ms);
        }
        for (id, given) in line.settings {
            before.items.entry(id).or_default().settings = given;
        }
        // What only this version started never ran. While the record can still
        // start the same, it keeps its place.
        for (id, _) in before.runs.iter().filter(|(_, run)| run.active()) {
            let waits = began.get(id).is_some_and(|at| line.clock.wall_ms.abs_diff(*at) <= near_ms);
            facts.runs.entry(id.clone()).or_insert_with(|| if waits { RunFact::Live(Beat::default()) } else { RunFact::Void });
        }
        let (mut next, actions) = decide(&before, &facts, &line.clock);
        let mine = dids(&before, &next, &actions, &mut told);
        all.lines += 1;
        all.decisions += line.did.len();
        let at_ms = line.clock.wall_ms;
        let names = names(&before, &next, &line.did, &theirs, &mut own);
        if !names.is_empty() {
            let as_named = |e: serde_json::Error| format!("line {}: the state of this version cannot be used: {e}", n + 1);
            next = serde_json::to_value(&next).map(|state| renamed(state, &names)).and_then(serde_json::from_value).map_err(as_named)?;
            told = told.into_iter().map(|key| match key.strip_prefix("kill ") {
                Some(id) => format!("kill {}", names.get(id).map_or(id, String::as_str)),
                None => key.split(':').map(|part| names.get(part).map_or(part, String::as_str)).collect::<Vec<_>>().join(":"),
            }).collect();
        }
        began.retain(|id, _| next.runs.contains_key(id));
        for id in next.runs.keys().filter(|id| is_own(id)) {
            began.entry(id.clone()).or_insert(at_ms);
        }
        let reasons: BTreeMap<String, String> = if line.did.iter().any(|did| did.what == "start" && !mine.iter().any(|own| own.same(did))) { waits(&next, &facts, &line.clock).into_iter().map(|(id, why)| (id, why.words())).collect() } else { BTreeMap::new() };
        for did in line.did {
            match ours.iter().position(|d| d.did.same(&did)) {
                Some(n) => drop(ours.remove(n)),
                None => theirs.push(Difference { at_ms, why: reasons.get(&did.of).cloned().unwrap_or_default(), did, recorded: true, times: 1, last_ms: at_ms }),
            }
        }
        for did in mine {
            match theirs.iter().position(|d| d.did.same(&did)) {
                Some(n) => drop(theirs.remove(n)),
                None => ours.push(Difference { at_ms, did, recorded: false, why: String::new(), times: 1, last_ms: at_ms }),
            }
        }
        for list in [&mut theirs, &mut ours] {
            settle(list, &mut all.differences, |d| at_ms.abs_diff(d.at_ms) > near_ms);
        }
        state = Some(next);
    }
    // The last line can be cut: the engine writes it now.
    all.cut += usize::from(cut.is_some());
    if all.lines == 0 {
        return Err("there is no record in it".into());
    }
    settle(&mut theirs, &mut all.differences, |_| true);
    settle(&mut ours, &mut all.differences, |_| true);
    all.differences.sort_by_key(|d| d.at_ms);
    Ok(all)
}

/// Moves what got no partner to the differences; the same one again counts.
fn settle(list: &mut Vec<Difference>, to: &mut Vec<Difference>, old: impl Fn(&Difference) -> bool) {
    let (gone, stays) = std::mem::take(list).into_iter().partition(|d| old(d));
    *list = stays;
    let gone: Vec<Difference> = gone;
    for d in gone {
        match to.iter_mut().find(|known| known.recorded == d.recorded && known.did.same(&d.did)) {
            Some(known) => (known.times, known.last_ms) = (known.times + 1, known.last_ms.max(d.last_ms)),
            None => to.push(d),
        }
    }
}

#[cfg(test)]
mod tests {
    use canvas_model::todos::Actor;
    use canvas_model::works::keeper::KEEPER;
    use canvas_model::works::keeper::queue::{ItemClass, WorkItem};
    use canvas_model::works::keeper::state::Outcome;
    use canvas_model::works::{AgentSpec, LoopKind, LoopRun, LoopSpec, StageSpec};

    use super::*;
    use crate::works::testing::Temp;

    fn facts() -> Facts {
        let mut facts = Facts { approved: true, ..Facts::default() };
        facts.file.base.name = "Paint app".into();
        facts.file.base.agents.insert("w".into(), AgentSpec { program: "claude".into(), ..AgentSpec::default() });
        facts.file.base.stages.push(StageSpec { id: "build".into(), name: "Build".into(), agent: "w".into(), limit: 1, ..StageSpec::default() });
        facts.items = ["PNT-1", "PNT-2"].map(|id| WorkItem { id: id.into(), title: id.into(), class: ItemClass::Goal, goal: Some("PNT-9".into()), text_hash: "a".into(), ..WorkItem::default() }).to_vec();
        facts
    }

    /// Five minutes of a factory, one tick each second; gives its starts.
    fn record(dir: &Path) -> usize {
        record_of(dir, facts(), &Redactor::default())
    }

    fn record_of(dir: &Path, mut facts: Facts, redactor: &Redactor) -> usize {
        let mut recorder = Recorder::new(dir);
        let mut state = KeeperState { version: STATE_VERSION, ..KeeperState::default() };
        let mut starts = 0;
        for n in 1..300u64 {
            let clock = Clock { wall_ms: 1_800_000_000_000 + n * 1_000, mono_ms: n * 1_000, offset_min: 0 };
            let (next, actions) = decide(&state, &facts, &clock);
            recorder.add(&Decided { before: &state, after: &next, facts: &facts, clock: &clock, actions: &actions }, || Ok(redactor.clone())).unwrap();
            facts.done.clear();
            for fact in facts.runs.values_mut() {
                *fact = match &*fact {
                    RunFact::Live(beat) if beat.bytes > 40 => RunFact::Result(Outcome::Failed("no paint".into()), None, vec![]),
                    RunFact::Live(beat) => RunFact::Live(Beat { bytes: beat.bytes + 1, ..beat.clone() }),
                    other => other.clone(),
                };
            }
            for action in actions {
                match action {
                    Action::Start(id) => {
                        starts += 1;
                        facts.runs.insert(id, RunFact::Live(Beat::default()));
                    }
                    Action::Apply(effect) => {
                        // As in the real world, a question is there once it is asked.
                        if let What::Ask(new) = &effect.what {
                            facts.asks.add(new.clone(), &Actor::bot(KEEPER), &clock).unwrap();
                        }
                        facts.done.insert(effect.key);
                    }
                    Action::Kill(..) => {}
                }
            }
            state = next;
        }
        starts
    }

    fn text(dir: &Path) -> String {
        std::fs::read_to_string(dir.join(RECORD)).unwrap()
    }

    #[test]
    fn a_replay_of_the_own_record_has_no_difference_and_the_record_is_short() {
        let temp = Temp::new("record");
        let starts = record(&temp);
        let text = text(&temp);
        let done = replay(text.as_bytes(), NEAR_MS).unwrap();
        assert!(starts > 1 && done.decisions >= starts, "{starts} {done}");
        assert_eq!(done.differences, [], "{done}");
        assert!(done.lines < 150, "{done}");
    }

    #[test]
    fn a_secret_and_a_token_in_a_todo_are_not_in_the_record() {
        let temp = Temp::new("record-secret");
        let token = format!("ghp_{}", "a1B2".repeat(9));
        let mut facts = facts();
        facts.items[0].title = format!("Push with {token}");
        facts.items[1].text = "The word is s3cret-value".into();
        assert!(record_of(&temp, facts, &Redactor::new(&[("tracker".into(), "s3cret-value".into())])) > 1);
        let text = text(&temp);
        assert!(!text.contains(&token) && !text.contains("s3cret-value"));
        assert!(text.contains("Push with [token]") && text.contains("[secret tracker]"));
        assert_eq!(replay(text.as_bytes(), NEAR_MS).unwrap().differences, []);
    }

    #[test]
    fn a_store_that_cannot_be_read_writes_nothing() {
        let temp = Temp::new("record-locked");
        let (state, facts, clock) = (KeeperState::default(), facts(), Clock::default());
        let tick = Decided { before: &state, after: &state, facts: &facts, clock: &clock, actions: &[] };
        assert!(Recorder::new(&temp).add(&tick, || Err("locked".into())).is_err());
        assert!(!temp.join(RECORD).exists());
    }

    #[test]
    fn a_full_record_that_cannot_turn_does_not_grow() {
        let temp = Temp::new("record-full");
        std::fs::File::create(temp.join(RECORD)).unwrap().set_len(MAX_BYTES + 1).unwrap();
        std::fs::create_dir_all(temp.join(OLD).join("x")).unwrap();
        let (state, facts, clock) = (KeeperState::default(), facts(), Clock::default());
        let tick = Decided { before: &state, after: &state, facts: &facts, clock: &clock, actions: &[] };
        let mut recorder = Recorder::new(&temp);
        for _ in 0..3 {
            let why = recorder.add(&tick, || Ok(Redactor::new(&[]))).unwrap_err();
            assert!(why.to_string().contains("nothing more is recorded"), "{why}");
        }
        assert_eq!(std::fs::metadata(temp.join(RECORD)).unwrap().len(), MAX_BYTES + 1);
        std::fs::remove_dir_all(temp.join(OLD)).unwrap();
        recorder.add(&tick, || Ok(Redactor::new(&[]))).unwrap();
        assert!(std::fs::metadata(temp.join(RECORD)).unwrap().len() < MAX_BYTES);
    }

    #[test]
    fn a_decision_that_is_not_the_same_is_named_once() {
        let temp = Temp::new("record-other");
        record(&temp);
        let changed = text(&temp).replacen("\"of\":\"PNT-1\"", "\"of\":\"PNT-7\"", 1);
        let done = replay(changed.as_bytes(), NEAR_MS).unwrap();
        let named: Vec<(bool, &str)> = done.differences.iter().map(|d| (d.recorded, d.did.of.as_str())).collect();
        assert!(named.contains(&(true, "PNT-7")) && named.contains(&(false, "PNT-1")), "{done}");
        assert!(done.to_string().contains("only in the record: start PNT-7 build"), "{done}");
    }

    #[test]
    fn a_cut_line_is_left_out_only_at_the_end_of_a_part() {
        let temp = Temp::new("record-cut");
        record(&temp);
        let whole = text(&temp);
        let cut = &whole[..whole.len() - 20];
        assert_eq!(replay(cut.as_bytes(), NEAR_MS).unwrap().cut, 1);
        assert_eq!(replay(format!("{cut}\n{whole}").as_bytes(), NEAR_MS).unwrap().cut, 1);
        let line = whole.lines().last().unwrap();
        assert!(replay(format!("{cut}\n{line}\n").as_bytes(), NEAR_MS).is_err());
        assert!(replay("".as_bytes(), NEAR_MS).is_err() && replay("{\"record\":2}".as_bytes(), NEAR_MS).is_err());
    }

    #[test]
    fn a_full_part_makes_room_and_an_old_one_goes() {
        let temp = Temp::new("record-size");
        std::fs::write(temp.join(RECORD), vec![b'\n'; MAX_BYTES as usize]).unwrap();
        record(&temp);
        assert!(temp.join(OLD).metadata().unwrap().len() > MAX_BYTES);
        assert!(text(&temp).trim_start().starts_with("{\"at_ms\"") || text(&temp).contains("\"record\":1"), "it begins with the state");
        assert_eq!(replay(text(&temp).as_bytes(), NEAR_MS).unwrap().differences, []);
        let now = crate::works::now_ms();
        let day = canvas_model::works::keeper::DAY;
        clean(&temp, now + 2 * day, 7 * day).unwrap();
        assert!(temp.join(OLD).exists());
        clean(&temp, now + 2 * day, day).unwrap();
        assert!(!temp.join(OLD).exists() && temp.join(RECORD).exists());
    }

    fn lines_of(did: &[(u64, &str)]) -> String {
        let facts = serde_json::to_value(facts()).unwrap();
        let started = did.iter().position(|(_, did)| !did.is_empty());
        let line = |(n, (at, did)): (usize, &(u64, &str))| {
            let start = if did.is_empty() { json!([]) } else { json!([{ "what": "start", "of": did, "stage": "build", "run": "r1" }]) };
            let live = if did.is_empty() && started.is_some_and(|first| first < n) { json!({ "runs": { "r1": { "live": {} } } }) } else { json!({}) };
            json!({ "clock": { "wall_ms": 1_800_000_000_000u64 + at, "mono_ms": at }, "facts": if n == 0 { facts.clone() } else { live }, "did": start }).to_string()
        };
        ["{\"record\":1}".to_owned()].into_iter().chain(did.iter().enumerate().map(line)).collect::<Vec<_>>().join("\n")
    }

    #[test]
    fn one_more_start_does_not_mix_up_the_runs() {
        let mut first = facts();
        first.file.base.loops.push(LoopSpec { id: "tidy".into(), name: "Tidy".into(), kind: LoopKind::Watcher, why: "a test".into(), every_ms: Some(3_600_000), run: LoopRun::Program(vec!["look".into()]), ..LoopSpec::default() });
        let mut text = "{\"record\":1}".to_owned();
        for n in 0..7u64 {
            let at = 1_000 + n * 5_000;
            let facts = if n == 0 { serde_json::to_value(&first).unwrap() } else { json!({ "runs": { "r1": { "live": { "bytes": n } } } }) };
            let did = if n == 0 { json!([{ "what": "start", "of": "PNT-1", "stage": "build", "run": "r1" }]) } else { json!([]) };
            text += &format!("\n{}", json!({ "clock": { "wall_ms": 1_800_000_000_000u64 + at, "mono_ms": at }, "facts": facts, "did": did }));
        }
        let done = replay(text.as_bytes(), NEAR_MS).unwrap();
        let named: Vec<(bool, String, u32)> = done.differences.iter().filter(|d| d.did.what != "brief").map(|d| (d.recorded, d.did.words(), d.times)).collect();
        assert_eq!(named, [(false, "start tidy loop".to_owned(), 1)], "{done}");
    }

    #[test]
    fn a_start_that_the_record_has_later_is_the_same_run() {
        // This version starts it 60 s earlier; then the record says how it goes.
        let text = lines_of(&[(1_000, ""), (31_000, ""), (61_000, "PNT-1"), (62_000, ""), (63_000, "")]);
        let done = replay(text.as_bytes(), NEAR_MS).unwrap();
        assert!(done.differences.iter().all(|d| d.did.what == "brief"), "{done}");
    }

    #[test]
    fn a_slow_engine_is_compared_with_a_longer_time() {
        // The other engine started it 4 minutes later than this version.
        let text = lines_of(&[(1_000, ""), (121_000, ""), (241_000, "PNT-1"), (242_000, "")]);
        let (short, long) = (replay(text.as_bytes(), NEAR_MS).unwrap(), replay(text.as_bytes(), 300_000).unwrap());
        let theirs = |done: &Replay| done.differences.iter().filter(|d| d.recorded).count();
        assert!(theirs(&long) == 0 && long.differences.len() < short.differences.len(), "{short}\n{long}");
        assert!(short.to_string().contains("up to 90 seconds") && long.to_string().contains("up to 300 seconds"));
    }

    #[test]
    fn a_program_can_read_each_difference() {
        let one = |at_ms: u64| Difference { at_ms, last_ms: at_ms, did: Did { what: "start".into(), of: "PNT-1".into(), stage: "build".into(), run: "r1".into() }, recorded: true, why: "it waits".into(), times: 1 };
        let mut all = Replay { lines: 9, decisions: 3, near_ms: NEAR_MS, ..Replay::default() };
        settle(&mut vec![one(5), one(70), one(60)], &mut all.differences, |_| true);
        let lines: Vec<Value> = all.json_lines().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(lines[0], json!({ "at_ms": 5, "last_ms": 70, "times": 3, "recorded": true, "what": "start", "of": "PNT-1", "stage": "build", "run": "r1", "why": "it waits" }));
        assert_eq!(lines[1..], [json!({ "lines": 9, "decisions": 3, "cut": 0, "differences": 1, "pair_seconds": 90 })]);
        assert!(all.to_string().contains("(3 times, the last at "));
    }

    #[test]
    fn a_record_can_say_what_a_step_was_started_with() {
        let text = lines_of(&[(1_000, "PNT-2")]);
        let other = |done: Replay| done.differences.iter().filter(|d| d.did.what == "start").count();
        assert_eq!(other(replay(text.as_bytes(), NEAR_MS).unwrap()), 2, "this version starts PNT-1 first");
        let with = text.replace("\"did\":", "\"settings\":{\"PNT-2\":{\"priority\":5,\"model\":\"large\",\"limit_ms\":600000,\"exempt\":true}},\"did\":");
        assert_eq!(other(replay(with.as_bytes(), NEAR_MS).unwrap()), 0);
    }

    /// The second example begins at midnight, while a run works.
    #[test]
    fn the_example_of_a_day_with_live_work_starts_nothing_twice() {
        let page = include_str!("../../../../docs/FACTORY-RECORD.md").replace("\r\n", "\n");
        let example = page.split("```jsonl\n").nth(2).unwrap().split("```").next().unwrap();
        let done = replay(example.as_bytes(), NEAR_MS).unwrap();
        assert_eq!((done.lines, done.differences.as_slice()), (3, &[][..]), "{done}");
        // Without the state the same work seems to start again.
        let (_, rest) = example.split_once('\n').unwrap();
        let done = replay(format!("{{\"record\":1}}\n{rest}").as_bytes(), NEAR_MS).unwrap();
        assert!(done.differences.iter().any(|d| !d.recorded && d.did.what == "start" && d.did.of == "PNT-3"), "{done}");
    }

    /// The example of the document is a record that works.
    #[test]
    fn the_example_of_the_document_is_readable() {
        let page = include_str!("../../../../docs/FACTORY-RECORD.md").replace("\r\n", "\n");
        let example = page.split("```jsonl\n").nth(1).unwrap().split("```").next().unwrap();
        let done = replay(example.as_bytes(), NEAR_MS).unwrap();
        assert_eq!((done.lines, done.decisions), (3, 1));
        assert!(done.differences.iter().all(|d| !d.recorded), "{done}");
    }
}
