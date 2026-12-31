//! Which files a run wrote itself: those that its report names, and those
//! that the transcript of its agent program shows. In a shared folder only
//! these count for it: the time alone says nothing there.

use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use canvas_model::works::keeper::state::Role;
use canvas_model::works::keeper::talk;

use super::spawn::{self, RunSpec};
use crate::agents::claude_history;

/// More of a transcript is not read; what is not read is not certain.
const MAX_READ: u64 = 256 << 20;
const MAX_FILES: usize = 20_000;

/// Paths in one form: no `..`, and on Windows no difference in letters.
#[derive(Debug, Default)]
pub struct Wrote(BTreeSet<PathBuf>);

impl Wrote {
    pub fn has(&self, path: &Path) -> bool {
        self.0.contains(&one_form(path))
    }

    fn add(&mut self, path: &Path) {
        if self.0.len() < MAX_FILES {
            self.0.insert(one_form(path));
        }
    }

    #[cfg(test)]
    pub fn of(paths: &[PathBuf]) -> Wrote {
        Wrote(paths.iter().map(|path| one_form(path)).collect())
    }
}

pub(super) fn one_form(path: &Path) -> PathBuf {
    let path = super::changes::plain(path);
    if cfg!(windows) { path.to_string_lossy().replace('/', "\\").to_lowercase().into() } else { path }
}

/// What the owner saved in the Notebook of a window since this service began:
/// the file, and the start of the hash of its content.
static OWNER: std::sync::Mutex<std::collections::VecDeque<(PathBuf, String)>> = std::sync::Mutex::new(std::collections::VecDeque::new());
const OWNER_MAX: usize = 1_000;

/// `rev`: `notebook::rev_of` the text.
pub(crate) fn owner_saved(path: &Path, rev: &str) {
    let mut all = OWNER.lock().unwrap_or_else(|e| e.into_inner());
    if all.len() >= OWNER_MAX {
        all.pop_front();
    }
    all.push_back((one_form(path), rev.to_owned()));
}

pub(super) fn by_owner(path: &Path, hash: &str) -> bool {
    let path = one_form(path);
    OWNER.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|(of, rev)| *of == path && !rev.is_empty() && hash.starts_with(rev.as_str()))
}

/// What the run of `dir` wrote; `folder` is the group's.
pub fn of_run(dir: &Path, folder: &Path) -> Wrote {
    let mut wrote = Wrote::default();
    let spec = spawn::spec_of(dir).unwrap_or_default();
    let cwd = Path::new(&spec.cwd);
    if let Ok(report) = talk::report(Role::Maker, std::fs::read_to_string(dir.join(spawn::REPORT)).ok().as_deref()) {
        for file in report.files() {
            // From the group's folder, or from where the worker was.
            wrote.add(&folder.join(&file));
            wrote.add(&cwd.join(&file));
        }
    }
    for path in transcripts(&spec) {
        let Ok(file) = std::fs::File::open(&path) else { continue };
        read(file, cwd, &mut wrote);
    }
    wrote
}

/// The transcript of a Claude run.
pub(super) fn transcript(spec: &RunSpec) -> Option<PathBuf> {
    let claude = Path::new(&spec.program).file_stem().is_some_and(|name| name.eq_ignore_ascii_case("claude"));
    let id = spec.conversation.as_ref().filter(|id| claude && crate::index::is_session_id(id))?;
    let home = spec.env.iter().rev().find(|(name, _)| name == "CLAUDE_CONFIG_DIR").map_or_else(claude_history::claude_dir, |(_, dir)| dir.into());
    claude_history::find_transcript(&home, id, Some(&spec.cwd))
}

/// The transcript of a Claude run, and those of the agents that it started.
pub(super) fn transcripts(spec: &RunSpec) -> Vec<PathBuf> {
    let Some(path) = transcript(spec) else { return Vec::new() };
    let more = std::fs::read_dir(path.with_extension("").join("subagents")).into_iter().flatten().flatten().map(|entry| entry.path()).filter(|path| path.extension().is_some_and(|e| e == "jsonl"));
    [path.clone()].into_iter().chain(more).collect()
}

/// The files of its tools that write.
fn read(from: impl Read, cwd: &Path, wrote: &mut Wrote) {
    let mut from = BufReader::new(from.take(MAX_READ));
    let mut line = Vec::new();
    loop {
        line.clear();
        match from.read_until(b'\n', &mut line) {
            Ok(n) if n > 0 => {}
            _ => return,
        }
        // The whole of a large file can be in a line: most lines are not parsed.
        if !line.windows(10).any(|part| part == b"\"tool_use\"") {
            continue;
        }
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&line) else { continue };
        for part in value["message"]["content"].as_array().into_iter().flatten().filter(|part| part["type"] == "tool_use") {
            if matches!(part["name"].as_str(), Some("Write" | "Edit" | "MultiEdit" | "NotebookEdit"))
                && let Some(path) = ["file_path", "notebook_path"].iter().find_map(|key| part["input"][*key].as_str())
            {
                wrote.add(&cwd.join(path));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::works::testing::Temp;

    #[test]
    fn what_the_owner_saved_in_a_window_is_theirs() {
        let file = std::env::temp_dir().join("atelier-owner").join("GOALS.md");
        let hash = "0123456789abcdef0123";
        assert!(!by_owner(&file, hash));
        owner_saved(&file, "0123456789abcdef");
        assert!(by_owner(&file, hash));
        assert!(!by_owner(&file, "ffff456789abcdef0123") && !by_owner(&file, "") && !by_owner(&file.join("other"), hash));
    }

    #[test]
    fn the_report_and_the_transcript_say_what_a_run_wrote() {
        let temp = Temp::new("wrote");
        let (dir, folder, home) = (temp.join("run"), temp.join("notes"), temp.join("claude"));
        let id = "0b7f3f3a-1111-4222-8333-444455556666";
        let project = home.join("projects").join("any");
        for dir in [&dir, &folder, &project.join(id).join("subagents")] {
            std::fs::create_dir_all(dir).unwrap();
        }
        let spec = RunSpec { id: "r1".into(), program: "/bin/claude".into(), cwd: folder.display().to_string(), conversation: Some(id.into()), env: vec![("CLAUDE_CONFIG_DIR".into(), home.display().to_string())], ..RunSpec::default() };
        spawn::prepare(&dir, &spec, "").unwrap();
        std::fs::write(dir.join(spawn::REPORT), r#"{"result":"done","files":["named.md"]}"#).unwrap();
        let used = |name: &str, path: &Path| serde_json::json!({ "message": { "content": [{ "type": "tool_use", "name": name, "input": { "file_path": path.display().to_string() } }] } }).to_string();
        std::fs::write(project.join(format!("{id}.jsonl")), [used("Write", &folder.join("x/../written.md")), used("Read", &folder.join("read.md")), "{\"tool_use\" half".into()].join("\n")).unwrap();
        std::fs::write(project.join(id).join("subagents/agent-1.jsonl"), used("Edit", &folder.join("helper.md"))).unwrap();
        let wrote = of_run(&dir, &folder);
        for (name, is) in [("named.md", true), ("written.md", true), ("helper.md", true), ("read.md", false), ("other.md", false)] {
            assert_eq!(wrote.has(&folder.join(name)), is, "{name}");
        }
    }
}
