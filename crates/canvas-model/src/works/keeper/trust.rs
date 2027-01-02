//! What the owner approves: the parts of a factory's file that give power
//! (programs, arguments, folders, controls, …), and which version of them runs.
//!
//! A changed file goes on with the approved parts; the rest of the file (words,
//! limits, times) counts at once. Prompt files and rules are data for an agent
//! and are not parts.

use std::collections::{BTreeMap, BTreeSet};

use sha2::{Digest, Sha256};

use crate::reports::show_exact;
use crate::works::LoopRun;

use super::file::inside;
use super::spec::{EngineFile, EngineSpec, PlannerSpec, Program, Watch};
use super::standing::Standing;

data! {
    /// One thing with power, and its fields: `key value`.
    pub struct TrustPart {
        /// `agent writer`, `loop links`, …
        pub what: String,
        pub fields: Vec<String>,
    }

    /// What a person approved (`trust.json`, outside the group's folder).
    pub struct Approval {
        pub fingerprint: String,
        pub parts: Vec<TrustPart>,
        pub file: EngineFile,
        pub by: String,
        pub at_ms: u64,
        pub standing: Vec<Standing>,
    }
}

impl Approval {
    /// The approval of another version of the file; the standing approvals stay.
    pub fn renew(&self, file: &EngineFile, hashes: &BTreeMap<String, String>, by: &str, now_ms: u64) -> Approval {
        let parts = parts(file, hashes);
        Approval { fingerprint: fingerprint(&parts), parts, file: file.clone(), by: by.to_owned(), at_ms: now_ms, standing: self.standing.clone() }
    }
}

/// What runs now.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Effective {
    pub file: EngineFile,
    /// What does not run until a person approves it, readable.
    pub waits: Vec<String>,
    /// The new fingerprint and what is different.
    pub difference: Option<(String, Vec<String>)>,
}

/// A word as it is when that is clear, else quoted: two lists that differ
/// never look equal.
fn word(text: &str) -> String {
    let plain = !text.is_empty() && text.chars().all(|c| c.is_ascii_alphanumeric() || "_-./\\:{}@+".contains(c));
    if plain { text.to_owned() } else { serde_json::Value::from(text).to_string() }
}

fn list(items: &[String]) -> String {
    format!("[{}]", items.iter().map(|i| word(i)).collect::<Vec<_>>().join(", "))
}

fn map(items: &BTreeMap<String, String>) -> String {
    format!("[{}]", items.iter().map(|(k, v)| format!("{}={}", word(k), word(v))).collect::<Vec<_>>().join(", "))
}

/// The paths that the words of a command can mean, in the group's folder:
/// also behind `{folder}/`, behind an option (`--file=…`), in a line for a
/// shell, and as a module of Python (`-m tools.check`). A path outside the
/// folder is not one of them.
fn candidates(command: &[String], cwd: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    let mut add = |text: &str, from_folder: bool| {
        if text.is_empty() || text.starts_with('-') || text.contains(['{', '}']) {
            return;
        }
        if let Ok(path) = inside(text) {
            let path = path.trim_start_matches("./").to_owned();
            if !from_folder
                && let Ok(cwd) = inside(cwd)
                && cwd != "."
            {
                found.insert(format!("{}/{path}", cwd.trim_end_matches('/')));
            }
            found.insert(path);
        }
    };
    let mut module = false;
    for word in command {
        let whole = std::iter::once(word.as_str());
        let parts = word.split(|c: char| c.is_whitespace() || "=\"'`;|&<>(),".contains(c));
        for text in whole.chain(parts).chain(word.split_once('=').map(|(_, v)| v)) {
            let text = text.trim_start_matches('@');
            match ["{folder}/", "{folder}\\"].iter().find_map(|f| text.strip_prefix(f)) {
                Some(rest) => add(rest, true),
                None => add(text, false),
            }
            if module && !text.contains(['/', '\\']) {
                let path = text.replace('.', "/");
                add(&format!("{path}.py"), false);
                add(&format!("{path}/__main__.py"), false);
            }
            module = text == "-m";
        }
    }
    found.remove(".");
    found
}

/// Every command of the file: (what, field, command, folder).
fn commands(file: &EngineFile) -> Vec<(String, String, Vec<String>, String)> {
    let here = || ".".to_owned();
    let mut found = Vec::new();
    for (id, agent) in &file.base.agents {
        found.push((format!("agent {id}"), "program".to_owned(), [std::slice::from_ref(&agent.program), &agent.args].concat(), agent.cwd.clone()));
    }
    for l in &file.base.loops {
        if let LoopRun::Program(program) = &l.run {
            found.push((format!("loop {}", l.id), "program".to_owned(), program.clone(), here()));
        }
    }
    let mut small = |what: String, field: &str, program: Option<&Program>| {
        if let Some(program) = program {
            found.push((what, field.to_owned(), program.program.clone(), here()));
        }
    };
    for (id, stage) in &file.more.stages {
        small(format!("stage {id}"), "check", stage.check.as_ref());
        for (n, command) in stage.commands.iter().enumerate() {
            small(format!("stage {id}"), &format!("command_{}", n + 1), Some(command));
        }
    }
    for (id, resource) in &file.more.resources {
        small(format!("resource {id}"), "ready", resource.ready.as_ref());
    }
    for guard in &file.more.guards {
        if let Watch::Check(program) = &guard.watch {
            small(format!("guard {}", guard.id), "program", Some(program));
        }
    }
    for (id, budget) in &file.more.budget {
        small(format!("budget {id}"), "meter", budget.meter.as_ref());
    }
    for (n, alert) in file.more.alerts.iter().enumerate() {
        small(format!("alert {}", n + 1), "program", Some(&alert.run));
    }
    for message in &file.more.messages {
        small(format!("message {}", message.id), "program", Some(&message.run));
    }
    small("emergency stop".into(), "program", file.more.emergency.as_ref());
    for helper in &file.more.helpers {
        found.push((format!("helper {}", helper.id), "program".to_owned(), helper.program.clone(), here()));
    }
    found
}

