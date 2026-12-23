//! The stand-in worker of a factory whose folder has no git: `place.json` there
//! says where the repository is, and where each step gets a worktree of its own.
//! A build is a branch with a pull request (a fixture of `fake_gh.rs`). A merge
//! is a real one, on the branch that the forge would merge into.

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
pub fn make(step: &str, task: &Value) -> Result<Option<Value>> {
    let Ok(text) = std::fs::read_to_string("place.json") else { return Ok(None) };
    ensure!(!Path::new(".git").exists(), "the group's folder has git");
    let place: Place = serde_json::from_str(&text)?;
    git(&place.repository, &["fetch", "-q", "store"])?;
    if task["kind"] == "merge" { merge(&place, task) } else { build(&place, step, task) }.map(Some)
}

fn build(place: &Place, step: &str, task: &Value) -> Result<Value> {
    let (title, pr) = (task["title"].as_str().unwrap_or_default(), pull(step)?);
    let tree = tree(place, &format!("Schritt {step}"), &format!("store/{}", place.branch))?;
    // A second run after a loss goes on with what is there.
    if !fixture_path(&place.pulls, &pr).exists() {
        std::fs::write(tree.join(format!("{step}.md")), format!("# {title}\n"))?;
        git(&tree, &["add", "-A"])?;
        if !git(&tree, &["status", "--porcelain"])?.is_empty() {
            git(&tree, &["commit", "-q", "-m", title])?;
        }
        git(&tree, &["push", "-q", "--force", "store", &format!("HEAD:refs/heads/step/{step}")])?;
        let end = if pr.number.is_multiple_of(4) { "PENDING" } else { "SUCCESS" };
        let checks = vec![FakeCheck { name: place.check.clone(), conclusion: end.into() }];
        write(place, &pr, &Fixture { head: git(&tree, &["rev-parse", "HEAD"])?, checks, ..Fixture::open(title, "stand-in") })?;
    }
    Ok(json!({ "result": "done", "line": format!("{title}: its pull request is open."), "proof": [{ "kind": "link", "target": pr.url() }], "hint": { "undo": true, "visible": false }, "lane": "do" }))
}

fn merge(place: &Place, task: &Value) -> Result<Value> {
    let needs: Vec<&str> = task["needs"].as_array().into_iter().flatten().filter_map(|need| need[0].as_str()).collect();
    ensure!(!needs.is_empty(), "the merge needs no step: {task}");
    let approved = std::env::var(ENV_TARGET_HEAD).unwrap_or_default();
    for need in &needs {
        let pr = pull(need)?;
        let mut fixture: Fixture = serde_json::from_slice(&std::fs::read(fixture_path(&place.pulls, &pr))?)?;
        // The run before did it, and its end was lost.
        if fixture.state == "MERGED" {
            continue;
        }
        ensure!(approved.split(' ').any(|head| head == fixture.head), "{} is approved, and the head of {} is {}", approved, pr.short(), fixture.head);
        ensure!(fixture.checks.iter().all(|check| check.conclusion == "SUCCESS"), "the check of {} did not pass", pr.short());
        let (store, tree) = (format!("store/{}", place.branch), tree(place, "Zusammenführen", &format!("store/{}", place.branch))?);
        git(&tree, &["reset", "-q", "--hard", &store])?;
        // Cut off between the push and the fixture: it is there already.
        if git(&tree, &["merge-base", "--is-ancestor", &fixture.head, "HEAD"]).is_err() {
            git(&tree, &["merge", "-q", "--no-ff", "-m", &format!("Merge {}: {}", pr.short(), fixture.title), &fixture.head])?;
            git(&tree, &["push", "-q", "store", &format!("HEAD:refs/heads/{}", place.branch)])?;
        }
        fixture.state = "MERGED".into();
        write(place, &pr, &fixture)?;
        git(&place.repository, &["worktree", "remove", "--force", &place.trees.join(format!("Schritt {need}")).to_string_lossy()])?;
    }
    let action = json!({ "kind": "merge_after", "target": place.branch, "check": place.check });
    Ok(json!({ "result": "done", "line": format!("{} is merged.", needs.join(", ")), "proof": [{ "kind": "link", "target": pull(needs[0])?.url() }], "hint": { "undo": false, "visible": false, "publishes": true, "action": action } }))
}
