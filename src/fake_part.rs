//! The stand-in worker that plays its part in any factory: it reads the
//! folder of its run as an agent does, and does what the prompt of an example
//! factory asks for (`examples/factories`), in the simplest way. The log has
//! one JSON line for each start, so a test counts real starts.

use std::io::Write;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, ensure};
use canvas_model::works::{ENV_LOOP, ENV_STEP, ENV_WORKS};
use serde_json::{Value, json};

/// `log`: a folder outside the factory. It also gets what went wrong here, so
/// that a test can tell a fault of the stand-in from one of the service.
pub fn play(log: &Path) -> Result<()> {
    let end = part(log);
    if let Err(error) = &end {
        append(&log.join("errors.log"), &format!("{} {}: {error:#}", std::env::var(ENV_WORKS).unwrap_or_default(), std::env::var(ENV_STEP).unwrap_or_default()))?;
    }
    end
}

fn part(log: &Path) -> Result<()> {
    let dir = crate::fake_worker::run_dir()?;
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).with_context(|| format!("{name} of the run"));
    let (run, prompt): (Value, String) = (serde_json::from_str(&read("run.json")?)?, read("prompt.md")?);
    let task: Value = read("task.json").ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
    let env = |name: &str| std::env::var(name).unwrap_or_default();
    let (factory, role) = (env(ENV_WORKS), run["role"].as_str().unwrap_or_default().to_owned());
    // Asked once more for what its report did not say: the work is done already.
    let words = role == "maker" && prompt.contains("Do not work on it again");
    let line = json!({ "words": words, "factory": factory, "run": run["id"], "dir": dir, "role": role, "stage": run["stage"], "spends": run["spends"], "item": env(ENV_STEP), "title": task["title"].as_str().unwrap_or_default(), "loop": env(ENV_LOOP), "pid": std::process::id() });
    append(&log.join("starts.jsonl"), &line.to_string())?;
    let known = log.join(format!("known-{factory}"));
    if let ("maker", Some(parent)) = (role.as_str(), task["parent"].as_str()) {
        append(&known, parent)?;
    }
    // A test holds the work here while it changes something beside it.
    let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while role == "maker" && log.join("hold").exists() && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let report = match role.as_str() {
        "planner" if prompt.contains("## The questions") => answer(&prompt)?,
        "planner" => plan(&known, task["text"].as_str().unwrap_or_default(), prompt.contains("`merge`"), prompt.contains("`trunk`"))?,
        "checker" if !crate::fake_yard::check(task["title"].as_str().unwrap_or_default(), times(log, "checker", &env(ENV_STEP))?) => json!({ "result": "done", "verdict": false, "line": "The second wall is not painted." }),
        "checker" => json!({ "result": "done", "verdict": true, "line": "It does what the step asks.", "proof": [{ "kind": "test", "target": "the stand-in looked at it" }], "hint": { "undo": true } }),
        "loop" if prompt.contains("requests.md") => next_request()?,
        "loop" if prompt.contains("report publish") => digest()?,
        "loop" => json!({ "result": "nothing", "line": "Nothing new." }),
        "maker" => {
            let elsewhere = crate::fake_yard::make(&env(ENV_STEP), &task, times(log, "maker", &env(ENV_STEP))?, words)?;
            let here = elsewhere.is_none();
            let mut report = if let Some(report) = elsewhere { report } else { make(&env(ENV_STEP), &task, words, if prompt.contains("the lane `do`") { "do" } else { "show" }, times(log, "maker", &env(ENV_STEP))?)? };
            if here && log.join("forget").exists() {
                forget(&mut report, &env(ENV_STEP), words);
            }
            report
        }
        _ => return Ok(()),
    };
    std::fs::write(dir.join("report.json"), report.to_string())?;
    append(&log.join("finished"), &format!("{factory} {}", run["id"].as_str().unwrap_or_default()))
}