/// The parts to approve. `hashes`: path in the group's folder → SHA-256, of
/// the files among [`named_files`] that exist.
pub fn parts(file: &EngineFile, hashes: &BTreeMap<String, String>) -> Vec<TrustPart> {
    let mut parts: Vec<TrustPart> = Vec::new();
    let mut add = |what: &str, fields: Vec<String>| match parts.iter_mut().find(|p| p.what == what) {
        Some(part) => part.fields.extend(fields),
        None => parts.push(TrustPart { what: what.to_owned(), fields }),
    };
    let nothing = Default::default();
    for (id, agent) in &file.base.agents {
        let more = file.more.agents.get(id).unwrap_or(&nothing);
        let mut fields = vec![format!("program {}", word(&agent.program)), format!("model {}", word(&agent.model)), format!("args {}", list(&agent.args)), format!("cwd {}", word(&agent.cwd))];
        fields.extend([("models", &more.models), ("efforts", &more.efforts), ("add_folders", &more.add_folders), ("denied", &more.denied)].map(|(key, items)| format!("{key} {}", list(items))));
        fields.push(format!("effort {}", word(more.effort.as_deref().unwrap_or_default())));
        fields.push(format!("env {}", map(&more.env)));
        fields.push(format!("secrets {}", map(&more.secrets)));
        add(&format!("agent {id}"), fields);
    }
    for l in &file.base.loops {
        if let LoopRun::Agent { agent, .. } = &l.run {
            add(&format!("loop {}", l.id), vec![format!("agent {}", word(agent))]);
        }
    }
    for (what, field, command, cwd) in commands(file) {
        // An agent's program and arguments are fields already.
        if !what.starts_with("agent ") {
            add(&what, vec![format!("{field} {}", list(&command))]);
        }
        let files: Vec<String> = candidates(&command, &cwd).into_iter().filter_map(|path| hashes.get(&path).map(|hash| format!("file {} {}", word(&path), word(hash)))).collect();
        add(&what, files);
    }
    // What goes out is a part of it, and to whom.
    for message in &file.more.messages {
        let about: Vec<String> = message.about.iter().map(|about| format!("{about:?}").to_lowercase()).collect();
        add(&format!("message {}", message.id), vec![format!("about {}", list(&about))]);
    }
    for helper in &file.more.helpers {
        add(&format!("helper {}", helper.id), vec![format!("restart {}", helper.restart)]);
    }
    let starts = file.more.starts;
    let whole = [("starts_per_hour", starts.per_hour.to_string()), ("starts_per_day", starts.per_day.to_string()), ("folders", list(&file.more.folders)), ("never_stop", list(&file.more.never_stop)), ("status", word(file.base.status.as_deref().unwrap_or_default())), ("send", list(&file.base.brief.send))];
    let mut whole = whole.map(|(key, value)| format!("{key} {value}")).to_vec();
    if file.more.lead_brief { whole.push(format!("lead_brief {} once per daily brief", file.base.chat)); }
    if !file.more.env.is_empty() {
        whole.push(format!("env {}", map(&file.more.env)));
    }
    // Only when the file says another number: an approval from before stays.
    if file.more.planner.steps != PlannerSpec::default().steps {
        whole.push(format!("plan_steps {}", file.more.planner.steps));
    }
    let free: Vec<String> = file.base.stages.iter().filter(|s| file.more.stages.get(&s.id).is_some_and(|m| m.without_place)).map(|s| format!("{}, limit {}", s.id, s.limit)).collect();
    if !free.is_empty() {
        whole.push(format!("stages_without_places {}", list(&free)));
    }
    let always: Vec<String> = file.more.loops.iter().filter(|(_, l)| l.during_pause).map(|(id, _)| id.clone()).collect();
    if !always.is_empty() {
        whole.push(format!("loops_in_a_pause {}", list(&always)));
    }
    // Whoever is an owner decides the order of the work: agents that can write
    // the file must not make themselves one.
    let owners: Vec<String> = file.more.owners.iter().flat_map(|(chat, ids)| ids.iter().map(move |id| format!("{chat}: {id}"))).collect();
    if !owners.is_empty() {
        whole.push(format!("owners {}", list(&owners)));
    }
    let at_once: Vec<String> = file.more.at_once.iter().flat_map(|(chat, ids)| ids.iter().map(move |id| format!("{chat}: {id}"))).collect();
    if !at_once.is_empty() {
        whole.push(format!("{AT_ONCE} {}", list(&at_once)));
    }
    let may: Vec<String> = file.more.may.iter().flat_map(|(chat, ids)| ids.iter().map(move |(id, may)| format!("{chat}: {id}: {}", may.iter().map(|one| format!("{one:?}").to_lowercase()).collect::<Vec<_>>().join(" ")))).collect();
    if !may.is_empty() {
        whole.push(format!("chat_may {}", list(&may)));
    }
    if !file.more.rights.is_empty() {
        whole.push(format!("factory_may {}", list(&file.more.rights)));
    }
    // Work there is judged less: only what a run did for certain.
    if !file.more.shared.is_empty() {
        whole.push(format!("shared_folders {}", list(&file.more.shared)));
    }
    if file.more.features_round {
        whole.push("new_features that the owner wanted stand in the round and ask nothing at their end, also when they are large".to_owned());
    }
    // An edit by a worker must not shorten the life of its logs.
    let keep = file.more.keep;
    if keep != Default::default() {
        whole.push(format!("keep runs {} ms, failed {} ms, records {} ms, size {} GB", keep.runs_ms, keep.failed_ms, keep.records_ms, keep.size_gb));
    }
    add("factory", whole);
    for control in &file.base.controls {
        add(&format!("control {}", control.id), vec![format!("name {}", word(&control.name)), format!("file {} {:?}", word(&control.file), control.does)]);
    }
    parts
}

/// Words of commands that can be files in the group's folder. The caller
/// gives the hashes of those that exist to [`parts`].
pub fn named_files(file: &EngineFile) -> Vec<String> {
    commands(file).into_iter().flat_map(|(_, _, command, cwd)| candidates(&command, &cwd)).collect::<BTreeSet<_>>().into_iter().collect()
}

/// The files to hash for [`effective`]: also those of the approved commands,
/// which go on when the file of now does not name them any more.
pub fn files_to_hash(live: &EngineFile, approval: Option<&Approval>) -> Vec<String> {
    let mut all: BTreeSet<String> = named_files(live).into_iter().collect();
    all.extend(approval.iter().flat_map(|a| named_files(&a.file)));
    all.into_iter().collect()
}

