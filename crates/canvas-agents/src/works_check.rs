//! `atelier factory check`: everything that is wrong with a factory's file and
//! with what it names, before anybody connects it; and the page it would have
//! (`atelier factory preview`). Both only read: nothing is started or written.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use canvas_model::works::keeper::spec::EngineSpec;
use canvas_model::works::keeper::{file, watched};
use canvas_model::works::{ControlView, FactoryFile, FactoryPage, Finding, FindingLevel, Fresh, LoopRun, LoopSource, LoopState, LoopView, PageSource, RunState, StageView, WorksPage};

use crate::service::works_page;
use crate::works::input::PageInput;

const FILE: &str = ".canvas/factory.yaml";
/// The largest status file that is read.
const MAX_STATUS: u64 = 4 << 20;

/// The group folder a command is about: the one given, else the one of this
/// session's group, else the current folder.
pub fn folder(home: &Path, given: Option<&str>) -> Result<PathBuf> {
    if let Some(dir) = given {
        let dir = PathBuf::from(dir);
        if !dir.is_dir() {
            bail!("there is no folder {}", dir.display());
        }
        return Ok(dir);
    }
    let session = canvas_common::env::var("ATELIER_SESSION").unwrap_or_default();
    let routing: canvas_model::bus::Routing = std::fs::read_to_string(home.join("bus").join("routing.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let of_group = routing.members.get(&session).and_then(|id| routing.groups.iter().find(|g| g.id == *id)).and_then(|g| g.folder.clone());
    match of_group {
        Some(folder) if !folder.is_empty() => Ok(folder.into()),
        _ => std::env::current_dir().context("the current folder"),
    }
}

fn read(dir: &Path) -> Result<(String, file::Parsed)> {
    let path = dir.join(FILE);
    let size = std::fs::metadata(&path).with_context(|| format!("there is no {FILE} in {}", dir.display()))?.len();
    if size > file::MAX_BYTES as u64 {
        bail!("{} is larger than {} KiB", path.display(), file::MAX_BYTES / 1024);
    }
    let text = String::from_utf8(std::fs::read(&path)?).with_context(|| format!("{} is not UTF-8 text", path.display()))?;
    let parsed = file::parse(&text);
    Ok((text, parsed))
}

/// Everything wrong with the factory in `dir`, by line.
pub fn check(dir: &Path) -> Vec<Finding> {
    let (text, parsed) = match read(dir) {
        Ok(read) => read,
        Err(error) => return vec![Finding { level: FindingLevel::Error, line: 0, text: format!("{error:#}") }],
    };
    let mut found = parsed.findings;
    if let Some(file) = &parsed.file {
        named(dir, &text, &file.base, &file.more, &mut found);
    }
    found.sort_by_key(|f| f.line);
    found
}

/// The files that the factory's file names.
fn named(dir: &Path, text: &str, file: &FactoryFile, more: &EngineSpec, found: &mut Vec<Finding>) {
    let line = |name: &str| text.lines().position(|l| l.contains(name)).map_or(0, |n| n as u32 + 1);
    let mut wrong = |name: &str, level: FindingLevel, words: String| found.push(Finding { level, line: line(name), text: words });
    for rules in &file.rules {
        if let Err(error) = works_page::inside(dir, rules) {
            wrong(rules, FindingLevel::Error, format!("rules {rules}: {error}"));
        }
    }
    let stages = more.stages.iter().map(|(id, stage)| (format!("stages.{id}"), &stage.prompt));
    for (of, prompt) in stages.chain([("planner".to_owned(), &more.planner.prompt)]) {
        if let Some(prompt) = prompt
            && let Err(error) = works_page::inside(dir, prompt)
        {
            wrong(prompt, FindingLevel::Error, format!("{of}.prompt {prompt}: {error}"));
        }
    }
    for l in &file.loops {
        if let LoopRun::Agent { prompt, .. } = &l.run
            && let Err(error) = works_page::inside(dir, prompt)
        {
            wrong(prompt, FindingLevel::Error, format!("loops.{}.prompt {prompt}: {error}", l.id));
        }
    }
    let page = works_page::preview(&input(file, dir, 0), 0);
    if let Err(why) = crate::works::views::load(dir, &file.page) { wrong(".canvas/factory-views.json", FindingLevel::Error, why); }
    if !page.layout.error.is_empty() { wrong(&file.page.theme, FindingLevel::Error, page.layout.error); }
    for panel in page.layout.panels.iter().filter(|p| !p.error.is_empty()) {
        wrong(&panel.template, FindingLevel::Error, format!("panel {}: {}", panel.id, panel.error));
    }
    for tile in page.tiles.iter().filter(|t| !t.error.is_empty()) {
        // A loop may still have to write it.
        wrong(&tile.source, FindingLevel::Warning, format!("tile {}: {}", tile.title, tile.error));
    }
    if let Some(status) = &file.status {
        match status_of(dir, status) {
            Err(error) => wrong(status, FindingLevel::Warning, format!("status {status}: {error}")),
            Ok(s) if crate::paths::now_ms().saturating_sub(s.at_ms) > watched::OLD_MS => wrong(status, FindingLevel::Warning, format!("status {status}: it is old; the page shows no state")),
            Ok(_) => {}
        }
    }
}

fn status_of(dir: &Path, name: &str) -> Result<canvas_model::works::WatchedStatus, String> {
    let path = works_page::inside(dir, name)?;
    if std::fs::metadata(&path).map_or(0, |m| m.len()) > MAX_STATUS {
        return Err("The file is larger than 4 MiB.".into());
    }
    watched::read(&std::fs::read_to_string(&path).map_err(|e| format!("The file cannot be read ({}).", e.kind()))?)
}

fn input(file: &FactoryFile, dir: &Path, now: u64) -> PageInput {
    let mut input = PageInput {
        key: "preview".into(),
        group: "preview".into(),
        name: file.name.clone(),
        folder: dir.display().to_string(),
        source: PageSource::Engine,
        round_label: file.labels.round.clone(),
        state: RunState::Idle,
        stages: file.stages.iter().map(|s| StageView { id: s.id.clone(), name: if s.name.is_empty() { s.id.clone() } else { s.name.clone() }, limit: s.limit, ..StageView::default() }).collect(),
        loops: file
            .loops
            .iter()
            .map(|l| LoopView {
                id: l.id.clone(),
                name: l.name.clone(),
                source: LoopSource::Factory,
                kind: l.kind,
                why: l.why.clone(),
                state: LoopState::New,
                schedule: match (&l.every_ms, &l.cron, &l.event) {
                    (Some(ms), ..) => format!("every {}", canvas_common::paths::format_age(0, *ms)),
                    (_, Some(cron), _) => cron.clone(),
                    (.., Some(event)) => format!("on {event}"),
                    _ => String::new(),
                },
                grace_ms: l.grace_ms.unwrap_or(0),
                ..LoopView::default()
            })
            .collect(),
        controls: file.controls.iter().map(|c| ControlView { id: c.id.clone(), name: c.name.clone(), ..ControlView::default() }).collect(),
        goals_limit: file.limits.goals,
        rules: file.rules.clone(),
        tiles: file.tiles.clone(),
        layout: file.page.clone(),
        ..PageInput::default()
    };
    if let Some(name) = &file.status {
        input.source = PageSource::Watched;
        let read = status_of(dir, name);
        let view = watched::view(read.as_ref().ok(), read.as_ref().err().map(String::as_str), now);
        input.state = view.state;
        input.summary = view.headline;
        input.fresh = Fresh::Unknown;
        if let Ok(status) = read {
            input.fresh = Fresh::At { ms: status.at_ms, old_after_ms: watched::OLD_MS };
            (input.stages, input.runs, input.waits, input.loops) = (status.stages, status.runs, status.waits, status.loops);
        }
    }
    input
}

/// The page of the factory in `dir`, with no live data.
pub fn page_of(dir: &Path, now: u64) -> Result<WorksPage> {
    let (_, parsed) = read(dir)?;
    let Some(file) = parsed.file else { bail!("{FILE} has errors: run `atelier factory check`") };
    let mut page: FactoryPage = works_page::preview(&input(&file.base, dir, now), now);
    page.findings = parsed.findings;
    Ok(WorksPage { sent_ms: now, factories: vec![page], ..WorksPage::default() })
}

/// `atelier factory check [DIR] [--format json]`: true when there is no error.
pub fn run(home: &Path, dir: Option<&str>, json: bool) -> Result<bool> {
    let found = check(&folder(home, dir)?);
    if json {
        println!("{}", serde_json::to_string_pretty(&found)?);
    } else {
        for f in &found {
            println!("{}", line(f));
        }
        if found.is_empty() {
            println!("ok  {FILE}: no problem found. Nothing was started.");
        }
    }
    Ok(!found.iter().any(|f| f.level == FindingLevel::Error))
}

fn line(f: &Finding) -> String {
    let level = if f.level == FindingLevel::Error { "error" } else { "warning" };
    let place = if f.line > 0 { format!("factory.yaml:{}", f.line) } else { "factory.yaml".into() };
    format!("{level}  {place}  {}", f.text)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIGEST: &str = "name: Weekly digest
rules: [ai-docs/RULES.md]
agents:
  writer: { program: claude, model: sonnet, args: [], cwd: . }
stages:
  - { id: write, name: Write, agent: writer, limit: 2 }
loops:
  - id: links
    name: Broken links
    kind: watcher
    why: Readers found dead links.
    every: 24h
    run: { agent: writer, prompt: prompts/links.md }
tiles:
  - { type: graph, title: Links checked, data: out/links.csv, view: working }
";

    fn dir(name: &str, yaml: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("atelier-check-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (path, text) in [(FILE, yaml), ("ai-docs/RULES.md", "- Be short.\n"), ("prompts/links.md", "Check the links.\n"), ("out/links.csv", "day,links\n1,4\n2,7\n")] {
            let path = dir.join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        dir
    }

    /// Every file under `dir` with its bytes and time.
    fn all(dir: &Path) -> Vec<(PathBuf, Vec<u8>, std::time::SystemTime)> {
        let (mut out, mut folders) = (Vec::new(), vec![dir.to_path_buf()]);
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap().flatten() {
                if entry.path().is_dir() {
                    folders.push(entry.path());
                } else {
                    out.push((entry.path(), std::fs::read(entry.path()).unwrap(), entry.metadata().unwrap().modified().unwrap()));
                }
            }
        }
        out.sort();
        out
    }

    #[test]
    fn the_test_factories_are_clean() {
        for (name, yaml) in [("digest", DIGEST), ("paint", "name: Paint app\n"), ("bot", "name: Todo bot\nstages:\n  - { id: do, agent: bot, limit: 1 }\nagents:\n  bot: { program: claude }\n")] {
            let dir = dir(name, yaml);
            let found = check(&dir);
            assert!(found.is_empty(), "{name}: {found:?}");
            let _ = std::fs::remove_dir_all(dir);
        }
    }

    #[test]
    fn each_problem_has_a_line_and_a_way_out() {
        for (name, from, to, line, words) in [
            ("unknown", "name: Weekly digest", "name: Weekly digest\ncolour: red", 2, "colour"),
            ("limit", "limit: 2", "limit: many", 6, "many"),
            ("why", "    why: Readers found dead links.\n", "", 8, "why"),
            ("prompt", "prompts/links.md", "prompts/gone.md", 13, "not there"),
            ("outside", "ai-docs/RULES.md", "../RULES.md", 2, "folder"),
            ("stage", "limit: 2 }", "limit: 2, prompt: prompts/write.md }", 6, "stages.write.prompt"),
            ("planner", "tiles:", "planner: { prompt: prompts/plan.md }\ntiles:", 14, "planner.prompt"),
        ] {
            let dir = dir(name, &DIGEST.replacen(from, to, 1));
            let found = check(&dir);
            assert!(found.iter().any(|f| f.line == line && f.text.contains(words)), "{name}: {found:?}");
            let _ = std::fs::remove_dir_all(dir);
        }
        let dir = dir("csv", DIGEST);
        std::fs::write(dir.join("out/links.csv"), "only,words\na,b\n").unwrap();
        let found = check(&dir);
        assert!(found.len() == 1 && found[0].line == 15 && found[0].level == FindingLevel::Warning, "{found:?}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn check_and_preview_start_and_write_nothing() {
        let marker = std::env::temp_dir().join(format!("atelier-check-marker-{}", std::process::id()));
        let program = if cfg!(windows) { "cmd" } else { "sh" };
        let dir = dir("quiet", &DIGEST.replace("program: claude, model: sonnet, args: []", &format!("program: {program}, args: [\"{}\"]", marker.display().to_string().replace('\\', "/"))));
        let before = all(&dir);
        check(&dir);
        let page = page_of(&dir, 1_000).unwrap();
        assert_eq!((page.factories[0].name.as_str(), page.factories[0].tiles.len(), page.factories[0].runs.len()), ("Weekly digest", 1, 0));
        assert!(!marker.exists() && all(&dir) == before);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_example_in_the_skill_is_valid() {
        let yaml = crate::works_skill::SKILL.split("```yaml\n").nth(1).and_then(|t| t.split("```").next()).unwrap();
        let parsed = file::parse(yaml);
        assert!(parsed.file.is_some() && parsed.findings.is_empty(), "{:?}", parsed.findings);
    }
}