/// A program that looks each minute, and mostly finds nothing: then it leaves
/// no report. Of 100 runs one finds a step, one reports only a number (that is
/// quiet too), and two fail. The log has a line for each.
pub fn look(log: &Path) -> Result<()> {
    let dir = crate::fake_worker::run_dir()?;
    let run = dir.file_name().context("no run")?.to_string_lossy().into_owned();
    let number: u64 = run[1..].parse()?;
    if number % 100 == 10 {
        std::fs::write(dir.join("report.json"), json!({ "result": "found", "line": "7 files.", "number": 7 }).to_string())?;
    }
    let word = match number % 100 {
        50 => "found",
        25 | 75 => "failed",
        _ => "quiet",
    };
    append(&log.join("looks"), &format!("{} {run} {word}", std::env::var(ENV_WORKS).unwrap_or_default()))?;
    match word {
        "found" => {
            let title = format!("A small thing, number {number}");
            std::fs::write(dir.join("report.json"), json!({ "result": "found", "line": title, "steps": [{ "title": title, "text": title, "kind": "work" }] }).to_string())?;
        }
        "failed" => anyhow::bail!("nobody can look now"),
        _ => println!("nothing"),
    }
    Ok(())
}

/// The starts of a step so far, with this one.
fn times(log: &Path, role: &str, step: &str) -> Result<usize> {
    let starts = std::fs::read_to_string(log.join("starts.jsonl"))?;
    Ok(starts.lines().filter_map(|line| serde_json::from_str::<Value>(line).ok()).filter(|start| start["item"] == step && start["role"] == role && start["words"] == false).count())
}

/// Some workers forget to say what shows their work, or if it is easy to undo:
/// each 7th and each 11th step, when the test wants it. Asked again, only a
/// step with an even number knows it.
fn forget(report: &mut Value, step: &str, words: bool) {
    let number = step.rsplit('-').next().and_then(|n| n.parse::<u64>().ok()).unwrap_or(1);
    if words && number.is_multiple_of(2) {
        return;
    }
    if number.is_multiple_of(7) {
        report["proof"] = json!([]);
    }
    if number.is_multiple_of(11)
        && let Some(hint) = report["hint"].as_object_mut()
    {
        hint.remove("undo");
    }
}

/// The answer to each question of the owner: a run that can only read.
fn answer(prompt: &str) -> Result<Value> {
    let asked = prompt.split("## The questions").nth(1).and_then(|rest| rest.split("## What is open").next()).context("the questions")?;
    let ids = asked.lines().filter_map(|line| line.strip_prefix("- ")?.split_once(": ")).map(|(id, _)| id);
    Ok(json!({ "result": "done", "line": "One answer.", "answers": ids.map(|id| json!({ "question": id, "text": "Seven brushes are in the box." })).collect::<Vec<_>>() }))
}

fn append(file: &Path, line: &str) -> Result<()> {
    std::fs::File::options().create(true).append(true).open(file)?.write_all(format!("{line}\n").as_bytes()).with_context(|| file.display().to_string())
}

/// One step for each goal and request that has none open and none done, as far as a plan has
/// room (12 steps); with `merge` a second
/// one that waits for it and needs a yes. `known` has each parent that a step was done for: a
/// plan can be lost with the state, so it is not in there.
fn plan(known: &Path, text: &str, merge: bool, trunk: bool) -> Result<Value> {
    let planned = std::fs::read_to_string(known).unwrap_or_default();
    let mut steps: Vec<Value> = Vec::new();
    for open in text.lines().filter_map(|line| serde_json::from_str::<Value>(line.strip_prefix("- ")?).ok()) {
        let (Some(id), Some(level)) = (open["id"].as_str(), open["level"].as_str()) else { continue };
        if !matches!(level, "goal" | "request") || open["in_review"] == true || open["open_steps"].as_u64().unwrap_or_default() > 0 || planned.lines().any(|line| line == id) {
            continue;
        }
        let title = open["title"].as_str().unwrap_or_default();
        // The only step of a request is judged with it, one of two steps is not.
        let parts = if title.ends_with("in two parts") { vec![format!("{title}: one"), format!("{title}: two")] } else { vec![title.to_owned()] };
        // All steps of a request or none: the service leaves out what is too much.
        if steps.len() + parts.len() + usize::from(merge) > 12 {
            continue;
        }
        let first = steps.len() + 1;
        for part in parts {
            // With pull requests the second part goes on from the first one.
            let needs = if trunk && steps.len() >= first { vec![format!("#{first}")] } else { Vec::new() };
            steps.push(json!({ "title": part, "text": format!("Do it: {title}"), "parent": id, "kind": kind_of(title), "needs": needs }));
        }
        if merge {
            let needs: Vec<String> = (if trunk { first } else { steps.len() }..=steps.len()).map(|n| format!("#{n}")).collect();
            let mut hint = json!({ "publishes": true });
            if trunk {
                hint["action"] = json!({ "kind": "merge_after", "target": "trunk", "check": "build" });
            }
            steps.push(json!({ "title": format!("Merge: {title}"), "text": "Merge it.", "parent": id, "kind": "merge", "needs": needs, "hint": hint }));
        }
    }
    Ok(json!({ "result": "done", "line": format!("{} steps", steps.len()), "steps": steps }))
}