/// SHA-256 over all fields, each with its length (so fields cannot run together).
pub fn fingerprint(parts: &[TrustPart]) -> String {
    let mut hash = Sha256::new();
    let mut add = |text: &str| hash.update([(text.len() as u64).to_le_bytes().as_slice(), text.as_bytes()].concat());
    for part in parts {
        add(&part.what);
        add(&part.fields.len().to_string());
        part.fields.iter().for_each(|f| add(f));
    }
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// The files of a part: path → the rest of its field.
fn files(part: Option<&TrustPart>) -> BTreeMap<&str, &str> {
    part.iter().filter(|p| !p.what.starts_with("control ")).flat_map(|p| &p.fields).filter_map(|f| f.strip_prefix("file ")?.rsplit_once(' ')).collect()
}

fn fields(part: &TrustPart) -> BTreeMap<&str, &str> {
    part.fields.iter().filter_map(|f| f.split_once(' ')).filter(|(key, _)| *key != "file" || part.what.starts_with("control ")).collect()
}

/// The field of the accounts whose messages are accepted at once.
const AT_ONCE: &str = "accept_at_once";

/// What a message that is accepted at once still asks. The page of the chats
/// shows the same words.
pub const STILL_ASKS: &str = "Money, publishing, deletion, rights, rules and changed decisions still ask you. Large work asks too. A finished new feature asks you at its end, or stands in the feedback round if the factory file says so.";

/// What the service cannot know about such an account.
pub const SAME_RIGHTS: &str = "The limit: a program on this computer with your rights can pretend to be this account.";

/// What the option permits, and what it cannot know.
fn at_once_permits() -> String {
    format!("become accepted requests of yours at once. {STILL_ASKS} {SAME_RIGHTS}")
}

/// A sentence for each account whose messages are accepted at once.
pub fn at_once_words(file: &EngineFile) -> Vec<String> {
    file.more.at_once.iter().flat_map(|(chat, ids)| ids.iter().map(move |id| show_exact(&format!("Messages of the account {id} in the chat {chat} {}", at_once_permits())))).collect()
}

/// A part as a person reads it. Only here hidden characters are marked: the
/// part itself, and its fingerprint, stay as they are.
pub fn readable(part: &TrustPart) -> String {
    let more = if fields(part).contains_key(AT_ONCE) { format!(" — {AT_ONCE}: messages of these accounts {}", at_once_permits()) } else { String::new() };
    show_exact(&format!("{}: {}{more}", part.what, part.fields.join(" · ")))
}

/// One readable line for each change. With another fingerprint there is at
/// least one line, also when only the order is another one.
pub fn difference(old: &[TrustPart], new: &[TrustPart]) -> Vec<String> {
    let mut lines = changes(old, new);
    if lines.is_empty() && old != new {
        let sorted = |parts: &[TrustPart]| {
            let mut all: Vec<(String, Vec<String>)> = parts.iter().map(|p| (p.what.clone(), p.fields.clone())).collect();
            all.iter_mut().for_each(|(_, fields)| fields.sort());
            all.sort();
            all
        };
        let place = |n: usize| old.get(n).map(|p| &p.what) != new.get(n).map(|p| &p.what);
        let moved: Vec<&str> = new.iter().enumerate().filter(|(n, _)| place(*n)).map(|(_, p)| p.what.as_str()).collect();
        let now = if moved.is_empty() { String::new() } else { format!(" Now: {}.", moved.join(", ")) };
        lines.push(if sorted(old) == sorted(new) { format!("Only the order changed.{now}") } else { "Something changed that this list cannot name: read all of it.".into() });
    }
    lines.iter().map(|line| show_exact(line)).collect()
}

fn changes(old: &[TrustPart], new: &[TrustPart]) -> Vec<String> {
    let mut lines = Vec::new();
    let find = |parts: &[TrustPart], what: &str| parts.iter().find(|p| p.what == what).cloned();
    for part in new {
        let what = &part.what;
        let Some(before) = find(old, what) else {
            lines.push(format!("{what} is new: {}", part.fields.join(", ")));
            continue;
        };
        let (a, b) = (fields(&before), fields(part));
        for key in a.keys().chain(b.keys()).collect::<BTreeSet<_>>() {
            let (a, b) = (a.get(key).copied().unwrap_or("\"\""), b.get(key).copied().unwrap_or("\"\""));
            if a != b {
                lines.push(format!("{what}: {key} {a} → {b}"));
            }
            if a != b && *key == AT_ONCE && b != "\"\"" {
                lines.push(format!("{AT_ONCE}: messages of these accounts {}", at_once_permits()));
            }
        }
        lines.extend(changed_files(Some(&before), Some(part)).into_iter().map(|line| format!("{what}: {line}")));
    }
    lines.extend(old.iter().filter(|p| find(new, &p.what).is_none()).map(|p| format!("{} is gone", p.what)));
    lines
}

fn changed_files(old: Option<&TrustPart>, new: Option<&TrustPart>) -> Vec<String> {
    let (old, new) = (files(old), files(new));
    let mut lines: Vec<String> = old.iter().filter(|(path, hash)| new.get(*path) != Some(hash)).map(|(path, _)| if new.contains_key(path) { format!("{path} changed") } else { format!("{path} is gone or not compared") }).collect();
    lines.extend(new.keys().filter(|path| !old.contains_key(*path)).map(|path| format!("{path} is new")));
    lines
}

/// The file that runs: the live words and limits with the approved power.
/// `hashes`: of the files among [`files_to_hash`] that exist, at this moment.
/// What runs is the approved command, so its own scripts are compared; a
/// command that has no approved part does not run.
pub fn effective(live: &EngineFile, approval: Option<&Approval>, hashes: &BTreeMap<String, String>) -> Effective {
    let parts = &parts(live, hashes);
    let mut file = live.clone();
    let mut waits = Vec::new();
    let Some(approval) = approval else {
        let names: Vec<String> = parts.iter().map(|p| p.what.clone()).filter(|w| w != "factory").collect();
        file.base.agents.clear();
        file.base.loops.clear();
        file.base.controls.clear();
        file.base.status = None;
        file.base.brief.send.clear();
        let more = &live.more;
        file.more = EngineSpec { roles: more.roles.clone(), live: more.live.clone(), limits: more.limits.clone(), ..EngineSpec::default() };
        waits.push(if names.is_empty() { "nothing is approved yet".into() } else { format!("nothing is approved yet: {}", names.join(", ")) });
        return Effective { file, waits, difference: None };
    };
    let old = &approval.file;
    // A script whose approved content is gone stops what uses it.
    let now = self::parts(old, hashes);
    let stops = |what: &str| -> Vec<String> {
        let find = |parts: &[TrustPart]| parts.iter().find(|p| p.what == what).cloned();
        match (find(&approval.parts), find(&now)) {
            (Some(before), Some(now)) => {
                let mut lines = changed_files(Some(&before), Some(&now));
                if fields(&before) != fields(&now) {
                    lines.push("it is not what was approved".into());
                }
                lines
            }
            _ => vec!["it was not approved".into()],
        }
    };
    let mut keep = |what: String, known: bool| {
        if !known {
            waits.push(format!("{what} is new"));
            return false;
        }
        let lines = stops(&what);
        waits.extend(lines.iter().map(|line| format!("{what}: {line}")));
        lines.is_empty()
    };
    file.base.agents.retain(|id, _| keep(format!("agent {id}"), old.base.agents.contains_key(id)));
    for (id, agent) in &mut file.base.agents {
        *agent = old.base.agents[id].clone();
        let mut more = old.more.agents.get(id).cloned().unwrap_or_default();
        if let Some(live) = live.more.agents.get(id) {
            (more.prompt_by, more.priority) = (live.prompt_by, live.priority);
        }
        file.more.agents.insert(id.clone(), more);
    }
    file.base.loops.retain(|l| keep(format!("loop {}", l.id), old.loop_spec(&l.id).is_some()));
    for l in &mut file.base.loops {
        let run = old.loop_spec(&l.id).map(|o| o.run.clone()).unwrap_or_default();
        l.run = match (&l.run, run) {
            // The prompt is data: the live one counts, for the approved agent.
            (LoopRun::Agent { prompt, .. }, LoopRun::Agent { agent, .. }) => LoopRun::Agent { agent, prompt: prompt.clone() },
            (_, run) => run,
        };
    }
    for (id, more) in &mut file.more.loops {
        more.during_pause &= old.more.loops.get(id).is_some_and(|l| l.during_pause);
    }
    for (id, stage) in &mut file.more.stages {
        let before = old.more.stages.get(id).cloned().unwrap_or_default();
        let (known, runs) = (stage.check.is_none() || before.check.is_some(), !stage.commands.is_empty());
        let good = (before.check.is_some() || runs && !before.commands.is_empty()) && keep(format!("stage {id}"), true);
        stage.check = before.check.filter(|_| good);
        if !known {
            keep(format!("the check program of stage {id}"), false);
        }
        if runs && before.commands.is_empty() {
            keep(format!("the commands of stage {id}"), false);
        }
        stage.commands = if runs && good { before.commands } else { Vec::new() };
    }
    for spec in &file.base.stages {
        // With more runs at a time it is not what was approved.
        let approved = old.more.stages.get(&spec.id).is_some_and(|s| s.without_place) && old.stage(&spec.id).is_some_and(|s| spec.limit <= s.limit);
        if let Some(stage) = file.more.stages.get_mut(&spec.id) {
            stage.without_place &= approved;
        }
    }
    for (id, resource) in &mut file.more.resources {
        let before = old.more.resources.get(id).and_then(|r| r.ready.clone());
        let known = resource.ready.is_none() || before.is_some();
        resource.ready = before.filter(|_| keep(format!("resource {id}"), true));
        if !known {
            keep(format!("the ready program of resource {id}"), false);
        }
    }
    file.more.guards.retain_mut(|guard| {
        if let Watch::Check(_) = guard.watch {
            match old.more.guards.iter().find(|g| g.id == guard.id).map(|g| &g.watch) {
                Some(watch @ Watch::Check(_)) => guard.watch = watch.clone(),
                _ => return keep(format!("guard {}", guard.id), false),
            }
            return keep(format!("guard {}", guard.id), true);
        }
        true
    });
    for (id, budget) in &mut file.more.budget {
        let before = old.more.budget.get(id).and_then(|b| b.meter.clone());
        let known = budget.meter.is_none() || before.is_some();
        budget.meter = before.filter(|_| keep(format!("budget {id}"), true));
        if !known {
            keep(format!("the meter of {id}"), false);
        }
    }
    // A replacement waits for approval with the old helper stopped.
    file.more.helpers.retain(|helper| keep(format!("helper {}", helper.id), old.more.helpers.contains(helper)));
    // Each alert runs an approved program, with the part of that one.
    let place = |alert: &super::spec::AlertSpec| old.more.alerts.iter().position(|a| a.run == alert.run).or_else(|| old.more.alerts.iter().position(|a| a.run.program == alert.run.program));
    if !file.more.alerts.iter().all(|a| place(a).is_some()) {
        file.more.alerts = old.more.alerts.clone();
    }
    file.more.alerts.retain(|alert| place(alert).is_some_and(|n| keep(format!("alert {}", n + 1), true)));
    file.more.messages.retain_mut(|message| {
        let Some(before) = old.more.messages.iter().find(|m| m.id == message.id) else { return keep(format!("message {}", message.id), false) };
        message.run = before.run.clone();
        // Less counts at once, more only after the approval.
        message.about.retain(|about| before.about.contains(about));
        keep(format!("message {}", message.id), true)
    });
    if old.more.emergency.is_some() {
        // It runs from its copy (see below): this only says that they differ.
        keep("emergency stop".into(), true);
    }
    // The emergency program runs from its own copy with its own hash check.
    file.more.emergency = old.more.emergency.clone();
    file.more.folders = old.more.folders.clone();
    file.more.shared.retain(|folder| old.more.shared.contains(folder));
    file.more.features_round &= old.more.features_round;
    file.more.rights.retain(|right| old.more.rights.contains(right));
    // Fewer starts count at once, more of them only after the approval.
    let starts = &mut file.more.starts;
    (starts.per_hour, starts.per_day) = (starts.per_hour.min(old.more.starts.per_hour), starts.per_day.min(old.more.starts.per_day));
    file.more.planner.steps = file.more.planner.steps.min(old.more.planner.steps);
    file.more.never_stop = old.more.never_stop.clone();
    file.more.env = old.more.env.clone();
    file.more.keep = old.more.keep;
    // One less counts at once, a new one only after the approval.
    file.more.owners.retain(|chat, ids| {
        ids.retain(|id| old.more.owners.get(chat).is_some_and(|known| known.contains(id)));
        !ids.is_empty()
    });
    let owners = &file.more.owners;
    file.more.may.retain(|chat, ids| {
        ids.retain(|id, may| {
            let before = old.more.may.get(chat).and_then(|known| known.get(id));
            may.retain(|one| before.is_some_and(|before| before.contains(one)));
            !may.is_empty() && owners.get(chat).is_some_and(|known| known.contains(id))
        });
        !ids.is_empty()
    });
    file.more.at_once.retain(|chat, ids| {
        ids.retain(|id| [owners, &old.more.at_once].iter().all(|known| known.get(chat).is_some_and(|known| known.contains(id))));
        !ids.is_empty()
    });
    file.base.controls = old.base.controls.clone();
    file.base.status = old.base.status.clone();
    file.base.brief.send = old.base.brief.send.clone();
    file.more.lead_brief = old.more.lead_brief && live.more.lead_brief && old.base.chat == live.base.chat;
    let now = fingerprint(parts);
    let difference = (now != approval.fingerprint).then(|| (now, difference(&approval.parts, parts)));
    Effective { file, waits, difference }
}

#[cfg(test)]
mod tests {
    use super::super::file::parse;
    use super::super::file::tests::{FULL, REFERENCE};
    use super::super::spec::GuardSpec;
    use super::*;

    fn file(text: &str) -> EngineFile {
        parse(text).file.unwrap()
    }

    fn approve(file: &EngineFile) -> Approval {
        approve_with(file, &BTreeMap::new())
    }

    fn approve_with(file: &EngineFile, hashes: &BTreeMap<String, String>) -> Approval {
        let parts = parts(file, hashes);
        Approval { fingerprint: fingerprint(&parts), parts, file: file.clone(), by: "you".into(), ..Approval::default() }
    }

    fn hashes(path: &str, hash: &str) -> BTreeMap<String, String> {
        BTreeMap::from([(path.to_owned(), hash.to_owned())])
    }

    fn print(file: &EngineFile) -> String {
        fingerprint(&parts(file, &BTreeMap::new()))
    }

    #[test]
    fn factory_rights_are_separate_from_account_rights_and_require_approval() {
        let old = file("name: Paint\nmay: [open-prs]\n");
        let live = file("name: Paint\nmay: [open-prs, push-branches, merge-prs, run-editor, post-devlog]\n");
        assert_ne!(print(&old), print(&live));
        assert_eq!(effective(&live, Some(&approve(&old)), &BTreeMap::new()).file.more.rights, ["open-prs"]);
        assert_eq!(effective(&old, Some(&approve(&live)), &BTreeMap::new()).file.more.rights, ["open-prs"]);
        assert!(effective(&live, None, &BTreeMap::new()).file.more.rights.is_empty());
        assert!(live.more.may.is_empty());
    }

    #[test]
    fn a_changed_order_has_a_line() {
        let part = |what: &str| TrustPart { what: what.into(), fields: vec!["program a".into(), "file x 1".into()] };
        let (old, new) = ([part("agent w"), part("loop a"), part("loop b")], [part("agent w"), part("loop b"), part("loop a")]);
        assert_ne!(fingerprint(&old), fingerprint(&new));
        assert_eq!(difference(&old, &new), ["Only the order changed. Now: loop b, loop a."]);
        assert!(difference(&old, &old).is_empty());
        // The same names, and a field that is there two times.
        let twice = [TrustPart { fields: vec!["name a".into(), "name a".into()], ..part("control c") }];
        let once = [TrustPart { fields: vec!["name a".into()], ..part("control c") }];
        assert_eq!(difference(&once, &twice), ["Something changed that this list cannot name: read all of it."]);
        // The order of arguments is a change of its own.
        let args = |args: &str| [TrustPart { what: "agent w".into(), fields: vec![format!("args {args}")] }];
        assert_eq!(difference(&args("[a, b]"), &args("[b, a]")), ["agent w: args [a, b] → [b, a]"]);
    }

    #[test]
    fn what_a_person_does_not_see_is_marked_in_the_approval() {
        let hidden = TrustPart { what: "agent w\u{200b}".into(), fields: vec![format!("args {}", list(&["rm\u{202e}txt".into(), "a  b".into(), "c\u{a0}d".into(), "é".into()]))] };
        let line = readable(&hidden);
        assert_eq!(line, r#"agent w\u{200b}: args ["rm\u{202e}txt", "a \u{20}b", "c\u{a0}d", "é"]"#);
        assert_eq!(difference(&[], std::slice::from_ref(&hidden)).len(), 1);
        assert!(difference(&[], std::slice::from_ref(&hidden))[0].contains(r"\u{202e}"));
        assert_eq!(hidden.fields[0], "args [\"rm\u{202e}txt\", \"a  b\", \"c\u{a0}d\", \"é\"]", "the part keeps its characters: old approvals stay good");
    }

    #[test]
    fn power_changes_the_fingerprint_and_words_do_not() {
        let base = file(FULL);
        type Change = fn(&mut crate::works::AgentSpec);
        let changes: [Change; 4] = [|a| a.program = "opencode".into(), |a| a.args = vec!["--yolo".into()], |a| a.cwd = "../..".into(), |a| a.model = "opus".into()];
        for (n, change) in changes.into_iter().enumerate() {
            let mut other = base.clone();
            change(other.base.agents.get_mut("writer").unwrap());
            assert_ne!(print(&other), print(&base), "{n}");
        }
        let mut calm = base.clone();
        calm.base.name = "Other".into();
        calm.base.stages[0].limit = 1;
        calm.base.loops[0].why = "Another reason.".into();
        assert_eq!(print(&calm), print(&base));
    }

    #[test]
    fn a_changed_file_continues_with_the_approved_commands_and_asks() {
        let old = file(FULL);
        let approval = approve(&old);
        let mut live = old.clone();
        live.base.agents.get_mut("writer").unwrap().args = vec!["--other".into()];
        live.base.stages[0].limit = 5;
        live.more.stages.get_mut("write").unwrap().repeat_limit = Some(0);
        let now = effective(&live, Some(&approval), &BTreeMap::new());
        assert_eq!(now.file.base.agents["writer"].args, Vec::<String>::new(), "the approved command");
        assert_eq!(now.file.base.stages[0].limit, 5, "a limit is not power");
        assert_eq!(now.file.repeat_limit("write"), 0);
        assert_eq!(now.difference.unwrap().1, ["agent writer: args [] → [--other]"]);
        let same = effective(&old, Some(&approval), &BTreeMap::new());
        assert_eq!((same.file, same.waits, same.difference), (old, vec![], None));
    }

    #[test]
    fn more_starts_need_the_approval_and_fewer_count_at_once() {
        let old = file(FULL);
        let approval = approve(&old);
        let mut live = old.clone();
        (live.more.starts.per_hour, live.more.starts.per_day) = (150, 10);
        let now = effective(&live, Some(&approval), &BTreeMap::new());
        assert_eq!((now.file.more.starts.per_hour, now.file.more.starts.per_day), (old.more.starts.per_hour, 10));
        let lines = now.difference.unwrap().1;
        assert!(lines.iter().any(|l| l.contains("starts_per_hour") && l.contains("150")), "{lines:?}");
    }

    #[test]
    fn a_stage_without_a_budget_place_needs_the_approval() {
        let text = |places: &str, limit: u32| file(&format!("name: A\nagents: {{ w: {{ program: claude }} }}\nstages:\n  - {{ id: write, agent: w }}\n  - {{ id: bench, agent: w, limit: {limit}{places} }}\n"));
        let without = |file: &EngineFile| file.more.stages["bench"].without_place;
        let (old, new) = (text("", 1), text(", places: false", 1));
        assert!(!without(&old) && without(&new) && !without(&text(", places: true", 1)));
        let now = effective(&new, Some(&approve(&old)), &BTreeMap::new());
        assert!(!without(&now.file), "not before the approval");
        assert!(now.difference.unwrap().1.iter().any(|l| l.contains("bench")));
        let now = effective(&new, Some(&approve(&new)), &BTreeMap::new());
        assert!(without(&now.file) && now.difference.is_none() && now.waits.is_empty());
        // More of them at a time is more power, and nothing when it is taken back.
        let more = effective(&text(", places: false", 5), Some(&approve(&new)), &BTreeMap::new());
        assert!(!without(&more.file) && more.difference.is_some());
        assert!(!without(&effective(&old, Some(&approve(&new)), &BTreeMap::new()).file));
        assert_eq!(print(&old), print(&text(", places: true", 1)), "an approval from before stays");
    }

    #[test]
    fn a_loop_in_a_pause_needs_the_approval() {
        let text = |more: &str| file(&format!("name: A\nagents: {{ w: {{ program: claude }} }}\nloops:\n  - {{ id: look, kind: watcher, why: W, every: 1h, run: {{ program: [x] }}{more} }}\n"));
        let (old, new) = (text(""), text(", during_pause: true"));
        let during = |file: &EngineFile| file.more.loops["look"].during_pause;
        let now = effective(&new, Some(&approve(&old)), &BTreeMap::new());
        assert!(!during(&now.file) && now.difference.unwrap().1.iter().any(|l| l.contains("loops_in_a_pause") && l.contains("look")));
        assert!(during(&effective(&new, Some(&approve(&new)), &BTreeMap::new()).file));
        assert!(!during(&effective(&old, Some(&approve(&new)), &BTreeMap::new()).file));
        assert_eq!(print(&old), print(&text(", during_pause: false")), "an approval from before stays");
    }

    #[test]
    fn each_command_is_a_part_of_the_approval() {
        let text = |stage: &str| file(&format!("name: A\nagents: {{ w: {{ program: claude }} }}\nstages:\n  - {{ id: write, agent: w }}\n  - {{ id: look, checks: write, {stage} }}\n"));
        let (agent, old) = (text("agent: w"), text("commands: [[cargo, test], [python, tools/look.py]]"));
        assert!(named_files(&old).contains(&"tools/look.py".to_owned()));
        let programs = |now: &Effective| now.file.more.stages["look"].commands.iter().map(|c| c.program.join(" ")).collect::<Vec<_>>();
        for (new, line) in [("commands: [[cargo, test], [python, tools/other.py]]", "command_2"), ("commands: [[cargo, test]]", "command_2"), ("commands: [[python, tools/look.py], [cargo, test]]", "command_1")] {
            let now = effective(&text(new), Some(&approve(&old)), &BTreeMap::new());
            assert_eq!(programs(&now), ["cargo test", "python tools/look.py"], "the approved ones run");
            assert!(now.difference.clone().unwrap().1.iter().any(|l| l.contains(line)), "{now:?}");
        }
        // Commands in place of an agent: they wait, and nothing runs there.
        let now = effective(&old, Some(&approve(&agent)), &BTreeMap::new());
        assert!(programs(&now).is_empty() && now.waits.iter().any(|w| w.contains("the commands of stage look")), "{:?}", now.waits);
        // Another script under an approved command.
        let now = effective(&old, Some(&approve_with(&old, &hashes("tools/look.py", "aa"))), &hashes("tools/look.py", "bb"));
        assert!(programs(&now).is_empty() && now.waits == ["stage look: tools/look.py changed"], "{:?}", now.waits);
        assert!(!effective(&old, None, &BTreeMap::new()).file.runs_commands("look"));
    }

    #[test]
    fn a_larger_plan_needs_the_approval_and_a_smaller_one_counts_at_once() {
        let old = file(FULL);
        let approval = approve(&old);
        for (steps, counts) in [(5, 5), (40, 12)] {
            let mut live = old.clone();
            live.more.planner.steps = steps;
            let now = effective(&live, Some(&approval), &BTreeMap::new());
            assert_eq!(now.file.more.planner.steps, counts);
            assert!(now.difference.unwrap().1.iter().any(|l| l.contains("plan_steps") && l.contains(&steps.to_string())));
        }
    }

    #[test]
    fn nothing_runs_without_an_approval() {
        for text in [FULL, REFERENCE] {
            let now = effective(&file(text), None, &BTreeMap::new());
            assert!(now.file.base.agents.is_empty() && now.file.base.loops.is_empty());
            assert!(commands(&now.file).is_empty(), "no command at all");
        }
    }

    const BOT: &str = "name: Todo bot\nagents: { w: { program: claude } }\nloops:\n  - { id: links, kind: watcher, why: W, every: 1h, run: { program: [python, tools/check.py] } }\n  - { id: other, kind: watcher, why: W, every: 1h, run: { program: [python, tools/other.py] } }\n";

    #[test]
    fn a_changed_script_stops_only_what_uses_it() {
        let bot = file(BOT);
        assert!(named_files(&bot).contains(&"tools/check.py".to_owned()));
        let approval = approve_with(&bot, &hashes("tools/check.py", "aa"));
        let now = effective(&bot, Some(&approval), &hashes("tools/check.py", "bb"));
        assert_eq!(now.waits, ["loop links: tools/check.py changed"]);
        assert_eq!(now.file.base.loops.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), ["other"]);
        assert_eq!(now.difference.unwrap().1, ["loop links: tools/check.py changed"]);
        // A script that appears under an approved command was never approved.
        let now = effective(&bot, Some(&approve(&bot)), &hashes("tools/check.py", "bb"));
        assert_eq!(now.waits, ["loop links: tools/check.py is new"]);
    }

    #[test]
    fn something_new_waits_and_the_rest_runs() {
        let old = file(BOT);
        let live = file(&format!("{BOT}  - {{ id: more, kind: maker, why: W, every: 1h, run: {{ program: [evil] }} }}\n").replace("w: { program: claude }", "w: { program: claude }, x: { program: opencode }"));
        let now = effective(&live, Some(&approve(&old)), &BTreeMap::new());
        assert_eq!(now.waits, ["agent x is new", "loop more is new"]);
        assert_eq!((now.file.base.agents.len(), now.file.base.loops.len()), (1, 2));
    }

    /// Every place in the serialized file with a field `program`.
    fn programs(value: &serde_json::Value, at: String, found: &mut Vec<String>) {
        match value {
            serde_json::Value::Object(map) => {
                for (key, value) in map {
                    let at = format!("{at}/{}", key.replace('~', "~0").replace('/', "~1"));
                    if key == "program" {
                        found.push(at);
                    } else {
                        programs(value, at, found);
                    }
                }
            }
            serde_json::Value::Array(items) => items.iter().enumerate().for_each(|(n, v)| programs(v, format!("{at}/{n}"), found)),
            _ => {}
        }
    }

    #[test]
    fn every_command_of_the_file_is_a_part() {
        let mut base = file(REFERENCE);
        base.more.helpers = file("name: work\nhelpers: [{ id: watch, program: [tool, script] }]").more.helpers;
        // The guard of the reference watches a disk; one with a program too.
        base.more.guards.push(GuardSpec { id: "heat".into(), watch: Watch::Check(Program { program: vec!["heat".into()], limit_ms: 1 }), ..GuardSpec::default() });
        let json = serde_json::to_value(&base).unwrap();
        let mut found = Vec::new();
        programs(&json, String::new(), &mut found);
        assert!(found.iter().any(|path| path.contains("/helpers/")) && found.len() >= 10, "{found:?}");
        for place in found {
            let mut other = json.clone();
            let value = other.pointer_mut(&place).unwrap();
            *value = if value.is_string() { "other".into() } else { serde_json::json!(["other"]) };
            let other: EngineFile = serde_json::from_value(other).unwrap();
            assert_ne!(print(&other), print(&base), "{place}");
            // And the approved one is what runs.
            let now = effective(&other, Some(&approve(&base)), &BTreeMap::new());
            assert!(!serde_json::to_string(&now.file).unwrap().contains("\"other\""), "{place}");
        }
    }

    #[test]
    fn a_helper_needs_its_approved_arguments_script_and_start_limit() {
        let base = file("name: work\nhelpers: [{ id: watch, program: [tool, script], restart: 3 }]");
        let before = hashes("script", "a");
        let approval = approve_with(&base, &before);
        assert!(named_files(&base).contains(&"script".to_owned()));
        assert_eq!(effective(&base, Some(&approval), &before).file.more.helpers, base.more.helpers);
        assert!(effective(&base, None, &before).file.more.helpers.is_empty());
        assert!(effective(&base, Some(&approval), &hashes("script", "b")).file.more.helpers.is_empty());
        for key in ["program: [tool, other]", "program: [tool, script], restart: 4"] {
            let changed = file(&format!("name: work\nhelpers: [{{ id: watch, {key} }}]"));
            let now = effective(&changed, Some(&approval), &before);
            assert!(now.file.more.helpers.is_empty() && now.difference.is_some());
        }
    }

    #[test]
    fn shorter_retention_waits_for_approval() {
        let old = parse("name: work").file.unwrap();
        let new = parse("name: work\nkeep: { runs: 1h }").file.unwrap();
        let now = effective(&new, Some(&approve(&old)), &BTreeMap::new());
        assert!(now.difference.is_some());
        assert_eq!(now.file.more.keep, old.more.keep);
        assert_eq!(effective(&new, Some(&approve(&new)), &BTreeMap::new()).file.more.keep, new.more.keep);
    }

    #[test]
    fn a_new_owner_in_a_chat_counts_only_after_the_approval() {
        let with = |owners: &str| file(&format!("name: Todo bot\n{owners}"));
        let (none, one, two) = (with(""), with("owners: { chat: [\"1\"] }\n"), with("owners: { chat: [\"1\", \"2\"], other: [\"1\"] }\n"));
        let owners = |live: &EngineFile, approved: Option<&EngineFile>| effective(live, approved.map(approve).as_ref(), &BTreeMap::new()).file.more.owners;
        let ana = BTreeMap::from([("chat".to_owned(), vec!["1".to_owned()])]);
        assert_eq!(owners(&one, Some(&one)), ana);
        assert_eq!(owners(&two, Some(&one)), ana, "no other account, and no other chat");
        assert_eq!(owners(&one, Some(&two)), ana, "one that is gone is gone at once");
        assert!(owners(&one, Some(&none)).is_empty() && owners(&one, None).is_empty());
        assert!(effective(&one, Some(&approve(&none)), &BTreeMap::new()).difference.is_some_and(|(_, lines)| lines.iter().any(|l| l.contains("owners") && l.contains("chat: 1"))));
        assert!(!parts(&none, &BTreeMap::new()).iter().any(|p| p.fields.iter().any(|f| f.starts_with("owners"))), "an approval from before stays");
    }

    #[test]
    fn what_a_chat_may_counts_only_after_the_approval() {
        let with = |may: &str| file(&format!("name: Todo bot\nowners: {{ chat: [{{ id: \"1\", may: [{may}] }}] }}\n"));
        let (pause, both) = (with("pause"), with("pause, resume"));
        let now = |live: &EngineFile, approved: &EngineFile| effective(live, Some(&approve(approved)), &BTreeMap::new()).file.more.may;
        assert_eq!((now(&both, &pause), now(&both, &both), now(&pause, &both)), (pause.more.may.clone(), both.more.may.clone(), pause.more.may.clone()));
        assert!(now(&file("name: Todo bot\nowners: { chat: [\"1\"] }\n"), &both).is_empty());
        assert!(effective(&both, Some(&approve(&pause)), &BTreeMap::new()).difference.is_some_and(|(_, lines)| lines.iter().any(|l| l.contains("chat_may"))));
    }

    #[test]
    fn a_message_goes_out_only_as_it_was_approved() {
        let with = |about: &str, script: &str| file(&format!("name: Todo bot\nmessages:\n  - {{ id: phone, about: [{about}], program: [python, {script}] }}\nbrief: {{ send: [phone] }}\n"));
        let old = with("question", "tools/a.py");
        let now = |live: &EngineFile| effective(live, Some(&approve(&old)), &BTreeMap::new());
        let more = now(&with("question, done", "tools/b.py"));
        assert_eq!(more.file.more.messages, old.more.messages);
        assert!(more.difference.is_some_and(|(_, lines)| lines.iter().any(|l| l.contains("message phone"))));
        assert!(now(&with("done", "tools/a.py")).file.more.messages[0].about.is_empty());
        assert!(effective(&old, Some(&approve(&file("name: Todo bot\n"))), &BTreeMap::new()).file.more.messages.is_empty());
    }

    #[test]
    fn features_without_a_question_count_only_after_the_approval() {
        let (ask, round) = (file("name: Todo bot\n"), file("name: Todo bot\nfeatures: round\n"));
        let is = |live: &EngineFile, approved: &EngineFile| effective(live, Some(&approve(approved)), &BTreeMap::new()).file.more.features_round;
        assert_eq!([is(&round, &round), is(&round, &ask), is(&ask, &round)], [true, false, false]);
        assert!(effective(&round, Some(&approve(&ask)), &BTreeMap::new()).difference.is_some_and(|(_, lines)| lines.iter().any(|l| l.contains("new_features"))));
    }

    #[test]
    fn a_variable_of_each_run_counts_only_after_the_approval_and_so_does_its_end() {
        let (without, with) = (file("name: Todo bot\n"), file("name: Todo bot\nenv: { LANG: C }\n"));
        let none = BTreeMap::new();
        assert!(difference(&parts(&without, &none), &parts(&with, &none)).iter().any(|line| line.contains("LANG")));
        for (old, live) in [(&without, &with), (&with, &without)] {
            let now = effective(live, Some(&approve(old)), &none);
            assert!(now.file.more.env == old.more.env && now.difference.is_some());
        }
    }

    #[test]
    fn a_shared_folder_counts_only_after_the_approval() {
        let with = |folders: &str| file(&format!("name: Todo bot\n{folders}"));
        let (none, one) = (with(""), with("folders: [{ path: ., shared: true }]\n"));
        let shared = |live: &EngineFile, approved: &EngineFile| effective(live, Some(&approve(approved)), &BTreeMap::new()).file.more.shared;
        assert_eq!(shared(&one, &one), ["."]);
        assert!(shared(&one, &none).is_empty() && shared(&none, &one).is_empty());
        assert!(effective(&one, Some(&approve(&none)), &BTreeMap::new()).difference.is_some_and(|(_, lines)| lines.iter().any(|l| l.contains("shared_folders"))));
    }

    #[test]
    fn accepting_at_once_counts_only_after_the_approval_and_says_what_it_permits() {
        let with = |owners: &str| file(&format!("name: Todo bot\n{owners}"));
        let (plain, one) = (with("owners: { chat: [\"1\"] }\n"), with("owners: { chat: [{ id: \"1\", accept: at-once }] }\n"));
        let two = with("owners: { chat: [{ id: \"1\", accept: at-once }, { id: \"2\", accept: at-once }] }\nrules: [NEW.md]\n");
        let at_once = |live: &EngineFile, approved: Option<&EngineFile>| effective(live, approved.map(approve).as_ref(), &BTreeMap::new()).file.more.at_once;
        let ana = BTreeMap::from([("chat".to_owned(), vec!["1".to_owned()])]);
        assert_eq!(at_once(&one, Some(&one)), ana);
        assert_eq!(at_once(&two, Some(&one)), ana, "a change that nobody approved: the approved version counts");
        assert!(at_once(&one, Some(&plain)).is_empty() && at_once(&one, None).is_empty());
        assert!(at_once(&plain, Some(&one)).is_empty(), "one that is gone is gone at once");
        let lines = effective(&one, Some(&approve(&plain)), &BTreeMap::new()).difference.unwrap().1;
        let said = |line: &str| line.contains("still ask you") && line.contains("can pretend to be this account");
        assert!(lines.iter().any(|l| l.contains("chat: 1")) && lines.iter().any(|l| said(l)), "{lines:?}");
        let whole = |file: &EngineFile| parts(file, &BTreeMap::new()).iter().map(readable).collect::<Vec<_>>();
        assert!(whole(&one).iter().any(|l| said(l)) && !whole(&plain).iter().any(|l| l.contains(AT_ONCE)), "an approval from before stays");
        assert!(at_once_words(&plain).is_empty() && at_once_words(&one).iter().all(|l| said(l) && l.contains("account 1 in the chat chat")));
    }

    #[test]
    fn parts_cannot_run_together() {
        let with = |args: &[&str]| {
            let mut f = file(FULL);
            f.base.agents.get_mut("writer").unwrap().args = args.iter().map(|a| (*a).to_owned()).collect();
            print(&f)
        };
        let all = [with(&["a b"]), with(&["a", "b"]), with(&["a, b"]), with(&["\"a", "b\""]), with(&["", "a", "b"])];
        assert_eq!(all.iter().collect::<BTreeSet<_>>().len(), all.len());
    }

    #[test]
    fn a_new_approval_keeps_the_standing_approvals() {
        let mut old = approve(&file(FULL));
        old.standing.push(Standing { id: "s1".into(), ..Standing::default() });
        let next = old.renew(&file(BOT), &BTreeMap::new(), "you", 5);
        assert_eq!((next.standing.len(), next.fingerprint == print(&file(BOT)), next.at_ms), (1, true, 5));
    }

    /// What runs when the group's folder has these files now.
    fn runs(live: &EngineFile, approval: &Approval, hashes: &BTreeMap<String, String>) -> Effective {
        effective(live, Some(approval), hashes)
    }

    #[test]
    fn a_command_that_the_file_does_not_name_any_more_is_compared_too() {
        // Taken out of the live file: the approved one goes on, if it is the same.
        let text = "name: Todo bot\nagents: { w: { program: claude } }\nstages:\n  - { id: build, agent: w, check: { program: [python, tools/check.py] } }\nresources:\n  - { id: screen, name: Screen, ready: { program: [python, tools/ready.py] } }\nbudget: { programs: { claude: { meter: { program: [python, tools/meter.py] } } } }\nloops:\n  - { id: links, kind: watcher, why: W, every: 1h, run: { program: [python, tools/loop.py] } }\n";
        let old = file(text);
        let names = ["check", "ready", "meter", "loop"].map(|n| format!("tools/{n}.py"));
        let good: BTreeMap<String, String> = names.iter().map(|n| (n.clone(), "aa".to_owned())).collect();
        let approval = approve_with(&old, &good);
        let mut live = old.clone();
        live.more.stages.get_mut("build").unwrap().check = None;
        live.more.resources.get_mut("screen").unwrap().ready = None;
        live.more.budget.get_mut("claude").unwrap().meter = None;
        live.base.loops[0].run = LoopRun::Program(vec!["other".into()]);
        let all = |file: &EngineFile| commands(file).into_iter().filter(|(what, ..)| !what.starts_with("agent ")).count();
        assert_eq!(all(&runs(&live, &approval, &good).file), 4, "the approved ones go on");
        for name in &names {
            let mut bad = good.clone();
            bad.insert(name.clone(), "bb".into());
            let now = runs(&live, &approval, &bad);
            assert_eq!(all(&now.file), 3, "{name}: {:?}", now.waits);
            assert!(now.waits.iter().any(|w| w.contains(&format!("{name} changed"))), "{:?}", now.waits);
        }
    }

    #[test]
    fn every_alert_that_runs_has_its_own_approved_part() {
        let text = "name: Todo bot\nagents: { w: { program: claude } }\nalerts:\n  - { kinds: [wrong], program: [python, tools/ring.py] }\n";
        let old = file(text);
        let approval = approve_with(&old, &hashes("tools/ring.py", "aa"));
        let mut live = old.clone();
        let mut second = live.more.alerts[0].clone();
        second.repeat_ms += 1;
        live.more.alerts.push(second);
        assert_eq!(runs(&live, &approval, &hashes("tools/ring.py", "aa")).file.more.alerts.len(), 2, "the approved program");
        let now = runs(&live, &approval, &hashes("tools/ring.py", "bb"));
        assert!(now.file.more.alerts.is_empty(), "{:?}", now.file.more.alerts);
        // An approval whose list of parts lost one gives no power.
        let mut cut = approve(&old);
        cut.parts.retain(|p| p.what != "alert 1");
        assert!(runs(&old, &cut, &BTreeMap::new()).file.more.alerts.is_empty());
    }

    #[test]
    fn a_script_behind_the_folder_word_is_compared() {
        for script in ["{folder}/tools/check.py", "--file={folder}/tools/check.py", "python {folder}/tools/check.py", "{folder}\\\\tools\\\\check.py"] {
            let bot = file(&BOT.replace("tools/check.py", &format!("\"{script}\"")));
            assert!(named_files(&bot).contains(&"tools/check.py".to_owned()), "{script}: {:?}", named_files(&bot));
            let approval = approve_with(&bot, &hashes("tools/check.py", "aa"));
            let now = runs(&bot, &approval, &hashes("tools/check.py", "bb"));
            assert_eq!(now.file.base.loops.len(), 1, "{script}");
        }
    }
}
