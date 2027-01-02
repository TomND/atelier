//! `factory.yaml` → [`EngineFile`], with a line for everything that is wrong.
//!
//! An unknown key is a warning. A wrong value is an error, and a file with an
//! error is not used (the last good version stays). A mistake inside one loop
//! breaks that loop only.

use std::collections::{BTreeMap, BTreeSet};

use crate::bus::{parse_duration, parse_hhmm};
use crate::works::{AgentSpec, BriefSpec, BrokenLoop, BudgetMode, BudgetSpec, Control, ControlDoes, FactoryFile, Finding, FindingLevel, Guards, Labels, Limits, LoopKind, LoopRun, LoopSpec, StageSpec, TileSpec};

use super::spec::*;
use super::yaml::{self, Node, Value, error, warning};
use super::{HOUR, LOOP_LIMIT_MS, MIN, PLANNER_LIMIT_MS, QUIET_MS, RUN_LIMIT_MS, SECOND, cut};

pub const MAX_BYTES: usize = 256 * 1024;
pub const MAX_LOOPS: usize = 199;
pub const MAX_STAGES: usize = 29;
pub const MAX_COMMANDS: usize = 20;
/// How long a small program (a check, a meter, an alert) may take when the file does not say it.
const SMALL_LIMIT_MS: u64 = 30 * SECOND;

/// What came of reading a file: `file` is `None` when a finding is an error.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Parsed {
    pub file: Option<EngineFile>,
    pub findings: Vec<Finding>,
}

/// A path that stays in the group's folder, with `/`.
pub fn inside(path: &str) -> Result<String, String> {
    let clean = path.trim().replace('\\', "/");
    let bad = |why: &str| Err(format!("`{}` {why}", cut(path, 80)));
    if clean.is_empty() {
        return Err("a path is empty".into());
    }
    if clean.starts_with('/') || clean.contains(':') {
        return bad("must be a path in the group's folder");
    }
    if clean.chars().any(char::is_control) {
        return bad("has a control character");
    }
    // Windows drops dots and spaces at the end of a name: `.. ` would be `..`.
    if clean.split('/').any(|part| part.len() > 1 && part.trim_end_matches(['.', ' ']).is_empty()) {
        return bad("goes out of the group's folder");
    }
    Ok(clean)
}

fn is_id(text: &str) -> bool {
    !text.is_empty() && text.len() <= 40 && text.starts_with(|c: char| c.is_ascii_alphanumeric()) && text.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Keys that belong to the owner's window, not to a file.
fn is_power(key: &str) -> bool {
    matches!(key, "standing" | "approved" | "freedom" | "money")
}

/// A block whose known keys are taken out one after the other.
struct Block {
    line: u32,
    entries: Vec<(String, u32, Node)>,
}

impl Block {
    fn take(&mut self, key: &str) -> Option<Node> {
        let at = self.entries.iter().position(|(k, ..)| k == key)?;
        Some(self.entries.remove(at).2).filter(|n| n.value != Value::Null)
    }

    /// The line of a key that is there and says nothing.
    fn empty(&self, key: &str) -> Option<u32> {
        let says = |n: &Node| match &n.value {
            Value::Null => false,
            Value::Scalar { text, .. } => !text.trim().is_empty(),
            _ => true,
        };
        self.entries.iter().find(|(k, _, n)| k == key && !says(n)).map(|(_, line, _)| *line)
    }
}

#[derive(Default)]
struct Reader {
    findings: Vec<Finding>,
}

impl Reader {
    fn error(&mut self, line: u32, text: impl Into<String>) {
        self.findings.push(error(line, text));
    }

    fn block(&mut self, node: Option<Node>, what: &str) -> Block {
        match node {
            None => Block { line: 1, entries: Vec::new() },
            Some(Node { line, value: Value::Map(entries) }) => Block { line, entries },
            Some(node) => {
                self.error(node.line, format!("{what} must be a block of keys"));
                Block { line: node.line, entries: Vec::new() }
            }
        }
    }

    fn list(&mut self, block: &mut Block, key: &str) -> Vec<Node> {
        match block.take(key) {
            None => Vec::new(),
            Some(Node { value: Value::List(items), .. }) => items,
            Some(node) => {
                self.error(node.line, format!("`{key}` must be a list"));
                Vec::new()
            }
        }
    }

    fn scalar(&mut self, node: Node, key: &str) -> Option<(u32, String)> {
        match node.value {
            Value::Scalar { text, .. } => Some((node.line, text)),
            _ => {
                self.error(node.line, format!("`{key}` must be a text"));
                None
            }
        }
    }

    /// A text that is not empty, and its line.
    fn text_at(&mut self, block: &mut Block, key: &str) -> Option<(u32, String)> {
        let node = block.take(key)?;
        self.scalar(node, key).filter(|(_, t)| !t.trim().is_empty())
    }

    fn text(&mut self, block: &mut Block, key: &str) -> Option<String> {
        self.text_at(block, key).map(|(_, t)| t)
    }

    fn texts_at(&mut self, block: &mut Block, key: &str) -> Vec<(u32, String)> {
        self.list(block, key).into_iter().filter_map(|n| self.scalar(n, key)).collect()
    }

    fn texts(&mut self, block: &mut Block, key: &str) -> Vec<String> {
        self.texts_at(block, key).into_iter().map(|(_, t)| t).collect()
    }

    /// Like `text_at`, for a value that somebody relies on (a limit, a guard):
    /// without a value it would be gone, and nobody would know it.
    fn value_at(&mut self, block: &mut Block, key: &str) -> Option<(u32, String)> {
        self.not_empty(block, key);
        self.text_at(block, key)
    }

    fn not_empty(&mut self, block: &Block, key: &str) {
        if let Some(line) = block.empty(key) {
            self.error(line, format!("`{key}` has no value: write one, or take the line away"));
        }
    }

    fn number(&mut self, block: &mut Block, key: &str, low: f64, high: f64) -> Option<f64> {
        let (line, text) = self.value_at(block, key)?;
        match text.trim().parse::<f64>() {
            Ok(n) if n.is_finite() && (low..=high).contains(&n) => Some(n),
            _ => {
                self.error(line, format!("`{key}` must be a number from {low} to {high}, not `{}`", cut(&text, 40)));
                None
            }
        }
    }

    fn count(&mut self, block: &mut Block, key: &str, low: u32, high: u32) -> Option<u32> {
        let (line, text) = self.value_at(block, key)?;
        match text.trim().parse::<u32>() {
            Ok(n) if (low..=high).contains(&n) => Some(n),
            _ => {
                self.error(line, format!("`{key}` must be a whole number from {low} to {high}, not `{}`", cut(&text, 40)));
                None
            }
        }
    }

    /// `30m`, `2h`, `1d`, at most a year.
    fn time(&mut self, block: &mut Block, key: &str) -> Option<u64> {
        let (line, text) = self.value_at(block, key)?;
        // Nine digits at most: a longer number would not fit.
        match Some(text.trim()).filter(|t| t.len() <= 12).and_then(parse_duration) {
            Some(ms) if (SECOND..=366 * super::DAY).contains(&ms) => Some(ms),
            _ => {
                self.error(line, format!("`{key}` must be a time like 45s, 30m, 2h or 1d, not `{}`", cut(&text, 40)));
                None
            }
        }
    }

    fn flag(&mut self, block: &mut Block, key: &str) -> bool {
        let Some((line, text)) = self.value_at(block, key) else { return false };
        match text.as_str() {
            "true" | "True" => true,
            "false" | "False" => false,
            _ => {
                self.error(line, format!("`{key}` must be true or false, not `{}`", cut(&text, 40)));
                false
            }
        }
    }

    /// A path in the group's folder.
    fn path(&mut self, block: &mut Block, key: &str) -> Option<String> {
        let (line, text) = self.text_at(block, key)?;
        inside(&text).map_err(|why| self.error(line, why)).ok()
    }

    fn word<T: serde::de::DeserializeOwned + Default + PartialEq>(&mut self, line: u32, key: &str, text: &str, known: &str) -> Option<T> {
        match serde_json::from_value::<T>(serde_json::Value::String(text.to_owned())) {
            Ok(word) => Some(word),
            Err(_) => {
                self.error(line, format!("`{key}` must be one of {known}, not `{}`", cut(text, 40)));
                None
            }
        }
    }

    fn id(&mut self, block: &mut Block, seen: &mut BTreeSet<String>) -> Option<String> {
        let Some((line, id)) = self.text_at(block, "id") else {
            self.error(block.line, "`id` is missing");
            return None;
        };
        if !is_id(&id) {
            self.error(line, format!("the id `{}` must have only letters, digits and `-`, at most 40", cut(&id, 60)));
            return None;
        }
        if !seen.insert(id.clone()) {
            self.error(line, format!("the id `{id}` is here two times"));
            return None;
        }
        Some(id)
    }

    fn command(&mut self, node: Node, key: &str) -> Option<Vec<String>> {
        let line = node.line;
        let parts: Vec<String> = match node.value {
            Value::List(items) => items.into_iter().filter_map(|n| self.scalar(n, key)).map(|(_, t)| t).collect(),
            Value::Scalar { text, .. } => vec![text],
            _ => Vec::new(),
        };
        if parts.first().is_none_or(|p| p.trim().is_empty()) {
            self.error(line, format!("`{key}` must be a list: the program and its arguments"));
            return None;
        }
        Some(parts)
    }

    /// `{ program: [exe, arg], limit: 1m }`.
    fn program(&mut self, node: Option<Node>, what: &str) -> Option<Program> {
        let node = node?;
        let mut block = self.block(Some(node), what);
        let limit_ms = self.time(&mut block, "limit").unwrap_or(SMALL_LIMIT_MS);
        let program = match block.take("program") {
            Some(node) => self.command(node, "program"),
            None => {
                self.error(block.line, format!("{what} has no `program`"));
                None
            }
        };
        self.end(block, what);
        program.map(|program| Program { program, limit_ms })
    }

    /// What nobody took: a warning, or an error for power that no file can give.
    fn end(&mut self, block: Block, what: &str) {
        for (key, line, _) in block.entries {
            if is_power(&key) {
                self.error(line, format!("`{key}` is not for this file: only the owner's window can give it"));
            } else {
                self.findings.push(warning(line, format!("`{}` is not known in {what}", cut(&key, 60))));
            }
        }
    }

    /// Whether `name` is one of `known`.
    fn exists<'a>(&mut self, line: u32, what: &str, name: &str, mut known: impl Iterator<Item = &'a String>) -> bool {
        let there = known.any(|k| k == name);
        if !there {
            self.error(line, format!("there is no {what} `{}`", cut(name, 60)));
        }
        there
    }

    fn one_of(&mut self, line: u32, key: &str, value: &str, list: &[String], agent: &str) {
        if !list.iter().any(|v| v == value) {
            self.error(line, format!("`{key}`: `{}` is not in `{key}s` of the agent `{agent}`", cut(value, 60)));
        }
    }
}