fn kind_of(title: &str) -> &'static str {
    match title.split_once(": ") {
        Some(("Repair", _)) => "repair",
        Some(("Feature", _)) => "feature",
        _ => "work",
    }
}

/// A small file as the work of the step, and the tick in `requests.md`.
fn make(step: &str, task: &Value, words: bool, lane: &str, times: usize) -> Result<Value> {
    ensure!(!step.is_empty(), "a worker without a step");
    let title = task["title"].as_str().unwrap_or_default();
    if title.starts_with("Not now: ") && !words && times <= 4 {
        return Ok(json!({ "result": "deferred", "line": "The paint is not dry." }));
    }
    ensure!(words || times > 1 || !title.starts_with("Breaks: "), "it does not work the first time");
    if title.starts_with("Again and again: ") && !words && times == 1 {
        for _ in 0..800 {
            println!("I look at the same file once more");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    if title.starts_with("Untidy: ") && !words {
        // Spaces at the end of a line, which the second try takes away.
        let text = std::fs::read_to_string("README.md")?;
        std::fs::write("README.md", if times == 1 { format!("{text}Colours.  \n") } else { text.replace("Colours.  \n", "Colours.\n") })?;
    }
    let file = format!("results/{step}.md");
    if !words {
        std::fs::create_dir_all("results")?;
        append(Path::new(&file), &format!("# {title}\n\nDone."))?;
    }
    for list in ["requests.md", "TODO.md"] {
        let Some(text) = std::fs::read_to_string(list).ok().filter(|_| !words) else { continue };
        let (open, done) = (format!("- [ ] {title}"), format!("- [x] {title}\n"));
        std::fs::write(list, text.lines().map(|line| if line == open { done.clone() } else { format!("{line}\n") }).collect::<String>())?;
    }
    let mut hint = json!({ "undo": true, "proof": true });
    if task["kind"] == "merge" {
        hint["publishes"] = true.into();
    }
    if title.starts_with("Feature: ") {
        hint["new_feature"] = true.into();
    }
    let mut report = json!({ "result": "done", "line": format!("{title}: it is in {file}."), "proof": [{ "kind": "file", "target": file }], "hint": hint });
    // That short prompt does not say the lane: the first report did.
    if !words {
        report["lane"] = lane.into();
    }
    Ok(report)
}

fn next_request() -> Result<Value> {
    let text = std::fs::read_to_string("requests.md")?;
    Ok(match text.lines().find_map(|line| line.trim().strip_prefix("- [ ] ")) {
        Some(title) => json!({ "result": "found", "line": title, "steps": [{ "title": title, "text": title, "kind": "request-line" }] }),
        None => json!({ "result": "nothing", "line": "No open line." }),
    })
}

/// Publishes with the command that a worker has on its `PATH`.
fn digest() -> Result<Value> {
    let mut names: Vec<String> = std::fs::read_dir("notes")?.flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    std::fs::write("digest.md", format!("# Notes digest\n\n{}\n", names.iter().map(|name| format!("- {name}")).collect::<Vec<_>>().join("\n")))?;
    let done = Command::new("atelier").args(["report", "publish", "--markdown", "digest.md", "--title", "Notes digest"]).output().context("atelier is not on the PATH of a worker")?;
    ensure!(done.status.success(), "report publish: {}", String::from_utf8_lossy(&done.stderr));
    println!("{}", String::from_utf8_lossy(&done.stdout));
    Ok(json!({ "result": "found", "line": format!("{} notes in the digest.", names.len()), "number": names.len() }))
}
