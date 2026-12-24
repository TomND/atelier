//! The stand-in worker of a factory whose folder has no git: `place.json` there
//! says where the repository is, and where each step gets a worktree of its own.
//! A build is a branch with a pull request (a fixture of `fake_gh.rs`). A merge
//! is a real one, on the branch that the forge would merge into. The title of
//! a step says what happens to it (see `tests/elsewhere/mod.rs`).

use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, ensure};
use canvas_agents::prs::PrRef;
use canvas_model::works::ENV_TARGET_HEAD;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::fake_gh::{FakeCheck, Fixture, fixture_path};

#[derive(Deserialize)]
struct Place {
    repository: PathBuf,
    /// Each step has a folder in it.
    trees: PathBuf,
    /// The fixtures of the pull requests.
    pulls: PathBuf,
    branch: String,
    check: String,
}

fn git(folder: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git").arg("-C").arg(folder).args(["-c", "user.name=Stand-in", "-c", "user.email=stand-in@example.com"]).args(args).output().context("git")?;
    ensure!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

// Every worktree shares store/* with the others. A fetch can otherwise
// overwrite the tracking ref that a concurrent push has just advanced.
fn sync(place: &Place, folder: &Path, args: &[&str]) -> Result<()> {
    let lock = std::fs::File::options().create(true).truncate(false).write(true).open(place.trees.join("store.lock"))?;
    lock.lock()?;
    git(folder, args)?;
    Ok(())
}

fn pull(step: &str) -> Result<PrRef> {
    let number = step.rsplit('-').next().unwrap_or_default();
    PrRef::parse(&format!("https://github.com/octo/paint/pull/{}", number.parse::<u64>().context("the number of the step")?)).map_err(|e| anyhow::anyhow!(e))
}

fn write(place: &Place, pr: &PrRef, fixture: &Fixture) -> Result<()> {
    let mut fixture = serde_json::to_value(fixture)?;
    fixture["base"] = place.branch.clone().into();
    let path = fixture_path(&place.pulls, pr);
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, fixture.to_string())?;
    Ok(std::fs::rename(&temp, &path)?)
}

/// The worktree `name` at `start`, or the one that is there.
fn tree(place: &Place, name: &str, start: &str) -> Result<PathBuf> {
    let tree = place.trees.join(name);
    if !tree.join(".git").exists() {
        git(&place.repository, &["worktree", "add", "--force", "--detach", &tree.to_string_lossy(), start])?;
    }
    Ok(tree)
}

/// `None`: this factory works in its own folder.
/// `times`: the runs of this step so far, with this one. `words`: the run only
/// says what the report before did not say.
pub fn make(step: &str, task: &Value, times: usize, words: bool) -> Result<Option<Value>> {
    let Ok(text) = std::fs::read_to_string("place.json") else { return Ok(None) };
    ensure!(!Path::new(".git").exists(), "the group's folder has git");
    let place: Place = serde_json::from_str(&text)?;
    // The person uses a different clone. Keep the target branch stable from
    // the initial fetch through the push, also for a stacked merge.
    let _trunk = if task["kind"] == "merge" {
        let file = std::fs::File::options().create(true).truncate(false).write(true).open(place.pulls.join("trunk.lock"))?;
        file.lock()?;
        Some(file)
    } else { None };
    sync(&place, &place.repository, &["fetch", "-q", "store"])?;
    if task["kind"] == "merge" { merge(&place, task) } else { build(&place, step, task, times, words) }.map(Some)
}

/// A checker sends the work back one time when the title asks for it.
pub fn check(title: &str, times: usize) -> bool {
    !title.ends_with(BACK) || times > 1
}

const BACK: &str = "mit Rückfrage";
/// More than one step changes this file.
const COMMON: &str = "Farben.md";

fn build(place: &Place, step: &str, task: &Value, times: usize, words: bool) -> Result<Value> {
    let (title, pr) = (task["title"].as_str().unwrap_or_default(), pull(step)?);
    ensure!(times > 1 || !title.ends_with("bricht ab"), "the first try breaks");
    // A step that needs another one goes on from its branch, which may be not merged yet.
    let start = needs(task).last().map_or(place.branch.clone(), |need| format!("step/{need}"));
    let tree = tree(place, &format!("Schritt {step}"), &format!("store/{start}"))?;
    let known = std::fs::read(fixture_path(&place.pulls, &pr)).ok().and_then(|text| serde_json::from_slice::<Fixture>(&text).ok());
    // A second run after a "no" or a loss goes on with what is there.
    if !words && known.is_none_or(|known| known.state == "OPEN") {
        std::fs::write(tree.join(format!("{step}.md")), format!("# {title}\n\nTry {times}.\n"))?;
        if title.contains("gemeinsame Datei") {
            add_line(&tree, title)?;
        }
        git(&tree, &["add", "-A"])?;
        if !git(&tree, &["status", "--porcelain"])?.is_empty() {
            git(&tree, &["commit", "-q", "-m", title])?;
        }
        sync(place, &tree, &["push", "-q", "--force", "store", &format!("HEAD:refs/heads/step/{step}")])?;
        let end = match title {
            _ if title.ends_with("von Hand") => "PENDING",
            _ if title.contains("rote Prüfung") => "FAILURE",
            _ if pr.number.is_multiple_of(4) => "PENDING",
            _ => "SUCCESS",
        };
        let checks = vec![FakeCheck { name: place.check.clone(), conclusion: end.into() }];
        write(place, &pr, &Fixture { head: git(&tree, &["rev-parse", "HEAD"])?, checks, ..Fixture::open(title, "stand-in") })?;
    }
    Ok(json!({ "result": "done", "line": format!("{title}: its pull request is open."), "proof": [{ "kind": "link", "target": pr.url() }], "hint": { "undo": true, "visible": false }, "lane": "do" }))
}