fn is_local_time(text: &str) -> bool {
    super::when::parse_local(text).is_some()
}

/// Reads the whole file.
pub fn parse(text: &str) -> Parsed {
    let refuse = |finding: Finding| Parsed { file: None, findings: vec![finding] };
    if text.len() > MAX_BYTES {
        return refuse(error(1, format!("the file is larger than {} KiB", MAX_BYTES / 1024)));
    }
    let root = match yaml::parse(text.strip_prefix('\u{feff}').unwrap_or(text)) {
        Ok(node) => node,
        Err(finding) => return refuse(finding),
    };
    if !matches!(root.value, Value::Map(_)) {
        return refuse(error(root.line, "a factory's file is a block of keys and needs `name`"));
    }
    let mut r = Reader::default();
    let mut top = r.block(Some(root), "the file");
    for key in ["guards", "limits", "budget", "never_stop", "env", "emergency", "live", "keep", "helpers", "fast", "mix"] {
        r.not_empty(&top, key);
    }
    for (key, most) in [("loops", MAX_LOOPS), ("stages", MAX_STAGES), ("agents", 100), ("resources", 100), ("pools", 100), ("tiles", 100), ("controls", 100), ("alerts", 100), ("helpers", 100)] {
        if let Some((_, line, node)) = top.entries.iter().find(|(k, ..)| k == key) {
            let n = match &node.value {
                Value::List(items) => items.len(),
                Value::Map(entries) => entries.len(),
                _ => 0,
            };
            if n > most {
                return refuse(error(*line, format!("{n} {key}: at most {most}")));
            }
        }
    }
    let file = read(&mut r, &mut top);
    r.end(top, "the file");
    r.findings.sort_by_key(|f| f.line);
    let good = !r.findings.iter().any(|f| f.level == FindingLevel::Error);
    Parsed { file: good.then_some(file), findings: r.findings }
}

/// The `env` of a block: no secret, and nothing that is Atelier's.
fn env(r: &mut Reader, block: &mut Block) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let node = block.take("env");
    for (name, line, node) in r.block(node, "`env`").entries {
        let Some((_, value)) = r.scalar(node, "env") else { continue };
        let upper = name.to_ascii_uppercase();
        // `GIT_CONFIG_KEY_0` is the name of a setting of git.
        let of_git = upper.strip_prefix("GIT_CONFIG_KEY_").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
        if !of_git && ["KEY", "TOKEN", "SECRET", "PASSWORD"].iter().any(|s| upper.contains(s)) {
            r.error(line, format!("`{}` looks like a secret: use `secrets` with its name in the store", cut(&name, 60)));
        } else if upper.starts_with("ATELIER_") {
            r.error(line, format!("`{}` belongs to Atelier", cut(&name, 60)));
        } else {
            found.insert(name, value);
        }
    }
    found
}

#[test]
fn chat_uses_declaration_order_unless_named() {
    let yaml = "name: Digest\nagents:\n  writer: {program: claude}\n  editor: {program: copilot}\n";
    assert_eq!(parse(yaml).file.unwrap().base.chat, "writer");
    assert!(!parse(yaml).file.unwrap().more.lead_brief);
    assert!(parse(&format!("{yaml}brief: {{ lead: true }}\n")).file.unwrap().more.lead_brief);
    assert_eq!(parse(&format!("{yaml}chat: editor\n")).file.unwrap().base.chat, "editor");
    assert!(parse(&format!("{yaml}chat: unknown\n")).file.is_none());
}

#[test]
fn page_sections_are_versioned_and_local() {
    let file = |s: &str| parse(&format!("name: Weekly digest\npage:\n  {s}\n"));
    let parsed = file("version: 1\n  working: [runs, summary]\n  labels: {runs: Writing}\n  panels: [{id: summary, title: Summary, template: panels/summary.html}]\n  views: [{id: edit, title: Edit, sections: [summary, requests]}]");
    let layout = parsed.file.unwrap().base.page;
    assert_eq!(layout.labels["runs"], "Writing");
    assert_eq!(layout.views[0].sections, ["summary", "requests"]);
    assert!(layout.order("").contains(&"needs"));
    for bad in ["working: [runs, runs]", "working: [bad]", "theme: ../outside.css", "panels: [{id: needs, template: a.html}]", "labels: {needs: Clear}"] {
        assert!(file(&format!("version: 1\n  {bad}")).file.is_none(), "{bad}");
    }
    let future = file("version: 2\n  working: [future]");
    assert!(!future.findings.is_empty() && future.file.unwrap().base.page == Default::default());
}

fn layout(r: &mut Reader, node: Node) -> crate::works::layout::Layout {
    use crate::works::layout::{Layout, Panel, SECTIONS, ViewSpec};
    let mut block = r.block(Some(node), "page");
    if r.count(&mut block, "version", 1, u32::MAX) != Some(1) {
        r.findings.push(warning(block.line, "Unknown page version: using the default layout. Set page.version to 1."));
        return Layout::default();
    }
    let mut page = Layout { version: 1, working: r.texts(&mut block, "working"), theme: r.path(&mut block, "theme").unwrap_or_default(), ..Default::default() };
    let mut ids: BTreeSet<String> = SECTIONS.map(String::from).into();
    for (key, line, value) in r.block(block.take("labels"), "page.labels").entries {
        if !ids.contains(&key) || key == "needs" {
            r.error(line, "Unknown or protected section label");
        } else if let Some((_, label)) = r.scalar(value, "label") {
            page.labels.insert(key, cut(&label, 40));
        }
    }
    for node in r.list(&mut block, "panels") {
        let mut p = r.block(Some(node), "panel");
        let Some(id) = r.id(&mut p, &mut ids) else { continue };
        let title = cut(&r.text(&mut p, "title").unwrap_or_else(|| id.clone()), 60);
        let Some(template) = r.path(&mut p, "template") else { r.error(p.line, "panel needs a template"); continue };
        page.panels.push(Panel { id, title, template, ..Default::default() });
        r.end(p, "panel");
    }
    let mut views = BTreeSet::new();
    for node in r.list(&mut block, "views") {
        let mut v = r.block(Some(node), "view");
        let Some(id) = r.id(&mut v, &mut views) else { continue };
        let title = cut(&r.text(&mut v, "title").unwrap_or_else(|| id.clone()), 60);
        page.views.push(ViewSpec { id, title, sections: r.texts(&mut v, "sections") });
        r.end(v, "view");
    }
    if page.panels.len() > 8 || page.views.len() > 8 { r.error(block.line, "At most eight panels and eight views"); }
    for sections in std::iter::once(&page.working).chain(page.views.iter().map(|v| &v.sections)) {
        let mut seen = BTreeSet::new();
        for key in sections {
            if !ids.contains(key) || !seen.insert(key) { r.error(block.line, format!("Unknown or repeated section: {}", cut(key, 40))); }
        }
    }
    r.end(block, "page");
    page
}

fn read(r: &mut Reader, top: &mut Block) -> EngineFile {
    let mut base = FactoryFile { labels: Labels { round: "Review".into(), ready: "Ready for you".into() }, ..FactoryFile::default() };
    let mut more = EngineSpec::default();
    if let Some(node) = top.take("page") { base.page = layout(r, node); }
    match r.text(top, "name") {
        Some(name) => base.name = cut(&name, 80),
        None => r.error(top.line, "`name` is missing"),
    }
    let node = top.take("labels");
    let mut labels = r.block(node, "`labels`");
    if let Some(round) = r.text(&mut labels, "round") {
        base.labels.round = cut(&round, 40);
    }
    if let Some(ready) = r.text(&mut labels, "ready") {
        base.labels.ready = cut(&ready, 40);
    }
    r.end(labels, "`labels`");
    base.board = r.text(top, "board");
    for (line, rule) in r.texts_at(top, "rules") {
        match inside(&rule) {
            Ok(rule) => base.rules.push(rule),
            Err(why) => r.error(line, why),
        }
    }
    folders(r, top, &mut more);
    more.never_stop = r.texts(top, "never_stop");
    more.env = env(r, top);
    owners(r, top, &mut more);
    for (line, right) in r.texts_at(top, "may") {
        let tool = right.strip_prefix("run-").is_some_and(|s| !s.is_empty() && s.len() <= 48 && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'));
        if !tool && !matches!(right.as_str(), "push-branches" | "open-prs" | "merge-prs" | "post-devlog") {
            r.error(line, "`may` takes push-branches, open-prs, merge-prs, run-TOOL or post-devlog");
        } else if !more.rights.contains(&right) {
            more.rights.push(right);
        }
    }

    let first_agent = agents(r, top, &mut base, &mut more);
    if let Some((line, name)) = r.text_at(top, "chat") {
        if !base.agents.contains_key(&name) { r.error(line, "`chat` must name an agent in this factory"); }
        base.chat = name;
    } else {
        base.chat = first_agent.clone().unwrap_or_default();
    }
    planner(r, top, &base, &mut more, first_agent.as_deref());
    let loop_ids: Vec<String> = match top.entries.iter().find(|(k, ..)| k == "loops") {
        Some((_, _, Node { value: Value::List(items), .. })) => items.iter().filter_map(|n| if let Value::Map(e) = &n.value { e.iter().find(|(k, ..)| k == "id") } else { None }).filter_map(|(_, _, n)| if let Value::Scalar { text, .. } = &n.value { Some(text.clone()) } else { None }).collect(),
        _ => Vec::new(),
    };
    resources(r, top, &mut more, &loop_ids);
    let watched = top.entries.iter().any(|(k, _, n)| k == "status" && n.value != Value::Null);
    let work_line = top.entries.iter().find(|(k, ..)| k == "stages" || k == "loops").map(|(_, line, _)| *line);
    stages(r, top, &mut base, &mut more);
    if base.stages.is_empty() && !watched && let Some(agent) = &first_agent {
        base.stages.push(StageSpec { id: "work".into(), name: "Work".into(), agent: agent.clone(), limit: 1, checks: None, quiet_ms: QUIET_MS });
        more.stages.insert("work".into(), StageMore { limit_ms: RUN_LIMIT_MS, ..StageMore::default() });
    }
    let stage_ids: Vec<String> = base.stages.iter().map(|s| s.id.clone()).collect();
    let node = top.take("roles");
    for (kind, line, node) in r.block(node, "`roles`").entries {
        if let Some((_, stage)) = r.scalar(node, "roles")
            && r.exists(line, "stage", &stage, stage_ids.iter())
        {
            more.roles.insert(kind, stage);
        }
    }
    pools(r, top, &mut more, &stage_ids);
    guards(r, top, &mut base, &mut more, &stage_ids, &loop_ids);
    more.care_places = r.count(top, "care_places", 0, 3).unwrap_or(1);
    budget(r, top, &mut base, &mut more);

    let node = top.take("live");
    let mut live = r.block(node, "`live`");
    more.live = LiveSpec { for_ms: r.time(&mut live, "for").unwrap_or(45 * MIN), extra: r.count(&mut live, "extra", 0, 8).unwrap_or(1) };
    r.end(live, "`live`");
    fast(r, top, &base, &mut more);
    mix(r, top, &mut more);
    r.not_empty(top, "checklist");
    more.checklist = r.path(top, "checklist");

    if let Some((line, word)) = r.text_at(top, "features") {
        more.features_round = word == "round";
        if !matches!(word.as_str(), "ask" | "round") {
            r.error(line, format!("`features` must be ask or round, not `{}`", cut(&word, 40)));
        }
    }

    let mut keep = r.block(top.take("keep"), "`keep`");
    let d = KeepSpec::default();
    more.keep = KeepSpec {
        runs_ms: r.time(&mut keep, "runs").unwrap_or(d.runs_ms),
        failed_ms: r.time(&mut keep, "failed").unwrap_or(d.failed_ms),
        records_ms: r.time(&mut keep, "records").unwrap_or(d.records_ms),
        size_gb: r.count(&mut keep, "size_gb", 1, 1_000_000).unwrap_or(d.size_gb),
    };
    r.end(keep, "`keep`");

    let node = top.take("limits");
    let mut limits = r.block(node, "`limits`");
    let d = Limits::default();
    base.limits = Limits {
        goals: r.count(&mut limits, "goals", 1, 100).unwrap_or(d.goals),
        archive_days: r.count(&mut limits, "archive_days", 1, 3_650).unwrap_or(d.archive_days),
        findings_share: r.number(&mut limits, "findings_share", 0.0, 1.0).map_or(d.findings_share, |n| n as f32),
        tries: r.count(&mut limits, "tries", 1, 20).unwrap_or(d.tries),
    };
    let d = MoreLimits::default();
    more.limits = MoreLimits { long_wait_ms: r.time(&mut limits, "long_wait").unwrap_or(d.long_wait_ms), storm: r.count(&mut limits, "storm", 2, 100).unwrap_or(d.storm), put_back: r.count(&mut limits, "put_back", 1, 100), waiting_checks: r.count(&mut limits, "waiting_checks", 1, 1_000) };
    let d = StartLimits::default();
    more.starts = StartLimits {
        per_hour: r.count(&mut limits, "starts_per_hour", 1, MAX_STARTS.per_hour).unwrap_or(d.per_hour),
        per_day: r.count(&mut limits, "starts_per_day", 1, MAX_STARTS.per_day).unwrap_or(d.per_day),
    };
    r.end(limits, "`limits`");

    let node = top.take("brief");
    let brief_line = node.as_ref().map_or(1, |node| node.line);
    let mut brief = r.block(node, "`brief`");
    more.lead_brief = r.flag(&mut brief, "lead");
    let d = BriefSpec::default();
    let at_minutes = r.text_at(&mut brief, "at").map_or(d.at_minutes, |(line, at)| {
        parse_hhmm(&at).unwrap_or_else(|| {
            r.error(line, format!("`at` must be a time like \"08:00\", not `{}`", cut(&at, 40)));
            d.at_minutes
        })
    });
    base.brief = BriefSpec { at_minutes, words: r.count(&mut brief, "words", 20, 2_000).unwrap_or(d.words), send: r.texts(&mut brief, "send") };
    r.end(brief, "`brief`");

    alerts(r, top, &mut more);
    messages(r, top, &mut more);
    for to in &base.brief.send {
        if !more.messages.iter().any(|message| message.id == *to) {
            r.error(brief_line, format!("`send`: there is no `{}` in `messages`", cut(to, 40)));
        }
    }
    helpers(r, top, &mut more);
    let node = top.take("emergency");
    more.emergency = r.program(node, "`emergency`").map(|p| Program { limit_ms: p.limit_ms.min(30 * SECOND), ..p });

    loops(r, top, &mut base, &mut more, &loop_ids);
    for node in r.list(top, "tiles") {
        let mut tile = r.block(Some(node), "a tile");
        let spec = TileSpec { kind: r.text(&mut tile, "type").unwrap_or_default(), title: r.text(&mut tile, "title").unwrap_or_default(), data: r.path(&mut tile, "data").unwrap_or_default(), view: r.text(&mut tile, "view").unwrap_or_default() };
        if spec.kind.is_empty() {
            r.error(tile.line, "a tile needs `type`");
        }
        r.end(tile, "a tile");
        base.tiles.push(spec);
    }
    base.status = r.path(top, "status");
    let mut seen = BTreeSet::new();
    for node in r.list(top, "controls") {
        let mut block = r.block(Some(node), "a control");
        let id = r.id(&mut block, &mut seen);
        let does = r.text_at(&mut block, "does").and_then(|(line, does)| r.word::<ControlDoes>(line, "does", &does, "create, delete").filter(|d| known(r, line, "does", *d, ControlDoes::Unknown, "create, delete")));
        let (name, path) = (r.text(&mut block, "name"), r.path(&mut block, "file"));
        match (id, does, path) {
            (Some(id), Some(does), Some(file)) => base.controls.push(Control { name: name.unwrap_or_else(|| id.clone()), id, file, does }),
            _ => r.error(block.line, "a control needs `id`, `file` and `does`"),
        }
        r.end(block, "a control");
    }
    if watched && let Some(line) = work_line {
        r.findings.push(warning(line, "another program runs this factory (`status`): its stages and loops here do nothing"));
    }
    EngineFile { base, more }
}

/// An error when a word of a file is not known (these enums read any word).
fn known<T: PartialEq>(r: &mut Reader, line: u32, key: &str, value: T, unknown: T, words: &str) -> bool {
    let there = value != unknown;
    if !there {
        r.error(line, format!("`{key}` must be one of {words}"));
    }
    there
}

/// The id of the file's first agent.
fn agents(r: &mut Reader, top: &mut Block, base: &mut FactoryFile, more: &mut EngineSpec) -> Option<String> {
    let mut first = None;
    let node = top.take("agents");
    for (id, line, node) in r.block(node, "`agents`").entries {
        if !is_id(&id) {
            r.error(line, format!("the name of the agent `{}` must have only letters, digits and `-`", cut(&id, 60)));
            continue;
        }
        let mut block = r.block(Some(node), "an agent");
        let Some(program) = r.text(&mut block, "program") else {
            r.error(line, format!("the agent `{id}` has no `program`"));
            continue;
        };
        let model = r.text_at(&mut block, "model");
        let mut spec = AgentSpec { program, model: model.as_ref().map(|m| m.1.clone()).unwrap_or_default(), args: r.texts(&mut block, "args"), cwd: ".".into() };
        let mut extra = AgentMore { models: Vec::new(), ..AgentMore::default() };
        for (key, list) in [("models", &mut extra.models), ("efforts", &mut extra.efforts), ("denied", &mut extra.denied)] {
            for (line, name) in r.texts_at(&mut block, key) {
                if name.starts_with('-') || name.chars().any(|c| c.is_control()) || name.trim().is_empty() {
                    r.error(line, format!("`{}` in `{key}` is a name, not an option", cut(&name, 60)));
                } else {
                    list.push(name);
                }
            }
        }
        if let Some((line, model)) = model {
            if model.starts_with('-') {
                r.error(line, format!("`{}` is not the name of a model", cut(&model, 60)));
            } else if extra.models.is_empty() {
                extra.models.push(model);
            } else {
                r.one_of(line, "model", &model, &extra.models, &id);
            }
        }
        if let Some((line, effort)) = r.text_at(&mut block, "effort") {
            r.one_of(line, "effort", &effort, &extra.efforts, &id);
            extra.effort = Some(effort);
        }
        if let Some((line, cwd)) = r.text_at(&mut block, "cwd")
            && let Some(cwd) = folder(r, line, &cwd, &more.folders)
        {
            spec.cwd = cwd;
        }
        for (line, add) in r.texts_at(&mut block, "add_folders") {
            extra.add_folders.extend(folder(r, line, &add, &more.folders));
        }
        extra.env = env(r, &mut block);
        let node = block.take("secrets");
        for (name, _, node) in r.block(node, "`secrets`").entries {
            if let Some((_, value)) = r.scalar(node, "secrets") {
                extra.secrets.insert(name, value);
            }
        }
        if let Some((line, by)) = r.text_at(&mut block, "prompt_by") {
            extra.prompt_by = r.word(line, "prompt_by", &by, "file, stdin").unwrap_or_default();
        }
        if let Some((line, priority)) = r.text_at(&mut block, "priority") {
            extra.priority = r.word(line, "priority", &priority, "low, normal").unwrap_or_default();
        }
        r.end(block, "an agent");
        first.get_or_insert_with(|| id.clone());
        base.agents.insert(id.clone(), spec);
        more.agents.insert(id, extra);
    }
    first
}

/// More folders, and which of them others write in.
fn folders(r: &mut Reader, top: &mut Block, more: &mut EngineSpec) {
    for node in r.list(top, "folders") {
        let (path, shared) = if let Value::Map(_) = &node.value {
            let line = node.line;
            let mut block = r.block(Some(node), "a folder");
            let (path, shared) = (r.text(&mut block, "path"), r.flag(&mut block, "shared"));
            r.end(block, "a folder");
            let Some(path) = path else {
                r.error(line, "a folder needs its `path`");
                continue;
            };
            (path, shared)
        } else {
            let Some((_, path)) = r.scalar(node, "folders") else { continue };
            (path, false)
        };
        if shared {
            more.shared.push(path.clone());
        }
        // The group's own folder is always there.
        if path != "." {
            more.folders.push(path);
        }
    }
}

/// A folder in the group's folder, or an entry of `folders`.
fn folder(r: &mut Reader, line: u32, path: &str, folders: &[String]) -> Option<String> {
    if folders.iter().any(|f| f == path) {
        return Some(path.to_owned());
    }
    match inside(path) {
        Ok(path) => Some(path),
        Err(_) => {
            r.error(line, format!("`{}` is not in the group's folder and not in `folders`", cut(path, 80)));
            None
        }
    }
}

/// `fast: { stage: build, limit: 30m, target: 20m }`.
fn fast(r: &mut Reader, top: &mut Block, base: &FactoryFile, more: &mut EngineSpec) {
    let Some(node) = top.take("fast") else { return };
    let line = node.line;
    let mut block = r.block(Some(node), "`fast`");
    let makes: Vec<&StageSpec> = base.stages.iter().filter(|s| s.checks.is_none() && !s.agent.is_empty()).collect();
    let stage = match r.value_at(&mut block, "stage") {
        Some((line, stage)) if !makes.iter().any(|s| s.id == stage) => {
            r.error(line, format!("`stage` of `fast` must be a stage where an agent makes something, not `{}`", cut(&stage, 40)));
            stage
        }
        Some((_, stage)) => stage,
        None => makes.first().map(|s| s.id.clone()).unwrap_or_default(),
    };
    if stage.is_empty() {
        r.error(line, "`fast` needs a stage");
    }
    more.fast = Some(FastSpec { stage, limit_ms: r.time(&mut block, "limit").unwrap_or(30 * MIN), target_ms: r.time(&mut block, "target").unwrap_or(20 * MIN) });
    r.end(block, "`fast`");
}

/// `commands: [[exe, arg], …]` of a stage. `None`: there is no such key.
fn commands(r: &mut Reader, block: &mut Block) -> Option<Vec<Program>> {
    r.not_empty(block, "commands");
    let node = block.take("commands")?;
    let line = node.line;
    let Value::List(items) = node.value else {
        r.error(line, "`commands` must be a list of commands, each a list: the program and its arguments");
        return Some(Vec::new());
    };
    if items.is_empty() || items.len() > MAX_COMMANDS {
        r.error(line, format!("`commands` must have 1 to {MAX_COMMANDS} commands"));
    }
    Some(items.into_iter().filter_map(|node| r.command(node, "commands")).map(|program| Program { program, limit_ms: 0 }).collect())
}

/// `mix: { repair: 0.3, feature: 0.7 }`: shares of the starts by kind.
fn mix(r: &mut Reader, top: &mut Block, more: &mut EngineSpec) {
    let Some(node) = top.take("mix") else { return };
    let line = node.line;
    let mut block = r.block(Some(node), "`mix`");
    let kinds: Vec<String> = block.entries.iter().map(|(kind, ..)| kind.clone()).collect();
    for kind in kinds {
        if let Some(share) = r.number(&mut block, &kind, 0.0, 1.0) {
            more.mix.insert(kind, share as f32);
        }
    }
    let all: f32 = more.mix.values().sum();
    if all > 1.001 {
        r.error(line, format!("the shares of `mix` are {all:.2} together: at most 1"));
    }
}

fn planner(r: &mut Reader, top: &mut Block, base: &FactoryFile, more: &mut EngineSpec, first: Option<&str>) {
    let mut spec = PlannerSpec::default();
    let mut agent = None;
    match top.take("planner") {
        Some(node @ Node { value: Value::Scalar { .. }, .. }) => agent = r.scalar(node, "planner"),
        node => {
            let mut block = r.block(node, "`planner`");
            agent = r.text_at(&mut block, "agent").or(agent);
            spec.prompt = r.path(&mut block, "prompt");
            spec.every_ms = r.time(&mut block, "every").unwrap_or(2 * HOUR);
            spec.min_gap_ms = r.time(&mut block, "min_gap").unwrap_or(2 * MIN);
            spec.limit_ms = r.time(&mut block, "limit").unwrap_or(PLANNER_LIMIT_MS);
            spec.steps = r.count(&mut block, "steps", 1, 100).unwrap_or(spec.steps);
            r.end(block, "`planner`");
        }
    }
    spec.agent = match agent {
        Some((line, name)) => r.exists(line, "agent", &name, base.agents.keys()).then_some(name),
        None => first.map(str::to_owned),
    };
    more.planner = spec;
}

fn resources(r: &mut Reader, top: &mut Block, more: &mut EngineSpec, loop_ids: &[String]) {
    let mut seen = BTreeSet::new();
    for node in r.list(top, "resources") {
        let mut block = r.block(Some(node), "a resource");
        let Some(id) = r.id(&mut block, &mut seen) else { continue };
        let name = r.text(&mut block, "name").unwrap_or_else(|| id.clone());
        let outside = r.texts(&mut block, "outside");
        let node = block.take("ready");
        let ready = r.program(node, "`ready`");
        let repair = r.text_at(&mut block, "repair").filter(|(line, l)| r.exists(*line, "loop", l, loop_ids.iter())).map(|(_, l)| l);
        r.end(block, "a resource");
        more.resources.insert(id.clone(), ResourceSpec { id, name, outside, ready, repair });
    }
}

/// One limit for several stages.
/// Who the person is in a chat. Only an exact id counts, so anything else is
/// an error and not an entry that never fits.
fn owners(r: &mut Reader, top: &mut Block, more: &mut EngineSpec) {
    const MAY: &str = "pause, resume, live";
    let node = top.take("owners");
    for (chat, line, node) in r.block(node, "`owners`").entries {
        let Value::List(ids) = node.value else {
            r.error(line, "`owners` needs a list of account ids for each chat, like `team-chat: [\"81726354\"]`");
            continue;
        };
        for node in ids {
            let line = node.line;
            let (id, at_once, may) = if let Value::Map(_) = &node.value {
                let mut block = r.block(Some(node), "an owner");
                let (id, accept) = (r.text(&mut block, "id"), r.text_at(&mut block, "accept"));
                let may: Vec<May> = r.texts_at(&mut block, "may").into_iter().filter_map(|(line, word)| r.word::<May>(line, "may", &word, MAY).filter(|one| known(r, line, "may", *one, May::Unknown, MAY))).collect();
                r.end(block, "an owner");
                if let Some((line, word)) = accept.as_ref().filter(|(_, word)| word != "at-once") {
                    r.error(*line, format!("`accept` must be at-once, not `{}`; without it a person accepts each message", cut(word, 40)));
                    continue;
                }
                (id.unwrap_or_default(), accept.is_some(), may)
            } else {
                let Some((_, id)) = r.scalar(node, "owners") else { continue };
                (id, false, Vec::new())
            };
            match crate::todos::account_id(&id) {
                Some(id) => {
                    let chat = chat.trim().to_lowercase();
                    if at_once {
                        more.at_once.entry(chat.clone()).or_default().push(id.clone());
                    }
                    if !may.is_empty() {
                        more.may.entry(chat.clone()).or_default().insert(id.clone(), may);
                    }
                    more.owners.entry(chat).or_default().push(id);
                }
                None => r.error(line, format!("`{}` is no account id: write the id that the chat gives to the account, not the name that it shows", cut(&id, 40))),
            }
        }
    }
}

fn pools(r: &mut Reader, top: &mut Block, more: &mut EngineSpec, stage_ids: &[String]) {
    let mut seen = BTreeSet::new();
    for node in r.list(top, "pools") {
        let mut block = r.block(Some(node), "a pool");
        let Some(id) = r.id(&mut block, &mut seen) else { continue };
        let name = r.text(&mut block, "name").unwrap_or_else(|| id.clone());
        // Without a number, or without stages, it would limit nothing.
        let line = block.line;
        let written = block.entries.iter().any(|(key, ..)| key == "limit");
        let limit = r.count(&mut block, "limit", 1, 1_000);
        if !written {
            r.error(line, "a pool needs `limit`");
        }
        let named = r.texts_at(&mut block, "stages");
        if named.is_empty() {
            r.error(line, "a pool needs `stages`");
        }
        let mut stages: Vec<String> = named.into_iter().filter(|(line, s)| r.exists(*line, "stage", s, stage_ids.iter())).map(|(_, s)| s).collect();
        stages.sort();
        stages.dedup();
        r.end(block, "a pool");
        more.pools.push(PoolSpec { id, name, limit: limit.unwrap_or(1), stages });
    }
}

/// The names of `uses`: resources that exist.
fn uses(r: &mut Reader, block: &mut Block, more: &EngineSpec) -> Vec<String> {
    let mut list: Vec<String> = r.texts_at(block, "uses").into_iter().filter(|(line, name)| r.exists(*line, "resource", name, more.resources.keys())).map(|(_, name)| name).collect();
    list.sort();
    list.dedup();
    list
}

fn stages(r: &mut Reader, top: &mut Block, base: &mut FactoryFile, more: &mut EngineSpec) {
    let mut seen = BTreeSet::new();
    let mut checks: Vec<(u32, String, String)> = Vec::new();
    for node in r.list(top, "stages") {
        let mut block = r.block(Some(node), "a stage");
        let Some(id) = r.id(&mut block, &mut seen) else { continue };
        let name = r.text(&mut block, "name").unwrap_or_else(|| id.clone());
        let commands = commands(r, &mut block);
        let agent = match r.text_at(&mut block, "agent") {
            Some((line, _)) if commands.is_some() => {
                r.error(line, format!("the stage `{id}` has `agent` and `commands`: only one of them can do its work"));
                continue;
            }
            Some((line, agent)) => {
                r.exists(line, "agent", &agent, base.agents.keys());
                agent
            }
            None if commands.is_some() => String::new(),
            None => {
                r.error(block.line, format!("the stage `{id}` has no `agent`"));
                continue;
            }
        };
        let checked = r.text_at(&mut block, "checks");
        if let Some((line, stage)) = &checked {
            checks.push((*line, id.clone(), stage.clone()));
        }
        let without_place = block.entries.iter().any(|(key, ..)| key == "places") && !r.flag(&mut block, "places");
        let node = block.take("check");
        let repeat_limit = r.count(&mut block, "repeat_limit", 0, u32::MAX);
        let mut extra = StageMore { prompt: r.path(&mut block, "prompt"), check: r.program(node, "`check`"), uses: uses(r, &mut block, more), long: r.flag(&mut block, "long"), without_place, limit_ms: r.time(&mut block, "run_limit").unwrap_or(RUN_LIMIT_MS), repeat_limit, model: None, effort: None, commands: commands.unwrap_or_default() };
        let lists = more.agents.get(&agent).cloned().unwrap_or_default();
        if let Some((line, model)) = r.text_at(&mut block, "model") {
            r.one_of(line, "model", &model, &lists.models, &agent);
            extra.model = Some(model);
        }
        if let Some((line, effort)) = r.text_at(&mut block, "effort") {
            r.one_of(line, "effort", &effort, &lists.efforts, &agent);
            extra.effort = Some(effort);
        }
        base.stages.push(StageSpec { id: id.clone(), name, agent, limit: r.count(&mut block, "limit", 1, 64).unwrap_or(1), checks: checked.map(|(_, c)| c), quiet_ms: r.time(&mut block, "quiet").unwrap_or(QUIET_MS) });
        more.stages.insert(id, extra);
        r.end(block, "a stage");
    }
    for (line, id, checked) in &checks {
        match base.stages.iter().find(|s| s.id == *checked) {
            None => r.error(*line, format!("`checks`: there is no stage `{}`", cut(checked, 60))),
            Some(_) if id == checked => r.error(*line, format!("the stage `{id}` cannot check itself")),
            Some(s) if s.checks.is_some() => r.error(*line, format!("`checks`: the stage `{checked}` is a check itself")),
            Some(_) if checks.iter().any(|(l, other, c)| c == checked && other != id && l < line) => r.error(*line, format!("the stage `{checked}` has a check already")),
            Some(_) => {}
        }
    }
    if !base.stages.is_empty() && base.stages.iter().all(|s| s.checks.is_some()) {
        r.error(checks.first().map_or(1, |c| c.0), "there is no stage that does the work: each one checks another");
    }
}

fn guards(r: &mut Reader, top: &mut Block, base: &mut FactoryFile, more: &mut EngineSpec, stage_ids: &[String], loop_ids: &[String]) {
    let node = top.take("guards");
    let mut block = r.block(node, "`guards`");
    base.guards = Guards { disk_free_gb: r.number(&mut block, "disk_free_gb", 0.0, 1e6), memory_free_gb: r.number(&mut block, "memory_free_gb", 0.0, 1e6) };
    r.not_empty(&block, "more");
    let mut seen = BTreeSet::new();
    for (id, floor, watch) in [("disk", base.guards.disk_free_gb, Watch::Disk(String::new())), ("memory", base.guards.memory_free_gb, Watch::Memory)] {
        if let Some(floor) = floor {
            seen.insert(id.to_owned());
            more.guards.push(GuardSpec { id: id.into(), watch, floor, ..GuardSpec::default() });
        }
    }
    for node in r.list(&mut block, "more") {
        let mut guard = r.block(Some(node), "a guard");
        let line = guard.line;
        for key in ["disk", "program", "start", "stages", "except"] {
            r.not_empty(&guard, key);
        }
        let Some(id) = r.id(&mut guard, &mut seen) else { continue };
        let limit = r.time(&mut guard, "limit");
        let mut watch: Vec<Watch> = Vec::new();
        if let Some(disk) = r.text(&mut guard, "disk") {
            watch.push(Watch::Disk(disk));
        }
        if r.flag(&mut guard, "memory") {
            watch.push(Watch::Memory);
        }
        if r.flag(&mut guard, "commit") {
            watch.push(Watch::Commit);
        }
        if let Some(node) = guard.take("program")
            && let Some(program) = r.command(node, "program")
        {
            watch.push(Watch::Check(Program { program, limit_ms: limit.unwrap_or(SMALL_LIMIT_MS) }));
        }
        if watch.len() != 1 {
            r.error(line, format!("the guard `{id}` needs exactly one of `disk`, `memory`, `commit` and `program`"));
        }
        let floor = r.number(&mut guard, "floor", 0.0, 1e12);
        if floor.is_none() {
            r.error(line, format!("the guard `{id}` needs a `floor`"));
        }
        let early = r.number(&mut guard, "early", 0.0, 1e12);
        if early.zip(floor).is_some_and(|(e, f)| e < f) {
            r.error(line, format!("`early` of the guard `{id}` is below its floor"));
        }
        let mut names = |r: &mut Reader, key: &str| -> Vec<String> { r.texts_at(&mut guard, key).into_iter().filter(|(line, name)| r.exists(*line, "stage", name, stage_ids.iter())).map(|(_, n)| n).collect() };
        let (stages, except) = (names(r, "stages"), names(r, "except"));
        let start = r.text_at(&mut guard, "start").filter(|(line, l)| r.exists(*line, "loop", l, loop_ids.iter())).map(|(_, l)| l);
        let urgent = r.flag(&mut guard, "urgent");
        r.end(guard, "a guard");
        more.guards.push(GuardSpec { id, watch: watch.into_iter().next().unwrap_or_default(), floor: floor.unwrap_or_default(), early, stages, except, start, urgent });
    }
    r.end(block, "`guards`");
}

fn budget(r: &mut Reader, top: &mut Block, base: &mut FactoryFile, more: &mut EngineSpec) {
    let node = top.take("budget");
    let mut block = r.block(node, "`budget`");
    r.not_empty(&block, "programs");
    let turbo_until = r.text_at(&mut block, "turbo_until").and_then(|(line, t)| {
        let good = is_local_time(&t);
        if !good {
            r.error(line, format!("`turbo_until` must be a local time like \"2026-12-25T08:00:00\", not `{}`", cut(&t, 40)));
        }
        good.then_some(t)
    });
    base.budget = BudgetSpec { reserve: r.number(&mut block, "reserve", 0.0, 1.0).map_or(0.05, |n| n as f32), turbo_until };
    let node = block.take("programs");
    for (program, line, node) in r.block(node, "`programs`").entries {
        let mut p = r.block(Some(node), "a program's budget");
        r.not_empty(&p, "meter");
        let node = p.take("meter");
        let mut spec = BudgetMore { meter: r.program(node, "`meter`"), cap: r.number(&mut p, "cap", 0.0, 1.0).map(|n| n as f32), modes: Vec::new() };
        let models: Vec<String> = base.agents.iter().filter(|(_, a)| a.program == program).filter_map(|(id, _)| more.agents.get(id)).flat_map(|a| a.models.clone()).collect();
        if !base.agents.values().any(|a| a.program == program) {
            r.findings.push(warning(line, format!("no agent uses the program `{}`", cut(&program, 60))));
        }
        let node = p.take("modes");
        let mut modes = r.block(node, "`modes`");
        for (word, mode) in [("normal", BudgetMode::Normal), ("turbo", BudgetMode::Turbo), ("slow", BudgetMode::Slow)] {
            let Some(node) = modes.take(word) else { continue };
            let mut m = r.block(Some(node), "a mode");
            let model = r.text_at(&mut m, "model");
            if let Some((line, model)) = &model
                && !models.contains(model)
            {
                r.error(*line, format!("`model`: `{}` is not in `models` of an agent of `{}`", cut(model, 60), cut(&program, 60)));
            }
            spec.modes.push((mode, ModeSpec { places: r.count(&mut m, "places", 0, 64), planner_every_ms: r.time(&mut m, "planner_every"), model: model.map(|(_, m)| m) }));
            r.end(m, "a mode");
        }
        r.end(modes, "`modes`");
        r.end(p, "a program's budget");
        more.budget.insert(program, spec);
    }
    r.end(block, "`budget`");
}

fn helpers(r: &mut Reader, top: &mut Block, more: &mut EngineSpec) {
    let mut seen = BTreeSet::new();
    for node in r.list(top, "helpers") {
        let mut block = r.block(Some(node), "a helper");
        let id = r.id(&mut block, &mut seen);
        let restart = r.count(&mut block, "restart", 1, u32::MAX).unwrap_or(3);
        let program = match block.take("program") {
            Some(node @ Node { value: Value::List(_), .. }) => r.command(node, "program"),
            node => {
                r.error(node.map_or(block.line, |n| n.line), "a helper needs `program`: a list of the program and its arguments");
                None
            }
        };
        if let (Some(id), Some(program)) = (id, program) {
            more.helpers.push(HelperSpec { id, program, restart });
        }
        r.end(block, "a helper");
    }
}

fn alerts(r: &mut Reader, top: &mut Block, more: &mut EngineSpec) {
    const KINDS: &str = "all, wrong, paused, login, guard, long_wait, slow, emergency";
    for node in r.list(top, "alerts") {
        let mut block = r.block(Some(node), "an alert");
        let mut kinds = Vec::new();
        for (line, word) in r.texts_at(&mut block, "kinds") {
            if let Some(kind) = r.word::<AlertKind>(line, "kinds", &word, KINDS)
                && known(r, line, "kinds", kind, AlertKind::Unknown, KINDS)
            {
                kinds.push(kind);
            }
        }
        if kinds.is_empty() {
            kinds.push(AlertKind::All);
        }
        let repeat_ms = r.time(&mut block, "repeat").unwrap_or(4 * HOUR);
        let limit_ms = r.time(&mut block, "limit").unwrap_or(SMALL_LIMIT_MS);
        match block.take("program").and_then(|n| r.command(n, "program")) {
            Some(program) => more.alerts.push(AlertSpec { kinds, run: Program { program, limit_ms }, repeat_ms }),
            None => r.error(block.line, "an alert needs a `program`"),
        }
        r.end(block, "an alert");
    }
}

fn messages(r: &mut Reader, top: &mut Block, more: &mut EngineSpec) {
    const ABOUT: &str = "question, done, alert";
    let mut seen = BTreeSet::new();
    for node in r.list(top, "messages") {
        let mut block = r.block(Some(node), "a message");
        let id = r.id(&mut block, &mut seen);
        let mut about = Vec::new();
        for (line, word) in r.texts_at(&mut block, "about") {
            if let Some(one) = r.word::<About>(line, "about", &word, ABOUT)
                && known(r, line, "about", if one == About::Brief { About::Unknown } else { one }, About::Unknown, ABOUT)
            {
                about.push(one);
            }
        }
        let limit_ms = r.time(&mut block, "limit").unwrap_or(SMALL_LIMIT_MS);
        match (id, block.take("program").and_then(|n| r.command(n, "program"))) {
            (Some(id), Some(program)) => more.messages.push(MessageSpec { id, about, run: Program { program, limit_ms } }),
            _ => r.error(block.line, "a message needs `id` and `program`"),
        }
        r.end(block, "a message");
    }
}

fn loops(r: &mut Reader, top: &mut Block, base: &mut FactoryFile, more: &mut EngineSpec, loop_ids: &[String]) {
    let mut seen = BTreeSet::new();
    let mut after_lines: BTreeMap<String, u32> = BTreeMap::new();
    for (n, node) in r.list(top, "loops").into_iter().enumerate() {
        // Its own reader: an error in here breaks this loop only.
        let mut own = Reader::default();
        let mut block = own.block(Some(node), "a loop");
        let line = block.line;
        let id = own.id(&mut block, &mut seen);
        let read = read_loop(&mut own, &mut block, id.clone().unwrap_or_default(), base, more, loop_ids);
        own.end(block, "a loop");
        let wrong = own.findings.iter().find(|f| f.level == FindingLevel::Error).cloned();
        // Power that a file cannot give is an error of the whole file.
        r.findings.extend(own.findings.into_iter().filter(|f| f.level == FindingLevel::Warning || f.text.contains("only the owner's window")));
        let id = id.unwrap_or_else(|| format!("loop-{}", n + 1));
        match (wrong, read) {
            (None, (spec, extra)) => {
                after_lines.insert(id.clone(), line);
                base.loops.push(spec);
                more.loops.insert(id, extra);
            }
            (Some(wrong), _) => {
                r.findings.push(warning(wrong.line, format!("the loop `{}` does not run: {}", cut(&id, 60), wrong.text)));
                base.broken_loops.push(BrokenLoop { id, line: wrong.line, why: wrong.text });
            }
        }
    }
    // Loops that wait for each other would never run: take away, again and
    // again, each loop that waits for nothing that is left.
    let mut left: BTreeMap<&String, BTreeSet<&String>> = more.loops.iter().map(|(id, l)| (id, l.after.iter().filter(|a| more.loops.contains_key(*a)).collect())).collect();
    while let Some(free) = left.iter().find(|(_, after)| after.iter().all(|a| !left.contains_key(*a))).map(|(id, _)| *id) {
        left.remove(free);
    }
    if let Some(id) = left.keys().next() {
        r.error(after_lines.get(*id).copied().unwrap_or(1), format!("loops wait for each other (`after`): {}", left.keys().map(|k| k.as_str()).collect::<Vec<_>>().join(", ")));
    }
}

fn read_loop(r: &mut Reader, block: &mut Block, id: String, base: &FactoryFile, more: &EngineSpec, loop_ids: &[String]) -> (LoopSpec, LoopMore) {
    let line = block.line;
    let mut spec = LoopSpec { name: r.text(block, "name").unwrap_or_else(|| id.clone()), id, ..LoopSpec::default() };
    const KINDS: &str = "watcher, maker, reporter";
    match r.text_at(block, "kind") {
        Some((line, word)) => spec.kind = r.word(line, "kind", &word, KINDS).filter(|k| known(r, line, "kind", *k, LoopKind::Unknown, KINDS)).unwrap_or_default(),
        None => r.error(line, format!("`kind` is missing: {KINDS}")),
    }
    match r.text(block, "why") {
        Some(why) => spec.why = why,
        None => r.error(line, "`why` is missing: why does this loop exist?"),
    }
    spec.every_ms = r.time(block, "every");
    spec.cron = r.text_at(block, "cron").and_then(|(line, cron)| match super::when::Cron::parse(&cron) {
        Ok(_) => Some(cron),
        Err(why) => {
            r.error(line, why);
            None
        }
    });
    spec.event = r.text(block, "event");
    if r.findings.iter().all(|f| f.level != FindingLevel::Error) {
        if [spec.every_ms.is_some(), spec.cron.is_some(), spec.event.is_some()].iter().filter(|s| **s).count() != 1 {
            r.error(line, "exactly one of `every`, `cron` and `event` says when a loop runs");
        }
        if spec.every_ms.is_some_and(|e| e < MIN) {
            r.error(line, "`every` is at least 1m");
        }
    }
    let grace = r.time(block, "grace");
    spec.grace_ms = grace.or(spec.every_ms.map(|e| super::loops::grace(e, None)));
    let run_line = block.entries.iter().find(|(k, ..)| k == "run").map_or(line, |(_, line, _)| *line);
    let node = block.take("run");
    let mut run = r.block(node, "`run`");
    let (agent, prompt, program) = (r.text_at(&mut run, "agent"), r.path(&mut run, "prompt"), run.take("program"));
    match (agent, prompt, program) {
        (Some((line, agent)), Some(prompt), None) => {
            r.exists(line, "agent", &agent, base.agents.keys());
            spec.run = LoopRun::Agent { agent, prompt };
        }
        (None, None, Some(node)) => spec.run = LoopRun::Program(r.command(node, "program").unwrap_or_default()),
        _ => r.error(run_line, "`run` needs `agent` and `prompt`, or `program`"),
    }
    r.end(run, "`run`");
    let after: Vec<String> = r.texts_at(block, "after").into_iter().filter(|(line, name)| r.exists(*line, "loop", name, loop_ids.iter())).map(|(_, n)| n).collect();
    let during = block.entries.iter().find(|(k, ..)| k == "during_pause").map_or(line, |(_, line, _)| *line);
    let during_pause = r.flag(block, "during_pause");
    if during_pause && (spec.kind != LoopKind::Watcher || matches!(spec.run, LoopRun::Agent { .. })) {
        r.error(during, "`during_pause` is only for a loop with `kind: watcher` that runs a `program`: no agent works in a pause");
    }
    let extra = LoopMore { during_pause, after, uses: uses(r, block, more), long: r.flag(block, "long"), care: r.flag(block, "care"), limit_ms: r.time(block, "run_limit").unwrap_or(LOOP_LIMIT_MS) };
    (spec, extra)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const FULL: &str = include_str!("testdata/weekly-digest.yaml"); // the example of spec section 5
    pub(crate) const REFERENCE: &str = include_str!("testdata/reference.yaml"); // Appendix A of the plan

    #[test]
    fn helpers_need_plain_distinct_names_and_a_command() {
        let read = |items: &str| parse(&format!("name: work\nhelpers:\n  - {{ id: one, program: [tool] }}\n  - {{ {items} }}\n"));
        let file = read("id: two, program: [tool, arg], restart: 4").file.unwrap();
        assert_eq!(file.more.helpers[0].restart, 3);
        assert_eq!(file.more.helpers[1].restart, 4);
        assert_eq!(file.more.helpers[1].program, ["tool", "arg"]);
        for bad in ["id: one, program: [x]", "id: ../x, program: [x]", "program: [x]", "id: x", "id: x, program: []", "id: x, program: tool", "id: x, program: [x], restart: 0"] {
            let parsed = read(bad);
            assert!(parsed.file.is_none() && parsed.findings[0].line == 4, "{bad}");
        }
        let old = serde_json::to_value(EngineSpec::default()).unwrap();
        assert!(old.get("helpers").is_none());
        assert!(serde_json::from_value::<EngineSpec>(old).unwrap().helpers.is_empty());
    }

    #[test]
    fn repeat_limit_defaults_to_twelve_and_zero_turns_it_off() {
        let read = |key: &str| parse(&format!("{AGENT}stages:\n  - id: work\n    agent: w\n    {key}\n"));
        assert_eq!(parse(AGENT).file.unwrap().repeat_limit("work"), 12);
        for (key, limit) in [("", 12), ("repeat_limit: 0", 0), ("repeat_limit: 7", 7)] {
            let parsed = read(key);
            assert_eq!(parsed.findings, []);
            let file = parsed.file.unwrap();
            assert_eq!(file.repeat_limit("work"), limit);
            let saved = serde_json::to_value(&file).unwrap();
            assert_eq!(saved["more"]["stages"]["work"].get("repeat_limit").is_none(), key.is_empty());
            assert_eq!(serde_json::from_value::<EngineFile>(saved).unwrap().repeat_limit("work"), limit);
        }
        for value in ["-1", "1.5", "many", "4294967296", "[]"] {
            let parsed = read(&format!("repeat_limit: {value}"));
            assert!(parsed.file.is_none() && parsed.findings[0].line == 6, "{value}");
        }
    }

    #[test]
    fn keep_has_defaults_and_names_the_wrong_line() {
        let read = |keys: &str| parse(&format!("name: work\n{keys}")).file.unwrap().more;
        let old = read("");
        assert_eq!(old, read("keep: { runs: 30d, failed: 90d, records: 7d, size_gb: 5 }"));
        assert!(serde_json::to_value(&old).unwrap().get("keep").is_none());
        assert_eq!(read("keep: { runs: 2h, size_gb: 1 }").keep, KeepSpec { runs_ms: 2 * HOUR, size_gb: 1, ..KeepSpec::default() });
        for bad in ["runs: never", "failed: 0d", "records:", "size_gb: -1"] {
            let parsed = parse(&format!("name: work\nkeep:\n  {bad}\n"));
            assert!(parsed.file.is_none() && parsed.findings[0].line == 3, "{bad}");
        }
    }

    #[test]
    fn the_example_of_the_design_parses_without_findings() {
        let parsed = parse(FULL);
        assert_eq!(parsed.findings, []);
        let f = parsed.file.unwrap().base;
        assert_eq!((f.name.as_str(), f.stages.len(), f.stages[1].checks.as_deref()), ("Weekly digest", 2, Some("write")));
        assert_eq!((f.loops[0].every_ms, f.loops[0].grace_ms), (Some(86_400_000), Some(21_600_000)));
    }

    #[test]
    fn only_the_name_is_needed() {
        let f = parse("name: Todo bot\n").file.unwrap().base;
        assert_eq!((f.limits.goals, f.limits.archive_days, f.limits.tries, f.brief.words), (7, 14, 3, 150));
        assert_eq!((f.limits.findings_share, f.budget.reserve), (0.25, 0.05));
        assert!(parse("board: DIG\n").file.is_none());
        for nothing in ["", "# only a comment\n", "just text", "[1, 2]"] {
            assert_eq!(parse(nothing).findings.len(), 1, "{nothing}");
        }
    }

    #[test]
    fn the_fast_lane_names_a_stage_that_makes_something() {
        let stages = "stages:\n  - { id: a, agent: w }\n  - { id: b, agent: w, checks: a }\n";
        let fast = |text: &str| parse(&format!("{AGENT}{stages}fast: {text}\n")).file.and_then(|f| f.more.fast);
        assert_eq!(fast("{ stage: a, limit: 10m, target: 5m }"), Some(FastSpec { stage: "a".into(), limit_ms: 10 * MIN, target_ms: 5 * MIN }));
        assert_eq!(fast("{ target: 5m }"), Some(FastSpec { stage: "a".into(), limit_ms: 30 * MIN, target_ms: 5 * MIN }));
        for bad in ["{ stage: b }", "{ stage: ghost }", "", "{ limit: soon }"] {
            assert_eq!(wrong(&format!("{stages}fast: {bad}\n")), [6], "{bad}");
        }
        assert_eq!(parse(&format!("{AGENT}{stages}")).file.unwrap().more.fast, None);
    }

    #[test]
    fn shares_over_1_are_an_error_with_a_line() {
        let more = |text: &str| parse(&format!("{AGENT}{text}\n")).file.map(|f| f.more);
        let good = more("mix: { repair: 0.3, feature: 0.7 }").unwrap();
        assert_eq!(good.mix.into_iter().collect::<Vec<_>>(), [("feature".to_owned(), 0.7), ("repair".to_owned(), 0.3)]);
        assert_eq!(wrong("mix: { repair: 0.5, feature: 0.6 }\n"), [3]);
        assert_eq!(wrong("mix:\n  repair: 0.5\n  feature: much\n"), [5]);
        assert_eq!(wrong("mix:\n"), [3]);
        assert_eq!(more("limits: { waiting_checks: 8 }").unwrap().limits.waiting_checks, Some(8));
        assert_eq!(more("limits: { tries: 3 }").unwrap().limits.waiting_checks, None);
        assert_eq!(more("limits: { put_back: 3 }").unwrap().limits.put_back, Some(3));
        assert!(more("limits: { put_back: 0 }").is_none());
    }

    #[test]
    fn a_stage_has_an_agent_or_commands() {
        let stage = |more: &str| format!("stages:\n  - {{ id: a, agent: w }}\n  - {{ id: b, checks: a, {more} }}\n");
        let file = parse(&format!("{AGENT}{}checklist: ai-docs/TODO.md\n", stage("commands: [[cargo, test], [python, tools/look.py, \"{run}\"]]"))).file.unwrap();
        assert_eq!(file.more.stages["b"].commands.iter().map(|c| c.program.len()).collect::<Vec<_>>(), [2, 3]);
        assert!(file.runs_commands("b") && !file.runs_commands("a") && file.stage("b").unwrap().agent.is_empty());
        assert_eq!(file.more.checklist.as_deref(), Some("ai-docs/TODO.md"));
        for bad in ["agent: w, commands: [[x]]", "commands: []", "commands: x", "commands: [[]]", "commands: ", "name: b"] {
            assert!(wrong(&stage(bad)).contains(&5), "{bad}: {:?}", wrong(&stage(bad)));
        }
        assert_eq!(wrong("checklist: ../x.md\n"), [3]);
    }

    #[test]
    fn findings_name_the_line() {
        let at = |text: &str| parse(text).findings.iter().map(|f| (f.level, f.line)).collect::<Vec<_>>();
        assert_eq!(at("name: A\ncolour: red\n"), [(FindingLevel::Warning, 2)]);
        assert_eq!(at("name: A\nlimits:\n  tries: many\n"), [(FindingLevel::Error, 3)]);
        assert_eq!(at("name: A\nstages:\n  - { id: a, name: A, agent: ghost, limit: 1 }\n"), [(FindingLevel::Error, 3)]);
        assert_eq!(at("name: A\nname: B\n"), [(FindingLevel::Error, 2)], "the second key");
        assert_eq!(at("name: A\nx: &a [1]\ny: *a\n"), [(FindingLevel::Error, 3)], "no aliases");
        assert_eq!(at("name: [A\n").len(), 1, "a syntax error has a line too");
        assert_eq!(at("name: A\n---\nname: B\n"), [(FindingLevel::Error, 2)], "one document");
    }

    #[test]
    fn a_loop_without_why_is_an_error_for_that_loop_only() {
        let parsed = parse("name: A\nagents: { w: { program: claude } }\nloops:\n  - { id: x, name: X, kind: watcher, every: 1h, run: { agent: w, prompt: p.md } }\n  - { id: y, name: Y, kind: watcher, why: Because., every: 1h, run: { agent: w, prompt: p.md } }\n");
        let f = parsed.file.unwrap().base;
        assert_eq!(f.loops.iter().map(|l| l.id.as_str()).collect::<Vec<_>>(), ["y"]);
        assert_eq!((f.broken_loops[0].id.as_str(), f.broken_loops[0].line), ("x", 4));
    }

    #[test]
    fn paths_stay_inside_the_group_folder() {
        for bad in ["../x", "a/../../x", "/etc/x", "C:\\x", "c:x", "\\\\host\\x", "a:stream", "", "a/.. /x", "..."] {
            assert!(inside(bad).is_err(), "{bad}");
        }
        assert_eq!(inside("out\\status.json").unwrap(), "out/status.json");
        assert_eq!(inside(".").unwrap(), ".");
    }

    #[test]
    fn limits_of_size() {
        let one = |text: &str| {
            let parsed = parse(text);
            assert_eq!((parsed.findings.len(), parsed.findings[0].level, parsed.file.is_none()), (1, FindingLevel::Error, true), "{}", cut(text, 60));
        };
        one(&format!("name: A\n# {}\n", "x".repeat(MAX_BYTES)));
        one(&format!("name: A\nx: {}{}\n", "[".repeat(40), "]".repeat(40)));
        one(&format!("name: A\nx: {}\n", "[".repeat(200_000)));
        one(&format!("name: A\nloops:\n{}", "  - { id: a }\n".repeat(200)));
        one(&format!("name: A\nstages:\n{}", "  - { id: a }\n".repeat(30)));
        one(&(0..30_000).map(|n| format!("k{n}: 1\n")).collect::<String>());
    }

    const AGENT: &str = "name: A\nagents: { w: { program: claude, models: [sonnet], efforts: [low] } }\n";

    /// The lines of the errors, also those that break one loop only.
    fn wrong(more: &str) -> Vec<u32> {
        let parsed = parse(&format!("{AGENT}{more}"));
        let broken = parsed.file.map(|f| f.base.broken_loops.iter().map(|b| b.line).collect::<Vec<_>>()).unwrap_or_default();
        parsed.findings.iter().filter(|f| f.level == FindingLevel::Error).map(|f| f.line).chain(broken).collect()
    }

    #[test]
    fn a_check_stage_names_a_stage_that_exists_and_not_itself() {
        assert!(wrong("stages:\n  - { id: a, agent: w }\n  - { id: b, agent: w, checks: a }\n").is_empty());
        assert_eq!(wrong("stages:\n  - { id: a, agent: w }\n  - { id: b, agent: w, checks: c }\n"), [5]);
        assert_eq!(wrong("stages:\n  - { id: a, agent: w }\n  - { id: b, agent: w, checks: b }\n"), [5]);
        assert_eq!(wrong("stages:\n  - { id: a, agent: w }\n  - { id: b, agent: w, checks: a }\n  - { id: c, agent: w, checks: b }\n"), [6]);
    }

    #[test]
    fn exactly_one_of_every_cron_event() {
        let with = |when: &str| wrong(&format!("loops:\n  - {{ id: a, kind: maker, why: W, {when} run: {{ program: [x] }} }}\n"));
        for good in ["every: 1h,", "cron: '0 3 * * *',", "event: works.step.done,"] {
            assert!(with(good).is_empty(), "{good}");
        }
        for bad in ["", "every: 1h, event: x,", "cron: '@daily',", "every: 5s,"] {
            assert_eq!(with(bad), [4], "{bad}");
        }
    }

    #[test]
    fn run_has_agent_and_prompt_or_program() {
        let with = |run: &str| wrong(&format!("loops:\n  - {{ id: a, kind: maker, why: W, every: 1h, run: {run} }}\n"));
        assert_eq!((with("{ agent: w, prompt: p.md }"), with("{ program: [x, y] }")), (vec![], vec![]));
        for bad in ["{}", "{ agent: w }", "{ prompt: p.md }", "{ agent: w, prompt: p.md, program: [x] }", "{ program: [] }", "{ agent: ghost, prompt: p.md }", "{ agent: w, prompt: ../p.md }"] {
            assert_eq!(with(bad), [4], "{bad}");
        }
    }

    #[test]
    fn a_watched_factory_with_stages_warns() {
        let parsed = parse(&format!("{AGENT}status: out/status.json\nstages: [{{ id: a, agent: w }}]\n"));
        assert_eq!(parsed.findings.iter().map(|f| (f.level, f.line)).collect::<Vec<_>>(), [(FindingLevel::Warning, 4)]);
        assert!(parse(&format!("{AGENT}status: out/status.json\n")).file.unwrap().base.stages.is_empty(), "and it gets no stage of its own");
    }

    #[test]
    fn the_reference_in_the_appendix_parses_without_findings() {
        let parsed = parse(REFERENCE);
        assert_eq!(parsed.findings, []);
        let file = parsed.file.unwrap();
        // Parsing alone also accepts a missing section or any omitted default.
        let docs = yaml_rust2::YamlLoader::load_from_str(REFERENCE).unwrap();
        let keep = &docs[0]["keep"];
        assert_eq!((keep["runs"].as_str(), keep["failed"].as_str(), keep["records"].as_str(), keep["size_gb"].as_i64()), (Some("30d"), Some("90d"), Some("7d"), Some(5)));
        assert_eq!(file.more.keep, KeepSpec::default());
        assert_eq!((file.more.live.for_ms, file.more.live.extra, file.more.care_places), (45 * 60_000, 1, 1));
        assert_eq!(file.more.stages["build"].uses, ["screen"]);
        assert_eq!(file.more.guards.iter().map(|g| (g.id.as_str(), g.floor)).collect::<Vec<_>>(), [("disk", 10.0), ("memory", 4.0), ("media", 20.0)]);
        let text = serde_json::to_string(&file).unwrap();
        assert_eq!(serde_json::from_str::<EngineFile>(&text).unwrap(), file, "the approval stores the file");
    }

    #[test]
    fn power_that_a_file_cannot_give() {
        let line = |text: &str| parse(text).findings.iter().find(|f| f.level == FindingLevel::Error).map(|f| f.line);
        assert_eq!(line("name: A\nstanding: [{ push: { remote: origin, branch: main } }]\n"), Some(2), "only a window grants it");
        assert_eq!(line("name: A\nagents:\n  w: { program: claude, env: { API_TOKEN: abc } }\n"), Some(3), "a secret by name only");
        assert_eq!(line("name: A\nenv: { GIT_CONFIG_COUNT: 1, GIT_CONFIG_KEY_0: push.default, GIT_CONFIG_VALUE_0: nothing }\n"), None, "a setting of git is no secret");
        for name in ["GIT_CONFIG_KEY_", "GIT_CONFIG_KEY_0A", "MY_GIT_CONFIG_KEY_0", "API_TOKEN", "ATELIER_HOME"] {
            assert_eq!(line(&format!("name: A\nenv:\n  {name}: x\n")), Some(3), "{name}");
        }
        assert_eq!(line("name: A\nagents:\n  w: { program: claude, denied: ['--allow-all'] }\n"), Some(3), "a tool name is no option");
        assert_eq!(line("name: A\nloops:\n  - { id: x, kind: maker, why: W, every: 1h, freedom: 3, run: { program: [x] } }\n"), Some(3), "also in a loop");
    }

    #[test]
    fn starts_have_a_hard_maximum() {
        let starts = |text: &str| parse(&format!("{AGENT}limits: {{ {text} }}\n")).file.map(|f| (f.more.starts.per_hour, f.more.starts.per_day));
        assert_eq!(starts("tries: 3"), Some((60, 600)));
        assert_eq!(starts("starts_per_hour: 150, starts_per_day: 1500"), Some((150, 1_500)));
        for bad in ["starts_per_hour: 151", "starts_per_day: 1501", "starts_per_hour: 0", "starts_per_day: 0", "starts_per_hour:"] {
            assert_eq!(wrong(&format!("limits: {{ {bad} }}\n")), [3], "{bad}");
        }
    }

    #[test]
    fn a_pool_has_a_number_and_stages_that_exist() {
        let with = |pool: &str| wrong(&format!("stages: [{{ id: build, agent: w, limit: 6 }}, {{ id: look, agent: w, checks: build }}]\npools:\n  - {{ {pool} }}\n"));
        assert!(with("id: workers, limit: 6, stages: [build, look]").is_empty());
        for bad in ["id: workers, stages: [build]", "id: workers, limit: 0, stages: [build]", "id: workers, limit:, stages: [build]", "id: workers, limit: 6", "id: workers, limit: 6, stages: []", "id: workers, limit: 6, stages: [ghost]", "limit: 6, stages: [build]"] {
            assert_eq!(with(bad), [5], "{bad}");
        }
    }

    #[test]
    fn an_owner_in_a_chat_is_an_exact_account_id() {
        let owners = |text: &str| parse(&format!("{AGENT}{text}")).file.map(|f| f.more.owners);
        assert_eq!(owners(""), Some(BTreeMap::new()), "nobody");
        assert_eq!(owners("owners: { Team-Chat: [81726354, \"0042\"], other: [] }\n"), Some([("team-chat".to_owned(), vec!["81726354".to_owned(), "0042".to_owned()])].into()));
        for bad in ["owners: { chat: 81726354 }", "owners: { chat: [\"Ana Silva\"] }", "owners: { chat: [\"*\"] }", "owners: { chat: [\"\"] }", "owners: { chat: [\"\u{430}na\"] }", "owners: [ana]"] {
            assert_eq!(wrong(&format!("{bad}\n")), [3], "{bad}");
        }
    }

    #[test]
    fn factory_rights_have_specific_names() {
        for bad in ["*", "approve", "publish", "push-main", "run-", "post-anything"] {
            assert!(parse(&format!("{AGENT}may: [\"{bad}\"]\n")).file.is_none(), "{bad}");
        }
    }

    #[test]
    fn an_owner_says_what_a_chat_may() {
        let may = |text: &str| parse(&format!("{AGENT}owners: {{ Team: [{{ id: \"7\", {text} }}, \"8\"] }}\n")).file.map(|f| f.more.may);
        assert_eq!(may("may: [pause, resume]"), Some(BTreeMap::from([("team".to_owned(), BTreeMap::from([("7".to_owned(), vec![May::Pause, May::Resume])]))])));
        assert_eq!(may("accept: at-once"), Some(BTreeMap::new()));
        for bad in ["may: [stop]", "may: [approve]", "may: [unknown]"] {
            assert_eq!(may(bad), None, "{bad}");
        }
    }

    #[test]
    fn messages_say_what_goes_where() {
        let text = |more: &str| format!("{AGENT}messages:\n  - {{ id: phone, about: [question, alert], program: [python, tools/send.py] }}\n{more}");
        let file = parse(&text("brief: { send: [phone] }\n")).file.unwrap();
        assert_eq!((file.more.messages[0].id.as_str(), &file.more.messages[0].about, file.base.brief.send), ("phone", &vec![About::Question, About::Alert], vec!["phone".to_owned()]));
        assert!(parse(AGENT).file.unwrap().more.messages.is_empty());
        for bad in ["brief: { send: [mail] }\n", "  - { id: phone, program: [python] }\n", "  - { id: b, about: [all], program: [python] }\n", "  - { id: b, about: [done] }\n"] {
            assert!(!parse(&text(bad)).findings.is_empty(), "{bad}");
        }
    }

    #[test]
    fn new_features_ask_or_stand_in_the_round() {
        let round = |text: &str| parse(&format!("{AGENT}{text}")).file.map(|f| f.more.features_round);
        assert_eq!([round(""), round("features: ask\n"), round("features: round\n")], [Some(false), Some(false), Some(true)]);
        assert!(!parse(&format!("{AGENT}features: never\n")).findings.is_empty());
    }

    #[test]
    fn a_folder_says_that_others_write_in_it() {
        let more = |text: &str| parse(&format!("{AGENT}{text}")).file.map(|f| (f.more.folders, f.more.shared));
        assert_eq!(more("folders: [../a, { path: ., shared: true }, { path: ../b, shared: true }, { path: ../c }]\n"), Some((["../a", "../b", "../c"].map(String::from).to_vec(), [".", "../b"].map(String::from).to_vec())));
        for bad in ["folders: [{ shared: true }]\n", "folders: [{ path: a, shared: yes please }]\n", "folders: [{ path: a, share: true }]\n"] {
            assert!(!parse(&format!("{AGENT}{bad}")).findings.is_empty(), "{bad}");
        }
    }

    #[test]
    fn an_owner_whose_messages_are_accepted_at_once() {
        let spec = |text: &str| parse(&format!("{AGENT}{text}")).file.map(|f| f.more).unwrap_or_default();
        let one = |ids: &[&str]| BTreeMap::from([("team-chat".to_owned(), ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>())]);
        let both = spec("owners: { Team-Chat: [\"1\", { id: \"2\", accept: at-once }, { id: \"3\" }] }\n");
        assert_eq!((both.owners, both.at_once), (one(&["1", "2", "3"]), one(&["2"])));
        assert!(spec("owners: { team-chat: [\"1\"] }\n").at_once.is_empty(), "off by default");
        for bad in ["owners: { chat: [{ id: \"1\", accept: always }] }", "owners: { chat: [{ id: \"Ana Silva\", accept: at-once }] }", "owners: { chat: [{ accept: at-once }] }", "owners: { chat: [{ id: \"1\", accept: [at-once] }] }"] {
            assert_eq!(wrong(&format!("{bad}\n")), [3], "{bad}");
        }
    }

    #[test]
    fn names_must_exist() {
        const LOOP: &str = "loops:\n  - { id: l, kind: maker, why: W, every: 1h, run: { program: [x] }";
        assert_eq!(wrong("stages:\n  - { id: a, agent: w, uses: [ghost] }\n"), [4]);
        assert_eq!(wrong(&format!("{LOOP}, uses: [ghost] }}\n")), [4]);
        assert_eq!(wrong(&format!("{LOOP}, after: [ghost] }}\n")), [4]);
        assert_eq!(wrong("resources:\n  - { id: s, repair: ghost }\n"), [4]);
        assert_eq!(wrong("roles: { merge: ghost }\n"), [3]);
        for bad in ["start: ghost", "stages: [ghost]", "except: [ghost]"] {
            assert_eq!(wrong(&format!("guards:\n  more:\n    - {{ id: g, memory: true, floor: 1, {bad} }}\n")), [5], "{bad}");
        }
        assert_eq!(wrong("planner: ghost\n"), [3]);
    }

    #[test]
    fn loops_that_wait_for_each_other_are_an_error() {
        let one = |id: &str, after: &str| format!("  - {{ id: {id}, kind: maker, why: W, every: 1h, after: [{after}], run: {{ program: [x] }} }}\n");
        assert!(wrong(&format!("loops:\n{}{}{}", one("a", ""), one("b", "a"), one("c", "a, b"))).is_empty());
        assert_eq!(wrong(&format!("loops:\n{}{}{}", one("a", ""), one("b", "c"), one("c", "b"))), [5]);
        assert_eq!(wrong(&format!("loops:\n{}", one("a", "a"))), [4]);
    }

    #[test]
    fn only_a_program_that_watches_runs_in_a_pause() {
        let one = |more: &str| parse(&format!("{AGENT}loops:\n  - {{ id: x, why: W, every: 1h, during_pause: true, {more} }}\n")).file.unwrap();
        assert!(one("kind: watcher, run: { program: [x] }").more.loops["x"].during_pause);
        for bad in ["kind: maker, run: { program: [x] }", "kind: watcher, run: { agent: w, prompt: p.md }"] {
            let file = one(bad);
            assert!(file.base.loops.is_empty() && file.base.broken_loops[0].why.contains("during_pause"), "{bad}");
        }
    }

    #[test]
    fn planner_is_a_name_or_a_block() {
        let planner = |more: &str| parse(&format!("name: A\nagents: {{ z: {{ program: claude }}, b: {{ program: opencode }} }}\n{more}")).file.unwrap().more.planner;
        assert_eq!(planner("").agent.as_deref(), Some("z"), "the first in the file, not in the alphabet");
        assert_eq!(planner("planner: b\n").agent.as_deref(), Some("b"));
        let block = planner("planner: { agent: b, every: 1h, prompt: p.md }\n");
        assert_eq!((block.agent.as_deref(), block.every_ms, block.min_gap_ms, block.prompt.as_deref()), (Some("b"), HOUR, 2 * MIN, Some("p.md")));
    }

    #[test]
    fn a_model_that_is_not_in_the_list_of_its_agent_is_an_error() {
        assert!(wrong("stages:\n  - { id: a, agent: w, model: sonnet, effort: low }\n").is_empty());
        assert_eq!(wrong("stages:\n  - { id: a, agent: w, model: opus }\n"), [4]);
        assert_eq!(wrong("stages:\n  - { id: a, agent: w, effort: high }\n"), [4]);
        assert_eq!(wrong("budget: { programs: { claude: { modes: { slow: { model: opus } } } } }\n"), [3]);
        assert!(parse("name: A\nagents: { w: { program: claude, model: opus, models: [sonnet] } }\n").file.is_none());
    }

    #[test]
    fn an_empty_guard_or_limit_is_an_error() {
        for more in [
            "guards: { disk_free_gb: }\n",
            "guards:\n  memory_free_gb:\n",
            "guards:\n  disk_free_gb: \"\"\n",
            "guards:\n",
            "limits:\n  tries:\n",
            "limits:\n",
            "budget: { reserve: }\n",
            "budget:\n  programs:\n    claude: { cap: }\n",
            "stages:\n  - { id: a, agent: w, limit: }\n",
            "stages:\n  - { id: a, agent: w, run_limit: }\n",
            "guards:\n  more:\n    - { id: x, memory: true, floor: 5, start: }\n",
            "guards:\n  more:\n    - { id: x, memory: true, floor: 5, stages: }\n",
        ] {
            assert!(!wrong(more).is_empty(), "{more}");
        }
    }
}