fn needs(task: &Value) -> Vec<&str> {
    task["needs"].as_array().into_iter().flatten().filter_map(|need| need[0].as_str()).collect()
}

fn add_line(tree: &Path, title: &str) -> Result<()> {
    let text = std::fs::read_to_string(tree.join(COMMON)).unwrap_or_default();
    if !text.contains(title) {
        std::fs::write(tree.join(COMMON), format!("{text}- {title}\n"))?;
    }
    Ok(())
}

/// The branch of a pull request gets what is on the main branch now, and its
/// check runs again.
fn renew(place: &Place, need: &str, pr: &PrRef, fixture: &mut Fixture) -> Result<()> {
    let main = format!("store/{}", place.branch);
    let tree = tree(place, &format!("Schritt {need}"), &fixture.head)?;
    git(&tree, &["reset", "-q", "--hard", &fixture.head])?;
    // It says the conflict with an error.
    let _ = git(&tree, &["merge", "-q", "--no-commit", "--no-ff", &main]);
    git(&tree, &["checkout", &main, "--", COMMON])?;
    add_line(&tree, &fixture.title)?;
    git(&tree, &["add", "-A"])?;
    git(&tree, &["commit", "-q", "-m", &format!("Take {} in", place.branch)])?;
    sync(place, &tree, &["push", "-q", "--force", "store", &format!("HEAD:refs/heads/step/{need}")])?;
    fixture.head = git(&tree, &["rev-parse", "HEAD"])?;
    fixture.checks.iter_mut().for_each(|check| check.conclusion = "PENDING".into());
    write(place, pr, fixture)
}

fn merge(place: &Place, task: &Value) -> Result<Value> {
    let needs = needs(task);
    let action = json!({ "kind": "merge_after", "target": place.branch, "check": place.check });
    let mut merged = 0;
    ensure!(!needs.is_empty(), "the merge needs no step: {task}");
    let approved = std::env::var(ENV_TARGET_HEAD).unwrap_or_default();
    for need in &needs {
        let pr = pull(need)?;
        let mut fixture: Fixture = serde_json::from_slice(&std::fs::read(fixture_path(&place.pulls, &pr))?)?;
        // The run before did it, and its end was lost.
        if fixture.state == "MERGED" {
            continue;
        }
        // A new commit came after the approval: it says so, and changes nothing.
        if merged == 0 && !approved.split(' ').any(|head| head == fixture.head) {
            let line = format!("{approved} is approved, and the head of {} is {}.", pr.short(), fixture.head);
            return Ok(json!({ "result": "failed", "nothing_outside": true, "line": line, "hint": { "publishes": true, "action": action } }));
        }
        ensure!(approved.split(' ').any(|head| head == fixture.head), "{approved} is approved, and the head of {} is {}, after another merge", pr.short(), fixture.head);
        ensure!(fixture.checks.iter().all(|check| check.conclusion == "SUCCESS"), "the check of {} did not pass", pr.short());
        let (store, tree) = (format!("store/{}", place.branch), tree(place, "Zusammenführen", &format!("store/{}", place.branch))?);
        git(&tree, &["reset", "-q", "--hard", &store])?;
        // Cut off between the push and the fixture: it is there already.
        if git(&tree, &["merge-base", "--is-ancestor", &fixture.head, "HEAD"]).is_err() {
            if git(&tree, &["merge", "-q", "--no-ff", "-m", &format!("Merge {}: {}", pr.short(), fixture.title), &fixture.head]).is_err() {
                git(&tree, &["merge", "--abort"])?;
                ensure!(merged == 0, "a conflict after another merge");
                renew(place, need, &pr, &mut fixture)?;
                let line = format!("{} has a conflict with {}: its branch is new, and its check runs again.", pr.short(), place.branch);
                return Ok(json!({ "result": "failed", "nothing_outside": true, "line": line, "hint": { "publishes": true, "action": action } }));
            }
            sync(place, &tree, &["push", "-q", "store", &format!("HEAD:refs/heads/{}", place.branch)])?;
        }
        merged += 1;
        fixture.state = "MERGED".into();
        write(place, &pr, &fixture)?;
        // It is not there when the run before was cut off here.
        let _ = git(&place.repository, &["worktree", "remove", "--force", &place.trees.join(format!("Schritt {need}")).to_string_lossy()]);
    }
    // It names only one, also when it merged more: the service finds the others itself.
    let proof = [json!({ "kind": "link", "target": pull(needs[0])?.url() })];
    Ok(json!({ "result": "done", "line": format!("{} is merged.", needs.join(", ")), "proof": proof, "hint": { "undo": false, "visible": false, "publishes": true, "action": action } }))
}
